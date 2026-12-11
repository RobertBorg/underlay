// Underlay: runs underlayd and is the guest's screen, keyboard and pointer.
//
//   Underlay                       from the app bundle: everything bundled
//   Underlay --underlayd PATH -- [underlayd arguments...]
//   Underlay --pack-image DISK OUT    pack a disk image for the bundle
//   Underlay --build-image DISK       from the bundle: make a new machine's
//                                     disk as the first run would, saying
//                                     how far it is on standard output
//
// Displays, the control socket and the display channel are added to
// underlayd's arguments here. Ctrl+Option+Command+Q stops the guest.
import AppKit
import AVFoundation

struct Options {
    var underlayd = ""
    var passthrough: [String] = []
    var windowed = false
    /// Show the first run's window, as a new install does.
    var onboarding = false
    /// Start behind the other apps, for a development run that should not
    /// take the screen.
    var background = false
    /// Run from the bundle: disk, network and settings are the app's own.
    var bundled = false
    /// Write pictures of the app's own windows here and exit (Snapshots.swift).
    var snapshots: String?

    static func parse(_ args: [String]) -> Options {
        var o = Options()
        if args.count == 1, Bundled.isBundle {
            o.bundled = true
            o.underlayd = Bundled.underlayd.path
            return o
        }
        var it = args.dropFirst().makeIterator()
        while let a = it.next() {
            switch a {
            case "--underlayd": o.underlayd = it.next() ?? ""
            case "--windowed": o.windowed = true
            case "--onboarding": o.onboarding = true
            case "--background": o.background = true
            case "--ui-snapshots": o.snapshots = it.next()
            case "--pack-image":
                guard let src = it.next(), let dst = it.next() else { break }
                do {
                    try ImagePack.pack(URL(fileURLWithPath: src), to: URL(fileURLWithPath: dst))
                    exit(0)
                } catch {
                    FileHandle.standardError.write("pack-image: \(error.localizedDescription)\n".data(using: .utf8)!)
                    exit(1)
                }
            case "--build-image":
                guard let dst = it.next() else { break }
                do {
                    var shown = ""
                    try ImageBuild.make(URL(fileURLWithPath: dst)) { fraction, status in
                        let line = "\(Int(fraction * 100))% \(status)"
                        if line != shown { shown = line; print(line); fflush(stdout) }
                    }
                    exit(0)
                } catch {
                    FileHandle.standardError.write("build-image: \(error.localizedDescription)\n".data(using: .utf8)!)
                    exit(1)
                }
            case "--": while let r = it.next() { o.passthrough.append(r) }
            default:
                FileHandle.standardError.write("unknown argument \(a)\n".data(using: .utf8)!)
                exit(2)
            }
        }
        if o.snapshots != nil { return o }
        if o.underlayd.isEmpty {
            FileHandle.standardError.write("usage: Underlay --underlayd PATH [--windowed] -- [underlayd arguments]\n".data(using: .utf8)!)
            exit(2)
        }
        return o
    }
}

final class App: NSObject, NSApplicationDelegate {
    let options: Options
    var windows: [Int: ScreenWindow] = [:]
    var pacers: [Int: Pacer] = [:]
    var modes: [Int: ScreenMode] = [:]
    var vm: Process?
    var network: Process?
    var stopping = false
    var accessWatch: Timer?
    var keyTap: KeyTap?
    /// The Mac's battery, for the guest's.
    lazy var power = PowerSource { [weak self] s in self?.control?.send(Proto.power(s)) }
    lazy var prefs = MacPrefs { [weak self] p in self?.control?.send(p) }
    let sleep = SleepWatch()
    let webcam = Webcam()
    var webcamSocket: String?
    private var macSleeping = false
    private var macSessionActive = true
    var synthetic: SyntheticTouch?
    var control: Control!
    let clipboard = Clipboard()
    /// The trackpad's surface, which the guest's touchpad is made to match.
    let trackpadSize = TrackpadSurface.size()
    lazy var capture: PointerCapture = {
        let trackpad = trackpadSize.map { size in
            TrackpadInput(size: size) { [weak self] in self?.sendInput(Proto.touchpad, $0) }
        }
        let mouse = MouseInput { [weak self] in self?.sendInput(Proto.mouse, $0) }
        return PointerCapture(trackpad: trackpad, mouse: mouse)
    }()
    /// The trackpad's contacts with their sizes, for palm rejection in the
    /// guest; nil without MultitouchSupport (AppKit's touches are used).
    var multitouch: Multitouch?
    var display: DisplayChannel!
    var frames = 0
    let framesLock = NSLock()
    lazy var awake = Awake(
        frames: { [unowned self] in framesLock.lock(); defer { framesLock.unlock() }; return frames },
        inFront: { [weak self] in NSApp.isActive && self?.away == false })
    /// The app's own interface (Interface.swift).
    var statusItem: NSStatusItem?
    var remote: Remote?
    var hotKey: HotKey?
    var settings: SettingsWindow?
    var escape: EscapeOverlay?
    var escapeTimer: Timer?
    /// The guest's screens are put away for the settings window.
    var away = false
    var settingsFromLinux = false
    /// The guest is shutting down to be started again.
    var restarting = false
    /// Two fingers or more are on the trackpad (see `scrolling`).
    var fingersScrolling = false
    /// Open the app again once it has ended: another machine was chosen.
    var openAgain = false
    var bootedAt = Date()
    var bootedWith: MachineSettings?
    var usr1: DispatchSourceSignal?
    var usr2: DispatchSourceSignal?
    var term: DispatchSourceSignal?

    init(options: Options) { self.options = options }

    func applicationDidFinishLaunching(_ note: Notification) {
        remote = Remote(app: self)
        if let dir = options.snapshots { return Snapshots.run(to: URL(fileURLWithPath: dir)) }
        let firstRun = options.bundled && !FileManager.default.fileExists(atPath: Bundled.disk.path)
        guard options.onboarding || firstRun else { return launch() }
        NSApp.setActivationPolicy(.regular)
        installMainMenu(true, guest: false)
        let prepare: Onboarding.Prepare? = options.bundled ? { try Bundled.prepareDisk(progress: $0) } : nil
        onboarding = Onboarding(prepare: prepare) { [weak self] account in
            // The window offered the permission; this version does not
            // ask again.
            UserDefaults.standard.set(true, forKey: "askedAccessibility")
            UserDefaults.standard.set(Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "",
                                      forKey: "askedAccessibilityVersion")
            self?.firstAccount = account
            // The machine's name in the app is the guest's host name.
            if self?.options.bundled == true { self?.firstAccount?.host = Machines.current.hostName }
            self?.onboarding = nil
            self?.launch()
        }
        onboarding?.start()
    }

    /// The first run's window, while it shows, and the account it asked
    /// for, given to every boot of this run; the guest makes it once.
    var onboarding: Onboarding?
    var firstAccount: FirstAccount?

    func launch() {
        installMainMenu(false)
        setupStatusItem()
        InputTranslator.onModifiers = { [weak self] in self?.modifiers($0) }
        hotKey = HotKey { [weak self] in
            guard let self else { return }
            // In front with the guest showing: to macOS. Else: to Linux.
            if NSApp.isActive, !away { hideEscape(); NSApp.hide(nil) } else { goToLinux() }
        }
        do {
            display = try DisplayChannel()
        } catch {
            fail("\(error.localizedDescription)")
        }
        display.onFrame = { [weak self] _, _, _, _ in
            guard let self else { return }
            framesLock.lock(); frames += 1; framesLock.unlock()
        }
        display.onCursor = { [weak self] scanout, cursor in
            self?.windows[Int(scanout)]?.view.setCursor(cursor)
        }
        display.start()
        boot()
        if trackpadSize != nil {
            // Straight from the framework's thread: see TrackpadInput.
            let trackpad = capture.trackpad
            multitouch = Multitouch { contacts in trackpad?.updateRaw(contacts) }
            synthetic = SyntheticTouch(trackpad: trackpad)
        }

        NSApp.setActivationPolicy(.regular)
        if !options.windowed {
            // Nothing of macOS shows while the guest is in front.
            NSApp.presentationOptions = App.guestPresentation
        }
        if !options.background { NSApp.activate() }
        syncScreens(initial: true)
        if options.background { NSApp.hide(nil) }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification,
                                               object: nil, queue: .main) { [weak self] _ in self?.syncScreens() }

        NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in
            self?.chord(e) == true ? nil : e
        }
        NotificationCenter.default.addObserver(forName: NSApplication.didResignActiveNotification,
                                               object: nil, queue: .main) { [weak self] _ in
            self?.windows.values.forEach { $0.view.input.releaseAll() }
            self?.hideEscape()
            self?.releasePointer()
            if self?.away == false { self?.clipboard.leaving() }
        }
        NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification,
                                               object: nil, queue: .main) { [weak self] _ in
            self?.cameBack()
            self?.refreshWebcam()
        }
        // The guest's counter stopped while the Mac slept; its agent sets
        // the clock again.
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification,
                                                          object: nil, queue: .main) { [weak self] _ in
            self?.sleep.manual = false
            self?.macSleeping = false
            self?.refreshWebcam()
            self?.control.send(Proto.wake())
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.sessionDidResignActiveNotification,
                                                          object: nil, queue: .main) { [weak self] _ in
            self?.macSessionActive = false
            self?.refreshWebcam()
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.sessionDidBecomeActiveNotification,
                                                          object: nil, queue: .main) { [weak self] _ in
            self?.macSessionActive = true
            self?.refreshWebcam()
        }
        sleep.onWillSleep = { [weak self] in
            self?.macSleeping = true
            self?.refreshWebcam()
            self?.control.send(Proto.sleep())
        }
        sleep.onNoSleep = { [weak self] in self?.control.send(Proto.wake()) }
        sleep.guestInFront = { [weak self] in NSApp.isActive && self?.away == false }
        sleep.start()
        power.start()
        prefs.start()
        awake.start()
        if KeyTap.allowed() {
            startKeyTap()
        } else {
            NSLog("Underlay: no Accessibility permission; system shortcuts stay with macOS")
            // Granted while running: start the tap then, without a relaunch.
            accessWatch = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] t in
                guard AXIsProcessTrusted() else { return }
                t.invalidate()
                self?.startKeyTap()
            }
        }
        signal(SIGTERM, SIG_IGN)
        let term = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        term.setEventHandler { [weak self] in self?.stop() }
        term.resume()
        self.term = term
        signal(SIGUSR1, SIG_IGN)
        let usr1 = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .main)
        usr1.setEventHandler { [weak self] in
            guard let self else { return }
            framesLock.lock(); let n = frames; framesLock.unlock()
            NSLog("Underlay: %d frames shown", n)
            if let dir = ProcessInfo.processInfo.environment["UNDERLAY_SNAPSHOT_DIR"] {
                display.snapshot(to: URL(fileURLWithPath: dir))
            }
        }
        usr1.resume()
        self.usr1 = usr1
        signal(SIGUSR2, SIG_IGN)
        let usr2 = DispatchSource.makeSignalSource(signal: SIGUSR2, queue: .main)
        usr2.setEventHandler { [weak self] in self?.toggleTrace() }
        usr2.resume()
        self.usr2 = usr2
    }

    private var traceToggled = Date.distantPast

    /// Starts a frame trace, or ends it and writes it (FrameTrace.swift).
    /// A sound marks each, as nothing on screen may change.
    func toggleTrace() {
        // A held chord repeats; one press is one toggle.
        let now = Date()
        guard now.timeIntervalSince(traceToggled) > 1 else { return }
        traceToggled = now
        display.trace.toggle(views: windows.mapValues { $0.view })
        NSSound(named: display.trace.isOn ? "Tink" : "Pop")?.play()
    }

    /// Starts the guest: a control socket of its own for each boot, the
    /// displays as they are now, and in the bundle the disk and network.
    func boot() {
        do {
            control = try Control()
        } catch {
            fail("\(error.localizedDescription)")
        }
        bootedAt = Date()
        bootedWith = MachineSettings()
        settings?.model.booted = bootedWith
        // underlayd's exit, not the socket closing, ends or restarts a boot.
        control.serve(onOpen: { [weak self] in
            self?.sendNotches()
            self?.power.resend()
            self?.prefs.resend()
            if let a = self?.firstAccount { self?.control.send(Proto.account(a)) }
            self?.clipboard.newBoot()
            Stutter.newBoot()
            if NSApp.isActive { self?.sendClipboard() }
        }, onFrame: { [clipboard, sleep] kind, payload in
            if kind == Proto.Kind.clip.rawValue { clipboard.feed(payload) }
            if kind == Proto.Kind.suspended.rawValue { DispatchQueue.main.async { sleep.guestSuspended() } }
            if kind == Proto.Kind.stats.rawValue { Stutter.stats(payload) }
            if kind == Proto.Kind.bridge.rawValue { Bridge.receive(payload) }
        }) {}
        Bridge.send = { [weak self] data in self?.control.send(data) }
        DiskLock.shared.show = { [weak self] in self?.showSettings(tab: 0) }
        _ = Media.shared

        let screens = Screens.current()
        var args: [String] = []
        for slot in 0..<Screens.count {
            let fallback = slot == Screens.builtIn ? Screens.builtInFallback : Screens.externalFallback
            let mode = screens[slot].map(Screens.mode) ?? fallback
            modes[slot] = mode
            args += ["--display", mode.arg + (screens[slot] == nil ? ",off" : "")]
        }
        if let t = trackpadSize { args += ["--touchpad", "\(t.width)x\(t.height)"] }
        let vmArgs = args + ["--control", control.path, "--display-service", display.name]
        if options.bundled {
            // Unpacking the image on first run takes a while; the screen is
            // already the guest's, black, meanwhile.
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                do {
                    try Bundled.prepareDisk()
                    let (net, sock) = try Bundled.startNetwork()
                    DispatchQueue.main.async {
                        self?.watchNetwork(net)
                        self?.startVM(Bundled.underlaydArguments(net: sock) + vmArgs)
                    }
                } catch {
                    DispatchQueue.main.async { self?.fail("\(error.localizedDescription)") }
                }
            }
        } else {
            startVM(options.passthrough + vmArgs)
        }
    }

    func startVM(_ arguments: [String]) {
        if let i = arguments.firstIndex(of: "--shader-log"), i + 1 < arguments.count {
            Stutter.shaderLog = URL(fileURLWithPath: arguments[i + 1])
        }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: options.underlayd)
        p.arguments = arguments
        p.terminationHandler = { [weak self] proc in
            NSLog("Underlay: underlayd exited with %d", proc.terminationStatus)
            DispatchQueue.main.async {
                guard let self else { return }
                self.webcamSocket = nil
                self.refreshWebcam()
                if self.restarting, !self.stopping {
                    self.restarting = false
                    self.reboot()
                } else if proc.terminationReason == .exit, proc.terminationStatus == Proto.resetExitCode,
                   !self.stopping {
                    self.reboot()
                } else if proc.terminationReason == .exit, proc.terminationStatus == Proto.diskInUseExitCode {
                    self.diskInUse()
                } else if !self.stopping, proc.terminationReason != .exit || proc.terminationStatus != 0 {
                    self.vmFailed(proc)
                } else {
                    self.vmGone()
                }
            }
        }
        if options.bundled {
            // What underlayd says goes beside the guest's console, for the
            // window shown when it stops by itself.
            let log = Bundled.underlaydLog
            try? FileManager.default.createDirectory(at: log.deletingLastPathComponent(), withIntermediateDirectories: true)
            FileManager.default.createFile(atPath: log.path, contents: nil)
            p.standardError = try? FileHandle(forWritingTo: log)
        }
        do { try p.run() } catch { fail("starting \(options.underlayd): \(error.localizedDescription)") }
        vm = p
        webcamSocket = arguments.firstIndex(of: "--webcam").flatMap { index in
            arguments.dropFirst(index + 1).first
        }
        settings?.model.cameraRelayAvailable = webcamSocket != nil
        refreshWebcam()
    }

    func refreshWebcam() {
        guard Machines.current.shareCamera == true, !stopping, !restarting,
              !sleep.manual, !macSleeping, macSessionActive, let vm, vm.isRunning, let webcamSocket,
              AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
            webcam.useEndpoint(nil)
            return
        }
        webcam.useEndpoint(WebcamEndpoint(path: webcamSocket, process: vm))
    }

    /// Tells the guest, through its agent, which part of each scanout the
    /// notch hides. A window (development) shows no notch.
    func sendNotches() {
        let screens = Screens.current()
        for slot in 0..<Screens.count {
            let n = options.windowed ? nil : screens[slot].flatMap(Screens.notch)
            control.send(Proto.notch(scanout: UInt32(slot), x: UInt32(n?.x ?? 0), y: 0,
                                     width: UInt32(n?.width ?? 0), height: UInt32(n?.height ?? 0)))
            if let n { NSLog("Underlay: scanout %d notch %dx%d at %d", slot, n.width, n.height, n.x) }
        }
    }

    /// Gives every present screen a window and tells the guest which
    /// scanouts have a display, at what mode.
    func syncScreens(initial: Bool = false) {
        let screens = Screens.current()
        var changes: [Proto.DisplayState] = []
        for slot in 0..<Screens.count {
            let screen = screens[slot]
            if let screen {
                let mode = Screens.mode(screen)
                if let w = windows[slot], w.screen != screen {
                    close(slot)
                }
                if windows[slot] == nil {
                    open(slot, on: screen)
                    if !initial || modes[slot] != mode {
                        changes.append(state(slot, mode, on: true))
                    }
                } else if modes[slot] != mode {
                    windows[slot]!.cover(screen)
                    changes.append(state(slot, mode, on: true))
                }
                modes[slot] = mode
                NSLog("Underlay: scanout %d on %@ at %@", slot, screen.localizedName, mode.arg)
            } else if windows[slot] != nil {
                close(slot)
                changes.append(state(slot, modes[slot]!, on: false))
                NSLog("Underlay: scanout %d disconnected", slot)
            }
        }
        if !changes.isEmpty {
            control.send(Proto.displays(changes))
            sendNotches()
        }
        guard !away else {
            // Screens that came while the settings show wait with the rest.
            windows.values.forEach { $0.orderOut(nil) }
            return
        }
        takeInput()
    }

    /// What shows is what gets the keys: while the guest's screens cover
    /// the Mac's, the app is the active one and a screen of the guest's its
    /// key window, with no click to make it so. A guest that comes up while
    /// another app is in front (a long first boot) takes over as its
    /// picture does.
    func takeInput() {
        guard !away, !windows.isEmpty, !NSApp.isHidden, !options.background else { return }
        // Not from under a window of the app's own that has them (an alert).
        if NSApp.keyWindow == nil, NSApp.modalWindow == nil {
            (windows.values.first { $0.screen == NSScreen.main } ?? windows.values.first)?.makeKeyAndOrderFront(nil)
        }
        windows.values.forEach { $0.makeFirstResponder($0.view) }
        if NSApp.isActive {
            takePointer()
        } else if !options.windowed {
            // Becoming active calls cameBack(), which takes the pointer.
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    /// The guest takes the pointer while Underlay is in front (not in a
    /// window, where the pointer has to be able to leave). The Mac's cursor
    /// waits out of sight (parkingPlace).
    /// Off the main thread: a picture is many frames, and the socket
    /// writes wait for the guest to take them.
    private let clipboardQueue = DispatchQueue(label: "clipboard")

    func sendClipboard() {
        let frames = clipboard.comingIn()
        guard !frames.isEmpty, let control else { return }
        clipboardQueue.async { frames.forEach(control.send) }
    }

    func takePointer() {
        // Not while the settings show: the pointer is macOS's then, whatever
        // else (a change of screens, the menu bar coming back) asks.
        guard !options.windowed, !away, !capture.on,
              let w = (NSApp.keyWindow as? ScreenWindow) ?? windows.values.first, let screen = w.screen else { return }
        capture.begin(park: globalPoint(parkingPlace(on: screen)))
        windows.values.forEach { $0.view.overlay.show(true); $0.view.refreshCursor() }
        // A cursor set as the app comes to the front can be lost: set it
        // again once activation has settled.
        for delay in [0.1, 0.5] {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                guard let self, self.capture.on else { return }
                self.windows.values.forEach { $0.view.refreshCursor() }
            }
        }
    }

    /// macOS takes the pointer back, its cursor where the guest's was.
    func releasePointer() {
        guard capture.on else { return }
        let latest = windows.values.max { $0.view.overlay.moved < $1.view.overlay.moved }
        let point = latest.flatMap { w in
            w.view.overlay.hotSpot().map { globalPoint(w.convertPoint(toScreen: w.view.convert($0, to: nil))) }
        }
        capture.end(at: point)
        windows.values.forEach { $0.view.overlay.show(false); $0.view.refreshCursor() }
    }

    /// AppKit's screen coordinates (origin bottom left of the first screen)
    /// to Quartz's (origin top left).
    /// Where the Mac's cursor waits while the guest has the pointer: behind
    /// the notch, where the panel has no pixels, so it cannot be seen even
    /// when macOS shows it again (hiding it is a count macOS also changes,
    /// and a cursor set while the app comes to the front can be dropped).
    /// Without a notch, on the right edge, the arrow pointing off screen.
    func parkingPlace(on screen: NSScreen) -> CGPoint {
        let f = screen.frame
        // From the areas' widths, as Screens.notch: their origins are not
        // reliably in screen coordinates.
        if screen.safeAreaInsets.top > 0, let left = screen.auxiliaryTopLeftArea,
           let right = screen.auxiliaryTopRightArea, f.width - left.width - right.width > 0 {
            return CGPoint(x: f.minX + left.width + (f.width - left.width - right.width) / 2, y: f.maxY - 1)
        }
        return CGPoint(x: f.maxX - 1, y: f.midY)
    }

    func globalPoint(_ p: CGPoint) -> CGPoint {
        CGPoint(x: p.x, y: (NSScreen.screens.first?.frame.height ?? 0) - p.y)
    }

    func state(_ slot: Int, _ m: ScreenMode, on: Bool) -> Proto.DisplayState {
        Proto.DisplayState(scanout: UInt32(slot), enabled: on, width: UInt32(m.width), height: UInt32(m.height),
                           refreshHz: UInt32(m.hz), widthMM: UInt16(m.widthMM), heightMM: UInt16(m.heightMM))
    }

    /// Every input report to the guest goes through here, so the frame trace
    /// can note when it left.
    func sendInput(_ device: UInt8, _ events: [Proto.Event]) {
        control.send(Proto.input(device, events))
        if device != Proto.keyboard { Stutter.input(at: uptimeNs(), scroll: scrolling(device, events)) }
        if display.trace.isOn { display.trace.input(device: device, sentNs: uptimeNs()) }
    }

    /// Whether a pointer report is of a scroll: a wheel's step, or the
    /// trackpad with two fingers or more on it. The guest redraws at each
    /// of those, which the frame statistics go by.
    private func scrolling(_ device: UInt8, _ events: [Proto.Event]) -> Bool {
        if device == Proto.touchpad {
            // BTN_TOOL_FINGER says one finger is down; the other tool keys
            // (DOUBLETAP 0x14d and on, QUINTTAP 0x148) say more are.
            for e in events where e.type == 1 && (e.code == 0x148 || (0x14d...0x14f).contains(e.code)) {
                fingersScrolling = e.value != 0
            }
            return fingersScrolling
        }
        // EV_REL: REL_HWHEEL 6, REL_WHEEL 8 and their high-resolution kin.
        return events.contains { $0.type == 2 && [6, 8, 11, 12].contains($0.code) }
    }

    func open(_ slot: Int, on screen: NSScreen) {
        let input = InputTranslator(scanout: slot) { [weak self] device, events in
            self?.sendInput(device, events)
        }
        let win = ScreenWindow(screen: screen, input: input, capture: capture, covering: !options.windowed)
        let pacer = Pacer(scanout: UInt32(slot), view: win.view) { [weak self] in self?.control.send($0) }
        pacers[slot] = pacer
        win.view.overlay.show(capture.on)
        display.setLayer(win.view.tiles, pacer: pacer, overlay: win.view.overlay, for: UInt32(slot))
        windows[slot] = win
        showHUD(slot)
        win.makeKeyAndOrderFront(nil)
    }

    /// The stutter figures over a screen, as the "hud" default says.
    func showHUD(_ slot: Int) {
        windows[slot]?.view.hud.show(UserDefaults.standard.bool(forKey: "hud")) { [weak self] in
            self?.pacers[slot]?.meter
        }
    }

    func close(_ slot: Int) {
        display.setLayer(nil, for: UInt32(slot))
        pacers.removeValue(forKey: slot)?.stop()
        windows[slot]?.close()
        windows[slot] = nil
    }

    func fail(_ msg: String) -> Never {
        FileHandle.standardError.write("Underlay: \(msg)\n".data(using: .utf8)!)
        NSLog("Underlay: %@", msg)
        network?.terminate()
        exit(1)
    }

    /// The app's own shortcuts, Ctrl-Opt-Cmd with: Q shuts the guest down
    /// and quits (again: stops it at once), H hides Underlay to get back to
    /// macOS, comma opens the settings, S suspends the guest, R restarts
    /// it, F shows or hides the stutter figures, T starts and ends a frame
    /// trace.
    func chord(_ e: NSEvent) -> Bool {
        guard e.modifierFlags.isSuperset(of: [.control, .option, .command]) else { return false }
        // The list of these has done its work, or was not wanted.
        escapeTimer?.invalidate()
        escapeTimer = nil
        let ours: Set<UInt16> = [0x0C, 0x04, 0x2B, 0x01, 0x0F, 0x03, 0x11]
        guard ours.contains(e.keyCode) else { return false }
        // A held chord repeats; one press is one act.
        guard !e.isARepeat else { return true }
        switch e.keyCode {
        case 0x0C:
            if stopping {
                NSLog("Underlay: stopping the guest at once")
                vm?.terminate()
            } else {
                stop()
            }
            hideEscape()
        case 0x04:
            hideEscape()
            NSApp.hide(nil)
        case 0x2B:
            showSettings()
        case 0x01:
            suspendGuest()
        case 0x0F:
            restartGuest()
        case 0x03:
            toggleHUD()
        case 0x11:
            toggleTrace()
        default:
            return false
        }
        return true
    }

    /// Keeps gvproxy running while the guest does: if it exits, a new one
    /// takes the same socket and the VM's network device reconnects to it.
    /// Gives up after a few quick failures in a row.
    func watchNetwork(_ net: Process, failures: Int = 0) {
        network = net
        let started = Date()
        net.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                guard let self, self.network === proc, !self.stopping, self.vm?.isRunning == true else { return }
                let quick = Date().timeIntervalSince(started) < 10
                let failures = quick ? failures + 1 : 0
                NSLog("Underlay: gvproxy exited with %d", proc.terminationStatus)
                guard failures < 5 else {
                    NSLog("Underlay: gvproxy keeps exiting; the guest has no network")
                    self.network = nil
                    return
                }
                DispatchQueue.global().asyncAfter(deadline: .now() + .seconds(failures)) { [weak self] in
                    guard let (net, _) = try? Bundled.startNetwork() else {
                        DispatchQueue.main.async { self?.network = nil }
                        NSLog("Underlay: could not restart gvproxy")
                        return
                    }
                    DispatchQueue.main.async {
                        guard let self, !self.stopping, self.vm?.isRunning == true else { net.terminate(); return }
                        self.watchNetwork(net, failures: failures)
                    }
                }
            }
        }
    }

    /// The guest reset itself: start it again in the same windows.
    func reboot() {
        NSLog("Underlay: the guest rebooted")
        windows.values.forEach { $0.view.setCursor(nil); $0.view.overlay.set(image: nil) }
        if network?.isRunning == true { network?.terminate() }
        network = nil
        boot()
    }

    func stop() {
        stopping = true
        restarting = false
        refreshWebcam()
        control.send(Proto.stop())
        // Give the guest time to power off, then make sure.
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in self?.vm?.terminate() }
    }

    /// Another Underlay is running the guest: bring it forward instead.
    func diskInUse() {
        let me = NSRunningApplication.current
        let other = NSRunningApplication.runningApplications(withBundleIdentifier: me.bundleIdentifier ?? "")
            .first { $0.processIdentifier != me.processIdentifier }
        if let other {
            other.activate()
        } else {
            NSApp.activate()
            let alert = NSAlert()
            alert.messageText = "The guest is already running"
            alert.informativeText = "Another program is using the guest's disk. Quit it, then open Underlay again."
            alert.runModal()
        }
        vmGone()
    }

    func startKeyTap() {
        let tap = KeyTap(target: { NSApp.keyWindow.flatMap { ($0 as? ScreenWindow)?.view } },
                         chord: { [weak self] in self?.chord($0) == true })
        if tap.start() {
            keyTap = tap
            NSLog("Underlay: system shortcuts go to the guest")
        } else {
            NSLog("Underlay: could not tap keys; system shortcuts stay with macOS")
        }
    }

    /// underlayd ended without the guest powering off: say so, with the
    /// end of its log, and offer to start the guest again.
    func vmFailed(_ proc: Process) {
        let how = proc.terminationReason == .exit ? "exit code \(proc.terminationStatus)" : "signal \(proc.terminationStatus)"
        NSLog("Underlay: the guest stopped by itself (%@)", how)
        hideEscape()
        releasePointer()
        NSApp.presentationOptions = []
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Linux stopped unexpectedly"
        var text = "The virtual machine ended with \(how). Its disk is as it was at that moment, like a computer that lost power."
        if options.bundled, let log = try? String(contentsOf: Bundled.underlaydLog, encoding: .utf8) {
            let tail = log.split(separator: "\n").suffix(6).joined(separator: "\n")
            if !tail.isEmpty { text += "\n\n" + tail }
        }
        alert.informativeText = text
        alert.addButton(withTitle: "Start Again")
        alert.addButton(withTitle: "Quit")
        if options.bundled { alert.addButton(withTitle: "Show Logs") }
        NSApp.activate()
        switch alert.runModal() {
        case .alertFirstButtonReturn:
            if !options.windowed, !away { NSApp.presentationOptions = App.guestPresentation }
            reboot()
        case .alertThirdButtonReturn:
            NSWorkspace.shared.activateFileViewerSelecting([Bundled.underlaydLog, Bundled.consoleLog])
            vmGone()
        default:
            vmGone()
        }
    }

    func vmGone() {
        if vm?.isRunning == true { vm?.terminate() }
        if network?.isRunning == true { network?.terminate() }
        NSApp.terminate(nil)
    }

    /// A click on the Dock's icon while the settings show: back to Linux.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if away { goToLinux() }
        return true
    }

    func applicationWillTerminate(_ note: Notification) {
        ImageBuild.cancel()
        openAgainAfterExit()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let vm, vm.isRunning else { return .terminateNow }
        stop()
        return .terminateCancel
    }
}

let options = Options.parse(CommandLine.arguments)
if options.bundled {
    // What the app says of itself, beside underlayd's and the console's
    // logs: opened from the Finder it has nowhere else to say it.
    let log = Bundled.underlaydLog.deletingLastPathComponent().appendingPathComponent("app.log")
    try? FileManager.default.createDirectory(at: log.deletingLastPathComponent(), withIntermediateDirectories: true)
    freopen(log.path, "w", stderr)
}
let app = NSApplication.shared
let delegate = App(options: options)
app.delegate = delegate
app.run()
