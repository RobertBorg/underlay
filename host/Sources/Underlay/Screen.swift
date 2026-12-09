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
    override func resetCursorRects() { addCursorRect(bounds, cursor: blank) }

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

    init(screen: NSScreen, input: InputTranslator) {
        view = ScreenView(frame: NSRect(origin: .zero, size: screen.frame.size), input: input)
        super.init(contentRect: screen.frame, styleMask: [.titled, .resizable, .fullSizeContentView],
                   backing: .buffered, defer: false)
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        isReleasedWhenClosed = false
        collectionBehavior = [.fullScreenPrimary]
        acceptsMouseMovedEvents = true
        backgroundColor = .black
        contentView = view
        delegate = self
        setFrame(screen.frame, display: false)
    }

    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }

    func window(_ window: NSWindow, willUseFullScreenPresentationOptions proposed: NSApplication.PresentationOptions = []) -> NSApplication.PresentationOptions {
        // The menu bar must not slide down at the top edge.
        [.fullScreen, .hideDock, .hideMenuBar]
    }
}
