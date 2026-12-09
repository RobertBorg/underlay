// Frame and vsync times for the harness's frames suite. Off unless asked
// for: SIGUSR2 starts a trace, the next SIGUSR2 writes it to
// $TMPDIR/underlay-frames-<pid>.csv and stops. All times are nanoseconds on
// CLOCK_UPTIME_RAW, the clock of Core Animation and of underlayd's stamps.
//
//   f,scanout,seq,dropped,flush_ns,recv_ns,applied_ns
//   v,scanout,timestamp_ns,target_ns
//   i,device,sent_ns
//   c,scanout,recv_ns,applied_ns
//
// A frame row is one guest frame given to a layer: when its flush reached
// underlayd, when the app got it, and when its transaction was committed. A
// vsync row is one display-link tick of the screen showing that scanout. An
// input row is one input report sent to underlayd, by device byte; a cursor
// row is one move of the guest's cursor drawn by the app. The latency suite
// uses the last two.
import AppKit
import QuartzCore

func uptimeNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

final class FrameTrace {
    private enum Row {
        case frame(UInt32, UInt64, UInt32, UInt64, UInt64, UInt64)
        case vsync(UInt32, UInt64, UInt64)
        case input(UInt8, UInt64)
        case cursor(UInt32, UInt64, UInt64)
    }

    private final class Tick: NSObject {
        let scanout: UInt32
        unowned let trace: FrameTrace
        init(_ scanout: UInt32, _ trace: FrameTrace) { self.scanout = scanout; self.trace = trace }
        @objc func tick(_ link: CADisplayLink) {
            trace.add(.vsync(scanout, UInt64(link.timestamp * 1e9), UInt64(link.targetTimestamp * 1e9)))
        }
    }

    private let lock = NSLock()
    private var rows: [Row] = []
    private var links: [CADisplayLink] = []
    private var recording = false

    var path: URL {
        URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("underlay-frames-\(getpid()).csv")
    }

    var isOn: Bool {
        lock.lock(); defer { lock.unlock() }
        return recording
    }

    /// Main thread. `views` are the screens' views, by scanout.
    func toggle(views: [Int: NSView]) {
        if links.isEmpty {
            lock.lock(); rows = []; rows.reserveCapacity(1 << 16); recording = true; lock.unlock()
            for (scanout, view) in views {
                let link = view.displayLink(target: Tick(UInt32(scanout), self), selector: #selector(Tick.tick))
                link.preferredFrameRateRange = CAFrameRateRange(minimum: 120, maximum: 120, preferred: 120)
                link.add(to: .main, forMode: .common)
                links.append(link)
            }
            NSLog("Underlay: frame trace on")
        } else {
            links.forEach { $0.invalidate() }
            links = []
            lock.lock(); recording = false; let taken = rows; rows = []; lock.unlock()
            var out = ""
            out.reserveCapacity(taken.count * 48)
            for r in taken {
                switch r {
                case let .frame(s, seq, dropped, flush, recv, applied):
                    out += "f,\(s),\(seq),\(dropped),\(flush),\(recv),\(applied)\n"
                case let .vsync(s, ts, target):
                    out += "v,\(s),\(ts),\(target)\n"
                case let .input(d, sent):
                    out += "i,\(d),\(sent)\n"
                case let .cursor(s, recv, applied):
                    out += "c,\(s),\(recv),\(applied)\n"
                }
            }
            do {
                try out.write(to: path, atomically: true, encoding: .utf8)
                NSLog("Underlay: frame trace of %d rows in %@", taken.count, path.path)
            } catch {
                NSLog("Underlay: writing the frame trace: %@", error.localizedDescription)
            }
        }
    }

    func frame(scanout: UInt32, seq: UInt64, dropped: UInt32, flushNs: UInt64, recvNs: UInt64, appliedNs: UInt64) {
        add(.frame(scanout, seq, dropped, flushNs, recvNs, appliedNs))
    }

    func input(device: UInt8, sentNs: UInt64) { add(.input(device, sentNs)) }

    func cursor(scanout: UInt32, recvNs: UInt64, appliedNs: UInt64) { add(.cursor(scanout, recvNs, appliedNs)) }

    private func add(_ r: Row) {
        lock.lock()
        if recording { rows.append(r) }
        lock.unlock()
    }
}
