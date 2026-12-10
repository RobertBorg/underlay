// The display channel: underlayd sends each scanout's IOSurfaces once, then
// which of them holds the newest frame and what changed. Frames go straight
// to the tiles that changed, on this channel's queue, without a hop through
// the main thread.
import CMach
import Foundation
import IOSurface
import CoreImage
import ImageIO
import QuartzCore
import UniformTypeIdentifiers

final class DisplayChannel {
    let name: String
    private let port: mach_port_t
    private let queue = DispatchQueue(label: "underlay.display", qos: .userInteractive)
    private var source: DispatchSourceMachReceive?
    private var scanouts: [UInt32: (generation: UInt32, surfaces: [IOSurface])] = [:]
    private var shown: [UInt32: IOSurface] = [:]
    private var sizes: [UInt32: (width: Int, height: Int)] = [:]
    private var cursors: [UInt32: CGImage] = [:]
    /// Where each scanout is shown, set from the main thread before frames come.
    private let layersLock = NSLock()
    private var layers: [UInt32: (tiles: Tiles, pacer: Pacer?, overlay: CursorOverlay?)] = [:]
    /// Called on the main thread when the guest sets a scanout's cursor
    /// (pixels, with the hot spot) or hides it (nil).
    var onCursor: ((_ scanout: UInt32, _ cursor: (image: CGImage, hot: CGPoint)?) -> Void)?
    /// Called on the channel's queue for every frame shown.
    var onFrame: ((_ scanout: UInt32, _ generation: UInt32, _ index: UInt32, _ seq: UInt64) -> Void)?
    let trace = FrameTrace()

    init() throws {
        name = "dev.underlay.display.\(getpid())"
        var kr: kern_return_t = 0
        port = underlay_check_in(name, &kr)
        if port == MACH_PORT_NULL {
            throw NSError(domain: "Underlay", code: Int(kr),
                          userInfo: [NSLocalizedDescriptionKey: "bootstrap_check_in(\(name)) failed: \(kr)"])
        }
    }

    func setLayer(_ tiles: Tiles?, pacer: Pacer? = nil, overlay: CursorOverlay? = nil, for scanout: UInt32) {
        layersLock.lock()
        layers[scanout] = tiles.map { ($0, pacer, overlay) }
        layersLock.unlock()
        // A window opened after its scanout's surfaces came still needs the
        // scanout's size.
        queue.async { [self] in
            if let tiles, let size = sizes[scanout] { tiles.configure(width: size.width, height: size.height) }
        }
    }

    private func layer(_ scanout: UInt32) -> (tiles: Tiles, pacer: Pacer?)? {
        layersLock.lock()
        defer { layersLock.unlock() }
        return layers[scanout].map { ($0.tiles, $0.pacer) }
    }

    private func overlay(_ scanout: UInt32) -> CursorOverlay? {
        layersLock.lock()
        defer { layersLock.unlock() }
        return layers[scanout]?.overlay
    }

    func start() {
        let s = DispatchSource.makeMachReceiveSource(port: port, queue: queue)
        s.setEventHandler { [weak self] in self?.drain() }
        s.resume()
        source = s
    }

    /// Writes each scanout's newest frame to `<dir>/scanout-<n>.png`, what
    /// its tiles show together to `<dir>/tiles-<n>.png`, and the guest's
    /// cursor over it to `<dir>/cursor-<n>.png`.
    func snapshot(to dir: URL) {
        queue.async { [self] in
            let ctx = CIContext()
            for (scanout, surface) in shown {
                let image = CIImage(ioSurface: surface)
                guard let cg = ctx.createCGImage(image, from: image.extent) else { continue }
                write(cg, to: dir.appendingPathComponent("scanout-\(scanout).png"))
            }
            for scanout in shown.keys {
                if let image = layer(scanout)?.tiles.composite() {
                    write(image, to: dir.appendingPathComponent("tiles-\(scanout).png"))
                }
            }
            for (scanout, cursor) in cursors {
                write(cursor, to: dir.appendingPathComponent("cursor-\(scanout).png"))
            }
        }
    }

    private func write(_ image: CGImage, to url: URL) {
        guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else { return }
        CGImageDestinationAddImage(dest, image, nil)
        CGImageDestinationFinalize(dest)
        NSLog("display channel: wrote %@", url.path)
    }

    private func drain() {
        let size = 24 + 20 + Proto.cursorMax * Proto.cursorMax * 4 + 64
        let buf = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 8)
        defer { buf.deallocate() }
        while true {
            let header = buf.assumingMemoryBound(to: mach_msg_header_t.self)
            let kr = mach_msg(header, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, mach_msg_size_t(size), port, 0, mach_port_name_t(MACH_PORT_NULL))
            if kr == MACH_RCV_TIMED_OUT { return }
            if kr != MACH_MSG_SUCCESS {
                NSLog("display channel: mach_msg: %d", kr)
                return
            }
            handle(buf, header.pointee, received: uptimeNs())
        }
    }

    private func u32(_ buf: UnsafeMutableRawPointer, _ at: Int) -> UInt32 {
        buf.loadUnaligned(fromByteOffset: at, as: UInt32.self)
    }

    private func handle(_ buf: UnsafeMutableRawPointer, _ h: mach_msg_header_t, received: UInt64) {
        switch h.msgh_id {
        case Proto.surfaces:
            // body at 24, RING port descriptors of 12 bytes from 28.
            let tail = 28 + 12 * Proto.ring
            var surfaces: [IOSurface] = []
            for i in 0..<Proto.ring {
                let p = u32(buf, 28 + 12 * i)
                if let s = IOSurfaceLookupFromMachPort(p) {
                    surfaces.append(unsafeBitCast(s, to: IOSurface.self))
                }
                mach_port_deallocate(mach_task_self_, p)
            }
            let scanout = u32(buf, tail), generation = u32(buf, tail + 4)
            overlay(scanout)?.set(scanoutSize: CGSize(width: Int(u32(buf, tail + 8)), height: Int(u32(buf, tail + 12))))
            NSLog("display channel: scanout %u is %ux%u (generation %u)", scanout, u32(buf, tail + 8), u32(buf, tail + 12), generation)
            guard surfaces.count == Proto.ring else {
                NSLog("display channel: scanout %u: could not look up its surfaces", scanout)
                return
            }
            scanouts[scanout] = (generation, surfaces)
            let size = (width: Int(u32(buf, tail + 8)), height: Int(u32(buf, tail + 12)))
            sizes[scanout] = size
            layer(scanout)?.tiles.configure(width: size.width, height: size.height)
        case Proto.frame:
            let scanout = u32(buf, 24), generation = u32(buf, 28), index = u32(buf, 32)
            let dropped = u32(buf, 36)
            let seq = buf.loadUnaligned(fromByteOffset: 40, as: UInt64.self)
            let flush = buf.loadUnaligned(fromByteOffset: 48, as: UInt64.self)
            let damage = CGRect(x: Int(u32(buf, 56)), y: Int(u32(buf, 60)), width: Int(u32(buf, 64)), height: Int(u32(buf, 68)))
            guard let s = scanouts[scanout], s.generation == generation, Int(index) < s.surfaces.count,
                  let (tiles, pacer) = layer(scanout) else { return }
            tiles.show(s.surfaces, index: Int(index), damage: damage)
            let applied = uptimeNs()
            let times = Stutter.Times(
                released: buf.loadUnaligned(fromByteOffset: 72, as: UInt64.self), why: u32(buf, 80),
                flush: flush, received: received, applied: applied)
            pacer?.applied(generation: generation, index: index, seq: seq, times: times)
            if trace.isOn {
                trace.frame(scanout: scanout, seq: seq, dropped: dropped, flushNs: flush, recvNs: received, appliedNs: applied)
            }
            shown[scanout] = s.surfaces[Int(index)]
            onFrame?(scanout, generation, index, seq)
        case Proto.disabled:
            let scanout = u32(buf, 24)
            scanouts[scanout] = nil
            sizes[scanout] = nil
            shown[scanout] = nil
            cursors[scanout] = nil
            overlay(scanout)?.set(image: nil)
            layer(scanout)?.tiles.clear()
        case Proto.cursor:
            let scanout = u32(buf, 24), width = Int(u32(buf, 28)), height = Int(u32(buf, 32))
            let hot = CGPoint(x: Int(u32(buf, 36)), y: Int(u32(buf, 40)))
            var cursor: (image: CGImage, hot: CGPoint)?
            if width > 0, height > 0, width <= Proto.cursorMax, height <= Proto.cursorMax,
               let data = CFDataCreate(nil, buf.advanced(by: 44).assumingMemoryBound(to: UInt8.self), width * height * 4),
               let provider = CGDataProvider(data: data),
               let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
                                   bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                                   bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue
                                       | CGBitmapInfo.byteOrder32Little.rawValue),
                                   provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent) {
                cursor = (image, hot)
            }
            cursors[scanout] = cursor?.image
            overlay(scanout)?.set(image: cursor)
            DispatchQueue.main.async { [weak self] in self?.onCursor?(scanout, cursor) }
        case Proto.cursorMove:
            let scanout = u32(buf, 24)
            let x = buf.loadUnaligned(fromByteOffset: 28, as: Int32.self), y = buf.loadUnaligned(fromByteOffset: 32, as: Int32.self)
            overlay(scanout)?.move(x: x, y: y)
            if trace.isOn { trace.cursor(scanout: scanout, recvNs: received, appliedNs: uptimeNs()) }
        default:
            NSLog("display channel: unknown message %d", h.msgh_id)
            mach_msg_destroy(UnsafeMutablePointer(mutating: buf.assumingMemoryBound(to: mach_msg_header_t.self)))
        }
    }
}
