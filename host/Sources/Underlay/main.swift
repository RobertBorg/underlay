// Underlay: runs underlayd and is the guest's screen, keyboard and pointer.
//
//   Underlay --underlayd PATH -- [underlayd arguments...]
//
// Displays, the control socket and the display channel are added to
// underlayd's arguments here. Ctrl+Option+Command+Q stops the guest.
import AppKit

struct Options {
    var underlayd = ""
    var passthrough: [String] = []
    var windowed = false

    static func parse(_ args: [String]) -> Options {
        var o = Options()
        var it = args.dropFirst().makeIterator()
        while let a = it.next() {
            switch a {
            case "--underlayd": o.underlayd = it.next() ?? ""
            case "--windowed": o.windowed = true
            case "--": while let r = it.next() { o.passthrough.append(r) }
            default:
                FileHandle.standardError.write("unknown argument \(a)\n".data(using: .utf8)!)
                exit(2)
            }
        }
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
    var control: Control!
    var display: DisplayChannel!
    var frames = 0
    let framesLock = NSLock()
    var usr1: DispatchSourceSignal?
    var usr2: DispatchSourceSignal?
    var term: DispatchSourceSignal?

    init(options: Options) { self.options = options }

    func applicationDidFinishLaunching(_ note: Notification) {
        do {
            control = try Control()
            display = try DisplayChannel()
        } catch {
            fail("\(error.localizedDescription)")
        }
        display.onFrame = { [weak self] _, _, _, _ in
            guard let self else { return }
            framesLock.lock(); frames += 1; framesLock.unlock()
        }

        let screens = Screens.current()
        var args: [String] = []
        for slot in 0..<Screens.count {
            let fallback = slot == Screens.builtIn ? Screens.builtInFallback : Screens.externalFallback
            let mode = screens[slot].map(Screens.mode) ?? fallback
            modes[slot] = mode
            args += ["--display", mode.arg + (screens[slot] == nil ? ",off" : "")]
        }

        control.serve { [weak self] in
            DispatchQueue.main.async { self?.vmGone() }
        }
        display.start()

        let p = Process()
        p.executableURL = URL(fileURLWithPath: options.underlayd)
        p.arguments = options.passthrough + args + ["--control", control.path, "--display-service", display.name]
        p.terminationHandler = { [weak self] proc in
            NSLog("Underlay: underlayd exited with %d", proc.terminationStatus)
            DispatchQueue.main.async { self?.vmGone() }
        }
        do { try p.run() } catch { fail("starting \(options.underlayd): \(error.localizedDescription)") }
        vm = p

        NSApp.setActivationPolicy(.regular)
        if !options.windowed {
            // Nothing of macOS shows while the guest is in front.
            NSApp.presentationOptions = [.hideDock, .hideMenuBar]
        }
        NSApp.activate()
        syncScreens(initial: true)
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification,
                                               object: nil, queue: .main) { [weak self] _ in self?.syncScreens() }

        NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in
            if e.keyCode == 0x0C, e.modifierFlags.isSuperset(of: [.control, .option, .command]) {
                self?.stop()
                return nil
            }
            return e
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
        usr2.setEventHandler { [weak self] in
            guard let self else { return }
            display.trace.toggle(views: windows.mapValues { $0.view })
        }
        usr2.resume()
        self.usr2 = usr2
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
        if !changes.isEmpty { control.send(Proto.displays(changes)) }
        windows.values.first { $0.screen == NSScreen.main }?.makeKey()
    }

    func state(_ slot: Int, _ m: ScreenMode, on: Bool) -> Proto.DisplayState {
        Proto.DisplayState(scanout: UInt32(slot), enabled: on, width: UInt32(m.width), height: UInt32(m.height),
                           refreshHz: UInt32(m.hz), widthMM: UInt16(m.widthMM), heightMM: UInt16(m.heightMM))
    }

    func open(_ slot: Int, on screen: NSScreen) {
        let input = InputTranslator(scanout: slot) { [weak self] device, events in
            self?.control.send(Proto.input(device, events))
        }
        let win = ScreenWindow(screen: screen, input: input, covering: !options.windowed)
        let pacer = Pacer(scanout: UInt32(slot), view: win.view) { [weak self] in self?.control.send($0) }
        pacers[slot] = pacer
        display.setLayer(win.view.layer!, pacer: pacer, for: UInt32(slot))
        windows[slot] = win
        win.makeKeyAndOrderFront(nil)
    }

    func close(_ slot: Int) {
        display.setLayer(nil, for: UInt32(slot))
        pacers.removeValue(forKey: slot)?.stop()
        windows[slot]?.close()
        windows[slot] = nil
    }

    func fail(_ msg: String) -> Never {
        FileHandle.standardError.write("Underlay: \(msg)\n".data(using: .utf8)!)
        exit(1)
    }

    func stop() {
        control.send(Proto.stop())
        // Give the guest time to power off, then make sure.
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in self?.vm?.terminate() }
    }

    func vmGone() {
        if vm?.isRunning == true { vm?.terminate() }
        NSApp.terminate(nil)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let vm, vm.isRunning else { return .terminateNow }
        stop()
        return .terminateCancel
    }
}

let options = Options.parse(CommandLine.arguments)
let app = NSApplication.shared
let delegate = App(options: options)
app.delegate = delegate
app.run()
