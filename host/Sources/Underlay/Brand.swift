// How Underlay looks: ink, and Arch's blue as the one lit colour. The app
// icon (dist/icon/icon.swift) is Arch's logo as a solid object with a
// white Apple in front of it; outside the bundle, where there is no icon,
// the mark is a pale sheet with a lit one under it.
import AppKit
import SwiftUI

enum Brand {
    static let ink = Color(red: 0.051, green: 0.063, blue: 0.078)
    static let inkRaised = Color(red: 0.106, green: 0.133, blue: 0.188)
    static let sky = Color(red: 0.208, green: 0.706, blue: 0.941)
    static let blue = Color(red: 0.090, green: 0.576, blue: 0.820)
    static let paper = Color(red: 0.914, green: 0.933, blue: 0.961)

    /// The lit colour where it has to carry text or a control: the light
    /// blue on dark, a deeper one on light, where that would not read.
    static let accent = Color(nsColor: NSColor(name: nil) { a in
        a.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(red: 0.208, green: 0.706, blue: 0.941, alpha: 1)
            : NSColor(red: 0.059, green: 0.478, blue: 0.722, alpha: 1)
    })

    static let lit = LinearGradient(colors: [sky, blue], startPoint: .leading, endPoint: .trailing)

    /// The bundle's icon, when there is a bundle.
    static var icon: NSImage? {
        Bundle.main.url(forResource: "AppIcon", withExtension: "icns").flatMap { NSImage(contentsOf: $0) }
    }

    /// The mark for the menu bar, as a template image: Arch's logo from
    /// the bundle, or the two sheets, the upper one solid and the lower
    /// one an outline.
    static func menuBarImage() -> NSImage {
        if let url = Bundle.main.url(forResource: "logo", withExtension: "svg"), let logo = NSImage(contentsOf: url) {
            logo.size = NSSize(width: 17, height: 17)
            logo.isTemplate = true
            return logo
        }
        let image = NSImage(size: NSSize(width: 18, height: 18), flipped: false) { _ in
            func sheet(_ cy: CGFloat) -> NSBezierPath {
                let p = NSBezierPath()
                p.move(to: NSPoint(x: 9, y: cy + 4.2))
                p.line(to: NSPoint(x: 16.5, y: cy))
                p.line(to: NSPoint(x: 9, y: cy - 4.2))
                p.line(to: NSPoint(x: 1.5, y: cy))
                p.close()
                p.lineJoinStyle = .round
                return p
            }
            NSColor.black.set()
            let low = sheet(6.6)
            low.lineWidth = 1.4
            low.stroke()
            // The upper sheet hides what of the lower lies behind it.
            NSGraphicsContext.current?.compositingOperation = .clear
            let gap = sheet(11.4)
            gap.lineWidth = 3.2
            gap.stroke()
            gap.fill()
            NSGraphicsContext.current?.compositingOperation = .sourceOver
            let top = sheet(11.4)
            top.lineWidth = 1.2
            top.stroke()
            top.fill()
            return true
        }
        image.isTemplate = true
        return image
    }
}

/// The mark, for a dark ground: the icon, or the two sheets.
struct Mark: View {
    var size: CGFloat

    private func sheet<S: ShapeStyle>(_ fill: S) -> some View {
        RoundedRectangle(cornerRadius: size * 0.085, style: .continuous)
            .fill(fill)
            .frame(width: size * 0.5, height: size * 0.5)
            .rotationEffect(.degrees(45))
            .scaleEffect(x: 1, y: 0.5)
    }

    var body: some View {
        if let icon = Brand.icon {
            Image(nsImage: icon).resizable().interpolation(.high).frame(width: size, height: size)
        } else {
            sheets
        }
    }

    private var sheets: some View {
        ZStack {
            sheet(LinearGradient(colors: [Brand.sky, Brand.blue], startPoint: .topLeading, endPoint: .bottomTrailing))
                .shadow(color: Brand.sky.opacity(0.75), radius: size * 0.11)
                .offset(y: size * 0.105)
            sheet(LinearGradient(colors: [.white, Color(red: 0.79, green: 0.82, blue: 0.87)],
                                 startPoint: .topLeading, endPoint: .bottomTrailing))
                .shadow(color: .black.opacity(0.45), radius: size * 0.03, y: size * 0.015)
                .offset(y: -size * 0.105)
        }
        .frame(width: size, height: size)
    }
}

/// A key, as on the keyboard.
struct Keycap: View {
    let label: String

    init(_ label: String) { self.label = label }

    var body: some View {
        Text(label)
            .font(.system(size: 11, weight: .medium))
            .frame(minWidth: 12)
            .padding(.horizontal, 5).padding(.vertical, 2.5)
            .background(RoundedRectangle(cornerRadius: 4.5, style: .continuous).fill(Color.primary.opacity(0.08)))
    }
}

/// Ctrl-Option-Command and one more key.
struct Chord: View {
    let key: String

    var body: some View {
        HStack(spacing: 2) {
            Keycap("⌃")
            Keycap("⌥")
            Keycap("⌘")
            Keycap(key)
        }
        .foregroundStyle(.secondary)
    }
}
