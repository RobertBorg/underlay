// The Mac's applications Linux may open or bring to the front (`mac-open
// --app` there, and an entry in every Linux launcher). Only those the
// person lists in the settings: Linux is not trusted to start what it
// likes on the Mac.
//
// The list is kept by bundle identifier. When Linux starts, each
// application's name, address schemes and icon are written to a folder
// underlayd reads (hostopen.rs) and hands to the guest's agent.
import AppKit

struct MacApp: Identifiable, Equatable {
    let id: String
    let name: String
    let url: URL
}

enum MacApps {
    private static let key = "macApps"

    /// Bundle identifiers, in the order they were added.
    static var ids: [String] {
        get { UserDefaults.standard.stringArray(forKey: key) ?? [] }
        set { UserDefaults.standard.set(newValue, forKey: key) }
    }

    /// Those of the list that are installed.
    static var all: [MacApp] {
        ids.compactMap { id in
            guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) else { return nil }
            return MacApp(id: id, name: name(of: url), url: url)
        }
    }

    static func add(_ url: URL) {
        guard let id = Bundle(url: url)?.bundleIdentifier, valid(id), !ids.contains(id) else { return }
        ids.append(id)
    }

    static func remove(_ id: String) {
        ids.removeAll { $0 == id }
    }

    /// What underlayd and the guest take as an identifier, and a file name.
    static func valid(_ id: String) -> Bool {
        !id.isEmpty && id.utf8.count <= 155 && !id.hasPrefix(".") && id.unicodeScalars.allSatisfy {
            ("a"..."z").contains($0) || ("A"..."Z").contains($0) || ("0"..."9").contains($0) || $0 == "." || $0 == "-" || $0 == "_"
        }
    }

    private static func name(of url: URL) -> String {
        let info = Bundle(url: url)?.localizedInfoDictionary ?? [:]
        let plain = Bundle(url: url)?.infoDictionary ?? [:]
        let name = (info["CFBundleDisplayName"] ?? plain["CFBundleDisplayName"] ?? plain["CFBundleName"]) as? String
        return (name ?? url.deletingPathExtension().lastPathComponent)
            .replacingOccurrences(of: "\t", with: " ").replacingOccurrences(of: "\n", with: " ")
    }

    /// The address schemes the application says it opens (`spotify`).
    private static func schemes(of url: URL) -> [String] {
        let types = Bundle(url: url)?.infoDictionary?["CFBundleURLTypes"] as? [[String: Any]] ?? []
        let all = types.flatMap { $0["CFBundleURLSchemes"] as? [String] ?? [] }
        return all.filter { s in
            !s.isEmpty && s.utf8.count <= 32 && s.unicodeScalars.allSatisfy {
                ("a"..."z").contains($0) || ("A"..."Z").contains($0) || ("0"..."9").contains($0) || $0 == "+" || $0 == "-" || $0 == "."
            }
        }
    }

    private static func icon(of url: URL) -> Data? {
        let side = 128
        let image = NSWorkspace.shared.icon(forFile: url.path)
        guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: side, pixelsHigh: side, bitsPerSample: 8,
                                         samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                         colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return nil }
        rep.size = NSSize(width: side, height: side)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        image.draw(in: NSRect(x: 0, y: 0, width: side, height: side), from: .zero, operation: .copy, fraction: 1)
        NSGraphicsContext.restoreGraphicsState()
        return rep.representation(using: .png, properties: [:])
    }

    /// Writes the list for underlayd into `dir`; nil when it is empty.
    static func write(to dir: URL) -> URL? {
        let apps = all
        guard !apps.isEmpty else { return nil }
        let fm = FileManager.default
        try? fm.removeItem(at: dir)
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
            var list = ""
            for app in apps {
                list += "\(app.id)\t\(app.name)\t\(schemes(of: app.url).joined(separator: ","))\n"
                try icon(of: app.url)?.write(to: dir.appendingPathComponent("\(app.id).png"))
            }
            try list.write(to: dir.appendingPathComponent("apps.tsv"), atomically: true, encoding: .utf8)
        } catch {
            NSLog("Underlay: the list of applications for Linux: %@", error.localizedDescription)
            return nil
        }
        return dir
    }
}
