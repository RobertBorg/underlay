// The settings window: the machine (processors, memory, disk), what the Mac
// shares with Linux (folders, the clipboard), what Linux follows the Mac in,
// the keys and permissions, and the logs. It is a window of macOS's side:
// the guest's screens are put away while it shows (App.showSettings).
import AppKit
import AVFoundation
import SwiftUI

/// What the guest was started with, to say when a change waits for a restart.
struct MachineSettings: Equatable {
    var cpus = Bundled.cpus
    var memoryMiB = Bundled.memoryMiB
    var diskBytes = Bundled.diskBytes
    var shares = Config.shares
}

final class SettingsModel: ObservableObject {
    private let d = UserDefaults.standard

    @Published var cpus: Double { didSet { Machines.update { $0.cpus = Int(cpus) } } }
    @Published var memoryGB: Double { didSet { Machines.update { $0.memoryMiB = Int(memoryGB) * 1024 } } }
    @Published var diskGB: Int { didSet { Machines.update { $0.diskGiB = diskGB } } }
    @Published var shares: [SharedFolder] { didSet { Config.shares = shares } }
    @Published var clipToLinux: Bool { didSet { Config.clipboardToLinux = clipToLinux } }
    @Published var clipToMac: Bool { didSet { Config.clipboardToMac = clipToMac } }
    @Published var forwardPorts: Bool { didSet { Config.forwardPorts = forwardPorts } }
    @Published var openOnMac: Bool { didSet { Config.openOnMac = openOnMac } }
    @Published var shareCamera: Bool {
        didSet {
            Machines.update { $0.shareCamera = shareCamera }
            onCamera()
            requestCameraAccess()
        }
    }
    @Published var macApps = MacApps.all
    @Published var touchID = Touch.enabled { didSet { if touchID != Touch.enabled { Touch.enabled = touchID } } }
    @Published var noticesOnMac = Notices.enabled { didSet { Notices.enabled = noticesOnMac } }
    @Published var mediaInLinux = Media.enabled { didSet { if mediaInLinux != Media.enabled { Media.enabled = mediaInLinux } } }
    @Published var commandInstalled = Bundled.commandInstalled
    @Published var commandFailure: String?
    @Published var followTimeZone: Bool { didSet { d.set(followTimeZone, forKey: "followTimeZone"); onPrefs() } }
    @Published var followScrolling: Bool { didSet { d.set(followScrolling, forKey: "followScrolling"); onPrefs() } }
    @Published var guestSleepsMac: Bool { didSet { d.set(guestSleepsMac, forKey: "guestSleepsMac") } }
    @Published var hud: Bool { didSet { d.set(hud, forKey: "hud"); onHUD() } }
    @Published var startAtLogin: Bool { didSet { if startAtLogin != Config.startAtLogin { Config.startAtLogin = startAtLogin } } }

    @Published var keysAllowed = Permissions.keys
    @Published var microphone = AVCaptureDevice.authorizationStatus(for: .audio)
    @Published var cameraPermission = AVCaptureDevice.authorizationStatus(for: .video)
    @Published var cameraRelayAvailable = false
    @Published var diskUsed = Config.diskUsedBytes
    /// What the running guest has; nil when none runs.
    @Published var booted: MachineSettings?
    @Published var tab = 0
    @Published var machines = Machines.all
    let current = Machines.current.id

    let minDiskGB: Int
    let maxCPUs = ProcessInfo.processInfo.activeProcessorCount
    let maxMemoryGB = Int(ProcessInfo.processInfo.physicalMemory >> 30)

    var onPrefs: () -> Void = {}
    var onHUD: () -> Void = {}
    var onCamera: () -> Void = {}
    var onRestart: () -> Void = {}
    var onLogs: () -> Void = {}
    /// Shut the running machine down and open the app on this one.
    var onOpen: (Machine) -> Void = { _ in }

    init() {
        let flag = { (key: String, value: Bool) in UserDefaults.standard.object(forKey: key) as? Bool ?? value }
        cpus = Double(Bundled.cpus)
        memoryGB = Double(max(1, Bundled.memoryMiB / 1024))
        let disk = Int(Bundled.diskBytes >> 30)
        let size = (try? FileManager.default.attributesOfItem(atPath: Bundled.disk.path)[.size] as? NSNumber)?.intValue ?? 0
        // The disk only grows: never offer less than it is.
        minDiskGB = max(16, (size + (1 << 30) - 1) >> 30)
        diskGB = max(disk, minDiskGB)
        shares = Config.shares
        clipToLinux = Config.clipboardToLinux
        clipToMac = Config.clipboardToMac
        forwardPorts = Config.forwardPorts
        openOnMac = Config.openOnMac
        shareCamera = Machines.current.shareCamera ?? false
        followTimeZone = flag("followTimeZone", true)
        followScrolling = flag("followScrolling", true)
        guestSleepsMac = SleepWatch.guestSleepsMac
        hud = d.bool(forKey: "hud")
        startAtLogin = Config.startAtLogin
    }

    var machine: MachineSettings {
        MachineSettings(cpus: Int(cpus), memoryMiB: Int(memoryGB) * 1024, diskBytes: UInt64(diskGB) << 30, shares: shares)
    }

    var needsRestart: Bool { booted.map { $0 != machine } ?? false }

    func requestCameraAccess() {
        guard shareCamera, AVCaptureDevice.authorizationStatus(for: .video) == .notDetermined else { return }
        AVCaptureDevice.requestAccess(for: .video) { [weak self] _ in
            DispatchQueue.main.async { self?.refresh() }
        }
    }

    /// Once a second while the window shows. Only what changed is set:
    /// setting a published value redraws the window whether or not it
    /// differs.
    func refresh() {
        let keys = Permissions.keys
        if keys != keysAllowed { keysAllowed = keys }
        let mic = AVCaptureDevice.authorizationStatus(for: .audio)
        if mic != microphone { microphone = mic }
        let camera = AVCaptureDevice.authorizationStatus(for: .video)
        if camera != cameraPermission {
            cameraPermission = camera
            onCamera()
        }
        let used = Config.diskUsedBytes
        if used != diskUsed { diskUsed = used }
        let h = d.bool(forKey: "hud")
        if h != hud { hud = h }
        let all = Machines.all
        if all != machines { machines = all }
    }

    private func ask(_ title: String, _ text: String, field: String? = nil, button: String, destructive: Bool = false) -> String? {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        alert.addButton(withTitle: button).hasDestructiveAction = destructive
        alert.addButton(withTitle: "Cancel")
        let input = NSTextField(frame: NSRect(x: 0, y: 0, width: 240, height: 24))
        if let field {
            input.stringValue = field
            alert.accessoryView = input
            alert.window.initialFirstResponder = input
        }
        guard alert.runModal() == .alertFirstButtonReturn else { return nil }
        return input.stringValue
    }

    private func failed(_ what: String, _ error: Error) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = what
        alert.informativeText = error.localizedDescription
        alert.runModal()
    }

    func newMachine() {
        guard let name = ask("New Linux machine", "A separate installation with its own disk, account and desktop. It is set up when it first starts.",
                             field: Machines.name(free: "Linux", among: machines.map(\.name)), button: "Create") else { return }
        let m = Machines.create(name: name)
        machines = Machines.all
        open(m)
    }

    func rename(_ m: Machine) {
        guard let name = ask("Rename \(m.name)", "Only the name the app shows; Linux keeps its host name.", field: m.name, button: "Rename") else { return }
        Machines.rename(m.id, to: name)
        machines = Machines.all
    }

    func duplicate(_ m: Machine) {
        do { _ = try Machines.duplicate(m.id) } catch { failed("\(m.name) was not copied", error) }
        machines = Machines.all
    }

    func delete(_ m: Machine) {
        guard ask("Delete \(m.name)?", "Its disk, \(Config.gigabytes(m.diskUsedBytes)) on the Mac, and everything in it are removed for good.",
                  button: "Delete", destructive: true) != nil else { return }
        do { try Machines.delete(m.id) } catch { failed("\(m.name) was not deleted", error) }
        machines = Machines.all
    }

    func open(_ m: Machine) {
        let running = machines.first { $0.id == current }?.name ?? "Linux"
        let text = booted == nil ? "Underlay opens again on \(m.name)." : "\(running) shuts down first, then Underlay opens again on \(m.name)."
        guard ask("Open \(m.name)?", text, button: "Open") != nil else { return }
        onOpen(m)
    }

    func addApp(in window: NSWindow?) {
        let panel = NSOpenPanel()
        panel.directoryURL = URL(fileURLWithPath: "/Applications")
        panel.allowedContentTypes = [.application]
        panel.allowsMultipleSelection = true
        panel.prompt = "Add"
        panel.message = "Choose applications Linux may open or bring to the front."
        let add = { [weak self] (r: NSApplication.ModalResponse) in
            guard r == .OK, let self else { return }
            panel.urls.forEach(MacApps.add)
            self.macApps = MacApps.all
        }
        if let window { panel.beginSheetModal(for: window, completionHandler: add) } else { add(panel.runModal()) }
    }

    func addFolder(in window: NSWindow?) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Share"
        panel.message = "Choose folders for Linux to see under /mnt/mac."
        let add = { [weak self] (r: NSApplication.ModalResponse) in
            guard r == .OK, let self else { return }
            for url in panel.urls { Config.share(url, readOnly: false) }
            self.shares = Config.shares
        }
        if let window { panel.beginSheetModal(for: window, completionHandler: add) } else { add(panel.runModal()) }
    }
}

private struct RestartNote: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        if model.needsRestart {
            Section {
                HStack {
                    VStack(alignment: .leading) {
                        Text("Changes apply at the next start")
                        Text("Linux is running with the earlier settings.").font(.callout).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("Restart Linux") { model.onRestart() }
                }
            }
        }
    }
}

private struct MachinesTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Section {
                ForEach(model.machines) { m in
                    HStack {
                        Image(systemName: m.id == model.current ? "desktopcomputer" : "externaldrive")
                            .frame(width: 22).foregroundStyle(m.id == model.current ? Brand.accent : .secondary)
                        VStack(alignment: .leading) {
                            Text(m.name)
                            Text(m.id == model.current ? "Open now · \(Config.gigabytes(m.diskUsedBytes)) on the Mac"
                                 : m.installed ? "\(Config.gigabytes(m.diskUsedBytes)) on the Mac" : "Not set up yet")
                                .font(.callout).foregroundStyle(.secondary)
                        }
                        Spacer()
                        if m.id != model.current { Button("Open") { model.open(m) } }
                        Menu {
                            Button("Rename…") { model.rename(m) }
                            Button("Duplicate") { model.duplicate(m) }.disabled(m.id == model.current)
                            Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([m.installed ? m.disk : m.folder]) }
                            Divider()
                            Button("Delete…", role: .destructive) { model.delete(m) }.disabled(m.id == model.current)
                        } label: { Image(systemName: "ellipsis.circle") }
                        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                    }
                }
                Button("New Machine…") { model.newMachine() }
            } header: {
                Text("Linux machines")
            } footer: {
                Text("Each machine is an installation of its own. One is open at a time. A copy shares its disk's contents with the original until either changes them, so it takes no room at first; the machine that is open cannot be copied or deleted.")
                    .font(.callout).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }
}

private struct MachineTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Section(model.machines.first { $0.id == model.current }?.name ?? "Linux") {
                LabeledContent {
                    Slider(value: $model.cpus, in: 1...Double(model.maxCPUs), step: 1).frame(width: 190)
                    Text("\(Int(model.cpus))").monospacedDigit().frame(width: 44, alignment: .trailing)
                } label: {
                    Text("Processors")
                    Text("Of \(model.maxCPUs) on this Mac")
                }
                LabeledContent {
                    Slider(value: $model.memoryGB, in: 2...Double(max(4, model.maxMemoryGB - 2)), step: 1).frame(width: 190)
                    Text("\(Int(model.memoryGB)) GB").monospacedDigit().frame(width: 44, alignment: .trailing)
                } label: {
                    Text("Memory")
                    Text("Of \(model.maxMemoryGB) GB. Linux takes it as it needs it.")
                }
                LabeledContent {
                    Stepper("\(model.diskGB) GB", value: $model.diskGB, in: model.minDiskGB...4096, step: 16)
                } label: {
                    Text("Disk")
                    Text("\(Config.gigabytes(model.diskUsed)) used on the Mac. It can grow, not shrink.")
                }
            }
            EncryptionSection(model: model)
            Section {
                Toggle("Open Underlay when I log in", isOn: $model.startAtLogin)
            }
            RestartNote(model: model)
        }
        .formStyle(.grouped)
    }
}

/// The disk's encryption: what it is, and the way to it.
private struct EncryptionSection: View {
    @ObservedObject var model: SettingsModel
    @ObservedObject var lock = DiskLock.shared
    @State private var asking = false
    @State private var first = ""
    @State private var second = ""

    private var room: Int64 { DiskLock.roomNeeded(diskBytes: Int64(model.diskGB) << 30, usedBytes: Int64(model.diskUsed)) }

    var body: some View {
        Section("Encryption") {
            switch lock.state {
            case .unknown:
                Text("Linux says what its disk is once it has started.").foregroundStyle(.secondary)
            case .plain:
                LabeledContent {
                    Button("Encrypt…") { asking = true }.disabled(room > DiskLock.roomFree)
                } label: {
                    Text("The disk is not encrypted")
                    Text(room > DiskLock.roomFree
                        ? "Encrypting writes the whole disk once: the Mac needs \(Config.gigabytes(UInt64(room))) free for it, and gets back what Linux does not use."
                        : "Encrypted, it opens with Touch ID on this Mac, or with a passphrase anywhere.")
                }
            case .preparing:
                LabeledContent { ProgressView().controlSize(.small) } label: { Text("Getting Linux ready to encrypt…") }
            case .pending:
                LabeledContent {
                    Button("Restart Linux") { model.onRestart() }
                } label: {
                    Text("The disk is encrypted at the next start")
                    Text("About a minute for each 50 GB of disk. Linux starts when it is done.")
                }
            case .encrypting(let percent):
                LabeledContent {
                    ProgressView(value: Double(percent), total: 100).frame(width: 190)
                } label: {
                    Text("Encrypting, \(percent)%")
                    Text("Linux starts when it is done. Switched off part way, it goes on at the next start.")
                }
            case .encrypted:
                LabeledContent {
                    if lock.hasKey { Button("Forget This Mac's Key") { lock.forgetKey() } }
                } label: {
                    Text("The disk is encrypted")
                    Text(lock.hasKey
                        ? "This Mac's keychain opens it after Touch ID. Without that, and on any other computer, the passphrase does."
                        : "This Mac has no key for it: the passphrase is asked for at each start.")
                }
            case .failed(let why):
                LabeledContent {
                    Button("Encrypt…") { asking = true }
                } label: {
                    Text("The disk could not be encrypted")
                    Text(why)
                }
            }
        }
        .sheet(isPresented: $asking) {
            VStack(alignment: .leading, spacing: 12) {
                Text("A passphrase for Linux's disk").font(.headline)
                Text("It opens the disk when Touch ID or this Mac is not there to. Nothing can recover it: without it and without this Mac's key, what is on the disk is gone.")
                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                SecureField("Passphrase", text: $first)
                SecureField("Again", text: $second)
                HStack {
                    Spacer()
                    Button("Cancel") { asking = false; first = ""; second = "" }.keyboardShortcut(.cancelAction)
                    Button("Encrypt") {
                        lock.encrypt(passphrase: first)
                        asking = false; first = ""; second = ""
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(first.count < 8 || first != second)
                }
            }
            .padding(20).frame(width: 380)
        }
    }
}

private struct SharingTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Section {
                if model.shares.isEmpty {
                    Text("No folders are shared. Linux sees nothing of the Mac's files.").foregroundStyle(.secondary)
                }
                ForEach($model.shares) { $share in
                    HStack {
                        Image(systemName: "folder")
                        VStack(alignment: .leading) {
                            Text((share.path as NSString).abbreviatingWithTildeInPath)
                            Text("/mnt/mac/\(share.name)").font(.callout.monospaced()).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Picker("", selection: $share.readOnly) {
                            Text("Read and write").tag(false)
                            Text("Read only").tag(true)
                        }
                        .labelsHidden().frame(width: 140)
                        Button {
                            model.shares.removeAll { $0.path == share.path }
                        } label: { Image(systemName: "minus.circle") }
                        .buttonStyle(.borderless).help("Stop sharing this folder")
                    }
                }
                Button("Add Folder…") { model.addFolder(in: NSApp.keyWindow) }
            } header: {
                Text("Folders")
            } footer: {
                Text("Files in a shared folder belong to your account in Linux, and anyone there can use them as you can on the Mac. macOS may ask before Linux first reads Desktop, Documents or Downloads.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            Section("Clipboard") {
                Toggle("What I copy on the Mac can be pasted in Linux", isOn: $model.clipToLinux)
                Toggle("What I copy in Linux can be pasted on the Mac", isOn: $model.clipToMac)
            }
            if model.cameraRelayAvailable || Bundled.isBundle {
                Section("Camera") {
                    Toggle(isOn: $model.shareCamera) {
                        Text("Share the built-in camera with Linux")
                        Text("The camera turns on while a Linux app captures video.")
                    }
                    if model.shareCamera {
                        switch model.cameraPermission {
                        case .notDetermined:
                            Button("Allow Camera Access…", action: model.requestCameraAccess)
                        case .denied, .restricted:
                            Button("Open Camera Privacy Settings…") { Permissions.openCameraSettings() }
                        default:
                            EmptyView()
                        }
                    }
                }
            }
            Section {
                Toggle("Servers in Linux answer at localhost on the Mac", isOn: $model.forwardPorts)
                Toggle("Linux can open web addresses and show shared files on the Mac", isOn: $model.openOnMac)
            } header: {
                Text("Network and Finder")
            } footer: {
                Text("A program listening on a port in Linux (1024 and up) is reached at localhost and the same port on this Mac, and from nowhere else. In Linux, mac-open opens a web address in the Mac's browser or shows a file from a shared folder in the Finder. Both apply at the next start of Linux.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            if model.openOnMac {
                Section {
                    if model.macApps.isEmpty {
                        Text("None. Linux can open no application on the Mac.").foregroundStyle(.secondary)
                    }
                    ForEach(model.macApps) { app in
                        HStack {
                            Image(nsImage: NSWorkspace.shared.icon(forFile: app.url.path)).resizable().frame(width: 22, height: 22)
                            Text(app.name)
                            Spacer()
                            Button {
                                MacApps.remove(app.id)
                                model.macApps = MacApps.all
                            } label: { Image(systemName: "minus.circle") }
                            .buttonStyle(.borderless).help("Take this application off the list")
                        }
                    }
                    Button("Add Application…") { model.addApp(in: NSApp.keyWindow) }
                } header: {
                    Text("Mac applications")
                } footer: {
                    Text("Each appears in Linux's launcher, and mac-open --app opens it or brings it to the front; ⌃⌥⌘H comes back to Linux. Links of an application's own kind opened in Linux go to it. Applies at the next start of Linux.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
            Section {
                Toggle(isOn: $model.noticesOnMac) {
                    Text("Linux's notifications show on the Mac")
                    Text("While Linux is out of sight. A click on one comes back to Linux.")
                }
                Toggle(isOn: $model.mediaInLinux) {
                    Text("What plays on the Mac shows in Linux")
                    Text("Spotify and Music appear as a player there, for its media keys and panels. macOS asks once before Underlay may control each.")
                }
                Toggle(isOn: $model.touchID) {
                    Text("Touch ID answers Linux's password prompts")
                    Text(Touch.available
                        ? "For sudo and the prompts a desktop shows for system changes. Linux's password still works: dismiss the prompt, and it is asked for as before."
                        : "This Mac has no Touch ID set up, so Linux goes on asking for its password.")
                }
                .disabled(!Touch.available && !model.touchID)
            } header: {
                Text("Notifications, media and Touch ID")
            }
            if Bundled.isBundle {
                Section {
                    HStack {
                        VStack(alignment: .leading) {
                            Text("The underlay command")
                            Text(model.commandFailure ?? (model.commandInstalled
                                ? "Installed at \(Bundled.commandLink.path)."
                                : "Not installed. It is linked at \(Bundled.commandLink.path)."))
                                .font(.callout).foregroundStyle(model.commandFailure == nil ? Color.secondary : Color.red)
                        }
                        Spacer()
                        Button(model.commandInstalled ? "Install Again" : "Install") {
                            model.commandFailure = Bundled.installCommand()
                            model.commandInstalled = Bundled.commandInstalled
                        }
                    }
                } header: {
                    Text("Terminal")
                } footer: {
                    Text("In the Mac's terminal, underlay opens a shell in the running Linux, and underlay followed by a command runs it there: with the terminal, or with pipes. From a shared folder it starts in the same folder.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
            RestartNote(model: model)
        }
        .formStyle(.grouped)
    }
}

private struct FollowsTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Section {
                Toggle(isOn: $model.followTimeZone) {
                    Text("Time zone")
                    Text("Linux's clock moves with the Mac's when you travel.")
                }
                Toggle(isOn: $model.followScrolling) {
                    Text("Scroll direction")
                    Text("Natural scrolling as set in System Settings.")
                }
                Toggle(isOn: $model.guestSleepsMac) {
                    Text("Sleep")
                    Text("Suspending in Linux puts the Mac to sleep. The Mac's own sleep always suspends Linux first.")
                }
            } footer: {
                Text("Battery, displays and the trackpad's size always come from the Mac.")
                    .font(.callout).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }
}

private struct KeysTab: View {
    @ObservedObject var model: SettingsModel

    private func key(_ chord: String, _ what: String) -> some View {
        LabeledContent(what) { Chord(key: chord) }
    }

    var body: some View {
        Form {
            Section {
                key("H", "Back to macOS, and back to Linux")
                key(",", "Settings")
                key("S", "Suspend Linux")
                key("R", "Restart Linux")
                key("Q", "Shut Linux down and quit")
                key("F", "Frame rate and stutter")
            } header: {
                Text("Keys that stay with Underlay")
            } footer: {
                Text("Every other key goes to Linux. Hold ⌃⌥⌘ for a moment to see this list over Linux.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            Section("Permissions") {
                LabeledContent {
                    if model.keysAllowed {
                        Label("Allowed", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
                    } else {
                        Button("Allow") { Permissions.askKeys() }
                    }
                } label: {
                    Text("System shortcuts")
                    Text("Sends ⌘Tab, ⌘Space and Mission Control's keys to Linux. macOS calls this Accessibility.")
                }
                LabeledContent {
                    switch model.microphone {
                    case .authorized:
                        Label("Allowed", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
                    case .notDetermined:
                        Button("Allow") {
                            AVCaptureDevice.requestAccess(for: .audio) { _ in
                                DispatchQueue.main.async { model.refresh() }
                            }
                        }
                    default:
                        Button("Open System Settings") { Permissions.openMicrophoneSettings() }
                    }
                } label: {
                    Text("Microphone")
                    Text("For Linux apps that record.")
                }
            }
        }
        .formStyle(.grouped)
    }
}

private struct AdvancedTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Section {
                Toggle(isOn: $model.hud) {
                    Text("Frame statistics")
                    Text("Frame rate and stutter in a corner of the screen.")
                }
            }
            Section {
                LabeledContent {
                    Button("Show in Finder") { model.onLogs() }
                } label: {
                    Text("Logs")
                    Text("Linux's console and the virtual machine's own log.")
                }
                LabeledContent {
                    Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([Bundled.disk]) }
                } label: {
                    Text("Disk")
                    Text((Bundled.disk.path as NSString).abbreviatingWithTildeInPath)
                }
            }
        }
        .formStyle(.grouped)
    }
}

/// The pages, in the order the sidebar lists them. The numbers are the ones
/// `SettingsModel.tab` has always carried.
private let pages: [(tab: Int, name: String, symbol: String)] = [
    (0, "Machine", "cpu"),
    (1, "Sharing", "folder"),
    (2, "Follows the Mac", "arrow.triangle.2.circlepath"),
    (3, "Keys", "keyboard"),
    (5, "Machines", "externaldrive"),
    (4, "Advanced", "gearshape.2"),
]

private enum Layout {
    static let sidebar: CGFloat = 190
    static let page: CGFloat = 580
    static let height: CGFloat = 540
    static var size: NSSize { NSSize(width: sidebar + 1 + page, height: height) }
}

private struct SidebarRow: View {
    let name: String
    let symbol: String
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: symbol)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.white)
                    .frame(width: 22, height: 22)
                    .background(selected ? AnyShapeStyle(Color.white.opacity(0.22)) : AnyShapeStyle(Brand.lit),
                                in: RoundedRectangle(cornerRadius: 5.5, style: .continuous))
                Text(name).lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8).frame(height: 32)
            .foregroundStyle(selected ? Color.white : Color.primary)
            .background(selected ? Brand.blue : Color.clear,
                        in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private struct SettingsView: View {
    @ObservedObject var model: SettingsModel
    private let tick = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    var body: some View {
        // A sidebar of our own, each side at a fixed width. TabView's tabs
        // fold away in a plain window's toolbar, and a row of segments takes
        // whatever width its labels come to, which is not the window's.
        HStack(spacing: 0) {
            VStack(spacing: 2) {
                ForEach(pages, id: \.tab) { page in
                    SidebarRow(name: page.name, symbol: page.symbol, selected: model.tab == page.tab) {
                        model.tab = page.tab
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(10)
            .frame(width: Layout.sidebar, height: Layout.height)
            .background(.regularMaterial)
            Divider()
            Group {
                switch model.tab {
                case 0: MachineTab(model: model)
                case 1: SharingTab(model: model)
                case 2: FollowsTab(model: model)
                case 3: KeysTab(model: model)
                case 5: MachinesTab(model: model)
                default: AdvancedTab(model: model)
                }
            }
            .frame(width: Layout.page, height: Layout.height, alignment: .top)
        }
        .frame(width: Layout.size.width, height: Layout.height)
        .tint(Brand.accent)
        .onReceive(tick) { _ in model.refresh() }
    }
}

final class SettingsWindow: NSObject, NSWindowDelegate {
    let model = SettingsModel()
    let window: NSWindow
    var onClose: () -> Void = {}

    override init() {
        window = NSWindow(contentRect: NSRect(origin: .zero, size: Layout.size),
                          styleMask: [.titled, .closable], backing: .buffered, defer: false)
        super.init()
        window.title = "Underlay Settings"
        window.isReleasedWhenClosed = false
        // The window keeps the size given here: left to size it, the hosting
        // controller follows whatever the page under it measures at.
        let host = NSHostingController(rootView: SettingsView(model: model))
        host.sizingOptions = []
        window.contentViewController = host
        window.setContentSize(Layout.size)
        window.contentMinSize = Layout.size
        window.contentMaxSize = Layout.size
        window.delegate = self
        window.center()
    }

    var isVisible: Bool { window.isVisible }

    func show() {
        model.refresh()
        window.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) { onClose() }
}
