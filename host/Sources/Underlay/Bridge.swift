// What the app and a Linux desktop say to each other that is neither the
// machine's nor one desktop's: a notice Linux posted, what plays on the
// Mac. Each is a topic and text fields in a bridge frame, which underlayd
// only carries to the guest's agent (underlay-proto, `Bridge`; the
// agent's `desk`). A topic this build does not know is dropped.
import AppKit
import UserNotifications

enum Bridge {
    /// Set by the app to the control socket's send.
    static var send: (Data) -> Void = { _ in }

    static func post(_ topic: String, _ fields: [String]) {
        var p = Data([UInt8(topic.utf8.count)])
        p.append(contentsOf: topic.utf8)
        p.append(contentsOf: fields.joined(separator: "\0").utf8)
        guard p.count <= Proto.maxPayload else { return }
        if ProcessInfo.processInfo.environment["UNDERLAY_TRACE_BRIDGE"] != nil {
            NSLog("Underlay: bridge out: %@ %@", topic, fields.joined(separator: " | "))
        }
        send(Proto.frame(.bridge, p))
    }

    /// A bridge frame's payload, on the control socket's thread.
    static func receive(_ payload: Data) {
        guard let n = payload.first.map(Int.init), n > 0, payload.count >= 1 + n,
              let topic = String(data: payload.dropFirst().prefix(n), encoding: .utf8),
              let text = String(data: payload.dropFirst(1 + n), encoding: .utf8) else { return }
        let fields = text.components(separatedBy: "\0")
        if ProcessInfo.processInfo.environment["UNDERLAY_TRACE_BRIDGE"] != nil {
            NSLog("Underlay: bridge: %@ %@", topic, fields.joined(separator: " | "))
        }
        DispatchQueue.main.async {
            switch topic {
            case "ready": Media.shared.resend()
            case "notice": Notices.shared.show(fields)
            case "media-cmd": Media.shared.command(fields.first ?? "")
            default: break
            }
        }
    }
}

/// Linux's notices on the Mac, while Linux is out of sight: in front, its
/// own desktop shows them. `noticesOnMac` in the defaults, on unless
/// switched off.
final class Notices: NSObject, UNUserNotificationCenterDelegate {
    static let shared = Notices()
    static var enabled: Bool {
        get { UserDefaults.standard.object(forKey: "noticesOnMac") as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: "noticesOnMac") }
    }

    private var asked = false
    /// Linux is not trusted to fill the Mac's screen: a few at a time.
    private var recent: [Date] = []

    func show(_ fields: [String]) {
        // Without a bundle there is no notification centre to post to.
        guard Notices.enabled, Bundled.isBundle, !NSApp.isActive, fields.count >= 3 else { return }
        let now = Date()
        recent.removeAll { now.timeIntervalSince($0) > 10 }
        guard recent.count < 5 else { return }
        recent.append(now)
        let centre = UNUserNotificationCenter.current()
        let post = {
            let content = UNMutableNotificationContent()
            content.title = fields[1].isEmpty ? fields[0] : fields[1]
            if !fields[1].isEmpty, !fields[0].isEmpty { content.subtitle = fields[0] }
            content.body = fields[2]
            centre.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
        }
        if asked { post(); return }
        asked = true
        centre.delegate = self
        centre.requestAuthorization(options: [.alert]) { granted, _ in
            if granted { DispatchQueue.main.async(execute: post) }
        }
    }

    /// A click on one comes back to Linux.
    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler done: @escaping () -> Void) {
        DispatchQueue.main.async { NSApp.activate(ignoringOtherApps: true) }
        done()
    }
}

/// What plays on the Mac, for Linux's media keys and panels (a player on
/// each session's bus, the agent's `desk`). `mediaInLinux` in the defaults,
/// off unless switched on.
///
/// Spotify and Music say what they play in notifications any program may
/// hear, so following them asks for nothing. Driving them (and asking
/// where they are when Linux starts) is by AppleScript, which macOS asks
/// the person about once for each.
final class Media: NSObject {
    static let shared = Media()
    static var enabled: Bool {
        get { UserDefaults.standard.bool(forKey: "mediaInLinux") }
        set {
            UserDefaults.standard.set(newValue, forKey: "mediaInLinux")
            shared.resend()
        }
    }

    private struct Source {
        let id: String
        let name: String
        let notification: String
        let lengthKey: String
        /// AppleScript for the track's length in milliseconds.
        let length: String
    }

    private static let sources = [
        Source(id: "com.spotify.client", name: "Spotify", notification: "com.spotify.client.PlaybackStateChanged",
               lengthKey: "Duration", length: "(duration of current track)"),
        Source(id: "com.apple.Music", name: "Music", notification: "com.apple.Music.playerInfo",
               lengthKey: "Total Time", length: "((duration of current track) * 1000)"),
    ]

    /// The fields last sent, and whose they are.
    private var current: (source: String, fields: [String])?
    private let scripts = DispatchQueue(label: "underlay.media")

    private override init() {
        super.init()
        // Delivered at once: by default an application that is not in
        // front hears these only when it next is, and Linux is the one
        // that is out of sight while a Mac player is being used.
        for s in Media.sources {
            DistributedNotificationCenter.default().addObserver(self, selector: #selector(heard(_:)),
                                                                name: Notification.Name(s.notification), object: nil,
                                                                suspensionBehavior: .deliverImmediately)
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didTerminateApplicationNotification,
                                                          object: nil, queue: .main) { [weak self] n in
            let app = n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            if let self, let id = app?.bundleIdentifier, id == self.current?.source { self.set(nil) }
        }
    }

    private static func clean(_ s: Any?) -> String {
        ((s as? String) ?? "").replacingOccurrences(of: "\0", with: "")
    }

    @objc private func heard(_ n: Notification) {
        guard let s = Media.sources.first(where: { $0.notification == n.name.rawValue }) else { return }
        let info = n.userInfo ?? [:]
        DispatchQueue.main.async { self.heard(s, info) }
    }

    private func heard(_ s: Source, _ info: [AnyHashable: Any]) {
        let state = (info["Player State"] as? String ?? "").lowercased()
        guard state == "playing" || state == "paused" else {
            if current?.source == s.id { set(nil) }
            return
        }
        // A paused player does not take the place of one that plays.
        if state == "paused", let c = current, c.source != s.id, c.fields.first == "playing" { return }
        let ms = (info[s.lengthKey] as? NSNumber)?.doubleValue ?? 0
        let at = (info["Playback Position"] as? NSNumber)?.doubleValue ?? 0
        set((s.id, [state, Media.clean(info["Name"]), Media.clean(info["Artist"]), Media.clean(info["Album"]),
                    String(Int64(ms * 1000)), String(Int64(at * 1_000_000)), s.name]))
    }

    private func set(_ now: (source: String, fields: [String])?) {
        current = now
        guard Media.enabled else { return }
        Bridge.post("media", now?.fields ?? ["none"])
    }

    /// Linux started, or the setting changed: what there is, again. A
    /// player that runs but has said nothing since the app started is
    /// asked.
    func resend() {
        guard Media.enabled else {
            Bridge.post("media", ["none"])
            return
        }
        if let current {
            Bridge.post("media", current.fields)
            return
        }
        Bridge.post("media", ["none"])
        for s in Media.sources where !NSRunningApplication.runningApplications(withBundleIdentifier: s.id).isEmpty {
            let script = """
            tell application id "\(s.id)"
                set s to player state as text
                if s is "stopped" then return s
                return s & tab & (name of current track) & tab & (artist of current track) & tab & (album of current track) & tab & \(s.length) & tab & (player position)
            end tell
            """
            scripts.async { [weak self] in
                guard let text = Media.run(script) else { return }
                let f = text.components(separatedBy: "\t")
                guard f.count == 6, f[0] == "playing" || f[0] == "paused" else { return }
                let ms = Double(f[4].replacingOccurrences(of: ",", with: ".")) ?? 0
                let at = Double(f[5].replacingOccurrences(of: ",", with: ".")) ?? 0
                DispatchQueue.main.async {
                    guard let self, self.current == nil || f[0] == "playing" else { return }
                    self.set((s.id, [f[0], Media.clean(f[1]), Media.clean(f[2]), Media.clean(f[3]),
                                     String(Int64(ms * 1000)), String(Int64(at * 1_000_000)), s.name]))
                }
            }
        }
    }

    /// A media key or a panel's button in Linux.
    func command(_ name: String) {
        let verbs = ["play": "play", "pause": "pause", "playpause": "playpause", "stop": "pause",
                     "next": "next track", "previous": "previous track"]
        guard Media.enabled, let verb = verbs[name], let id = current?.source,
              !NSRunningApplication.runningApplications(withBundleIdentifier: id).isEmpty else { return }
        scripts.async { _ = Media.run("tell application id \"\(id)\" to \(verb)") }
    }

    private static func run(_ source: String) -> String? {
        var failure: NSDictionary?
        let result = NSAppleScript(source: source)?.executeAndReturnError(&failure)
        if let failure { NSLog("Underlay: media: %@", failure[NSAppleScript.errorMessage] as? String ?? "AppleScript failed") }
        return result?.stringValue
    }
}
