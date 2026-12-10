// Draws the app icon: the Arch Linux logo as a solid object, lit from
// above, with a white Apple logo standing in front of its foot; Linux, on
// a Mac. No plate behind it: the shape is the icon.
//
//   swift dist/icon/icon.swift LOGO.svg OUT.iconset
//
// dist/bundle.sh runs it and iconutil makes the .icns. The logo is the
// one Arch ships in its filesystem package (/usr/share/pixmaps), without
// the mark beside it. It and the Apple logo are their owners' trademarks,
// used here to say what the app runs and where; a build for wide
// distribution should ask first.
import AppKit

let args = CommandLine.arguments
guard args.count == 3 else { fatalError("usage: icon.swift LOGO.svg OUT.iconset") }
let S: CGFloat = 1024
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
func rgb(_ h: UInt32, _ a: CGFloat = 1) -> CGColor {
    CGColor(red: CGFloat((h >> 16) & 255) / 255, green: CGFloat((h >> 8) & 255) / 255, blue: CGFloat(h & 255) / 255, alpha: a)
}
func bitmap(_ w: CGFloat, _ h: CGFloat) -> CGContext {
    CGContext(data: nil, width: Int(w), height: Int(h), bitsPerComponent: 8, bytesPerRow: 0, space: cs,
              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
}
func mask(_ image: NSImage, _ size: CGFloat) -> CGImage {
    let c = bitmap(size, size)
    NSGraphicsContext.current = NSGraphicsContext(cgContext: c, flipped: false)
    let s = image.size, k = min(size / s.width, size / s.height)
    image.draw(in: CGRect(x: (size - s.width * k) / 2, y: (size - s.height * k) / 2, width: s.width * k, height: s.height * k))
    return c.makeImage()!
}
func grad(_ colors: [UInt32]) -> CGGradient { CGGradient(colorsSpace: cs, colors: colors.map { rgb($0) } as CFArray, locations: nil)! }

/// A flat shape made an object: a thick side below it, a face lit from
/// above, a bright rim along its upper edges, a soft shadow under it.
func solid(_ c: CGContext, _ m: CGImage, _ r: CGRect, face: [UInt32], side: [UInt32], depth: Int, rim: CGFloat, shadow: CGFloat) {
    // shadow of the whole body
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -CGFloat(depth) - 14), blur: 46, color: rgb(0x000000, shadow))
    c.beginTransparencyLayer(auxiliaryInfo: nil)
    for d in 0...depth { c.saveGState(); c.clip(to: r.offsetBy(dx: 0, dy: -CGFloat(d)), mask: m); c.setFillColor(rgb(side[1])); c.fill(r.offsetBy(dx: 0, dy: -CGFloat(d))); c.restoreGState() }
    c.endTransparencyLayer()
    c.restoreGState()
    // the side, darker toward the bottom of the extrusion
    for d in stride(from: depth, through: 1, by: -1) {
        let rr = r.offsetBy(dx: 0, dy: -CGFloat(d))
        c.saveGState(); c.clip(to: rr, mask: m)
        c.drawLinearGradient(grad(side), start: CGPoint(x: r.minX, y: r.maxY), end: CGPoint(x: r.maxX, y: r.minY), options: [])
        c.setFillColor(rgb(0x000000, 0.22 * CGFloat(d) / CGFloat(depth))); c.fill(rr)
        c.restoreGState()
    }
    // the face
    c.saveGState(); c.clip(to: r, mask: m)
    c.drawLinearGradient(grad(face), start: CGPoint(x: r.midX, y: r.maxY), end: CGPoint(x: r.midX, y: r.minY), options: [])
    // a broad sheen from the upper left
    c.drawRadialGradient(CGGradient(colorsSpace: cs, colors: [rgb(0xFFFFFF, 0.38), rgb(0xFFFFFF, 0)] as CFArray, locations: nil)!,
                         startCenter: CGPoint(x: r.minX + r.width * 0.36, y: r.maxY - r.height * 0.18), startRadius: 0,
                         endCenter: CGPoint(x: r.minX + r.width * 0.36, y: r.maxY - r.height * 0.18), endRadius: r.width * 0.62, options: [])
    c.restoreGState()
    // rim light: the shape minus itself moved down and right
    let l = bitmap(S, S)
    l.clip(to: r, mask: m); l.setFillColor(rgb(0xFFFFFF)); l.fill(r); l.resetClip()
    l.setBlendMode(.destinationOut)
    let rr = r.offsetBy(dx: rim * 0.5, dy: -rim)
    l.clip(to: rr, mask: m); l.setFillColor(rgb(0x000000)); l.fill(rr)
    c.saveGState(); c.setAlpha(0.55); c.draw(l.makeImage()!, in: CGRect(x: 0, y: 0, width: S, height: S)); c.restoreGState()
    // and a dark one at the lower edges, for the turn of the bevel
    let k = bitmap(S, S)
    k.clip(to: r, mask: m); k.setFillColor(rgb(0x000000)); k.fill(r); k.resetClip()
    k.setBlendMode(.destinationOut)
    let ru = r.offsetBy(dx: -rim * 0.4, dy: rim * 0.8)
    k.clip(to: ru, mask: m); k.setFillColor(rgb(0x000000)); k.fill(ru)
    c.saveGState(); c.setAlpha(0.16); c.draw(k.makeImage()!, in: CGRect(x: 0, y: 0, width: S, height: S)); c.restoreGState()
}


let c = bitmap(S, S)
guard let logo = NSImage(contentsOfFile: args[1]) else { fatalError("cannot read \(args[1])") }
solid(c, mask(logo, 900), CGRect(x: 62, y: 96, width: 900, height: 900),
      face: [0x4CC4FA, 0x1793D1, 0x0F7FBD], side: [0x0E6FA8, 0x084A75], depth: 34, rim: 9, shadow: 0.42)
let symbol = NSImage(systemSymbolName: "apple.logo", accessibilityDescription: nil)!
    .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 300, weight: .regular))!
let place = CGRect(x: 560, y: 60, width: 420, height: 420)
solid(c, mask(symbol, place.width), place,
      face: [0xFFFFFF, 0xF1F4F8, 0xD5DBE4], side: [0xAEB7C4, 0x7C8696], depth: 18, rim: 6, shadow: 0.5)
let full = c.makeImage()!

try! FileManager.default.createDirectory(atPath: args[2], withIntermediateDirectories: true)
for (points, scale) in [(16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1), (512, 2)] {
    let px = CGFloat(points * scale)
    let s = bitmap(px, px)
    s.interpolationQuality = .high
    s.draw(full, in: CGRect(x: 0, y: 0, width: px, height: px))
    let name = "icon_\(points)x\(points)\(scale == 2 ? "@2x" : "").png"
    try! NSBitmapImageRep(cgImage: s.makeImage()!).representation(using: .png, properties: [:])!
        .write(to: URL(fileURLWithPath: args[2]).appendingPathComponent(name))
}
