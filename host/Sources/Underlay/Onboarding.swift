// The first run: before the guest's first boot, a window that says what
// Underlay is, asks for the Linux account (which the agent hands to the
// guest's first-boot service, so nothing is typed on a console), walks
// through the two permissions the app can use, asks what of the Mac's to
// share, names the keys that stay with the app, and then makes the disk
// where its progress can be seen. Shown when there is no disk yet;
// `--onboarding` shows it in a development run.
import AppKit
import AVFoundation
import SwiftUI

struct FirstAccount {
    let name: String
    let password: String
    let autologin: Bool
    let desktop: Desktop
    /// The guest's host name; empty leaves the image's.
    var host = ""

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

/// What the guest sets itself up with on its first boot (setup-desktop in
/// the guest package); the raw values are the protocol's.
enum Desktop: UInt8, CaseIterable {
    case plasma = 2, hyprland = 1, gnome = 3, none = 0

    var title: String {
        switch self {
        case .plasma: "KDE Plasma"
        case .hyprland: "Hyprland"
        case .gnome: "GNOME"
        case .none: "None"
        }
    }

    var line: String {
        switch self {
        case .plasma: "A full desktop: panel, windows, settings for everything."
        case .hyprland: "Tiling and keyboard first, with a bar, a launcher and a terminal."
        case .gnome: "Quiet and simple, made around the trackpad."
        case .none: "The console, as Arch installs. Add what you like with pacman."
        }
    }

    init?(name: String) {
        guard let d = Desktop.allCases.first(where: { "\($0)" == name }) else { return nil }
        self = d
    }
}

final class OnboardingModel: ObservableObject {
    static let steps = ["Welcome", "Account", "Desktop", "Permissions", "Sharing", "Keys"]
    static let setup = 6

    @Published var page = 0
    @Published var name = FirstAccount.nameProblem(NSUserName()) == nil ? NSUserName() : ""
    @Published var password = ""
    @Published var again = ""
    @Published var autologin = true
    @Published var desktop = Desktop.plasma

    @Published var keysAllowed = Permissions.keys
    @Published var microphone = AVCaptureDevice.authorizationStatus(for: .audio)
    /// The Accessibility list was opened from here: say what to do there,
    /// and come forward again when it is done.
    @Published var askedKeys = false

    @Published var shareHome = false
    @Published var folders: [URL] = []
    @Published var readOnly = false
    @Published var clipboard = true

    @Published var progress = 0.0
    @Published var status = "Getting ready"
    @Published var failure: String?
    /// Sets up again after a failure.
    var retry: (() -> Void)?
    /// Whether the system comes from the network (ImageBuild) and not from
    /// the bundle.
    let downloads = !FileManager.default.fileExists(atPath: Bundled.packedImage.path) && ImageBuild.available

    var onStart: () -> Void = {}
    var onReturn: () -> Void = {}

    /// Why the account will not do; "" when it is only unfinished.
    var accountProblem: String? {
        if let why = FirstAccount.nameProblem(name) { return why }
        if password.isEmpty { return "" }
        if password.contains(where: \.isNewline) { return "The password cannot have a line break." }
        if password != again { return again.isEmpty ? "" : "The passwords differ." }
        return nil
    }

    var canContinue: Bool { page != 1 || accountProblem == nil }

    var shared: [(path: String, mount: String)] {
        var taken: [String] = []
        let urls = (shareHome ? [FileManager.default.homeDirectoryForCurrentUser] : []) + folders
        return urls.map { url in
            let n = SharedFolder.name(for: url.path, taken: taken)
            taken.append(n)
            return ((url.path as NSString).abbreviatingWithTildeInPath, "/mnt/mac/\(n)")
        }
    }

    func next() {
        guard canContinue else { return }
        page += 1
        if page == Self.setup { onStart() }
    }

    func refresh() {
        let mic = AVCaptureDevice.authorizationStatus(for: .audio)
        if mic != microphone { microphone = mic }
        let keys = Permissions.keys
        guard keys != keysAllowed else { return }
        keysAllowed = keys
        if keys, askedKeys {
            // Back from System Settings with the switch on.
            askedKeys = false
            onReturn()
        }
    }
}

final class Onboarding: NSObject, NSWindowDelegate {
    /// Makes the disk, reporting how far it is (0 to 1) and what it is
    /// doing, off the main thread.
    typealias Prepare = (@escaping (Double, String) -> Void) throws -> Void

    private let window: NSWindow
    private let prepare: Prepare?
    private let done: (FirstAccount) -> Void
    private let model = OnboardingModel()

    init(prepare: Prepare?, done: @escaping (FirstAccount) -> Void) {
        self.prepare = prepare
        self.done = done
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 620, height: 500),
                          styleMask: [.titled, .closable, .fullSizeContentView], backing: .buffered, defer: false)
        super.init()
        window.title = "Underlay"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.delegate = self
        // The window keeps its size; the view fills it, title bar included.
        let host = NSHostingController(rootView: OnboardingView(model: model, window: window))
        host.sizingOptions = []
        window.contentViewController = host
        window.setContentSize(NSSize(width: 620, height: 500))
        model.onStart = { [weak self] in self?.setUp() }
        model.onReturn = { [weak self] in
            NSApp.activate()
            self?.window.makeKeyAndOrderFront(nil)
        }
        if prepare == nil { model.status = "Starting Linux" }
    }

    /// For Snapshots.swift: one page, as it first shows.
    var windowNumber: Int { window.windowNumber }
    func show(page n: Int) {
        model.page = n
        if !window.isVisible { window.orderBack(nil) }
    }

    /// For Remote.swift: the account given, every other page as it comes.
    func fill(name n: String, password p: String, desktop d: Desktop) {
        model.desktop = d
        model.name = n
        model.password = p
        model.again = p
        model.page = OnboardingModel.setup
        setUp()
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

    /// Keeps what was chosen, unpacks the disk, and hands over to the guest.
    private func setUp() {
        if model.shareHome {
            Config.share(FileManager.default.homeDirectoryForCurrentUser, readOnly: model.readOnly)
        }
        for f in model.folders { Config.share(f, readOnly: model.readOnly) }
        Config.clipboardToLinux = model.clipboard
        Config.clipboardToMac = model.clipboard

        let account = FirstAccount(name: model.name, password: model.password, autologin: model.autologin,
                                   desktop: model.desktop)
        model.password = ""
        model.again = ""
        let finish = { [self] in
            model.progress = 1
            model.status = "Starting Linux"
            window.delegate = nil
            window.close()
            done(account)
        }
        guard let prepare else { return finish() }
        model.failure = nil
        model.retry = { [weak self] in self?.setUp() }
        var shown = ""
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            do {
                try prepare { fraction, status in
                    // A report per megabyte; the window needs one per change.
                    let text = "\(Int(fraction * 100)) \(status)"
                    guard text != shown else { return }
                    shown = text
                    DispatchQueue.main.async { [self] in
                        model.progress = fraction
                        model.status = status
                    }
                }
                DispatchQueue.main.async(execute: finish)
            } catch {
                DispatchQueue.main.async { [self] in model.failure = error.localizedDescription }
            }
        }
    }
}

// MARK: The window
//
// One quiet column: a title, a line under it, what the page asks, and one
// button that matters. The system's own controls and colours; the accent
// only where something is on or done.

private struct OnboardingView: View {
    @ObservedObject var model: OnboardingModel
    let window: NSWindow
    private let tick = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    var body: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                switch model.page {
                case 0: Welcome()
                case 1: Account(model: model)
                case 2: DesktopPage(model: model)
                case 3: PermissionsPage(model: model)
                case 4: Sharing(model: model, window: window)
                case 5: Keys()
                default: SetUp(model: model)
                }
            }
            .frame(width: 420, alignment: .leading)
            .frame(maxHeight: .infinity, alignment: model.page == 0 || model.page == OnboardingModel.setup ? .center : .top)
            .padding(.top, model.page == 0 || model.page == OnboardingModel.setup ? 0 : 56)
            if model.page < OnboardingModel.setup {
                ZStack {
                    HStack(spacing: 7) {
                        ForEach(0..<OnboardingModel.steps.count, id: \.self) { i in
                            Circle().fill(i == model.page ? Color.primary.opacity(0.55) : Color.primary.opacity(0.14))
                                .frame(width: 6, height: 6)
                        }
                    }
                    HStack {
                        if model.page > 0 {
                            Button("Back") { model.page -= 1 }.buttonStyle(.plain).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(model.page == OnboardingModel.setup - 1 ? "Start Linux" : "Continue") { model.next() }
                            .buttonStyle(.borderedProminent).controlSize(.large)
                            .keyboardShortcut(.defaultAction)
                            .disabled(!model.canContinue)
                    }
                }
                .padding(.horizontal, 28).padding(.bottom, 24)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.background)
        .tint(Brand.accent)
        .ignoresSafeArea()
        .onReceive(tick) { _ in model.refresh() }
    }
}

private struct Heading: View {
    let title: String
    let lead: String

    init(_ title: String, _ lead: String) {
        self.title = title
        self.lead = lead
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.system(size: 22, weight: .semibold))
            Text(lead).font(.system(size: 13)).foregroundStyle(.secondary).lineSpacing(2)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.bottom, 26)
    }
}

/// Rows that belong together, with hairlines between them and nothing
/// around them.
private struct Rows<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Color.primary.opacity(0.04)))
    }
}

private struct Hairline: View {
    var body: some View { Divider().opacity(0.6).padding(.leading, 14) }
}

private struct Welcome: View {
    var body: some View {
        VStack(spacing: 0) {
            Mark(size: 112)
            Text("Underlay").font(.system(size: 28, weight: .semibold)).padding(.top, 18)
            Text("Arch Linux on your Mac, full screen,\nas if it were installed on it.")
                .font(.system(size: 14)).foregroundStyle(.secondary).multilineTextAlignment(.center).lineSpacing(3)
                .padding(.top, 8)
            Text("A few questions first. Nothing of your Mac's is shared unless you say so.")
                .font(.system(size: 12)).foregroundStyle(.tertiary).multilineTextAlignment(.center)
                .padding(.top, 28)
        }
        .frame(maxWidth: .infinity)
    }
}

private struct Account: View {
    @ObservedObject var model: OnboardingModel
    @FocusState private var focus: Int?

    private func field(_ label: String, @ViewBuilder _ control: () -> some View) -> some View {
        HStack {
            Text(label).font(.system(size: 13)).foregroundStyle(.secondary).frame(width: 92, alignment: .leading)
            control().textFieldStyle(.plain).font(.system(size: 13))
        }
        .padding(.horizontal, 14).padding(.vertical, 11)
    }

    var body: some View {
        Heading("Your Linux account", "It can use sudo. Root has no password of its own.")
        Rows {
            field("Name") { TextField("", text: $model.name).focused($focus, equals: 0) }
            Hairline()
            field("Password") { SecureField("", text: $model.password).focused($focus, equals: 1) }
            Hairline()
            field("Once more") { SecureField("", text: $model.again).focused($focus, equals: 2) }
        }
        Text(model.accountProblem ?? "").font(.system(size: 12)).foregroundStyle(.red).frame(height: 16).padding(.top, 6)
        Toggle(isOn: $model.autologin) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Log in automatically").font(.system(size: 13))
                Text("Your Mac asked for your password already. sudo still asks.")
                    .font(.system(size: 12)).foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .toggleStyle(.switch).controlSize(.small).padding(.top, 10)
        .onAppear { focus = model.name.isEmpty ? 0 : 1 }
    }
}

private struct DesktopPage: View {
    @ObservedObject var model: OnboardingModel

    var body: some View {
        Heading("Your desktop", "Set up for you with sound, network and a browser, and a starting configuration that is yours to change.")
        Rows {
            ForEach(Array(Desktop.allCases.enumerated()), id: \.element) { i, d in
                if i > 0 { Hairline() }
                Button { model.desktop = d } label: {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(d.title).font(.system(size: 13, weight: .medium))
                            Text(d.line).font(.system(size: 12)).foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "checkmark").font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(Brand.accent).opacity(model.desktop == d ? 1 : 0)
                    }
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        Text(model.desktop == .none
             ? "Nothing more is downloaded."
             : "Downloaded from Arch's repositories when Linux first starts: a gigabyte or two, a few minutes.")
            .font(.system(size: 12)).foregroundStyle(.tertiary).padding(.top, 12)
            .fixedSize(horizontal: false, vertical: true)
    }
}

private struct PermissionsPage: View {
    @ObservedObject var model: OnboardingModel

    private func row(_ title: String, _ text: String, allowed: Bool, button: String,
                     action: @escaping () -> Void) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.system(size: 13, weight: .medium))
                Text(text).font(.system(size: 12)).foregroundStyle(.secondary).lineSpacing(1)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            if allowed {
                Image(systemName: "checkmark.circle.fill").font(.system(size: 17)).foregroundStyle(Brand.accent)
            } else {
                Button(button, action: action).controlSize(.small)
            }
        }
        .padding(14)
    }

    var body: some View {
        Heading("Permissions", "macOS asks before an app may do these. Both are optional.")
        Rows {
            row("System shortcuts",
                "⌘Tab, ⌘Space and Mission Control's keys go to Linux. macOS calls this Accessibility.",
                allowed: model.keysAllowed, button: "Allow") {
                model.askedKeys = true
                Permissions.askKeys()
            }
            if model.askedKeys && !model.keysAllowed {
                VStack(alignment: .leading, spacing: 5) {
                    step(1, "In the question macOS shows, choose Open System Settings.")
                    step(2, "Turn on the switch beside Underlay. It is off, even if it was on for an earlier copy.")
                    step(3, "Come back. This page notices by itself.")
                }
                .padding(.horizontal, 14).padding(.bottom, 14)
            }
            Hairline()
            row("Microphone", "For Linux apps that record.",
                allowed: model.microphone == .authorized,
                button: model.microphone == .notDetermined ? "Allow" : "Open Settings") {
                if model.microphone == .notDetermined {
                    AVCaptureDevice.requestAccess(for: .audio) { _ in DispatchQueue.main.async { model.refresh() } }
                } else {
                    Permissions.openMicrophoneSettings()
                }
            }
        }
        Text("macOS may ask later about devices on your local network, and before Linux first reads Desktop, Documents or Downloads in a folder you share.")
            .font(.system(size: 11)).foregroundStyle(.tertiary).lineSpacing(2).fixedSize(horizontal: false, vertical: true)
            .padding(.top, 14)
    }

    private func step(_ n: Int, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text("\(n)").font(.system(size: 11, weight: .semibold)).foregroundStyle(.secondary).frame(width: 12)
            Text(text).font(.system(size: 12)).fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct Sharing: View {
    @ObservedObject var model: OnboardingModel
    let window: NSWindow

    var body: some View {
        Heading("Sharing", "Linux sees none of your Mac's files unless you share a folder.")
        Rows {
            Toggle(isOn: $model.shareHome) {
                Text("Home folder").font(.system(size: 13)).frame(maxWidth: .infinity, alignment: .leading)
            }
            .toggleStyle(.switch).controlSize(.small).padding(.horizontal, 14).padding(.vertical, 11)
            ForEach(model.shared, id: \.path) { s in
                Hairline()
                HStack {
                    Text(s.path).font(.system(size: 12))
                    Spacer()
                    Text(s.mount).font(.system(size: 11, design: .monospaced)).foregroundStyle(.secondary)
                }
                .padding(.horizontal, 14).padding(.vertical, 9)
            }
            Hairline()
            HStack {
                Button("Add a folder…") { choose() }.buttonStyle(.plain).foregroundStyle(Brand.accent)
                    .font(.system(size: 13))
                Spacer()
                if !model.shared.isEmpty {
                    Toggle("Read only", isOn: $model.readOnly).toggleStyle(.checkbox).controlSize(.small)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 11)
        }
        Rows {
            Toggle(isOn: $model.clipboard) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Clipboard").font(.system(size: 13))
                    Text("Copy on one side, paste on the other.").font(.system(size: 12)).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .toggleStyle(.switch).controlSize(.small).padding(.horizontal, 14).padding(.vertical, 11)
        }
        .padding(.top, 12)
    }

    private func choose() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Share"
        panel.beginSheetModal(for: window) { r in
            guard r == .OK else { return }
            for url in panel.urls where !model.folders.contains(url) { model.folders.append(url) }
        }
    }
}

private struct Keys: View {
    private func row(_ key: String, _ what: String) -> some View {
        HStack {
            Text(what).font(.system(size: 13))
            Spacer()
            Chord(key: key)
        }
        .padding(.horizontal, 14).padding(.vertical, 8)
    }

    var body: some View {
        Heading("Keys", "Every key goes to Linux, ⌘Q too. These stay with Underlay. Hold ⌃⌥⌘ and it shows them.")
        Rows {
            row("H", "macOS, and back")
            Hairline()
            row(",", "Settings")
            Hairline()
            row("S", "Suspend")
            Hairline()
            row("R", "Restart")
            Hairline()
            row("Q", "Shut down and quit")
        }
        Text("Linux starts without a desktop; which one is yours to choose.")
            .font(.system(size: 11)).foregroundStyle(.tertiary).padding(.top, 14)
    }
}

private struct SetUp: View {
    @ObservedObject var model: OnboardingModel

    var body: some View {
        VStack(spacing: 0) {
            Mark(size: 72)
            Text("Setting up Linux").font(.system(size: 20, weight: .semibold)).padding(.top, 16)
            if let failure = model.failure {
                Text("Linux could not be set up: \(failure)").font(.system(size: 13)).foregroundStyle(.red)
                    .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true).padding(.top, 10)
                HStack(spacing: 10) {
                    Button("Quit") { NSApp.terminate(nil) }.controlSize(.large)
                    Button("Try Again") { model.retry?() }.controlSize(.large).keyboardShortcut(.defaultAction)
                }.padding(.top, 18)
            } else {
                ProgressView(value: model.progress).progressViewStyle(.linear).frame(width: 260).padding(.top, 22)
                Text(model.status).font(.system(size: 12)).foregroundStyle(.secondary).monospacedDigit().padding(.top, 10)
                Text(model.downloads ? "Arch Linux is downloaded and installed: a few minutes, once. Then the screen goes to Linux."
                    : "About a minute, once. Then the screen goes to Linux.")
                    .font(.system(size: 11)).foregroundStyle(.tertiary).padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity)
    }
}
