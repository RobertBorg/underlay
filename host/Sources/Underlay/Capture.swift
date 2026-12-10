// The guest owns the pointer while Underlay is in front: the Mac's trackpad
// goes to it raw, as a multitouch touchpad its own driver interprets, other
// mice as a relative mouse, and the Mac's cursor stays put, hidden, while
// the app draws the guest's cursor where the guest puts it.
import AppKit
import IOKit

enum TrackpadSurface {
    /// The built-in (else the first) trackpad's surface in hundredths of a
    /// millimetre, from its multitouch driver; nil on a Mac without one.
    static func size() -> (width: Int, height: Int)? {
        var it: io_iterator_t = 0
        guard IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("AppleMultitouchDevice"), &it) == KERN_SUCCESS
        else { return nil }
        defer { IOObjectRelease(it) }
        var found: [(builtIn: Bool, size: (Int, Int))] = []
        while case let s = IOIteratorNext(it), s != 0 {
            defer { IOObjectRelease(s) }
            func int(_ key: String) -> Int? {
                IORegistryEntryCreateCFProperty(s, key as CFString, kCFAllocatorDefault, 0)?
                    .takeRetainedValue() as? Int
            }
            func bool(_ key: String) -> Bool {
                IORegistryEntryCreateCFProperty(s, key as CFString, kCFAllocatorDefault, 0)?
                    .takeRetainedValue() as? Bool ?? false
            }
            guard let w = int("Sensor Surface Width"), let h = int("Sensor Surface Height"), w > 0, h > 0 else { continue }
            found.append((bool("MT Built-In"), (w, h)))
        }
        return (found.first { $0.builtIn } ?? found.first)?.size
    }
}

/// Touches on the trackpad to a type B multitouch touchpad, and its click
/// (the Force Touch pressure stage) to the touchpad's one button.
final class TrackpadInput {
    let size: (width: Int32, height: Int32)
    let send: ([Proto.Event]) -> Void
    private var slots: [(id: AnyHashable, x: Int32, y: Int32, major: Int32, minor: Int32)?] = Array(repeating: nil, count: Proto.touchSlots)
    private var nextID: Int32 = 0
    private var count = 0
    private var single: (x: Int32, y: Int32)?
    private var pressed = false
    private var lifted = Date.distantPast
    /// Raw contacts come on MultitouchSupport's thread and go to the guest
    /// from it, not through the main thread, whose work (a frame's
    /// transaction, a display link) would hold them up unevenly; the lock
    /// is for the main thread's part: the button, giving the trackpad up.
    private let lock = NSRecursiveLock()
    /// The guest has the trackpad; raw contacts are dropped otherwise.
    private var enabled = false

    init(size: (width: Int, height: Int), send: @escaping ([Proto.Event]) -> Void) {
        self.size = (Int32(size.width), Int32(size.height))
        self.send = send
    }

    /// Fingers are on the trackpad now.
    var active: Bool { lock.lock(); defer { lock.unlock() }; return count > 0 }

    /// Main thread: the guest gets the trackpad, or loses it and every
    /// finger and the button lift.
    func enable(_ on: Bool) {
        lock.lock(); defer { lock.unlock() }
        enabled = on
        if !on { releaseAll() }
    }

    /// The last finger left within `seconds`: mouse events macOS makes of
    /// the trackpad (taps, momentum scrolling) can still be coming.
    func lifted(within seconds: TimeInterval) -> Bool {
        lock.lock(); defer { lock.unlock() }
        return Date().timeIntervalSince(lifted) < seconds
    }

    /// A finger's size when the source gives none (AppKit's touches): what
    /// libinput takes for a finger, never a palm.
    static let fingerSize = 9.0

    /// Contacts come from MultitouchSupport, with their sizes; AppKit's
    /// touches, which have none, are then ignored.
    private(set) var raw = false

    /// Takes AppKit's touches on the trackpad now, unless raw contacts come.
    func update(_ touches: Set<NSTouch>) {
        lock.lock(); defer { lock.unlock() }
        guard !raw else { return }
        update(touches.map {
            Contact(id: AnyHashable($0.identity as! NSObject), x: $0.normalizedPosition.x, y: $0.normalizedPosition.y,
                    major: Self.fingerSize, minor: Self.fingerSize)
        })
    }

    /// Takes MultitouchSupport's contacts on the trackpad now; any thread.
    func updateRaw(_ contacts: [Contact]) {
        lock.lock(); defer { lock.unlock() }
        guard enabled else { return }
        if !raw { NSLog("Underlay: trackpad contacts from MultitouchSupport") }
        raw = true
        if !contacts.isEmpty { lastReal = Date() }
        if synthetic { synthetic = false; update([]) }
        update(contacts)
    }

    private var lastReal = Date.distantPast
    private var synthetic = false

    /// Synthetic contacts (Synthetic.swift): as raw ones, whoever has the
    /// pointer, and only while no real finger is on the trackpad.
    func updateSynthetic(_ contacts: [Contact]) {
        lock.lock(); defer { lock.unlock() }
        // Real fingers win: none of these while, or just after, they touch.
        guard Date().timeIntervalSince(lastReal) > 3 else { return }
        synthetic = !contacts.isEmpty
        update(contacts)
    }

    /// The largest axes each contact reached, logged when it lifts (with
    /// UNDERLAY_INPUT_LOG=1), to see what fingers, thumbs and palms measure.
    private var peaks: [AnyHashable: (major: Double, minor: Double, moved: Double, start: (x: Int32, y: Int32))] = [:]
    let log = ProcessInfo.processInfo.environment["UNDERLAY_INPUT_LOG"] == "1"

    /// Palm rejection, from contacts measured on an M4 Pro's trackpad:
    /// fingers are 10-13 mm by 6-7, a resting palm or thumb base 18-20 by
    /// 16-17, the side of a hand at the edge 15-16 by 8. A contact past
    /// these is a palm for its whole life and never reaches the guest.
    static let palmMajor = 17.0, palmMinor = 12.0
    static let edge = 1.5, edgeMajor = 13.5
    private var palms = Set<AnyHashable>()

    private func palm(_ c: Contact, x: Int32) -> Bool {
        if palms.contains(c.id) { return true }
        let atEdge = x < Int32(Self.edge * 100) || x > size.width - Int32(Self.edge * 100)
        guard c.major >= Self.palmMajor || c.minor >= Self.palmMinor || (atEdge && c.major >= Self.edgeMajor)
        else { return false }
        palms.insert(c.id)
        if log { NSLog("Underlay: palm: major %.1f minor %.1f mm at %d", c.major, c.minor, x) }
        return true
    }

    /// Takes the contacts on the trackpad now; any not among them has lifted.
    private func update(_ all: [Contact]) {
        palms.formIntersection(all.map(\.id))
        let contacts = all.filter { c in
            !palm(c, x: Int32((c.x * Double(size.width)).rounded()).clamped(0, size.width))
        }
        var events: [Proto.Event] = []
        func abs(_ code: UInt16, _ v: Int32) { events.append(.init(type: Evdev.abs, code: code, value: v)) }
        // Hundredths of a millimetre, the touchpad's units.
        let largest = Swift.max(size.width, size.height)
        func units(_ mm: Double) -> Int32 { Int32((mm * 100).rounded()).clamped(0, largest) }
        let ids = Set(contacts.map(\.id))
        for (i, s) in slots.enumerated() {
            guard let s, !ids.contains(s.id) else { continue }
            abs(Evdev.absMtSlot, Int32(i))
            abs(Evdev.absMtTrackingID, -1)
            slots[i] = nil
            if log, let p = peaks.removeValue(forKey: s.id) {
                NSLog("Underlay: contact lifted: major %.1f minor %.1f mm, moved %.1f mm, began at %d,%d",
                      p.major, p.minor, p.moved, p.start.x, p.start.y)
            }
        }
        for c in contacts {
            let x = Int32((c.x * Double(size.width)).rounded()).clamped(0, size.width)
            let y = Int32(((1 - c.y) * Double(size.height)).rounded()).clamped(0, size.height)
            let major = units(c.major), minor = units(Swift.min(c.minor, c.major))
            if log {
                var p = peaks[c.id] ?? (0, 0, 0, (x, y))
                p.major = Swift.max(p.major, c.major)
                p.minor = Swift.max(p.minor, c.minor)
                p.moved = Swift.max(p.moved, hypot(Double(x - p.start.x), Double(y - p.start.y)) / 100)
                peaks[c.id] = p
            }
            if let i = slots.firstIndex(where: { $0?.id == c.id }) {
                let s = slots[i]!
                guard s.x != x || s.y != y || s.major != major || s.minor != minor else { continue }
                abs(Evdev.absMtSlot, Int32(i))
                if s.x != x { abs(Evdev.absMtPositionX, x) }
                if s.y != y { abs(Evdev.absMtPositionY, y) }
                if s.major != major { abs(Evdev.absMtTouchMajor, major) }
                if s.minor != minor { abs(Evdev.absMtTouchMinor, minor) }
                slots[i] = (c.id, x, y, major, minor)
            } else if let i = slots.firstIndex(where: { $0 == nil }) {
                abs(Evdev.absMtSlot, Int32(i))
                abs(Evdev.absMtTrackingID, nextID)
                nextID = (nextID + 1) & 0xffff
                abs(Evdev.absMtPositionX, x)
                abs(Evdev.absMtPositionY, y)
                abs(Evdev.absMtTouchMajor, major)
                abs(Evdev.absMtTouchMinor, minor)
                slots[i] = (c.id, x, y, major, minor)
            }
        }
        let now = slots.compactMap { $0 }.count
        if now != count {
            if (now > 0) != (count > 0) {
                events.append(.init(type: Evdev.key, code: Evdev.btnTouch, value: now > 0 ? 1 : 0))
            }
            let old = Evdev.tool(fingers: count), new = Evdev.tool(fingers: now)
            if old != new {
                if let old { events.append(.init(type: Evdev.key, code: old, value: 0)) }
                if let new { events.append(.init(type: Evdev.key, code: new, value: 1)) }
            }
            if now == 0 { lifted = Date() }
            count = now
        }
        // The single-touch axes follow the first finger in the slots.
        if let first = slots.compactMap({ $0 }).first {
            if single?.x != first.x { abs(Evdev.absX, first.x) }
            if single?.y != first.y { abs(Evdev.absY, first.y) }
            single = (first.x, first.y)
        }
        if !events.isEmpty { send(events + [Evdev.report]) }
    }

    /// The trackpad's pressure stage: 1 is a click, 2 a force click, 0 up.
    func pressure(stage: Int) {
        lock.lock(); defer { lock.unlock() }
        let down = stage >= 1
        guard down != pressed else { return }
        pressed = down
        send([.init(type: Evdev.key, code: Evdev.btnLeft, value: down ? 1 : 0), Evdev.report])
    }

    /// Lifts every finger and the button: the guest is losing the trackpad.
    func releaseAll() {
        lock.lock(); defer { lock.unlock() }
        pressure(stage: 0)
        update([Contact]())
    }
}

/// Mice other than the trackpad, as a relative mouse.
final class MouseInput {
    let send: ([Proto.Event]) -> Void
    private var remainder = (x: 0.0, y: 0.0)
    private var wheel = WheelSteps()
    private var pressed = Set<UInt16>()

    init(send: @escaping ([Proto.Event]) -> Void) { self.send = send }

    /// Motion in points, which the guest takes as pixels at `scale`.
    func move(dx: Double, dy: Double, scale: Double) {
        remainder.x += dx * scale
        remainder.y += dy * scale
        let x = remainder.x.rounded(.towardZero), y = remainder.y.rounded(.towardZero)
        remainder.x -= x
        remainder.y -= y
        var events: [Proto.Event] = []
        if x != 0 { events.append(.init(type: Evdev.rel, code: Evdev.relX, value: Int32(x))) }
        if y != 0 { events.append(.init(type: Evdev.rel, code: Evdev.relY, value: Int32(y))) }
        if !events.isEmpty { send(events + [Evdev.report]) }
    }

    func button(_ e: NSEvent, down: Bool) {
        guard let code = Evdev.button(e.buttonNumber) else { return }
        if down { pressed.insert(code) } else { pressed.remove(code) }
        send([.init(type: Evdev.key, code: code, value: down ? 1 : 0), Evdev.report])
    }

    func scroll(_ e: NSEvent) {
        let events = wheel.events(e)
        if !events.isEmpty { send(events + [Evdev.report]) }
    }

    func releaseAll() {
        guard !pressed.isEmpty else { return }
        send(pressed.sorted().map { .init(type: Evdev.key, code: $0, value: 0) } + [Evdev.report])
        pressed.removeAll()
    }
}

/// The guest's cursor, drawn over one scanout's frames where the guest
/// puts it. Fed from the display channel's queue; shown only while the
/// guest owns the pointer.
final class CursorOverlay {
    let layer = CALayer()
    private let lock = NSLock()
    private var image: (image: CGImage, hot: CGPoint)?
    /// Top left of the cursor image, in the scanout's pixels.
    private(set) var position: CGPoint?
    private var scanout = CGSize.zero
    private var shown = false
    private(set) var moved = Date.distantPast

    init() {
        layer.anchorPoint = .zero
        layer.contentsGravity = .resize
        layer.isHidden = true
        layer.zPosition = 1
    }

    func set(scanoutSize: CGSize) { locked { scanout = scanoutSize } }
    func set(image: (image: CGImage, hot: CGPoint)?) { locked { self.image = image } }
    func move(x: Int32, y: Int32) { locked { position = CGPoint(x: Int(x), y: Int(y)); moved = Date() } }
    func show(_ on: Bool) { locked { shown = on } }
    /// The view changed size: place the cursor again.
    func relayout() { locked {} }

    /// Where the hot spot is, in the view's coordinates (origin bottom left).
    func hotSpot() -> CGPoint? {
        lock.lock(); defer { lock.unlock() }
        guard let position, let image, let map = mapping() else { return nil }
        return map(CGPoint(x: position.x + image.hot.x, y: position.y + image.hot.y))
    }

    private func locked(_ f: () -> Void) {
        lock.lock()
        f()
        let visible = shown && image != nil && position != nil
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if visible, let image, let position, let map = mapping(), let k = scale() {
            layer.contents = image.image
            let size = CGSize(width: CGFloat(image.image.width) * k, height: CGFloat(image.image.height) * k)
            let top = map(position)
            layer.frame = CGRect(x: top.x, y: top.y - size.height, width: size.width, height: size.height)
        }
        layer.isHidden = !visible
        CATransaction.commit()
        lock.unlock()
    }

    /// Points per scanout pixel, as the frame layer fits the scanout in.
    private func scale() -> CGFloat? {
        guard let bounds = layer.superlayer?.bounds, scanout.width > 0, scanout.height > 0 else { return nil }
        return min(bounds.width / scanout.width, bounds.height / scanout.height)
    }

    /// Scanout pixels (origin top left) to view points (origin bottom left).
    private func mapping() -> ((CGPoint) -> CGPoint)? {
        guard let bounds = layer.superlayer?.bounds, let k = scale() else { return nil }
        let ox = (bounds.width - scanout.width * k) / 2, oy = (bounds.height - scanout.height * k) / 2
        return { p in CGPoint(x: ox + p.x * k, y: bounds.height - oy - p.y * k) }
    }
}

/// Whether the guest owns the pointer, and where each event goes meanwhile.
final class PointerCapture {
    let trackpad: TrackpadInput?
    let mouse: MouseInput
    private(set) var on = false
    private var hidden = false
    /// Logs where pointer events go (UNDERLAY_INPUT_LOG=1).
    let log = ProcessInfo.processInfo.environment["UNDERLAY_INPUT_LOG"] == "1"

    init(trackpad: TrackpadInput?, mouse: MouseInput) {
        self.trackpad = trackpad
        self.mouse = mouse
    }

    /// Takes the pointer: the Mac's cursor stays at `park`, hidden, and
    /// stops following the mouse; events still come, with their motion.
    func begin(park: CGPoint) {
        guard !on else { return }
        on = true
        trackpad?.enable(true)
        CGWarpMouseCursorPosition(park)
        CGAssociateMouseAndMouseCursorPosition(0)
        if !hidden { NSCursor.hide(); hidden = true }
        if log { NSLog("Underlay: the guest has the pointer") }
    }

    /// Gives the pointer back, the Mac's cursor where the guest's was.
    func end(at point: CGPoint?) {
        guard on else { return }
        on = false
        trackpad?.enable(false)
        mouse.releaseAll()
        if let point { CGWarpMouseCursorPosition(point) }
        CGAssociateMouseAndMouseCursorPosition(1)
        if hidden { NSCursor.unhide(); hidden = false }
        if log { NSLog("Underlay: macOS has the pointer") }
    }

    /// Mouse events macOS made of the trackpad: the touches already told
    /// the guest. Taps and clicks can come just after the last finger lifts.
    private func fromTrackpad(_ e: NSEvent) -> Bool {
        guard let trackpad else { return false }
        return e.subtype == .touch || trackpad.active || trackpad.lifted(within: 0.3)
    }

    func moved(_ e: NSEvent, scale: Double) {
        if fromTrackpad(e) { return }
        mouse.move(dx: e.deltaX, dy: e.deltaY, scale: scale)
    }

    func button(_ e: NSEvent, down: Bool) {
        let trackpad = fromTrackpad(e)
        if log { NSLog("Underlay: button %d %@ from %@ (stage %d)", e.buttonNumber, down ? "down" : "up", trackpad ? "trackpad" : "mouse", e.stage) }
        if trackpad {
            // The pressure stage is the trackpad's button; a release always
            // lets it go, in case its stage 0 never came.
            if !down { self.trackpad?.pressure(stage: 0) }
            return
        }
        mouse.button(e, down: down)
    }

    func scroll(_ e: NSEvent) {
        if let trackpad, trackpad.active || trackpad.lifted(within: 0.3)
            || (!e.momentumPhase.isEmpty && trackpad.lifted(within: 3)) { return }
        mouse.scroll(e)
    }

    func touches(_ e: NSEvent, in view: NSView) {
        trackpad?.update(e.touches(matching: .touching, in: view))
    }

    func pressure(_ e: NSEvent) {
        if log { NSLog("Underlay: pressure stage %d", e.stage) }
        trackpad?.pressure(stage: e.stage)
    }
}

extension Int32 {
    func clamped(_ lo: Int32, _ hi: Int32) -> Int32 { Swift.min(Swift.max(self, lo), hi) }
}
