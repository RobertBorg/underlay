// One full-screen window per display, showing one scanout and taking the
// input meant for it.
import AppKit

final class ScreenView: NSView {
    let input: InputTranslator
    let capture: PointerCapture
    /// The guest's cursor, drawn while the guest owns the pointer.
    let overlay = CursorOverlay()
    /// The guest's screen.
    let tiles = Tiles()
    /// Frame rate and stutter, on request.
    let hud = StutterHUD()
    /// A cursor of transparent pixels. An image with a size and no pixels
    /// can come out as the arrow.
    private let blank: NSCursor = {
        let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 16, pixelsHigh: 16, bitsPerSample: 8,
                                   samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                   colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        rep.size = NSSize(width: 16, height: 16)
        let image = NSImage(size: rep.size)
        image.addRepresentation(rep)
        return NSCursor(image: image, hotSpot: .zero)
    }()

    init(frame: NSRect, input: InputTranslator, capture: PointerCapture) {
        self.input = input
        self.capture = capture
        super.init(frame: frame)
        wantsLayer = true
        layer = CALayer()
        layer!.backgroundColor = NSColor.black.cgColor
        layer!.isOpaque = true
        layer!.addSublayer(tiles.layer)
        layer!.addSublayer(overlay.layer)
        layer!.addSublayer(hud.layer)
        layerContentsRedrawPolicy = .never
        // The trackpad's touches, for the guest's touchpad. Resting ones
        // (a palm, a thumb waiting to click) macOS keeps to itself.
        allowedTouchTypes = [.indirect]
        wantsRestingTouches = false
    }

    required init?(coder: NSCoder) { fatalError() }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    /// The guest's cursor as the host's, while macOS has the pointer: it
    /// follows the mouse with no frame of delay. Hidden while the guest
    /// draws its own or has none.
    private var cursor: NSCursor?

    /// Sets the guest's cursor from its pixels, which are the scanout's.
    func setCursor(_ c: (image: CGImage, hot: CGPoint)?) {
        if let c {
            let scale = window?.backingScaleFactor ?? 2
            let size = NSSize(width: CGFloat(c.image.width) / scale, height: CGFloat(c.image.height) / scale)
            cursor = NSCursor(image: NSImage(cgImage: c.image, size: size),
                              hotSpot: NSPoint(x: c.hot.x / scale, y: c.hot.y / scale))
        } else {
            cursor = nil
        }
        refreshCursor()
    }

    /// Shows the cursor for who has the pointer now. Hiding the Mac's
    /// cursor is not enough on its own: macOS shows it again when the app
    /// leaves the front, so after a trip to macOS the count of hides can be
    /// short and the parked cursor would show.
    func refreshCursor() {
        window?.invalidateCursorRects(for: self)
        // The parked cursor does not move, so no cursor update would come.
        if capture.on {
            blank.set()
        } else if let w = window, w.isKeyWindow, bounds.contains(convert(w.mouseLocationOutsideOfEventStream, from: nil)) {
            shownCursor.set()
        }
    }

    /// While the guest has the pointer the Mac's cursor waits, parked, and
    /// the overlay draws the guest's: a cursor set then would show at the
    /// parking place, so it is the blank one.
    private var shownCursor: NSCursor { capture.on ? blank : cursor ?? blank }

    override func resetCursorRects() { addCursorRect(bounds, cursor: shownCursor) }

    override func cursorUpdate(with event: NSEvent) { shownCursor.set() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeAlways, .inVisibleRect, .cursorUpdate], owner: self))
    }

    override func layout() {
        super.layout()
        tiles.relayout()
        overlay.relayout()
        hud.place(in: bounds, scale: window?.backingScaleFactor ?? 2)
    }

    private func move(_ e: NSEvent) {
        if capture.on {
            // macOS can drop a cursor set while the app was coming to the
            // front, and the parked cursor never moves to ask again.
            if NSCursor.current != blank { blank.set() }
            capture.moved(e, scale: Double(window?.backingScaleFactor ?? 2))
        } else {
            input.move(to: convert(e.locationInWindow, from: nil), in: bounds)
        }
    }

    private func button(_ e: NSEvent, down: Bool) {
        if capture.on {
            capture.button(e, down: down)
        } else {
            if down { move(e) }
            input.button(e, down: down)
        }
    }

    override func keyDown(with e: NSEvent) { input.key(e, down: true) }
    override func keyUp(with e: NSEvent) { input.key(e, down: false) }
    override func flagsChanged(with e: NSEvent) { input.flagsChanged(e) }
    override func mouseMoved(with e: NSEvent) { move(e) }
    override func mouseDragged(with e: NSEvent) { move(e) }
    override func rightMouseDragged(with e: NSEvent) { move(e) }
    override func otherMouseDragged(with e: NSEvent) { move(e) }
    override func mouseDown(with e: NSEvent) { button(e, down: true) }
    override func mouseUp(with e: NSEvent) { button(e, down: false) }
    override func rightMouseDown(with e: NSEvent) { button(e, down: true) }
    override func rightMouseUp(with e: NSEvent) { button(e, down: false) }
    override func otherMouseDown(with e: NSEvent) { button(e, down: true) }
    override func otherMouseUp(with e: NSEvent) { button(e, down: false) }
    override func scrollWheel(with e: NSEvent) {
        if capture.on { capture.scroll(e) } else { input.scroll(e) }
    }

    override func touchesBegan(with e: NSEvent) { if capture.on { capture.touches(e, in: self) } }
    override func touchesMoved(with e: NSEvent) { if capture.on { capture.touches(e, in: self) } }
    override func touchesEnded(with e: NSEvent) { if capture.on { capture.touches(e, in: self) } }
    override func touchesCancelled(with e: NSEvent) { if capture.on { capture.touches(e, in: self) } }
    override func pressureChange(with e: NSEvent) { if capture.on { capture.pressure(e) } }

    // Key equivalents (Cmd+…) belong to the guest, not to a menu.
    override func performKeyEquivalent(with e: NSEvent) -> Bool {
        input.key(e, down: true)
        return true
    }
}

final class ScreenWindow: NSWindow, NSWindowDelegate {
    let view: ScreenView

    /// Covering windows take the whole panel, the rows beside the notch
    /// included; macOS's own full screen stops below the notch. They sit
    /// above the menu bar, which the app hides while it is active.
    init(screen: NSScreen, input: InputTranslator, capture: PointerCapture, covering: Bool) {
        view = ScreenView(frame: NSRect(origin: .zero, size: screen.frame.size), input: input, capture: capture)
        super.init(contentRect: screen.frame,
                   styleMask: covering ? [.borderless] : [.titled, .resizable, .closable, .miniaturizable],
                   backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        acceptsMouseMovedEvents = true
        backgroundColor = .black
        contentView = view
        // Keys go to the first responder, which is the window itself until
        // a click makes it the view: the guest's keys must not wait for one.
        initialFirstResponder = view
        makeFirstResponder(view)
        delegate = self
        if covering {
            level = NSWindow.Level(rawValue: NSWindow.Level.mainMenu.rawValue + 1)
            collectionBehavior = [.fullScreenNone, .ignoresCycle, .stationary]
            hasShadow = false
            cover(screen)
        }
    }

    func cover(_ screen: NSScreen) {
        setFrame(screen.frame, display: true)
    }

    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }

    // Borderless windows are otherwise kept below the menu bar.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        styleMask.contains(.titled) ? super.constrainFrameRect(frameRect, to: screen) : frameRect
    }
}
