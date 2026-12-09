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
    var windows: [ScreenWindow] = []
    var vm: Process?
    var control: Control!
    var display: DisplayChannel!
    var frames = 0
    let framesLock = NSLock()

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

        // The main screen first: it is scanout 0.
        var modes: [String] = []
        for (i, screen) in NSScreen.screens.enumerated() {
            let scale = screen.backingScaleFactor
            let w = Int(screen.frame.width * scale), h = Int(screen.frame.height * scale)
            let hz = max(screen.maximumFramesPerSecond, 60)
            modes.append("\(w)x\(h)@\(hz)")
            let input = InputTranslator(scanout: i) { [weak self] device, events in
                self?.control.send(Proto.input(device, events))
            }
            let win = ScreenWindow(screen: screen, input: input)
            display.setLayer(win.view.layer!, for: UInt32(i))
            windows.append(win)
            NSLog("Underlay: scanout %d on %@ at %dx%d@%d", i, screen.localizedName, w, h, hz)
        }

        control.serve { [weak self] in
            DispatchQueue.main.async { self?.vmGone() }
        }
        display.start()

        let p = Process()
        p.executableURL = URL(fileURLWithPath: options.underlayd)
        p.arguments = options.passthrough + modes.flatMap { ["--display", $0] }
            + ["--control", control.path, "--display-service", display.name]
        p.terminationHandler = { [weak self] proc in
            NSLog("Underlay: underlayd exited with %d", proc.terminationStatus)
            DispatchQueue.main.async { self?.vmGone() }
        }
        do { try p.run() } catch { fail("starting \(options.underlayd): \(error.localizedDescription)") }
        vm = p

        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        for w in windows {
            w.makeKeyAndOrderFront(nil)
            if !options.windowed { w.toggleFullScreen(nil) }
        }
        windows.first?.makeKey()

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
    }
    var usr1: DispatchSourceSignal?
    var term: DispatchSourceSignal?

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
