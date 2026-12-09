// System shortcuts for the guest. macOS acts on Cmd-Tab, Cmd-Space,
// Mission Control's Ctrl-arrows and the like before the app sees them; an
// event tap at the HID level sees them first. While a guest window is the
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

    /// Whether the app may tap keys. Asks the user once (System Settings,
    /// Privacy & Security, Accessibility) and remembers having asked.
    static func allowed() -> Bool {
        let asked = UserDefaults.standard.bool(forKey: "askedAccessibility")
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: !asked] as CFDictionary
        UserDefaults.standard.set(true, forKey: "askedAccessibility")
        return AXIsProcessTrustedWithOptions(options)
    }

    /// Installs the tap on the main run loop. False if macOS refused it.
    func start() -> Bool {
        let mask: CGEventMask = (1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue)
            | (1 << CGEventType.flagsChanged.rawValue)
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
            return Unmanaged.passUnretained(event)
        }
        guard NSApp.isActive, let view = target(), let e = NSEvent(cgEvent: event) else {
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
}
