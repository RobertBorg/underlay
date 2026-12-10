// The app's own interface driven without a hand, for testing an install
// from a script. Off unless UNDERLAY_UI names a FIFO; each line written to
// it is one act:
//
//   onboard NAME PASSWORD [plasma|hyprland|gnome]
//                           fill in the first run's window and start
//   settings | linux | mac | suspend | restart | stop | keys
//   blink [fix]             the guest's windows away for three seconds
//   shot FILE               a picture of the main screen (screencapture)
//   snap DIR                each screen's newest frame and the guest's cursor, as PNGs
//
// UNDERLAY_ACCOUNT="NAME PASSWORD [DESKTOP]" beside it is the first run's
// answer without its window: the account a new disk's first boot makes.
import AppKit

final class Remote {
    init?(app: App) {
        let env = ProcessInfo.processInfo.environment
        guard let path = env["UNDERLAY_UI"] else { return nil }
        if let a = env["UNDERLAY_ACCOUNT"]?.split(separator: " ").map(String.init), a.count >= 2 {
            app.firstAccount = FirstAccount(name: a[0], password: a[1], autologin: true,
                                            desktop: a.count > 2 ? Desktop(name: a[2]) ?? .none : .none,
                                            host: a.count > 3 ? a[3] : "")
        }
        Thread.detachNewThread {
            while true {
                // Opening blocks until a writer comes; reading ends when it goes.
                guard let f = FileHandle(forReadingAtPath: path) else { sleep(1); continue }
                let text = String(data: f.readDataToEndOfFile(), encoding: .utf8) ?? ""
                for line in text.split(separator: "\n") {
                    let w = line.split(separator: " ").map(String.init)
                    DispatchQueue.main.async { [weak app] in app.map { Remote.act(w, $0) } }
                }
            }
        }
    }

    private static func act(_ w: [String], _ app: App) {
        NSLog("Underlay: remote: %@", w.first ?? "")
        switch w.first {
        case "onboard" where w.count >= 3:
            app.onboarding?.fill(name: w[1], password: w[2], desktop: w.count > 3 ? Desktop(name: w[3]) ?? .none : .none)
        case "settings": app.showSettings()
        case "linux": app.goToLinux()
        case "mac": NSApp.hide(nil)
        case "suspend": app.suspendGuest()
        case "restart": app.restartGuest()
        case "stop": app.stop()
        case "blink":
            // The guest's windows away and back, as the settings do it.
            app.windows.values.forEach { $0.orderOut(nil) }
            DispatchQueue.main.asyncAfter(deadline: .now() + 3) {
                app.windows.values.forEach { $0.orderFront(nil) }
                if w.count > 1 { app.pacers.forEach { slot, p in app.windows[slot].map { p.attach(to: $0.view) } } }
            }
        case "keys": app.escape == nil ? app.showEscape() : app.hideEscape()
        case "snap" where w.count == 2: app.display.snapshot(to: URL(fileURLWithPath: w[1]))
        case "hud": app.toggleHUD()
        case "focus":
            // Whether keys typed now would reach the guest.
            let key = NSApp.keyWindow as? ScreenWindow
            NSLog("Underlay: focus: app active %d, key window the guest's %d, its view first responder %d",
                  NSApp.isActive ? 1 : 0, key != nil ? 1 : 0, key.map { $0.firstResponder === $0.view } == true ? 1 : 0)
        case "window" where w.count == 2:
            // The guest's window alone, as it is on the Mac's screen: the
            // app's own layers over the guest's picture included.
            guard let win = app.windows.values.first else { break }
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            p.arguments = ["-x", "-o", "-l", String(win.windowNumber), w[1]]
            try? p.run()
        case "shot" where w.count == 2:
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            p.arguments = ["-x", "-m", w[1]]
            try? p.run()
        default: break
        }
    }
}
