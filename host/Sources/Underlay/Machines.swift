// The Linux installations the app keeps, one folder each:
//
//   Application Support/Underlay/machines/ID/machine.json   name, processors,
//                                                            memory, disk size,
//                                                            shared folders
//   Application Support/Underlay/machines/ID/disk.img       its disk
//
// One runs at a time: the one the defaults name ("machine"), which the
// settings window and the menu bar change. Changing it shuts the running
// guest down and opens the app again on the other. A machine without a disk
// is new: the app's start gives it the first run. What is not a machine's
// own (the clipboard, what follows the Mac, the keys) is the app's and the
// same for all of them, and so is the cache of compiled shaders.
//
// An install from before machines had its disk at Underlay/disk.img and its
// settings in the defaults; `adopt` makes that the first machine.
import Foundation

struct Machine: Codable, Equatable, Identifiable {
    /// The folder's name; never changes.
    var id: String
    var name: String
    /// 0: the app's default for this Mac.
    var cpus = 0
    var memoryMiB = 0
    var diskGiB = 0
    var shares: [SharedFolder] = []
    /// Older machines have no camera setting and start with sharing off.
    var shareCamera: Bool?
    var created = Date()

    var folder: URL { Machines.root.appendingPathComponent(id) }
    var disk: URL { folder.appendingPathComponent("disk.img") }
    var installed: Bool { FileManager.default.fileExists(atPath: disk.path) }

    /// The blocks the disk has on the Mac, not its length. A copy shares
    /// its blocks with what it was copied from until either changes them,
    /// and both count them.
    var diskUsedBytes: UInt64 {
        var st = stat()
        guard stat(disk.path, &st) == 0 else { return 0 }
        return UInt64(st.st_blocks) * 512
    }

    /// A host name from the machine's: letters, digits and hyphens.
    var hostName: String {
        let mapped = name.lowercased().unicodeScalars.map { s -> Character in
            ("a"..."z").contains(s) || ("0"..."9").contains(s) ? Character(s) : "-"
        }
        let parts = String(mapped).split(separator: "-", omittingEmptySubsequences: true)
        let host = String(parts.joined(separator: "-").prefix(63))
        return host.isEmpty ? "underlay" : host
    }
}

enum Machines {
    static var root: URL { Bundled.support.appendingPathComponent("machines") }
    private static let fm = FileManager.default
    private static var cached: Machine?
    /// A development run (underlayd and its disk named on the command line)
    /// has one machine that is nowhere on disk, and leaves the app's alone.
    private static let kept = Bundled.isBundle

    private static func file(_ id: String) -> URL { root.appendingPathComponent(id).appendingPathComponent("machine.json") }

    private static func load(_ id: String) -> Machine? {
        guard let data = try? Data(contentsOf: file(id)), var m = try? decoder.decode(Machine.self, from: data) else { return nil }
        m.id = id
        return m
    }

    private static var encoder: JSONEncoder {
        let e = JSONEncoder()
        e.outputFormatting = [.prettyPrinted, .sortedKeys]
        e.dateEncodingStrategy = .iso8601
        return e
    }

    private static var decoder: JSONDecoder {
        let d = JSONDecoder()
        d.dateDecodingStrategy = .iso8601
        return d
    }

    static func save(_ m: Machine) {
        if cached?.id == m.id { cached = m }
        guard kept else { return }
        do {
            try fm.createDirectory(at: m.folder, withIntermediateDirectories: true)
            try encoder.encode(m).write(to: file(m.id), options: .atomic)
        } catch {
            NSLog("Underlay: machine %@ not saved: %@", m.id, error.localizedDescription)
        }
    }

    /// Every machine, oldest first.
    static var all: [Machine] {
        guard kept else { return [current] }
        let ids = (try? fm.contentsOfDirectory(atPath: root.path)) ?? []
        return ids.compactMap(load).sorted { ($0.created, $0.id) < ($1.created, $1.id) }
    }

    /// The machine this run of the app is for. Settled once: a change of
    /// the default is for the next run.
    static var current: Machine {
        if let cached { return cached }
        guard kept else {
            let m = Machine(id: "development", name: "Linux")
            cached = m
            return m
        }
        adopt()
        let all = all
        let wanted = UserDefaults.standard.string(forKey: "machine")
        let m = all.first { $0.id == wanted } ?? all.first ?? create(name: "Linux")
        UserDefaults.standard.set(m.id, forKey: "machine")
        cached = m
        return m
    }

    /// Changes the running machine's own settings.
    static func update(_ change: (inout Machine) -> Void) {
        var m = current
        change(&m)
        guard m != current else { return }
        save(m)
    }

    /// The machine the app opens next.
    static func select(_ id: String) {
        if kept { UserDefaults.standard.set(id, forKey: "machine") }
    }

    static func name(free wanted: String, among taken: [String]) -> String {
        let base = wanted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Linux" : wanted.trimmingCharacters(in: .whitespacesAndNewlines)
        var name = base
        var n = 2
        while taken.contains(where: { $0.caseInsensitiveCompare(name) == .orderedSame }) {
            name = "\(base) \(n)"
            n += 1
        }
        return name
    }

    private static func freeID(_ name: String) -> String {
        let base = Machine(id: "", name: name).hostName
        var id = base
        var n = 2
        while fm.fileExists(atPath: root.appendingPathComponent(id).path) {
            id = "\(base)-\(n)"
            n += 1
        }
        return id
    }

    /// A new machine without a disk; its first start is a first run.
    @discardableResult
    static func create(name: String) -> Machine {
        let name = Self.name(free: name, among: all.map(\.name))
        let m = Machine(id: freeID(name), name: name)
        save(m)
        return m
    }

    static func rename(_ id: String, to name: String) {
        guard var m = load(id) else { return }
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != m.name else { return }
        m.name = Self.name(free: name, among: all.filter { $0.id != id }.map(\.name))
        save(m)
    }

    /// A copy of a machine as it is on disk: APFS shares the blocks, so it
    /// takes a moment and no room until the two differ. Not of a running
    /// machine, whose disk is mid-write.
    static func duplicate(_ id: String) throws -> Machine {
        guard let src = load(id) else { throw CocoaError(.fileNoSuchFile) }
        var m = src
        m.name = name(free: "\(src.name) copy", among: all.map(\.name))
        m.id = freeID(m.name)
        m.shareCamera = nil
        m.created = Date()
        try fm.createDirectory(at: m.folder, withIntermediateDirectories: true)
        if src.installed {
            // copyItem clones on APFS.
            do { try fm.copyItem(at: src.disk, to: m.disk) } catch {
                try? fm.removeItem(at: m.folder)
                throw error
            }
        }
        save(m)
        return m
    }

    /// Removes a machine and its disk for good. Not the running one.
    static func delete(_ id: String) throws {
        guard id != cached?.id else { return }
        try fm.removeItem(at: root.appendingPathComponent(id))
        if UserDefaults.standard.string(forKey: "machine") == id {
            UserDefaults.standard.removeObject(forKey: "machine")
        }
    }

    /// An install from before machines: its disk and its settings become
    /// the first machine's.
    private static func adopt() {
        let old = Bundled.support.appendingPathComponent("disk.img")
        guard fm.fileExists(atPath: old.path), all.isEmpty else { return }
        let d = UserDefaults.standard
        var m = Machine(id: "linux", name: "Linux")
        m.cpus = d.integer(forKey: "cpus")
        m.memoryMiB = d.integer(forKey: "memoryMiB")
        m.diskGiB = d.integer(forKey: "diskGiB")
        if let data = d.data(forKey: "shares") {
            m.shares = (try? JSONDecoder().decode([SharedFolder].self, from: data)) ?? []
        }
        if let made = (try? fm.attributesOfItem(atPath: old.path))?[.creationDate] as? Date { m.created = made }
        do {
            try fm.createDirectory(at: m.folder, withIntermediateDirectories: true)
            try fm.moveItem(at: old, to: m.disk)
            save(m)
            NSLog("Underlay: the disk is now the machine \"Linux\"'s, at %@", m.disk.path)
        } catch {
            NSLog("Underlay: the earlier disk was not taken over: %@", error.localizedDescription)
        }
    }
}
