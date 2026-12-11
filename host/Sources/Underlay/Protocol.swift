// Mirrors crates/underlay-proto. Change both together.
import Foundation

enum Proto {
    static let version: UInt32 = 8
    /// underlayd's exit status when the guest reset itself (underlay-proto).
    static let resetExitCode: Int32 = 100
    static let diskInUseExitCode: Int32 = 101
    static let headerLength = 8
    static let absMax: Int32 = 32767

    enum Kind: UInt16 {
        case hello = 1, input = 2, shown = 3, stop = 4, displays = 5, wake = 6, notch = 7, power = 8, clip = 9, prefs = 10, account = 11, sleep = 12, suspended = 13, stats = 14, bridge = 15
    }

    // Display channel message ids and the surfaces per scanout.
    static let ring = 4
    static let surfaces: Int32 = 0x5501
    static let frame: Int32 = 0x5502
    static let disabled: Int32 = 0x5503
    static let cursor: Int32 = 0x5504
    static let cursorMove: Int32 = 0x5505
    static let cursorMax = 64

    struct Event {
        var type: UInt16
        var code: UInt16
        var value: Int32
    }

    static let keyboard: UInt8 = 0
    static func pointer(_ scanout: Int) -> UInt8 { UInt8(1 + scanout) }
    static let touchpad: UInt8 = 0x40
    static let mouse: UInt8 = 0x41
    static let touchSlots = 10

    static let maxPayload = 64 * 1024
    /// Largest copy either side takes (underlay-proto's MAX_CLIP).
    static let maxClip = 32 << 20

    /// One chunk of a copy to the clipboard (underlay-proto's Clip).
    struct Clip {
        var serial: UInt32, total: UInt32, offset: UInt32
        var mime: String
        var data: Data

        init?(_ p: Data) {
            let b = [UInt8](p)
            guard b.count >= 14 else { return nil }
            func u32(_ at: Int) -> UInt32 { b[at..<at + 4].enumerated().reduce(0) { $0 | UInt32($1.element) << (8 * $1.offset) } }
            let mimeLen = Int(b[12]) | Int(b[13]) << 8
            guard b.count >= 14 + mimeLen, let m = String(bytes: b[14..<14 + mimeLen], encoding: .utf8) else { return nil }
            serial = u32(0); total = u32(4); offset = u32(8)
            mime = m
            data = Data(b[(14 + mimeLen)...])
        }
    }

    /// A copy as clip frames, each within a frame's payload.
    static func clip(serial: UInt32, mime: String, data: Data) -> [Data] {
        let room = maxPayload - 14 - mime.utf8.count
        var frames: [Data] = []
        var offset = 0
        repeat {
            let end = min(offset + room, data.count)
            var p = Data(capacity: 14 + mime.utf8.count + end - offset)
            p.append(le: serial)
            p.append(le: UInt32(data.count))
            p.append(le: UInt32(offset))
            p.append(le: UInt16(mime.utf8.count))
            p.append(contentsOf: Array(mime.utf8))
            p.append(data.subdata(in: offset..<end))
            frames.append(frame(.clip, p))
            offset = end
        } while offset < data.count
        return frames
    }

    static func frame(_ kind: Kind, _ payload: Data) -> Data {
        var d = Data(capacity: headerLength + payload.count)
        d.append(le: UInt32(payload.count))
        d.append(le: kind.rawValue)
        d.append(le: UInt16(0))
        d.append(payload)
        return d
    }

    static func hello() -> Data {
        var p = Data()
        p.append(le: version)
        p.append(le: UInt32(getpid()))
        return frame(.hello, p)
    }

    static func input(_ device: UInt8, _ events: [Event]) -> Data {
        var p = Data([device, 0, 0, 0])
        for e in events {
            p.append(le: e.type)
            p.append(le: e.code)
            p.append(le: e.value)
        }
        return frame(.input, p)
    }

    static func shown(scanout: UInt32, generation: UInt32, index: UInt32, periodNs: UInt32, seq: UInt64, hostTime: UInt64) -> Data {
        var p = Data()
        for v in [scanout, generation, index, periodNs] { p.append(le: v) }
        p.append(le: seq)
        p.append(le: hostTime)
        return frame(.shown, p)
    }

    static func stop() -> Data { frame(.stop, Data()) }
    static func wake() -> Data { frame(.wake, Data()) }
    static func sleep() -> Data { frame(.sleep, Data()) }

    static func power(_ s: PowerState) -> Data {
        var p = Data()
        for v in [s.acOnline ? 1 : 0, s.present ? 1 : 0, s.status, s.capacity, s.energyNowUWh, s.energyFullUWh,
                  s.powerNowUW, s.voltageNowUV, s.timeToEmptyS, s.timeToFullS] as [UInt32] {
            p.append(le: v)
        }
        return frame(.power, p)
    }

    /// The account a new guest makes on its first boot.
    static func account(_ a: FirstAccount) -> Data {
        let name = Array(a.name.utf8), pw = Array(a.password.utf8)
        var p = Data([(a.autologin ? 1 : 0) | a.desktop.rawValue << 1, UInt8(name.count)])
        p.append(le: UInt16(pw.count))
        p.append(contentsOf: name)
        p.append(contentsOf: pw)
        let host = Array(a.host.utf8)
        if !host.isEmpty {
            p.append(UInt8(host.count))
            p.append(contentsOf: host)
        }
        return frame(.account, p)
    }

    /// The Mac's settings the guest follows; nil leaves the guest's own.
    static func prefs(timezone: String?, naturalScroll: Bool?) -> Data {
        let tz = Array((timezone ?? "").utf8.prefix(64))
        let flags: UInt8 = naturalScroll.map { $0 ? 3 : 2 } ?? 0
        var p = Data([flags, UInt8(tz.count)])
        p.append(contentsOf: tz)
        return frame(.prefs, p)
    }

    /// The notch of one scanout's screen in its pixels, origin top left;
    /// zero height for none.
    static func notch(scanout: UInt32, x: UInt32, y: UInt32, width: UInt32, height: UInt32) -> Data {
        var p = Data()
        for v in [scanout, x, y, width, height] { p.append(le: v) }
        return frame(.notch, p)
    }

    struct DisplayState {
        var scanout: UInt32
        var enabled: Bool
        var width: UInt32
        var height: UInt32
        var refreshHz: UInt32
        var widthMM: UInt16
        var heightMM: UInt16
    }

    static func displays(_ states: [DisplayState]) -> Data {
        var p = Data()
        for d in states {
            for v in [d.scanout, d.enabled ? 1 : 0, d.width, d.height, d.refreshHz] { p.append(le: v) }
            p.append(le: d.widthMM)
            p.append(le: d.heightMM)
        }
        return frame(.displays, p)
    }
}

extension Data {
    mutating func append<T: FixedWidthInteger>(le v: T) {
        Swift.withUnsafeBytes(of: v.littleEndian) { append(contentsOf: $0) }
    }
}
