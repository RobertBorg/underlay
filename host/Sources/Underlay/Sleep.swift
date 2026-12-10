// Sleep, both ways. The guest has none of its own: it stops and starts with
// the Mac. But its desktop should go through a suspend as on a laptop, so
// lockers lock before the lid closes and ask for the password after.
//
// The Mac is about to sleep: the app tells underlayd, the guest's agent has
// logind suspend, and when that reaches the sleep itself underlayd answers
// "suspended"; only then is the Mac let go, or after a few seconds
// whatever the guest did. The guest suspends by itself (`systemctl
// suspend`, an idle daemon): the same "suspended" arrives with no sleep of
// the Mac's under way, and the app puts the Mac to sleep. Either way the
// guest's suspend ends when the app reports the wake.
import AppKit
import IOKit
import IOKit.pwr_mgt

final class SleepWatch {
    /// Tells the guest the Mac is about to sleep.
    var onWillSleep: () -> Void = {}
    /// Ends a suspend that got no sleep: the guest is told the Mac woke.
    var onNoSleep: () -> Void = {}
    /// Whether the guest has the screen and the keyboard. A suspend of its
    /// own while it has not is an idle timer that saw no input because the
    /// input was the Mac's: the Mac is in use, and must not sleep for it.
    var guestInFront: () -> Bool = { true }

    private var root: io_connect_t = 0
    private var notifier: io_object_t = 0
    private var port: IONotificationPortRef?
    /// The sleep the Mac waits with for the guest, as IOKit names it.
    private var pending: Int?
    private var lastAsked = Date.distantPast
    /// The app suspended the guest itself (its menu's Suspend): the Mac
    /// stays awake, and the guest stays suspended until the app wakes it.
    var manual = false

    /// How long the Mac waits for the guest's suspend; macOS allows 30 s.
    static let patience = 8.0
    /// `defaults write <bundle id> guestSleepsMac -bool NO`: a suspend in
    /// the guest does nothing to the Mac.
    static var guestSleepsMac: Bool { UserDefaults.standard.object(forKey: "guestSleepsMac") as? Bool ?? true }
    /// For development: say what would sleep, and wake two seconds later.
    static let dryRun = ProcessInfo.processInfo.environment["UNDERLAY_SLEEP_DRYRUN"] == "1"

    // IOMessage.h's, which Swift does not import.
    private static let canSleep: UInt32 = 0xE000_0270
    private static let willSleep: UInt32 = 0xE000_0280

    func start() {
        let me = Unmanaged.passUnretained(self).toOpaque()
        root = IORegisterForSystemPower(me, &port, { refcon, _, type, argument in
            guard let refcon else { return }
            let watch = Unmanaged<SleepWatch>.fromOpaque(refcon).takeUnretainedValue()
            watch.message(type, Int(bitPattern: argument))
        }, &notifier)
        guard root != 0, let port else {
            NSLog("Underlay: no power notifications; the guest is not told of sleep")
            return
        }
        CFRunLoopAddSource(CFRunLoopGetMain(), IONotificationPortGetRunLoopSource(port).takeUnretainedValue(), .commonModes)
    }

    private func message(_ type: UInt32, _ id: Int) {
        switch type {
        case Self.canSleep:
            IOAllowPowerChange(root, id)
        case Self.willSleep:
            // Suspended already, at the app's word: nothing to wait for.
            if manual { IOAllowPowerChange(root, id); return }
            pending = id
            NSLog("Underlay: the Mac is going to sleep; suspending the guest")
            onWillSleep()
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.patience) { [weak self] in
                guard let self, self.pending == id else { return }
                NSLog("Underlay: the guest did not suspend in time; sleeping anyway")
                self.allow()
            }
        default:
            break
        }
    }

    private func allow() {
        guard let id = pending else { return }
        pending = nil
        IOAllowPowerChange(root, id)
    }

    /// Main thread: the guest is suspended.
    func guestSuspended() {
        if pending != nil {
            NSLog("Underlay: the guest is suspended; the Mac sleeps")
            allow()
            return
        }
        if manual {
            NSLog("Underlay: the guest is suspended; the Mac stays awake")
            return
        }
        guard guestInFront() else {
            NSLog("Underlay: the guest suspended while the Mac was in use; the Mac stays awake")
            onNoSleep()
            return
        }
        // By itself. Not more than twice a minute, whatever the guest does.
        guard Self.guestSleepsMac, Date().timeIntervalSince(lastAsked) > 30 else {
            NSLog("Underlay: the guest suspended; the Mac stays awake")
            onNoSleep()
            return
        }
        lastAsked = Date()
        if Self.dryRun {
            NSLog("Underlay: the guest suspended; the Mac would sleep now (dry run)")
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in self?.onNoSleep() }
            return
        }
        NSLog("Underlay: the guest suspended; putting the Mac to sleep")
        let pm = IOPMFindPowerManagement(mach_port_t(MACH_PORT_NULL))
        let r = pm != 0 ? IOPMSleepSystem(pm) : kIOReturnError
        if pm != 0 { IOServiceClose(pm) }
        if r != kIOReturnSuccess {
            NSLog("Underlay: the Mac would not sleep (%x)", r)
            onNoSleep()
        }
    }
}
