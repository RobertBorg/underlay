// Pictures of the app's own windows, for looking at the interface without
// clicking through it:
//
//   Underlay --ui-snapshots DIR
//
// shows each page of the first run, each tab of the settings and the list
// of keys in turn, has screencapture take the window, and exits. No guest
// runs. Needs the Screen Recording permission for whatever started it.
import AppKit

enum Snapshots {
    private static var keep: [AnyObject] = []

    static func run(to dir: URL) {
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        NSApp.setActivationPolicy(.accessory)
        let onboarding = Onboarding(prepare: nil) { _ in }
        let settings = SettingsWindow()
        settings.model.booted = MachineSettings(cpus: 2)
        let backdrop = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 760, height: 260),
                                styleMask: [.borderless], backing: .buffered, defer: false)
        backdrop.backgroundColor = .darkGray
        keep = [onboarding, settings, backdrop]

        var steps: [(String, () -> Int)] = []
        for page in 0...6 {
            steps.append(("onboarding-\(page)", {
                onboarding.show(page: page)
                return onboarding.windowNumber
            }))
        }
        for tab in 0...4 {
            steps.append(("settings-\(tab)", {
                settings.model.tab = tab
                settings.window.orderBack(nil)
                return settings.window.windowNumber
            }))
        }
        steps.append(("keys", {
            backdrop.orderFront(nil)
            let overlay = EscapeOverlay(over: backdrop, stopping: false)
            keep.append(overlay)
            return overlay.windowNumber
        }))

        func take(_ i: Int) {
            guard i < steps.count else { exit(0) }
            let window = steps[i].1()
            // Off every screen: nothing shows while the pictures are taken.
            NSApp.windows.forEach { $0.setFrameOrigin(NSPoint(x: -20000, y: -20000)) }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.7) {
                let p = Process()
                p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
                p.arguments = ["-x", "-o", "-l", String(window), dir.appendingPathComponent(steps[i].0 + ".png").path]
                try? p.run()
                p.waitUntilExit()
                take(i + 1)
            }
        }
        take(0)
    }
}
