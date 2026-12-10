// The first run: before the guest's first boot, a window that says what
// Underlay is, asks for the Linux account (which the agent hands to the
// guest's first-boot service, so nothing is typed on a console), offers the
// two permissions the app can use, and names the keys that stay with the
// app. Shown when there is no disk yet; `--onboarding` shows it in a
// development run.
import AppKit
import AVFoundation

struct FirstAccount {
    let name: String
    let password: String
    let autologin: Bool

    /// The rules useradd and the guest's firstboot hold a name to.
    static func nameProblem(_ n: String) -> String? {
        if n.isEmpty { return "" }
        guard n.count <= 32, let first = n.unicodeScalars.first,
              CharacterSet.lowercaseLetters.contains(first) || first == "_",
              n.unicodeScalars.allSatisfy({ ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-" || $0 == "_" })
        else { return "Lower-case letters, digits, - and _, starting with a letter." }
        let taken = ["root", "bin", "daemon", "mail", "ftp", "http", "nobody", "dbus", "polkitd", "alpm", "git", "avahi"]
        if taken.contains(n) || n.hasPrefix("systemd-") { return "\(n) is one of the system's own." }
        return nil
    }
}

final class Onboarding: NSObject, NSWindowDelegate {
    private let window: NSWindow
    private let done: (FirstAccount) -> Void
    private var page = 0
    private let body = NSStackView()
    private let back = NSButton(title: "Back", target: nil, action: nil)
    private let next = NSButton(title: "Continue", target: nil, action: nil)
    private var timer: Timer?

    private let name = NSTextField()
    private let password = NSSecureTextField()
    private let again = NSSecureTextField()
    private let autologin = NSButton(checkboxWithTitle: "Log in automatically", target: nil, action: nil)
    private let problem = NSTextField(labelWithString: "")
    private let accessState = NSTextField(labelWithString: "")
    private let micState = NSTextField(labelWithString: "")

    init(done: @escaping (FirstAccount) -> Void) {
        self.done = done
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 440),
                          styleMask: [.titled, .closable], backing: .buffered, defer: false)
        super.init()
        window.title = "Underlay"
        window.isReleasedWhenClosed = false
        window.delegate = self

        body.orientation = .vertical
        body.alignment = .leading
        body.spacing = 14
        body.translatesAutoresizingMaskIntoConstraints = false
        back.target = self
        back.action = #selector(goBack)
        back.bezelStyle = .rounded
        next.target = self
        next.action = #selector(goNext)
        next.bezelStyle = .rounded
        next.keyEquivalent = "\r"
        let buttons = NSStackView(views: [back, next])
        buttons.translatesAutoresizingMaskIntoConstraints = false

        let content = window.contentView!
        content.addSubview(body)
        content.addSubview(buttons)
        NSLayoutConstraint.activate([
            body.topAnchor.constraint(equalTo: content.topAnchor, constant: 36),
            body.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 40),
            body.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -40),
            buttons.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -24),
            buttons.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -20),
        ])

        for f in [name, password, again] {
            f.delegate = self
            f.widthAnchor.constraint(equalToConstant: 280).isActive = true
        }
        name.placeholderString = "name"
        name.stringValue = FirstAccount.nameProblem(NSUserName()) == nil ? NSUserName() : ""
        password.placeholderString = "password"
        again.placeholderString = "password again"
        autologin.state = .on
        problem.textColor = .systemRed
        show()
    }

    func start() {
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    /// Closing the window rather than starting quits: there is nothing to
    /// run yet.
    func windowWillClose(_ notification: Notification) {
        NSApp.terminate(nil)
    }

    @objc private func goBack() {
        page = max(0, page - 1)
        show()
    }

    @objc private func goNext() {
        guard page < 3 else {
            timer?.invalidate()
            timer = nil
            let account = FirstAccount(name: name.stringValue, password: password.stringValue,
                                       autologin: autologin.state == .on)
            password.stringValue = ""
            again.stringValue = ""
            window.delegate = nil
            window.close()
            done(account)
            return
        }
        page += 1
        show()
    }

    private func show() {
        body.arrangedSubviews.forEach { $0.removeFromSuperview() }
        timer?.invalidate()
        timer = nil
        back.isHidden = page == 0
        next.title = page == 3 ? "Start Linux" : "Continue"
        switch page {
        case 0:
            add(title("Welcome to Underlay"))
            add(text("""
            Underlay runs Arch Linux ARM on your Mac, full screen, with the Mac's \
            graphics, trackpad, sound, microphone and clipboard.

            Linux keeps its disk in your Library, in Application Support. The \
            first start unpacks it, which takes a minute.
            """))
        case 1:
            add(title("Your Linux account"))
            add(text("""
            This is the account you will use in Linux. It can use sudo; root has \
            no password of its own.
            """))
            add(row("Name", name))
            add(row("Password", password))
            add(row("Again", again))
            add(autologin)
            add(text("""
            Your Mac asked for your password when you logged in, so Linux need \
            not ask again at start. sudo still asks.
            """, small: true))
            add(problem)
            check()
            window.makeFirstResponder(name.stringValue.isEmpty ? name : password)
        case 2:
            add(title("Permissions"))
            add(text("Both are optional, and can be changed later in System Settings, Privacy & Security."))
            add(permission("Keyboard shortcuts", """
            Lets Cmd-Tab, Cmd-Space and Mission Control's keys reach Linux \
            instead of macOS. macOS calls this Accessibility.
            """, state: accessState, action: #selector(allowAccessibility)))
            add(permission("Microphone", """
            For Linux apps that record. macOS asks the first time one does; \
            allowing it now saves the interruption.
            """, state: micState, action: #selector(allowMicrophone)))
            refreshPermissions()
            timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
                self?.refreshPermissions()
            }
        default:
            add(title("Getting started"))
            add(text("""
            Every key goes to Linux, Cmd-Q too. Three stay with the app:

                Ctrl-Option-Cmd-H    back to macOS
                Ctrl-Option-Cmd-Q    shut Linux down and quit
                Ctrl-Option-Cmd-F    frame rate and stutter

            Linux starts without a desktop, which is yours to choose. For \
            Hyprland, for instance, log in and run

                sudo pacman -S hyprland kitty
                start-hyprland

            Underlay's own packages update with the rest: sudo pacman -Syu.
            """, mono: true))
        }
    }

    private func add(_ v: NSView) { body.addArrangedSubview(v) }

    private func title(_ s: String) -> NSView {
        let t = NSTextField(labelWithString: s)
        t.font = .systemFont(ofSize: 22, weight: .semibold)
        return t
    }

    private func text(_ s: String, small: Bool = false, mono: Bool = false) -> NSView {
        let t = NSTextField(wrappingLabelWithString: s)
        t.font = mono ? .monospacedSystemFont(ofSize: 12, weight: .regular)
            : .systemFont(ofSize: small ? NSFont.smallSystemFontSize : NSFont.systemFontSize)
        if small { t.textColor = .secondaryLabelColor }
        t.preferredMaxLayoutWidth = 520
        return t
    }

    private func row(_ label: String, _ field: NSView) -> NSView {
        let l = NSTextField(labelWithString: label)
        l.alignment = .right
        l.widthAnchor.constraint(equalToConstant: 80).isActive = true
        return NSStackView(views: [l, field])
    }

    private func permission(_ name: String, _ why: String, state: NSTextField, action: Selector) -> NSView {
        let t = NSTextField(labelWithString: name)
        t.font = .boldSystemFont(ofSize: NSFont.systemFontSize)
        let allow = NSButton(title: "Allow…", target: self, action: action)
        allow.bezelStyle = .rounded
        let head = NSStackView(views: [t, state, allow])
        let col = NSStackView(views: [head, text(why, small: true)])
        col.orientation = .vertical
        col.alignment = .leading
        col.spacing = 4
        return col
    }

    private func refreshPermissions() {
        accessState.stringValue = AXIsProcessTrusted() ? "✓ allowed" : ""
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: micState.stringValue = "✓ allowed"
        case .denied, .restricted: micState.stringValue = "not allowed"
        default: micState.stringValue = ""
        }
    }

    @objc private func allowAccessibility() {
        // Opens System Settings at the list, with the app added to it.
        UserDefaults.standard.set(true, forKey: "askedAccessibility")
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(options)
    }

    @objc private func allowMicrophone() {
        AVCaptureDevice.requestAccess(for: .audio) { [weak self] _ in
            DispatchQueue.main.async { self?.refreshPermissions() }
        }
    }

    /// Continue only with a name the guest takes and the password twice.
    private func check() {
        guard page == 1 else { return }
        var why = FirstAccount.nameProblem(name.stringValue)
        if why == nil {
            if password.stringValue.isEmpty {
                why = ""
            } else if password.stringValue.contains(where: \.isNewline) {
                why = "The password cannot have a line break."
            } else if password.stringValue != again.stringValue {
                why = again.stringValue.isEmpty ? "" : "The passwords differ."
            }
        }
        problem.stringValue = why ?? ""
        next.isEnabled = why == nil
    }
}

extension Onboarding: NSTextFieldDelegate {
    func controlTextDidChange(_ obj: Notification) { check() }
}
