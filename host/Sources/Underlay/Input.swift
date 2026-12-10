// macOS events to evdev events for the guest.
import AppKit

enum Evdev {
    static let syn: UInt16 = 0x00, key: UInt16 = 0x01, rel: UInt16 = 0x02, abs: UInt16 = 0x03
    static let btnLeft: UInt16 = 0x110, btnRight: UInt16 = 0x111, btnMiddle: UInt16 = 0x112
    static let btnSide: UInt16 = 0x113, btnExtra: UInt16 = 0x114
    static let relHWheel: UInt16 = 0x06, relWheel: UInt16 = 0x08
    static let relWheelHiRes: UInt16 = 0x0b, relHWheelHiRes: UInt16 = 0x0c
    static let relX: UInt16 = 0x00, relY: UInt16 = 0x01
    static let absX: UInt16 = 0x00, absY: UInt16 = 0x01
    static let absMtSlot: UInt16 = 0x2f, absMtPositionX: UInt16 = 0x35, absMtPositionY: UInt16 = 0x36
    static let absMtTouchMajor: UInt16 = 0x30, absMtTouchMinor: UInt16 = 0x31
    static let absMtTrackingID: UInt16 = 0x39
    static let btnTouch: UInt16 = 0x14a
    static let report = Proto.Event(type: syn, code: 0, value: 0)

    /// The tool key telling a touchpad's driver how many fingers are down.
    static func tool(fingers: Int) -> UInt16? {
        switch fingers {
        case 0: nil
        case 1: 0x145 // BTN_TOOL_FINGER
        case 2: 0x14d // BTN_TOOL_DOUBLETAP
        case 3: 0x14e // BTN_TOOL_TRIPLETAP
        case 4: 0x14f // BTN_TOOL_QUADTAP
        default: 0x148 // BTN_TOOL_QUINTTAP
        }
    }

    /// A mouse button by AppKit's number.
    static func button(_ n: Int) -> UInt16? {
        switch n {
        case 0: btnLeft
        case 1: btnRight
        case 2: btnMiddle
        case 3: btnSide
        case 4: btnExtra
        default: nil
        }
    }

    /// macOS virtual key code to Linux KEY_*, for an ANSI or ISO Magic
    /// Keyboard. The guest applies its own layout.
    static let keys: [UInt16: UInt16] = [
        0x00: 30, 0x01: 31, 0x02: 32, 0x03: 33, 0x04: 35, 0x05: 34, 0x06: 44, 0x07: 45,
        0x08: 46, 0x09: 47, 0x0A: 86, 0x0B: 48, 0x0C: 16, 0x0D: 17, 0x0E: 18, 0x0F: 19,
        0x10: 21, 0x11: 20, 0x12: 2, 0x13: 3, 0x14: 4, 0x15: 5, 0x16: 7, 0x17: 6,
        0x18: 13, 0x19: 10, 0x1A: 8, 0x1B: 12, 0x1C: 9, 0x1D: 11, 0x1E: 27, 0x1F: 24,
        0x20: 22, 0x21: 26, 0x22: 23, 0x23: 25, 0x24: 28, 0x25: 38, 0x26: 36, 0x27: 40,
        0x28: 37, 0x29: 39, 0x2A: 43, 0x2B: 51, 0x2C: 53, 0x2D: 49, 0x2E: 50, 0x2F: 52,
        0x30: 15, 0x31: 57, 0x32: 41, 0x33: 14, 0x35: 1, 0x36: 126, 0x37: 125, 0x38: 42,
        0x39: 58, 0x3A: 56, 0x3B: 29, 0x3C: 54, 0x3D: 100, 0x3E: 97, 0x3F: 464, 0x40: 187,
        0x41: 83, 0x43: 55, 0x45: 78, 0x47: 69, 0x48: 115, 0x49: 114, 0x4A: 113, 0x4B: 98,
        0x4C: 96, 0x4E: 74, 0x4F: 188, 0x50: 189, 0x51: 117, 0x52: 82, 0x53: 79, 0x54: 80,
        0x55: 81, 0x56: 75, 0x57: 76, 0x58: 77, 0x59: 71, 0x5A: 190, 0x5B: 72, 0x5C: 73,
        0x5D: 124, 0x5E: 89, 0x5F: 121, 0x60: 63, 0x61: 64, 0x62: 65, 0x63: 61, 0x64: 66,
        0x65: 67, 0x66: 94, 0x67: 87, 0x68: 92, 0x69: 183, 0x6A: 186, 0x6B: 70, 0x6D: 68,
        0x6F: 88, 0x71: 119, 0x72: 110, 0x73: 102, 0x74: 104, 0x75: 111, 0x76: 62,
        0x77: 107, 0x78: 60, 0x79: 109, 0x7A: 59, 0x7B: 105, 0x7C: 106, 0x7D: 108, 0x7E: 103,
        // The function row's own keys on recent Macs: Launchpad
        // (XF86LaunchB), Mission Control (XF86LaunchA), Dictation, Spotlight
        // (XF86Search), Do Not Disturb.
        0x83: 204, 0xA0: 120, 0xB0: 582, 0xB1: 217, 0xB2: 591,
    ]

    /// Media keys, which macOS sends as system-defined events (NX_KEYTYPE_*),
    /// to Linux KEY_*: volume, mute, play, next, previous, fast-forward,
    /// rewind. Brightness and the keyboard backlight are left to macOS: the
    /// guest has neither to drive.
    static let mediaKeys: [Int: UInt16] = [
        0: 115, 1: 114, 7: 113, 16: 164, 17: 163, 18: 165, 19: 208, 20: 168,
    ]

    /// The modifier flag each modifier key toggles, to tell press from
    /// release in flagsChanged.
    static let modifierFlag: [UInt16: NSEvent.ModifierFlags] = [
        0x38: .shift, 0x3C: .shift, 0x3B: .control, 0x3E: .control,
        0x3A: .option, 0x3D: .option, 0x37: .command, 0x36: .command,
        0x39: .capsLock, 0x3F: .function,
    ]

    // Device-dependent bits telling the left and right modifier apart.
    static let sideMask: [UInt16: UInt] = [
        0x38: 0x02, 0x3C: 0x04, 0x3B: 0x01, 0x3E: 0x2000, 0x3A: 0x20, 0x3D: 0x40,
        0x37: 0x08, 0x36: 0x10,
    ]
}

/// Wheel and two-finger scrolling as high-resolution wheel steps, 120 to a
/// notch. macOS has already applied natural scrolling.
struct WheelSteps {
    private var remainder = (x: 0.0, y: 0.0)

    mutating func events(_ e: NSEvent) -> [Proto.Event] {
        let perPoint = e.hasPreciseScrollingDeltas ? 120.0 / 12.0 : 120.0
        remainder.x += e.scrollingDeltaX * perPoint
        remainder.y += e.scrollingDeltaY * perPoint
        let hx = remainder.x.rounded(.towardZero), hy = remainder.y.rounded(.towardZero)
        remainder.x -= hx
        remainder.y -= hy
        var events: [Proto.Event] = []
        if hy != 0 { events.append(.init(type: Evdev.rel, code: Evdev.relWheelHiRes, value: Int32(hy))) }
        // Linux's horizontal axis points the other way.
        if hx != 0 { events.append(.init(type: Evdev.rel, code: Evdev.relHWheelHiRes, value: Int32(-hx))) }
        return events
    }
}

/// Turns one window's events into input frames for its scanout.
final class InputTranslator {
    let scanout: Int
    let send: (UInt8, [Proto.Event]) -> Void
    private var wheel = WheelSteps()
    /// Keys the guest has seen go down and not up.
    private var pressed = Set<UInt16>()

    init(scanout: Int, send: @escaping (UInt8, [Proto.Event]) -> Void) {
        self.scanout = scanout
        self.send = send
    }

    private func keyboard(_ events: [Proto.Event]) {
        for e in events where e.type == Evdev.key {
            if e.value == 0 { pressed.remove(e.code) } else { pressed.insert(e.code) }
        }
        send(Proto.keyboard, events + [Evdev.report])
    }

    /// Lets go of every key the guest thinks is down: the app is no longer
    /// in front, and their releases will go elsewhere.
    func releaseAll() {
        guard !pressed.isEmpty else { return }
        keyboard(pressed.sorted().map { .init(type: Evdev.key, code: $0, value: 0) })
    }
    private func pointer(_ events: [Proto.Event]) { send(Proto.pointer(scanout), events + [Evdev.report]) }

    func key(_ e: NSEvent, down: Bool) {
        guard !e.isARepeat else { return }
        guard let code = Evdev.keys[e.keyCode] else {
            if InputTranslator.log { NSLog("input: no Linux key for macOS key 0x%02x", e.keyCode) }
            return
        }
        key(code, down: down)
    }

    /// A key by its Linux code; the guest repeats held keys itself.
    func key(_ code: UInt16, down: Bool) {
        keyboard([.init(type: Evdev.key, code: code, value: down ? 1 : 0)])
    }

    static let log = ProcessInfo.processInfo.environment["UNDERLAY_INPUT_LOG"] == "1"

    /// Told of every change of the modifiers, for the app's list of its
    /// keys (App.modifiers). Main thread.
    static var onModifiers: ((NSEvent.ModifierFlags) -> Void)?

    func flagsChanged(_ e: NSEvent) {
        InputTranslator.onModifiers?(e.modifierFlags)
        guard let code = Evdev.keys[e.keyCode], let flag = Evdev.modifierFlag[e.keyCode] else { return }
        let down: Bool
        if let side = Evdev.sideMask[e.keyCode] {
            down = e.modifierFlags.rawValue & side != 0
        } else {
            down = e.modifierFlags.contains(flag)
        }
        if e.keyCode == 0x39 {
            // Caps Lock reports its lock state; the guest wants a key press.
            keyboard([.init(type: Evdev.key, code: code, value: 1), Evdev.report,
                      .init(type: Evdev.key, code: code, value: 0)])
            return
        }
        keyboard([.init(type: Evdev.key, code: code, value: down ? 1 : 0)])
    }

    func move(to p: NSPoint, in bounds: NSRect) {
        let fx = min(max(p.x / bounds.width, 0), 1)
        let fy = min(max(1 - p.y / bounds.height, 0), 1)
        pointer([.init(type: Evdev.abs, code: 0, value: Int32((fx * Double(Proto.absMax)).rounded())),
                 .init(type: Evdev.abs, code: 1, value: Int32((fy * Double(Proto.absMax)).rounded()))])
    }

    /// The absolute pointer has the three main buttons only (more would
    /// make the guest take it for a joystick).
    func button(_ e: NSEvent, down: Bool) {
        guard e.buttonNumber <= 2, let code = Evdev.button(e.buttonNumber) else { return }
        pointer([.init(type: Evdev.key, code: code, value: down ? 1 : 0)])
    }

    func scroll(_ e: NSEvent) {
        let events = wheel.events(e)
        if !events.isEmpty { pointer(events) }
    }
}
