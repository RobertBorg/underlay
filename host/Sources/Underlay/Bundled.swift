// Running from the app bundle with no arguments: everything underlayd needs
// is in the bundle, the guest's disk lives in Application Support, and the
// network comes from the bundled gvproxy.
//
//   Contents/Helpers/underlayd, gvproxy
//   Contents/Helpers/underlay             the command for the Mac's terminal
//                                         (crates/underlay-cli)
//   Contents/Frameworks/*.dylib
//   Contents/Resources/vulkan/kosmickrisp_icd.json
//   Contents/Resources/disk.img.lzfse     the image, packed by --pack-image,
//                                         or, in its place,
//   Contents/Resources/builder/           what builds one on first run
//                                         (ImageBuild.swift)
//   Contents/Resources/repo/              our guest packages, shared read-only
//                                         as underlay-repo (dist/repo.py)
//   Contents/Resources/shaders/           Metal shader sources compiled at
//                                         start, so a new install's first
//                                         frames find them cached
//
// The machine's own settings (processors, memory, disk size, shared
// folders) are in its machine.json (Machines.swift), which the settings
// window writes. The disk only ever grows. For development, UNDERLAY_SSH_PORT
// forwards that port on 127.0.0.1 to the guest's SSH.
import Compression
import Foundation

enum Bundled {
    static var contents: URL { Bundle.main.bundleURL.appendingPathComponent("Contents") }

    static var isBundle: Bool {
        Bundle.main.bundleURL.pathExtension == "app"
            && FileManager.default.isExecutableFile(atPath: underlayd.path)
    }

    static var underlayd: URL { contents.appendingPathComponent("Helpers/underlayd") }
    static var gvproxy: URL { contents.appendingPathComponent("Helpers/gvproxy") }
    static var command: URL { contents.appendingPathComponent("Helpers/underlay") }
    static var icd: URL { contents.appendingPathComponent("Resources/vulkan/kosmickrisp_icd.json") }
    static var packedImage: URL { contents.appendingPathComponent("Resources/disk.img.lzfse") }
    static var repo: URL { contents.appendingPathComponent("Resources/repo") }
    static var shaderSeeds: URL { contents.appendingPathComponent("Resources/shaders") }

    static var support: URL {
        // For trying a bundle beside an installed one.
        if let dir = ProcessInfo.processInfo.environment["UNDERLAY_SUPPORT"] { return URL(fileURLWithPath: dir) }
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("Underlay")
    }

    static var disk: URL { Machines.current.disk }

    /// The guest's serial console, for when the screen shows nothing useful.
    static var consoleLog: URL {
        let base = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("Logs/Underlay/console.log")
    }

    /// What underlayd logged in its last run.
    static var underlaydLog: URL { consoleLog.deletingLastPathComponent().appendingPathComponent("underlayd.log") }

    static var cpus: Int {
        let n = Machines.current.cpus
        // Leave two cores to macOS and the app.
        return n > 0 ? n : max(2, ProcessInfo.processInfo.activeProcessorCount - 2)
    }

    static var memoryMiB: Int {
        let n = Machines.current.memoryMiB
        return n > 0 ? n : Int(ProcessInfo.processInfo.physicalMemory / 2 / (1 << 20))
    }

    static var diskBytes: UInt64 {
        let n = Machines.current.diskGiB
        return UInt64(n > 0 ? n : 128) << 30
    }

    /// Makes the disk on first run, from the bundle's image or, where the
    /// bundle has the builder instead, from the network, and grows it to
    /// its set size; the guest grows its root partition into it at boot.
    /// `progress` gets how far (0 to 1) and what is being done.
    static func prepareDisk(progress: ((Double, String) -> Void)? = nil) throws {
        let fm = FileManager.default
        try fm.createDirectory(at: disk.deletingLastPathComponent(), withIntermediateDirectories: true)
        if !fm.fileExists(atPath: disk.path) {
            let partial = disk.appendingPathExtension("partial")
            try? fm.removeItem(at: partial)
            if fm.fileExists(atPath: packedImage.path) {
                NSLog("Underlay: unpacking the image to %@", disk.path)
                try ImagePack.unpack(packedImage, to: partial) { f in
                    progress?(f, "Unpacking the disk · \(Int(f * 100))%")
                }
            } else if ImageBuild.available {
                NSLog("Underlay: building the system for %@", disk.path)
                try ImageBuild.make(partial, progress: progress)
            } else {
                throw NSError(domain: "Underlay", code: 5,
                              userInfo: [NSLocalizedDescriptionKey: "the app has neither a disk image nor its builder"])
            }
            try fm.moveItem(at: partial, to: disk)
        }
        let size = (try fm.attributesOfItem(atPath: disk.path)[.size] as? NSNumber)?.uint64Value ?? 0
        if size < diskBytes {
            let h = try FileHandle(forWritingTo: disk)
            try h.truncate(atOffset: diskBytes)
            try h.close()
        }
    }

    /// Starts gvproxy listening at `net.sock` in a directory of the app's
    /// own. The same path each time, so a restarted gvproxy is found by the
    /// VM's network device again. No port forwards unless asked for: nothing
    /// on the Mac reaches into the guest.
    static func startNetwork() throws -> (Process, URL) {
        sweepStale()
        let dir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("underlay-\(getpid())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        let sock = dir.appendingPathComponent("net.sock")
        unlink(sock.path)
        let p = Process()
        p.executableURL = gvproxy
        let ssh = ProcessInfo.processInfo.environment["UNDERLAY_SSH_PORT"] ?? "-1"
        // Its API socket is for underlayd, which forwards the Mac's
        // localhost to the guest's ports through it.
        p.arguments = ["-listen-vfkit", "unixgram://\(sock.path)", "-ssh-port", ssh,
                       "-listen", "unix://\(dir.appendingPathComponent("api.sock").path)",
                       "-pid-file", dir.appendingPathComponent("gvproxy.pid").path]
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        try p.run()
        for _ in 0..<100 where !FileManager.default.fileExists(atPath: sock.path) {
            guard p.isRunning else { break }
            usleep(20_000)
        }
        guard p.isRunning, FileManager.default.fileExists(atPath: sock.path) else {
            throw NSError(domain: "Underlay", code: 1,
                          userInfo: [NSLocalizedDescriptionKey: "gvproxy did not start"])
        }
        return (p, sock)
    }

    /// Cleans up after app processes that ended without doing so (killed,
    /// or crashed): stops their gvproxy and removes their sockets. underlayd
    /// stops by itself when the app goes away; gvproxy does not.
    static func sweepStale() {
        let tmp = NSTemporaryDirectory()
        guard let names = try? FileManager.default.contentsOfDirectory(atPath: tmp) else { return }
        for name in names where name.hasPrefix("underlay-") {
            let rest = name.dropFirst("underlay-".count)
            guard let pid = Int32(rest.prefix { $0.isNumber }), pid != getpid(),
                  kill(pid, 0) != 0, errno == ESRCH else { continue }
            let path = (tmp as NSString).appendingPathComponent(name)
            let pidFile = (path as NSString).appendingPathComponent("gvproxy.pid")
            if let text = try? String(contentsOfFile: pidFile, encoding: .utf8),
               let gv = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)), isGvproxy(gv) {
                kill(gv, SIGTERM)
            }
            try? FileManager.default.removeItem(atPath: path)
        }
    }

    /// Where the `underlay` command is linked for the terminal to find.
    static let commandLink = URL(fileURLWithPath: "/usr/local/bin/underlay")

    static var commandInstalled: Bool {
        (try? FileManager.default.destinationOfSymbolicLink(atPath: commandLink.path)) == command.path
    }

    /// Links the command into /usr/local/bin, which is on every shell's
    /// path; with an administrator's password where the folder is not the
    /// user's to write. Returns what went wrong, if anything.
    static func installCommand() -> String? {
        let fm = FileManager.default
        let dir = commandLink.deletingLastPathComponent()
        if fm.isWritableFile(atPath: dir.path) {
            try? fm.removeItem(at: commandLink)
            do { try fm.createSymbolicLink(at: commandLink, withDestinationURL: command) } catch {
                return error.localizedDescription
            }
            return nil
        }
        // Paths in single quotes for the shell, the whole in double for AppleScript.
        let quote = { (s: String) in "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }
        let shell = "mkdir -p \(quote(dir.path)) && ln -sfn \(quote(command.path)) \(quote(commandLink.path))"
        let source = "do shell script \"\(shell.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\""))\" with administrator privileges"
        var failure: NSDictionary?
        NSAppleScript(source: source)?.executeAndReturnError(&failure)
        guard let failure else { return nil }
        // Cancelled at the password: not a failure to report.
        if (failure[NSAppleScript.errorNumber] as? Int) == -128 { return nil }
        return failure[NSAppleScript.errorMessage] as? String ?? "the link could not be made"
    }

    private static func isGvproxy(_ pid: Int32) -> Bool {
        var buf = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        guard proc_pidpath(pid, &buf, UInt32(buf.count)) > 0 else { return false }
        return (String(cString: buf) as NSString).lastPathComponent == "gvproxy"
    }

    static func underlaydArguments(net: URL) -> [String] {
        try? FileManager.default.createDirectory(at: consoleLog.deletingLastPathComponent(),
                                                 withIntermediateDirectories: true)
        var args = ["--disk", disk.path, "--net", net.path, "--icd", icd.path, "--console", consoleLog.path,
                    "--cpus", String(cpus), "--memory", String(memoryMiB)]
        if FileManager.default.fileExists(atPath: repo.appendingPathComponent("underlay.db").path) {
            args += ["--share-ro", "underlay-repo=\(repo.path)"]
        }
        // The Mac's folders the settings share, for /mnt/mac in the guest.
        args += Config.shareArguments
        // Beside the network's socket, in the app's own folder: where the
        // `underlay` command finds the machine, and gvproxy's API.
        let dir = net.deletingLastPathComponent()
        args += ["--exec", dir.appendingPathComponent("exec.sock").path]
        args += ["--webcam", dir.appendingPathComponent("webcam.sock").path]
        if Config.forwardPorts { args += ["--forward", dir.appendingPathComponent("api.sock").path] }
        if Config.openOnMac {
            args += ["--host-open"]
            if let apps = MacApps.write(to: dir.appendingPathComponent("apps")) { args += ["--mac-apps", apps.path] }
        }
        // Every shader the guest has needed, compiled again at each start.
        args += ["--shader-log", support.appendingPathComponent("shaders").path]
        if FileManager.default.fileExists(atPath: shaderSeeds.path) {
            args += ["--shader-seed", shaderSeeds.path]
        }
        return args
    }
}

/// The image in the bundle: a header (magic, size) and the raw disk as one
/// LZFSE stream. Zeros cost almost nothing in the stream and are skipped
/// when unpacking, so the disk comes out sparse.
enum ImagePack {
    static let magic = Array("ULIMAGE1".utf8)
    static let chunk = 1 << 20

    static func pack(_ src: URL, to dst: URL) throws {
        let input = try FileHandle(forReadingFrom: src)
        let size = try input.seekToEnd()
        try input.seek(toOffset: 0)
        FileManager.default.createFile(atPath: dst.path, contents: nil)
        let out = try FileHandle(forWritingTo: dst)
        var header = Data(magic)
        withUnsafeBytes(of: size.littleEndian) { header.append(contentsOf: $0) }
        try out.write(contentsOf: header)
        let filter = try OutputFilter(.compress, using: .lzfse) { data in
            if let data { try out.write(contentsOf: data) }
        }
        while let data = try input.read(upToCount: chunk), !data.isEmpty {
            try filter.write(data)
        }
        try filter.finalize()
        try out.close()
    }

    static func unpack(_ src: URL, to dst: URL, progress: ((Double) -> Void)? = nil) throws {
        let input = try FileHandle(forReadingFrom: src)
        guard let header = try input.read(upToCount: 16), header.count == 16,
              Array(header.prefix(8)) == magic
        else {
            throw NSError(domain: "Underlay", code: 2,
                          userInfo: [NSLocalizedDescriptionKey: "\(src.path) is not a packed image"])
        }
        let size = header.suffix(8).withUnsafeBytes { UInt64(littleEndian: $0.loadUnaligned(as: UInt64.self)) }
        FileManager.default.createFile(atPath: dst.path, contents: nil)
        let out = try FileHandle(forWritingTo: dst)
        let filter = try InputFilter(.decompress, using: .lzfse) { length in
            try input.read(upToCount: length)
        }
        var offset: UInt64 = 0
        while let data = try filter.readData(ofLength: chunk), !data.isEmpty {
            if data.contains(where: { $0 != 0 }) {
                try out.seek(toOffset: offset)
                try out.write(contentsOf: data)
            }
            offset += UInt64(data.count)
            progress?(size > 0 ? Double(offset) / Double(size) : 1)
        }
        guard offset == size else {
            throw NSError(domain: "Underlay", code: 3,
                          userInfo: [NSLocalizedDescriptionKey: "image ended at \(offset) of \(size) bytes"])
        }
        try out.truncate(atOffset: size)
        try out.close()
    }
}
