// The Linux system of a new machine, where the bundle carries no image of
// it: the bundle has the image builder instead (a kernel, the builder's
// initramfs and its script, guest/image/), and the app runs it in a VM of
// its own against an empty disk. The builder downloads Arch Linux ARM,
// checks its signature, updates it and installs the app's packages, as
// dist/build-image.sh has it do for a development image. The app is some
// 500 MB smaller for it, and the system is current when it is made.
//
//   Contents/Resources/builder/Image.lzfse      the kernel, packed
//   Contents/Resources/builder/builder.img      the builder's initramfs
//   Contents/Resources/builder/build-image.sh   what the builder runs
//
// The result is kept as base.img beside the machines, so the next machine
// is a copy of it (a clone, on APFS) and needs no network, and is made
// anew once it is a month old: Arch's keys and mirrors move on.
import Foundation

enum ImageBuild {
    private static var dir: URL { Bundled.contents.appendingPathComponent("Resources/builder") }
    private static var kernel: URL { dir.appendingPathComponent("Image.lzfse") }
    private static var initrd: URL { dir.appendingPathComponent("builder.img") }
    private static var script: URL { dir.appendingPathComponent("build-image.sh") }

    static var available: Bool {
        let fm = FileManager.default
        return fm.fileExists(atPath: kernel.path) && fm.fileExists(atPath: initrd.path)
            && fm.fileExists(atPath: script.path)
    }

    static var base: URL { Bundled.support.appendingPathComponent("base.img") }

    /// A base this old is made again when a machine is next made.
    private static let fresh: TimeInterval = 30 * 24 * 3600

    /// The size the builder partitions; a machine's disk is grown to its
    /// own size afterwards and the guest grows into it.
    private static let size: UInt64 = 8 << 30

    private static let lock = NSLock()
    private static var children: [Process] = []

    /// Stops a build under way; the app is quitting.
    static func cancel() {
        lock.lock()
        let running = children
        lock.unlock()
        for p in running where p.isRunning { p.terminate() }
    }

    private static func failure(_ text: String) -> NSError {
        NSError(domain: "Underlay", code: 4, userInfo: [NSLocalizedDescriptionKey: text])
    }

    /// A new disk at `disk`: a copy of the base, which is built first if
    /// there is none or it is old. Blocks until done; `progress` gets how
    /// far (0 to 1) and what is happening.
    static func make(_ disk: URL, progress: ((Double, String) -> Void)?) throws {
        let fm = FileManager.default
        try fm.createDirectory(at: Bundled.support, withIntermediateDirectories: true)
        let made = (try? fm.attributesOfItem(atPath: base.path)[.modificationDate]) as? Date
        if made.map({ Date().timeIntervalSince($0) > fresh }) ?? true {
            let partial = base.appendingPathExtension("partial")
            try? fm.removeItem(at: partial)
            do {
                try build(to: partial, progress: progress)
                try? fm.removeItem(at: base)
                try fm.moveItem(at: partial, to: base)
            } catch {
                try? fm.removeItem(at: partial)
                // An old base still makes a machine, one `pacman -Syu` behind.
                guard made != nil else { throw error }
                NSLog("Underlay: no new base image (%@); using the one there is", error.localizedDescription)
            }
        }
        progress?(1, "Copying the system")
        try? fm.removeItem(at: disk)
        try fm.copyItem(at: base, to: disk)
    }

    private static func build(to dst: URL, progress: ((Double, String) -> Void)?) throws {
        let fm = FileManager.default
        // Named as Bundled.sweepStale expects, so a build the app did not
        // outlive is cleaned up with its gvproxy.
        let work = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("underlay-\(getpid())-build")
        try? fm.removeItem(at: work)
        let pkgs = work.appendingPathComponent("share/pkgs")
        try fm.createDirectory(at: pkgs, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        defer { try? fm.removeItem(at: work) }

        progress?(0, "Getting ready")
        var packages = 0
        for name in (try? fm.contentsOfDirectory(atPath: Bundled.repo.path)) ?? []
        where name.contains(".pkg.tar.") && !name.hasSuffix(".sig") && !name.contains("-headers-") {
            try fm.copyItem(at: Bundled.repo.appendingPathComponent(name), to: pkgs.appendingPathComponent(name))
            packages += 1
        }
        guard packages > 0 else { throw failure("the app has no guest packages") }
        try fm.copyItem(at: script, to: work.appendingPathComponent("share/build-image.sh"))
        let image = work.appendingPathComponent("Image")
        try ImagePack.unpack(kernel, to: image)

        let sock = work.appendingPathComponent("net.sock")
        let gvproxy = Process()
        gvproxy.executableURL = Bundled.gvproxy
        gvproxy.arguments = ["-listen-vfkit", "unixgram://\(sock.path)", "-ssh-port", "-1",
                             "-pid-file", work.appendingPathComponent("gvproxy.pid").path]
        gvproxy.standardOutput = FileHandle.nullDevice
        gvproxy.standardError = FileHandle.nullDevice
        try gvproxy.run()
        defer { gvproxy.terminate() }
        for _ in 0..<100 where !fm.fileExists(atPath: sock.path) {
            guard gvproxy.isRunning else { break }
            usleep(20_000)
        }
        guard gvproxy.isRunning, fm.fileExists(atPath: sock.path) else { throw failure("gvproxy did not start") }

        fm.createFile(atPath: dst.path, contents: nil)
        let h = try FileHandle(forWritingTo: dst)
        try h.truncate(atOffset: size)
        try h.close()

        // Kept after the build: it says why one failed.
        let console = Bundled.consoleLog.deletingLastPathComponent().appendingPathComponent("image-build.log")
        try fm.createDirectory(at: console.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? fm.removeItem(at: console)
        let vm = Process()
        vm.executableURL = Bundled.underlayd
        vm.arguments = ["--kernel", image.path, "--initrd", initrd.path, "--cmdline", "console=hvc0 quiet",
                        "--disk", dst.path, "--net", sock.path, "--share", "image=\(work.appendingPathComponent("share").path)",
                        "--console", console.path, "--cpus", String(min(4, Bundled.cpus)), "--memory", "4096",
                        "--icd", Bundled.icd.path]
        vm.standardOutput = FileHandle.nullDevice
        // What underlayd says for itself, for when it stops before the
        // installer has a console to write to.
        let errors = work.appendingPathComponent("underlayd.err")
        fm.createFile(atPath: errors.path, contents: nil)
        vm.standardError = (try? FileHandle(forWritingTo: errors)) ?? FileHandle.nullDevice
        try vm.run()
        lock.lock()
        children = [vm, gvproxy]
        lock.unlock()
        defer {
            lock.lock()
            children = []
            lock.unlock()
        }

        var last = ""
        var state = (fraction: 0.0, text: "Starting the installer")
        func read() -> [String] {
            guard let text = try? String(contentsOf: console, encoding: .utf8) else {
                // The console is not all UTF-8 (pacman's bars).
                guard let data = try? Data(contentsOf: console) else { return [] }
                return String(decoding: data, as: UTF8.self).components(separatedBy: "\n")
            }
            return text.components(separatedBy: "\n")
        }
        func said(_ lines: [String]) -> [String] {
            lines.compactMap { line in
                line.range(of: "underlay-image: ").map { String(line[$0.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines) }
            }
        }
        while vm.isRunning {
            usleep(300_000)
            guard let line = said(read()).last, line != last else { continue }
            last = line
            if let s = stage(line) { state = s }
            progress?(state.fraction, state.text)
        }
        let lines = said(read())
        guard lines.contains("done") else {
            if let why = lines.last(where: { $0.hasPrefix("FAILED: ") }) {
                throw failure(String(why.dropFirst("FAILED: ".count)))
            }
            // underlayd's own words go into the log beside the console's,
            // so the file named is there and says why.
            let own = (try? String(contentsOf: errors, encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let how = vm.terminationReason == .uncaughtSignal
                ? "underlayd was stopped by signal \(vm.terminationStatus)"
                : "underlayd left with status \(vm.terminationStatus)"
            let note = "\n--- \(how)\n\(own)\n"
            if let h = try? FileHandle(forWritingTo: console) {
                h.seekToEndOfFile()
                h.write(Data(note.utf8))
                try? h.close()
            } else {
                try? Data(note.utf8).write(to: console)
            }
            let last = own.components(separatedBy: "\n").last { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
            throw failure("the installer stopped early (\(last ?? how)); see \(console.path)")
        }
    }

    /// Where the builder is, from what it last said on the console.
    private static func stage(_ line: String) -> (Double, String)? {
        if line.hasPrefix("partitioning") { return (0.01, "Preparing the disk") }
        if line.hasPrefix("downloading") { return (0.02, "Downloading Arch Linux ARM") }
        if line.hasPrefix("downloaded ") {
            // "downloaded 123 of 456 MiB"
            let n = line.split(separator: " ").compactMap { Double($0) }
            guard n.count == 2 else { return (0.02, "Downloading Arch Linux ARM") }
            // No size from the mirror: the megabytes alone.
            // No size from the mirror: the megabytes alone, against what
            // the download has weighed of late.
            guard n[1] > 0 else {
                return (0.02 + 0.48 * min(1, n[0] / 850), "Downloading Arch Linux ARM · \(Int(n[0])) MB")
            }
            return (0.02 + 0.48 * min(1, n[0] / n[1]), "Downloading Arch Linux ARM · \(Int(n[0])) of \(Int(n[1])) MB")
        }
        if line.hasPrefix("extracting") { return (0.52, "Unpacking Arch Linux ARM") }
        if line.hasPrefix("updating") { return (0.62, "Updating the system") }
        if line.hasPrefix("installing") { return (0.86, "Installing Underlay's packages") }
        if line.hasPrefix("boot loader") { return (0.93, "Installing the boot loader") }
        if line.hasPrefix("system") { return (0.96, "Finishing") }
        if line == "done" { return (0.99, "Finishing") }
        return nil
    }
}
