// System shortcuts for the guest. macOS acts on Cmd-Tab, Cmd-Space,
// Mission Control's Ctrl-arrows and the like before the app sees them; an
// event tap at the HID level sees them first. Media keys (volume, mute,
// play, next, previous) come as system-defined events and go to the guest
// the same way; brightness stays with macOS. While a guest window is the
// key window of the active app, the tap hands every key event to that
// window's input and swallows it. Other events, and keys while another app
// is in front, go on as usual. Needs the Accessibility permission; without
// it the guest gets what AppKit delivers.
import AppKit
import ApplicationServices

final class KeyTap {
    private var tap: CFMachPort?
    private var source: CFRunLoopSource?
    /// The guest window keys go to now, or nil to leave them alone.
    private let target: () -> ScreenView?
    /// Ctrl-Opt-Cmd chords the app keeps for itself; true when handled.
    private let chord: (NSEvent) -> Bool

    init(target: @escaping () -> ScreenView?, chord: @escaping (NSEvent) -> Bool) {
        self.target = target
        self.chord = chord
    }

    /// Whether the app may tap keys. Without the permission it asks (System
    /// Settings, Privacy & Security, Accessibility), once for each version
    /// of the app: an update can lose a permission that was given, when its
    /// signature is not the earlier one's, and macOS says nothing of it.
    /// Having asked once ever would leave that update without its keys and
    /// with the earlier entry still in the list, switched on.
    static func allowed() -> Bool {
        if AXIsProcessTrusted() { return true }
        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? ""
        let defaults = UserDefaults.standard
        if defaults.string(forKey: "askedAccessibilityVersion") != version {
            defaults.set(version, forKey: "askedAccessibilityVersion")
            Permissions.askKeys()
        }
        return AXIsProcessTrusted()
    }

    /// Installs the tap on the main run loop. False if macOS refused it.
    func start() -> Bool {
        let mask: CGEventMask = (1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue)
            | (1 << CGEventType.flagsChanged.rawValue) | (1 << KeyTap.systemDefined)
        let me = Unmanaged.passUnretained(self).toOpaque()
        guard let tap = CGEvent.tapCreate(tap: .cghidEventTap, place: .headInsertEventTap, options: .defaultTap,
                                          eventsOfInterest: mask, callback: { _, type, event, me in
            let tap = Unmanaged<KeyTap>.fromOpaque(me!).takeUnretainedValue()
            return tap.handle(type, event)
        }, userInfo: me) else {
            return false
        }
        self.tap = tap
        source = CFMachPortCreateRunLoopSource(nil, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        return true
    }

    private func handle(_ type: CGEventType, _ event: CGEvent) -> Unmanaged<CGEvent>? {
        switch type {
        case .tapDisabledByTimeout, .tapDisabledByUserInput:
            // macOS turns a slow tap off; turn it back on.
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
            return Unmanaged.passUnretained(event)
        case .keyDown, .keyUp, .flagsChanged:
            break
        default:
            if type.rawValue == KeyTap.systemDefined { return media(event) }
            return Unmanaged.passUnretained(event)
        }
        // In the background the app takes one chord, Ctrl-Opt-Cmd-H, which
        // brings it back; every other key stays with macOS.
        if !NSApp.isActive {
            guard type == .keyDown, let e = NSEvent(cgEvent: event), e.keyCode == 0x04,
                  e.modifierFlags.isSuperset(of: [.control, .option, .command]) else {
                return Unmanaged.passUnretained(event)
            }
            DispatchQueue.main.async { NSApp.activate(ignoringOtherApps: true) }
            return nil
        }
        guard let view = target(), let e = NSEvent(cgEvent: event) else {
            return Unmanaged.passUnretained(event)
        }
        switch type {
        case .keyDown:
            if chord(e) { return nil }
            view.input.key(e, down: true)
        case .keyUp:
            view.input.key(e, down: false)
        default:
            view.input.flagsChanged(e)
        }
        return nil
    }

    /// NX_SYSDEFINED, which CGEventType has no case for.
    private static let systemDefined: UInt32 = 14

    /// A media key: subtype 8 (NX_SUBTYPE_AUX_CONTROL_BUTTONS), with the key
    /// in data1's high half and its state (0xA down, 0xB up) and repeat bit
    /// in the low half.
    private func media(_ event: CGEvent) -> Unmanaged<CGEvent>? {
        guard NSApp.isActive, let view = target(), let e = NSEvent(cgEvent: event), e.subtype.rawValue == 8 else {
            return Unmanaged.passUnretained(event)
        }
        let key = (e.data1 & 0xFFFF_0000) >> 16
        let state = (e.data1 & 0xFF00) >> 8
        guard let code = Evdev.mediaKeys[key], state == 0xA || state == 0xB else {
            if InputTranslator.log { NSLog("input: media key %d left to macOS", key) }
            return Unmanaged.passUnretained(event)
        }
        if e.data1 & 1 == 0 { view.input.key(code, down: state == 0xA) }
        return nil
    }
}
