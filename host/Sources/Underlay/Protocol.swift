// Mirrors crates/underlay-proto. Change both together.
import Foundation

enum Proto {
    static let version: UInt32 = 5
    /// underlayd's exit status when the guest reset itself (underlay-proto).
    static let resetExitCode: Int32 = 100
    static let diskInUseExitCode: Int32 = 101
    static let headerLength = 8
    static let absMax: Int32 = 32767

    enum Kind: UInt16 {
        case hello = 1, input = 2, shown = 3, stop = 4, displays = 5, wake = 6, notch = 7, power = 8
    }

    // Display channel message ids and the surfaces per scanout.
    static let ring = 3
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

    static func power(_ s: PowerState) -> Data {
        var p = Data()
        for v in [s.acOnline ? 1 : 0, s.present ? 1 : 0, s.status, s.capacity, s.energyNowUWh, s.energyFullUWh,
                  s.powerNowUW, s.voltageNowUV, s.timeToEmptyS, s.timeToFullS] as [UInt32] {
            p.append(le: v)
        }
        return frame(.power, p)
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
