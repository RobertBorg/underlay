// The Mac's settings the guest follows: the time zone, and which way
// scrolling goes (System Settings' natural scrolling, one setting for
// trackpads and mice). Sent when the guest boots and whenever one changes.
// Either can be left to the guest:
//
//   defaults write <bundle id> followTimeZone -bool NO
//   defaults write <bundle id> followScrolling -bool NO
import Foundation

final class MacPrefs {
    private let send: (Data) -> Void
    private var observers: [NSObjectProtocol] = []

    init(send: @escaping (Data) -> Void) { self.send = send }

    /// Main thread.
    func start() {
        let local = NotificationCenter.default.addObserver(forName: .NSSystemTimeZoneDidChange,
                                                           object: nil, queue: .main) { [weak self] _ in
            self?.resend()
        }
        // System Settings posts this when natural scrolling is switched.
        let scroll = DistributedNotificationCenter.default().addObserver(
            forName: Notification.Name("SwipeScrollDirectionDidChangeNotification"),
            object: nil, queue: .main) { [weak self] _ in
            self?.resend()
        }
        observers = [local, scroll]
    }

    func resend() {
        let d = UserDefaults.standard
        let follow = { (key: String) in d.object(forKey: key) as? Bool ?? true }
        NSTimeZone.resetSystemTimeZone()
        let tz = follow("followTimeZone") ? TimeZone.current.identifier : nil
        var natural: Bool?
        if follow("followScrolling") {
            // The global domain, which the app's defaults search; absent
            // until first changed, and macOS's default is natural.
            natural = d.object(forKey: "com.apple.swipescrolldirection") as? Bool ?? true
        }
        send(Proto.prefs(timezone: tz, naturalScroll: natural))
    }
}
