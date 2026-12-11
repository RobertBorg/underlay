// The app's settings, in its defaults (`defaults read <bundle id>`): what
// the settings window shows and the rest of the app reads. A setting of the
// machine itself (processors, memory, disk, shared folders) is kept with
// the machine (Machines.swift) and read when the guest starts, so a change
// waits for the next start.
import AppKit
import ServiceManagement

/// A folder of the Mac's the guest sees, at /mnt/mac/NAME.
struct SharedFolder: Codable, Equatable, Identifiable {
    var path: String
    var name: String
    var readOnly: Bool

    var id: String { path }
    /// The virtio-fs tag the guest's mount-shares looks for.
    var tag: String { "mac-" + name }

    /// A name for the guest's mount point from the folder's own: what a
    /// path takes without quoting, short enough for a virtio-fs tag (36
    /// bytes with the prefix), and not one of `taken`.
    static func name(for path: String, taken: [String]) -> String {
        let last = (path as NSString).lastPathComponent
        var base = String(last.unicodeScalars.map { s -> Character in
            let ok = ("a"..."z").contains(s) || ("A"..."Z").contains(s) || ("0"..."9").contains(s) || s == "-" || s == "_"
            return ok ? Character(s) : "-"
        }.prefix(28))
        base = base.trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        if base.isEmpty { base = "folder" }
        var name = base
        var n = 2
        while taken.contains(name) {
            name = "\(base)-\(n)"
            n += 1
        }
        return name
    }
}

enum Config {
    private static var d: UserDefaults { .standard }

    private static func flag(_ key: String, default value: Bool) -> Bool {
        d.object(forKey: key) as? Bool ?? value
    }

    /// The running machine's.
    static var shares: [SharedFolder] {
        get { Machines.current.shares }
        set { Machines.update { $0.shares = newValue } }
    }

    /// Adds a folder unless it is shared already.
    static func share(_ url: URL, readOnly: Bool) {
        var all = shares
        let path = url.standardizedFileURL.path
        guard !all.contains(where: { $0.path == path }) else { return }
        all.append(SharedFolder(path: path, name: SharedFolder.name(for: path, taken: all.map(\.name)),
                                readOnly: readOnly))
        shares = all
    }

    /// underlayd's arguments for the shared folders that still exist.
    static var shareArguments: [String] {
        shares.flatMap { s -> [String] in
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: s.path, isDirectory: &isDir), isDir.boolValue else {
                NSLog("Underlay: shared folder %@ is gone; not shared", s.path)
                return []
            }
            return [s.readOnly ? "--share-ro" : "--share", "\(s.tag)=\(s.path)"]
        }
    }

    /// What the Mac copies goes to the guest, and the other way. The older
    /// "clipboard" switch turns both off.
    static var clipboardToLinux: Bool {
        get { flag("clipboard", default: true) && flag("clipboardToLinux", default: true) }
        set { d.set(newValue, forKey: "clipboardToLinux") }
    }

    static var clipboardToMac: Bool {
        get { flag("clipboard", default: true) && flag("clipboardToMac", default: true) }
        set { d.set(newValue, forKey: "clipboardToMac") }
    }

    /// The Mac's localhost reaches what listens in Linux (underlayd,
    /// forward.rs). On unless switched off; read at each start.
    static var forwardPorts: Bool {
        get { flag("forwardPorts", default: true) }
        set { d.set(newValue, forKey: "forwardPorts") }
    }

    /// Linux may have the Mac open a web address or show a shared file in
    /// the Finder (`mac-open` there; underlayd, hostopen.rs). Likewise.
    static var openOnMac: Bool {
        get { flag("openOnMac", default: true) }
        set { d.set(newValue, forKey: "openOnMac") }
    }

    /// Opening the app at login, which macOS keeps (System Settings,
    /// General, Login Items). Off unless switched on.
    static var startAtLogin: Bool {
        get { SMAppService.mainApp.status == .enabled }
        set {
            do {
                if newValue { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            } catch {
                NSLog("Underlay: login item: %@", error.localizedDescription)
            }
        }
    }

    /// The disk's size on the Mac: the blocks it has, not its length.
    static var diskUsedBytes: UInt64 {
        Machines.current.diskUsedBytes
    }

    static func gigabytes(_ bytes: UInt64) -> String {
        String(format: "%.1f GB", Double(bytes) / Double(1 << 30))
    }
}

/// The two permissions the app can use, as macOS reports them.
enum Permissions {
    static var keys: Bool { AXIsProcessTrusted() }

    /// Adds the app to the Accessibility list and has macOS ask; the
    /// switch is the user's to turn.
    ///
    /// macOS keeps the permission by the app's signature. A build signed
    /// ad hoc is a different app to it each time, yet the list goes on
    /// showing the earlier build's entry under the same name, switched on
    /// and of no use. So an entry the app is not trusted by is dropped
    /// first, and the one asked for is this build's.
    static func askKeys() {
        UserDefaults.standard.set(true, forKey: "askedAccessibility")
        if !AXIsProcessTrusted(), let id = Bundle.main.bundleIdentifier {
            let reset = Process()
            reset.executableURL = URL(fileURLWithPath: "/usr/bin/tccutil")
            reset.arguments = ["reset", "Accessibility", id]
            reset.standardOutput = FileHandle.nullDevice
            reset.standardError = FileHandle.nullDevice
            try? reset.run()
            reset.waitUntilExit()
        }
        // macOS's own question, which offers to open System Settings at the
        // list; nothing else is opened beside it.
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(options)
    }

    static func openMicrophoneSettings() {
        let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        if let url = URL(string: pane) { NSWorkspace.shared.open(url) }
    }

    static func openCameraSettings() {
        let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
        if let url = URL(string: pane) { NSWorkspace.shared.open(url) }
    }
}
