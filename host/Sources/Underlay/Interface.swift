// What the app shows of itself: an item in the menu bar (seen whenever
// macOS is in front, as the guest's screens cover the bar), the settings
// window, a main menu while one of the app's own windows is in front, and
// the list of the app's keys over the guest while Ctrl-Option-Command is
// held.
import AppKit
import SwiftUI

extension App: NSMenuDelegate {
    /// While the guest is in front nothing of macOS shows and nothing of
    /// it answers: no Dock, no menu bar, and with process switching off no
    /// Cmd-Tab and no Mission Control, whose keys and trackpad gestures
    /// are the guest's then. The app's own chords are the way out.
    static let guestPresentation: NSApplication.PresentationOptions =
        [.hideDock, .hideMenuBar, .disableProcessSwitching]

    func setupStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        item.button?.image = Brand.menuBarImage()
        let menu = NSMenu()
        menu.delegate = self
        item.menu = menu
        statusItem = item
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === statusItem?.menu else { return }
        menu.removeAllItems()
        let running = vm?.isRunning == true
        let state: String
        let name = options.bundled ? Machines.current.name : "Linux"
        if !running {
            state = "\(name) is starting"
        } else if sleep.manual {
            state = "\(name) is suspended"
        } else {
            state = "\(name) is running · " + Self.since(bootedAt)
        }
        menu.addItem(withTitle: state, action: nil, keyEquivalent: "")
        if let m = bootedWith {
            var line = "\(m.cpus) processors · \(m.memoryMiB / 1024) GB"
            if options.bundled { line += " · \(Config.gigabytes(Config.diskUsedBytes)) on disk" }
            menu.addItem(withTitle: line, action: nil, keyEquivalent: "")
        }
        menu.addItem(.separator())
        let chord: NSEvent.ModifierFlags = [.control, .option, .command]
        let add = { (title: String, action: Selector, key: String, symbol: String) in
            let i = menu.addItem(withTitle: title, action: action, keyEquivalent: key)
            i.keyEquivalentModifierMask = key.isEmpty ? [] : chord
            i.target = self
            i.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        }
        add("Go to Linux", #selector(menuGoToLinux), "h", "arrow.uturn.backward")
        add(sleep.manual ? "Resume Linux" : "Suspend Linux", #selector(menuSuspend), "s", "pause")
        add("Restart Linux", #selector(menuRestart), "r", "arrow.clockwise")
        add("Shut Down and Quit", #selector(menuStop), "q", "power")
        if options.bundled {
            // The other machines, and the way to more of them.
            let others = NSMenu()
            for m in Machines.all where m.id != Machines.current.id {
                let i = others.addItem(withTitle: m.name, action: #selector(menuOpenMachine(_:)), keyEquivalent: "")
                i.target = self
                i.representedObject = m.id
            }
            if others.items.count > 0 { others.addItem(.separator()) }
            others.addItem(withTitle: "Manage Machines…", action: #selector(menuMachines), keyEquivalent: "").target = self
            let i = menu.addItem(withTitle: "Open Another Machine", action: nil, keyEquivalent: "")
            i.image = NSImage(systemSymbolName: "externaldrive", accessibilityDescription: nil)
            i.submenu = others
        }
        menu.addItem(.separator())
        add("Settings…", #selector(menuSettings), ",", "gearshape")
        if options.bundled { add("Show Logs", #selector(menuLogs), "", "doc.text") }
        add(UserDefaults.standard.bool(forKey: "hud") ? "Hide Frame Statistics" : "Show Frame Statistics",
            #selector(menuHUD), "f", "waveform.path.ecg")
    }

    private static func since(_ date: Date) -> String {
        let minutes = Int(Date().timeIntervalSince(date)) / 60
        return minutes < 60 ? "\(minutes) min" : "\(minutes / 60) h \(minutes % 60) min"
    }

    @objc func menuGoToLinux() { goToLinux() }
    @objc func menuSuspend() { sleep.manual ? goToLinux() : suspendGuest() }
    @objc func menuRestart() { restartGuest() }
    @objc func menuStop() { stop() }
    @objc func menuSettings() { showSettings() }
    @objc func menuMachines() { showSettings(tab: 5) }
    @objc func menuOpenMachine(_ item: NSMenuItem) {
        guard let id = item.representedObject as? String, let m = Machines.all.first(where: { $0.id == id }) else { return }
        NSApp.activate()
        let alert = NSAlert()
        alert.messageText = "Open \(m.name)?"
        alert.informativeText = "\(Machines.current.name) shuts down first, then Underlay opens again on \(m.name)."
        alert.addButton(withTitle: "Open")
        alert.addButton(withTitle: "Cancel")
        if alert.runModal() == .alertFirstButtonReturn { open(machine: m) }
    }

    /// Shuts the guest down and has the app open again on another machine.
    func open(machine m: Machine) {
        Machines.select(m.id)
        openAgain = true
        if vm?.isRunning == true { stop() } else { NSApp.terminate(nil) }
    }

    /// At the app's end: a shell that waits for this process to be gone
    /// and opens the bundle again, which then reads the machine to run.
    func openAgainAfterExit() {
        guard openAgain, options.bundled else { return }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", "while kill -0 \(getpid()) 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$0\"", Bundle.main.bundlePath]
        try? p.run()
    }
    @objc func menuLogs() { showLogs() }
    @objc func menuHUD() { toggleHUD() }

    func toggleHUD() {
        UserDefaults.standard.set(!UserDefaults.standard.bool(forKey: "hud"), forKey: "hud")
        for slot in windows.keys { showHUD(slot) }
    }

    func showLogs() {
        NSWorkspace.shared.activateFileViewerSelecting([Bundled.underlaydLog, Bundled.consoleLog])
    }

    /// A menu bar of the app's own, for its own windows: with the guest in
    /// front there is none, so Cmd-Q and the rest reach Linux.
    func installMainMenu(_ on: Bool, guest: Bool = true) {
        guard on else { NSApp.mainMenu = nil; return }
        let main = NSMenu()
        let app = NSMenu()
        app.addItem(withTitle: "About Underlay", action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        if guest {
            app.addItem(.separator())
            app.addItem(withTitle: "Settings…", action: #selector(menuSettings), keyEquivalent: ",").target = self
            app.addItem(withTitle: "Go to Linux", action: #selector(menuGoToLinux), keyEquivalent: "").target = self
        }
        app.addItem(.separator())
        app.addItem(withTitle: guest ? "Shut Down Linux and Quit" : "Quit Underlay",
                    action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        main.addItem(withTitle: "Underlay", action: nil, keyEquivalent: "").submenu = app
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        main.addItem(withTitle: "Edit", action: nil, keyEquivalent: "").submenu = edit
        let window = NSMenu(title: "Window")
        window.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        window.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        main.addItem(withTitle: "Window", action: nil, keyEquivalent: "").submenu = window
        NSApp.mainMenu = main
    }

    /// Puts the guest's screens away and shows the settings in their place.
    func showSettings(tab: Int? = nil) {
        if settings == nil {
            let s = SettingsWindow()
            s.model.onPrefs = { [weak self] in self?.prefs.resend() }
            s.model.onHUD = { [weak self] in self?.windows.keys.forEach { self?.showHUD($0) } }
            s.model.onCamera = { [weak self] in self?.refreshWebcam() }
            s.model.onRestart = { [weak self] in self?.restartGuest() }
            s.model.onLogs = { [weak self] in self?.showLogs() }
            s.model.onOpen = { [weak self] in self?.open(machine: $0) }
            s.onClose = { [weak self] in self?.settingsClosed() }
            settings = s
        }
        settings?.model.booted = vm?.isRunning == true ? bootedWith : nil
        settings?.model.cameraRelayAvailable = webcamSocket != nil
        if let tab { settings?.model.tab = tab }
        hideEscape()
        if !away && !options.windowed {
            settingsFromLinux = NSApp.isActive && !NSApp.isHidden
            away = true
            windows.values.forEach { $0.view.input.releaseAll() }
            releasePointer()
            if settingsFromLinux { clipboard.leaving() }
            windows.values.forEach { $0.orderOut(nil) }
            NSApp.presentationOptions = []
            if NSApp.isHidden {
                // Unhiding brings back what was showing: put it away again
                // before anything is drawn.
                NSApp.unhideWithoutActivation()
                windows.values.forEach { $0.orderOut(nil) }
            }
        }
        installMainMenu(true)
        NSApp.activate(ignoringOtherApps: true)
        settings?.show()
    }

    /// Back to where the settings were opened from: Linux, or macOS with
    /// the app hidden.
    func settingsClosed() {
        guard away else {
            if options.windowed { installMainMenu(false) }
            return
        }
        DispatchQueue.main.async { [self] in
            guard away else { return }
            away = false
            installMainMenu(false)
            guard !stopping || vm?.isRunning == true else { return }
            NSApp.presentationOptions = App.guestPresentation
            windows.values.forEach { $0.orderFront(nil) }
            // Display links of windows that were off screen: new ones.
            pacers.forEach { slot, pacer in windows[slot].map { pacer.attach(to: $0.view) } }
            if settingsFromLinux {
                windows.values.first { $0.screen == NSScreen.main }?.makeKey()
                NSApp.activate(ignoringOtherApps: true)
                cameBack()
            } else {
                NSApp.hide(nil)
            }
        }
    }

    /// The guest in front, from wherever the app is.
    func goToLinux() {
        if away {
            settingsFromLinux = true
            settings?.window.close()
        } else {
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    /// The guest's screens are in front again.
    func cameBack() {
        guard !away else { return }
        if sleep.manual {
            sleep.manual = false
            control?.send(Proto.wake())
            refreshWebcam()
        }
        // Not from under a window of the app's own that has them (an alert).
        if NSApp.keyWindow == nil, NSApp.modalWindow == nil {
            (windows.values.first { $0.screen == NSScreen.main } ?? windows.values.first)?.makeKeyAndOrderFront(nil)
        }
        windows.values.forEach { $0.makeFirstResponder($0.view) }
        takePointer()
        sendClipboard()
    }

    /// Suspends the guest as closing a lid would, the Mac staying awake,
    /// and leaves for macOS. Coming back to Linux wakes it.
    func suspendGuest() {
        guard vm?.isRunning == true, !sleep.manual else { return }
        NSLog("Underlay: suspending the guest")
        sleep.manual = true
        refreshWebcam()
        control?.send(Proto.sleep())
        hideEscape()
        if !away { NSApp.hide(nil) }
    }

    /// Shuts the guest down and starts it again, with the settings as they
    /// are now.
    func restartGuest() {
        guard vm?.isRunning == true, !restarting, !stopping else { return }
        NSLog("Underlay: restarting the guest")
        restarting = true
        refreshWebcam()
        sleep.manual = false
        hideEscape()
        control?.send(Proto.stop())
        let running = vm
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
            guard let self, self.restarting, self.vm === running else { return }
            running?.terminate()
        }
        if away { goToLinux() }
    }

    // MARK: The keys, over the guest

    /// Every change of the modifiers, from the key tap or AppKit: the list
    /// shows once all three have been held a moment with no key.
    func modifiers(_ flags: NSEvent.ModifierFlags) {
        let held = flags.isSuperset(of: [.control, .option, .command])
        if held, escapeTimer == nil, escape == nil, !away, NSApp.isActive {
            escapeTimer = Timer.scheduledTimer(withTimeInterval: 0.6, repeats: false) { [weak self] _ in
                self?.escapeTimer = nil
                self?.showEscape()
            }
        } else if !held {
            hideEscape()
        }
    }

    func showEscape() {
        guard escape == nil, let w = (NSApp.keyWindow as? ScreenWindow) ?? windows.values.first else { return }
        escape = EscapeOverlay(over: w, stopping: stopping)
    }

    func hideEscape() {
        escapeTimer?.invalidate()
        escapeTimer = nil
        escape?.close()
        escape = nil
    }
}

/// The app's keys, shown over a guest window. It takes no clicks and no
/// keys: the chords work as they always do.
final class EscapeOverlay {
    private let panel: NSPanel

    init(over window: NSWindow, stopping: Bool) {
        let host = NSHostingView(rootView: EscapeView(stopping: stopping))
        let size = host.fittingSize
        let f = window.frame
        panel = NSPanel(contentRect: NSRect(x: f.midX - size.width / 2, y: f.midY - size.height / 2,
                                            width: size.width, height: size.height),
                        styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.ignoresMouseEvents = true
        panel.level = NSWindow.Level(rawValue: window.level.rawValue + 1)
        panel.collectionBehavior = [.fullScreenAuxiliary, .ignoresCycle, .stationary]
        panel.contentView = host
        panel.orderFront(nil)
    }

    var windowNumber: Int { panel.windowNumber }

    func close() { panel.orderOut(nil) }
}

private struct EscapeView: View {
    let stopping: Bool

    private func item(_ symbol: String, _ title: String, _ key: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: symbol).font(.system(size: 20, weight: .regular)).frame(height: 24)
            Text(title).font(.system(size: 12))
            Keycap(key).foregroundStyle(.secondary)
        }
        .frame(width: 100)
    }

    var body: some View {
        VStack(spacing: 16) {
            HStack(spacing: 4) {
                item("macwindow", "macOS", "H")
                item("gearshape", "Settings", ",")
                item("pause", "Suspend", "S")
                item("arrow.clockwise", "Restart", "R")
                item("power", stopping ? "Force stop" : "Shut down", "Q")
            }
            if stopping {
                Text("Linux is shutting down. Q again stops it at once.")
                    .font(.system(size: 11)).foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 18).padding(.vertical, 20)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .padding(24)
    }
}
