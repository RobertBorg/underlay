// One full-screen window per display, showing one scanout and taking the
// input meant for it.
import AppKit

final class ScreenView: NSView {
    let input: InputTranslator
    private let blank: NSCursor = {
        let image = NSImage(size: NSSize(width: 1, height: 1))
        return NSCursor(image: image, hotSpot: .zero)
    }()

    init(frame: NSRect, input: InputTranslator) {
        self.input = input
        super.init(frame: frame)
        wantsLayer = true
        layer = CALayer()
        layer!.backgroundColor = NSColor.black.cgColor
        layer!.isOpaque = true
        layer!.contentsGravity = .resizeAspect
        layerContentsRedrawPolicy = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    /// The guest's cursor, shown by the host so it follows the mouse with
    /// no frame of delay; hidden while the guest draws its own or has none.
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
        window?.invalidateCursorRects(for: self)
        if let w = window, w.isKeyWindow, bounds.contains(convert(w.mouseLocationOutsideOfEventStream, from: nil)) {
            (cursor ?? blank).set()
        }
    }

    override func resetCursorRects() { addCursorRect(bounds, cursor: cursor ?? blank) }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeAlways, .inVisibleRect, .cursorUpdate], owner: self))
    }

    private func move(_ e: NSEvent) { input.move(to: convert(e.locationInWindow, from: nil), in: bounds) }

    override func keyDown(with e: NSEvent) { input.key(e, down: true) }
    override func keyUp(with e: NSEvent) { input.key(e, down: false) }
    override func flagsChanged(with e: NSEvent) { input.flagsChanged(e) }
    override func mouseMoved(with e: NSEvent) { move(e) }
    override func mouseDragged(with e: NSEvent) { move(e) }
    override func rightMouseDragged(with e: NSEvent) { move(e) }
    override func otherMouseDragged(with e: NSEvent) { move(e) }
    override func mouseDown(with e: NSEvent) { move(e); input.button(e, down: true) }
    override func mouseUp(with e: NSEvent) { input.button(e, down: false) }
    override func rightMouseDown(with e: NSEvent) { move(e); input.button(e, down: true) }
    override func rightMouseUp(with e: NSEvent) { input.button(e, down: false) }
    override func otherMouseDown(with e: NSEvent) { move(e); input.button(e, down: true) }
    override func otherMouseUp(with e: NSEvent) { input.button(e, down: false) }
    override func scrollWheel(with e: NSEvent) { input.scroll(e) }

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
    init(screen: NSScreen, input: InputTranslator, covering: Bool) {
        view = ScreenView(frame: NSRect(origin: .zero, size: screen.frame.size), input: input)
        super.init(contentRect: screen.frame,
                   styleMask: covering ? [.borderless] : [.titled, .resizable, .closable, .miniaturizable],
                   backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        acceptsMouseMovedEvents = true
        backgroundColor = .black
        contentView = view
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
