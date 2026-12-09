// The display channel: underlayd sends each scanout's IOSurfaces once, then
// which of them holds the newest frame. Frames go straight to a layer's
// contents, on this channel's queue, without a hop through the main thread.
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
    /// Where each scanout is shown, set from the main thread before frames come.
    private let layersLock = NSLock()
    private var layers: [UInt32: (layer: CALayer, pacer: Pacer?)] = [:]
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

    func setLayer(_ layer: CALayer?, pacer: Pacer? = nil, for scanout: UInt32) {
        layersLock.lock()
        layers[scanout] = layer.map { ($0, pacer) }
        layersLock.unlock()
    }

    private func layer(_ scanout: UInt32) -> (layer: CALayer, pacer: Pacer?)? {
        layersLock.lock()
        defer { layersLock.unlock() }
        return layers[scanout]
    }

    func start() {
        let s = DispatchSource.makeMachReceiveSource(port: port, queue: queue)
        s.setEventHandler { [weak self] in self?.drain() }
        s.resume()
        source = s
    }

    /// Writes what each scanout shows to `<dir>/scanout-<n>.png`.
    func snapshot(to dir: URL) {
        queue.async { [self] in
            let ctx = CIContext()
            for (scanout, surface) in shown {
                let image = CIImage(ioSurface: surface)
                guard let cg = ctx.createCGImage(image, from: image.extent) else { continue }
                let url = dir.appendingPathComponent("scanout-\(scanout).png")
                guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else { continue }
                CGImageDestinationAddImage(dest, cg, nil)
                CGImageDestinationFinalize(dest)
                NSLog("display channel: wrote %@", url.path)
            }
        }
    }

    private func drain() {
        let size = 1024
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
            NSLog("display channel: scanout %u is %ux%u (generation %u)", scanout, u32(buf, tail + 8), u32(buf, tail + 12), generation)
            guard surfaces.count == Proto.ring else {
                NSLog("display channel: scanout %u: could not look up its surfaces", scanout)
                return
            }
            scanouts[scanout] = (generation, surfaces)
        case Proto.frame:
            let scanout = u32(buf, 24), generation = u32(buf, 28), index = u32(buf, 32)
            let dropped = u32(buf, 36)
            let seq = buf.loadUnaligned(fromByteOffset: 40, as: UInt64.self)
            let flush = buf.loadUnaligned(fromByteOffset: 48, as: UInt64.self)
            guard let s = scanouts[scanout], s.generation == generation, Int(index) < s.surfaces.count,
                  let (layer, pacer) = layer(scanout) else { return }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            layer.contents = s.surfaces[Int(index)]
            CATransaction.commit()
            let applied = uptimeNs()
            pacer?.applied(generation: generation, index: index, seq: seq, at: applied)
            if trace.isOn {
                trace.frame(scanout: scanout, seq: seq, dropped: dropped, flushNs: flush, recvNs: received, appliedNs: applied)
            }
            shown[scanout] = s.surfaces[Int(index)]
            onFrame?(scanout, generation, index, seq)
        case Proto.disabled:
            let scanout = u32(buf, 24)
            scanouts[scanout] = nil
            shown[scanout] = nil
            if let (layer, _) = layer(scanout) {
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                layer.contents = nil
                CATransaction.commit()
            }
        default:
            NSLog("display channel: unknown message %d", h.msgh_id)
            mach_msg_destroy(UnsafeMutablePointer(mutating: buf.assumingMemoryBound(to: mach_msg_header_t.self)))
        }
    }
}
