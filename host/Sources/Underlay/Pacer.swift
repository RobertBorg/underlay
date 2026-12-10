// Tells underlayd, at each vsync of a screen, the newest frame that reached
// its layer before that vsync. underlayd releases the guest's flush for it,
// so the guest draws its next frame just after the Mac's vsync. The display
// link runs only while frames come.
import AppKit
import QuartzCore

final class Pacer: NSObject {
    private struct Applied { var generation: UInt32; var index: UInt32; var seq: UInt64; var at: UInt64; var times: Stutter.Times }

    let scanout: UInt32
    /// What the guest showed when, for the stutter figures.
    let meter: Stutter.Meter
    private let send: (Data) -> Void
    private let lock = NSLock()
    /// The two newest frames, newest last.
    private var applied: [Applied] = []
    private var reported: UInt64 = 0
    private var generation: UInt32 = 0
    /// The newest frames' ways here, shown or not, for a hitch's account.
    private var history: [(seq: UInt64, times: Stutter.Times)] = []
    private var running = false
    private var idleTicks = 0
    private var link: CADisplayLink?

    init(scanout: UInt32, view: NSView, send: @escaping (Data) -> Void) {
        self.scanout = scanout
        self.meter = Stutter.Meter(scanout: scanout)
        self.send = send
        super.init()
        attach(to: view)
    }

    /// Main thread. A display link of the view's, in place of any before:
    /// one whose window was taken off screen does not tick again when the
    /// window comes back.
    func attach(to view: NSView) {
        link?.invalidate()
        let link = view.displayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 120, maximum: 120, preferred: 120)
        lock.lock()
        link.isPaused = !running
        lock.unlock()
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Main thread. The display link holds its target; this lets go.
    func stop() {
        link?.invalidate()
        link = nil
    }

    /// Any thread: a frame was given to the layer at `times.applied`
    /// (CLOCK_UPTIME_RAW ns).
    func applied(generation: UInt32, index: UInt32, seq: UInt64, times: Stutter.Times) {
        lock.lock()
        // A new generation of surfaces numbers its frames from one again:
        // against the old count none of them would ever be reported, and
        // every flush would wait out underlayd's deadline.
        if generation != self.generation {
            self.generation = generation
            reported = 0
            applied.removeAll()
            history.removeAll()
        }
        applied.append(Applied(generation: generation, index: index, seq: seq, at: times.applied, times: times))
        if applied.count > 2 { applied.removeFirst() }
        history.append((seq, times))
        if history.count > 8 { history.removeFirst() }
        let start = !running
        running = true
        lock.unlock()
        if start {
            DispatchQueue.main.async { [weak self] in
                self?.idleTicks = 0
                self?.link?.isPaused = false
            }
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        let vsync = UInt64(link.timestamp * 1e9)
        let period = UInt32(clamping: Int64((link.targetTimestamp - link.timestamp) * 1e9))
        lock.lock()
        // A frame committed after this vsync shows at the next one.
        let shown = applied.last { $0.at <= vsync }
        var report: Applied?
        if let shown, shown.seq > reported {
            reported = shown.seq
            report = shown
        }
        if report == nil && applied.last.map({ $0.seq <= reported }) ?? true {
            idleTicks += 1
            if idleTicks > 4 {
                running = false
                link.isPaused = true
            }
        } else {
            idleTicks = 0
        }
        let history = self.history
        lock.unlock()
        if let r = report {
            meter.frame(vsync: vsync, period: UInt64(period), seq: r.seq, history: history)
            send(Proto.shown(scanout: scanout, generation: r.generation, index: r.index, periodNs: period, seq: r.seq, hostTime: vsync))
        }
    }
}
