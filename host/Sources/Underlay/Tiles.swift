// A scanout on screen as a grid of tiles. Each frame swaps the contents of
// only the tiles it changed: WindowServer recomposites a layer whenever its
// contents change, so one full-screen layer would cost a whole panel's
// composite for a blinking cursor.
import CoreGraphics
import CoreImage
import Foundation
import IOSurface
import QuartzCore

final class Tiles {
    /// Tile side, in scanout pixels.
    static let side = 256

    /// The view's layer's first sublayer, scanout pixels from the top left,
    /// scaled to fit the view.
    let layer = CALayer()
    private let lock = NSLock()
    private var size = CGSize.zero
    private var columns = 0
    private var tiles: [CALayer] = []
    /// The surface of the ring each tile shows, nil for none.
    private var shows: [Int?] = []
    /// The surfaces of the last frame shown.
    private var surfaces: [IOSurface] = []
    /// The older surface tiles that have not changed since stay on.
    private var anchor: Int?

    init() {
        layer.isGeometryFlipped = true
        layer.isOpaque = true
        layer.actions = Tiles.still
    }

    /// No implicit animation of any change.
    private static let still: [String: CAAction] = [
        "contents": NSNull(), "contentsRect": NSNull(), "bounds": NSNull(), "position": NSNull(),
        "transform": NSNull(), "sublayers": NSNull(), "frame": NSNull(), "hidden": NSNull(),
    ]

    /// A new generation of surfaces of `width` x `height`: its first frame
    /// shows on every tile.
    func configure(width: Int, height: Int) {
        locked {
            let new = CGSize(width: width, height: height)
            if new != size {
                size = new
                tiles.forEach { $0.removeFromSuperlayer() }
                tiles = []
                columns = (width + Tiles.side - 1) / Tiles.side
                let rows = (height + Tiles.side - 1) / Tiles.side
                for r in 0..<rows {
                    for c in 0..<columns {
                        let x = c * Tiles.side, y = r * Tiles.side
                        let w = min(Tiles.side, width - x), h = min(Tiles.side, height - y)
                        let t = CALayer()
                        t.actions = Tiles.still
                        t.isOpaque = true
                        t.edgeAntialiasingMask = []
                        t.frame = CGRect(x: x, y: y, width: w, height: h)
                        t.contentsRect = CGRect(x: Double(x) / Double(width), y: Double(y) / Double(height),
                                                width: Double(w) / Double(width), height: Double(h) / Double(height))
                        layer.addSublayer(t)
                        tiles.append(t)
                    }
                }
                layer.bounds = CGRect(origin: .zero, size: new)
                fit()
            }
            shows = Array(repeating: nil, count: tiles.count)
            anchor = nil
        }
    }

    /// Shows the frame in `surfaces[index]`, which changed `damage` (scanout
    /// pixels) since the last one. Each surface holds a whole frame, so a
    /// tile can stay on an older one until its part changes. Only one older
    /// surface stays shown, the anchor: the producer needs one free to draw
    /// the next frame into, and WindowServer lets go of the surface a commit
    /// stopped showing only at the next. Tiles that changed since the anchor
    /// follow the newest frame, and once they are a quarter of the screen
    /// the newest frame becomes the anchor.
    func show(_ surfaces: [IOSurface], index: Int, damage: CGRect) {
        locked {
            guard !tiles.isEmpty, index < surfaces.count else { return }
            self.surfaces = surfaces
            let new = surfaces[index]
            func set(_ i: Int) {
                if shows[i] != index {
                    tiles[i].contents = new
                    shows[i] = index
                }
            }
            if let a = anchor, a == index { anchor = nil }
            let rows = tiles.count / columns
            let c0 = max(0, Int(damage.minX) / Tiles.side), c1 = min(columns - 1, (Int(damage.maxX) - 1) / Tiles.side)
            let r0 = max(0, Int(damage.minY) / Tiles.side), r1 = min(rows - 1, (Int(damage.maxY) - 1) / Tiles.side)
            if !damage.isEmpty, c0 <= c1, r0 <= r1 {
                for r in r0...r1 {
                    for c in c0...c1 { set(r * columns + c) }
                }
            }
            var anchored = 0
            for i in tiles.indices {
                if let a = anchor, shows[i] == a { anchored += 1 } else { set(i) }
            }
            if anchored * 4 < tiles.count * 3 {
                tiles.indices.forEach(set)
                anchor = index
            }
        }
    }

    /// The scanout is off.
    func clear() {
        locked {
            tiles.forEach { $0.contents = nil }
            shows = Array(repeating: nil, count: tiles.count)
            anchor = nil
        }
    }

    /// What the tiles show together: each tile's part of the surface it
    /// shows, tiles left on older surfaces included.
    func composite() -> CGImage? {
        var parts: [(CGRect, IOSurface?)] = []
        var size = CGSize.zero
        locked {
            size = self.size
            parts = tiles.indices.map { i in (tiles[i].frame, shows[i].flatMap { $0 < surfaces.count ? surfaces[$0] : nil }) }
        }
        let width = Int(size.width), height = Int(size.height)
        guard width > 0, height > 0,
              let out = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
                                      | CGBitmapInfo.byteOrder32Little.rawValue) else { return nil }
        out.setFillColor(CGColor(red: 1, green: 0, blue: 1, alpha: 1))
        out.fill(CGRect(x: 0, y: 0, width: width, height: height))
        let ci = CIContext()
        var whole: [ObjectIdentifier: CGImage] = [:]
        for (frame, surface) in parts {
            guard let surface else { continue }
            let key = ObjectIdentifier(surface)
            if whole[key] == nil {
                let image = CIImage(ioSurface: surface)
                whole[key] = ci.createCGImage(image, from: image.extent)
            }
            guard let part = whole[key]?.cropping(to: frame) else { continue }
            out.draw(part, in: CGRect(x: frame.minX, y: CGFloat(height) - frame.maxY, width: frame.width, height: frame.height))
        }
        return out.makeImage()
    }

    /// The view's size changed.
    func relayout() { locked { fit() } }

    /// Fits the scanout in the view, keeping its aspect.
    private func fit() {
        guard let bounds = layer.superlayer?.bounds, size.width > 0, size.height > 0 else { return }
        let k = min(bounds.width / size.width, bounds.height / size.height)
        layer.position = CGPoint(x: bounds.midX, y: bounds.midY)
        layer.setAffineTransform(CGAffineTransform(scaleX: k, y: k))
    }

    private func locked(_ f: () -> Void) {
        lock.lock()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        f()
        CATransaction.commit()
        lock.unlock()
    }
}
