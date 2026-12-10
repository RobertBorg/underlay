// Frame statistics: what reached the glass and when, and why a frame was
// late when one was. The pacer tells a Meter, at each vsync, which shown
// frame was new, with the times of its way here (Times).
//
// A hitch is a frame that came late to a picture that was moving: a gap of
// more than two and a half vsyncs between frames that came at the full rate
// on both sides of it. A guest that draws at a steady lower rate (a 60 fps
// video, a 30 fps game) has no hitches, and one that stops drawing because
// nothing moves has none either: the gap must close within 250 ms and
// full-rate frames must follow.
//
// Such a gap is not always a late frame, though: an animation that ends
// just before another begins looks the same from here, as nothing says
// what the guest meant to draw. So each gap is given its cause from what
// is known, and only a known cause counts as a hitch:
//
//   shader   a draw waited for the GPU driver to compile a pipeline
//            (underlayd reports the driver's own count, Kind.stats)
//   host     the frame was here in time and shown late, or the guest was
//            let go late for it
//   guest    the guest took long over the frame while two fingers were on
//            the trackpad or a wheel turned: scrolling, which redraws at
//            every step
//   pause    none of these: counted apart, and not a hitch
//
// Every gap goes to the log with its cause and the frames' times.
// Ctrl-Opt-Cmd-F shows the figures over the guest's screen.
import AppKit
import QuartzCore

final class Stutter {
    /// The shader log underlayd keeps: the sources Metal has compiled.
    static var shaderLog: URL?

    /// A frame's way here, in CLOCK_UPTIME_RAW ns: when the guest's flush
    /// before it was let go (and why, as underlayd's pacing numbers it),
    /// when its own flush reached underlayd, when the app got it and when
    /// it was given to the layer.
    struct Times {
        var released: UInt64, why: UInt32
        var flush: UInt64, received: UInt64, applied: UInt64

        static let whys = ["unpaced", "timed", "reported", "deadline", "unshown"]
    }

    enum Cause: Equatable {
        case shader(ms: Double), host, guest, pause

        var isHitch: Bool { self != .pause }

        var text: String {
            switch self {
            case .shader(let ms): return String(format: "shader compile (%.0f ms)", ms)
            case .host: return "host late"
            case .guest: return "guest late while scrolling"
            case .pause: return "pause"
            }
        }
    }

    private static let lock = NSLock()

    /// When the newest pointer reports left for the guest, and whether
    /// each was of a scroll: to tell a frame that came late under moving
    /// fingers from a pause of the picture's own.
    private static var inputs: [(at: UInt64, scroll: Bool)] = []

    /// Any thread: a touchpad or mouse report went to the guest.
    static func input(at ns: UInt64, scroll: Bool) {
        lock.lock()
        inputs.append((ns, scroll))
        if inputs.count > 512 { inputs.removeFirst(256) }
        lock.unlock()
    }

    private static func inputs(from: UInt64, to: UInt64) -> (all: Int, scroll: Int) {
        lock.lock(); defer { lock.unlock() }
        var all = 0, scroll = 0
        for i in inputs where i.at >= from && i.at <= to {
            all += 1
            if i.scroll { scroll += 1 }
        }
        return (all, scroll)
    }

    /// The GPU driver's compiles since the guest started (underlay_proto's
    /// Stats): pipelines compiled, draws that waited for one, and the time
    /// in each.
    struct Compiles {
        var compiles: UInt64 = 0, compileNs: UInt64 = 0, waits: UInt64 = 0, waitNs: UInt64 = 0
    }

    private static var compiles = Compiles()
    /// What each report added to the waiting, and when its last wait ended.
    private static var waited: [(end: UInt64, ns: UInt64)] = []

    static var compiled: Compiles {
        lock.lock(); defer { lock.unlock() }
        return compiles
    }

    /// Any thread: underlayd's report of the driver's counters.
    static func stats(_ p: Data) {
        guard p.count == 48 else { return }
        let f = (0..<6).map { i in p.withUnsafeBytes { UInt64(littleEndian: $0.loadUnaligned(fromByteOffset: i * 8, as: UInt64.self)) } }
        lock.lock()
        // A new boot counts from nothing again.
        let before = f[3] >= compiles.waitNs ? compiles.waitNs : 0
        if f[3] > before {
            waited.append((f[4], f[3] - before))
            if waited.count > 64 { waited.removeFirst(32) }
        }
        compiles = Compiles(compiles: f[0], compileNs: f[1], waits: f[2], waitNs: f[3])
        lock.unlock()
    }

    /// A new boot: its driver counts from nothing.
    static func newBoot() {
        lock.lock()
        compiles = Compiles()
        waited.removeAll()
        lock.unlock()
    }

    /// The time draws waited for compiles in reports whose last wait ended
    /// between `from` and `to`. A report covers a quarter of a second, so
    /// the window is that much wider than the gap asked about.
    private static func waited(from: UInt64, to: UInt64) -> UInt64 {
        lock.lock(); defer { lock.unlock() }
        return waited.reduce(0) { $0 + ($1.end + 20_000_000 >= from && $1.end <= to + 20_000_000 ? $1.ns : 0) }
    }

    /// The frames up to the late one, each with its times in ms after the
    /// vsync that showed the frame before the gap: when the guest was let
    /// go for it (and why), when its flush reached underlayd, when the app
    /// got it and gave it to the layer.
    static func account(_ history: [(seq: UInt64, times: Times)], shown seq: UInt64, before: UInt64) -> String {
        func ms(_ t: UInt64) -> String { String(format: "%.1f", (Double(t) - Double(before)) / 1e6) }
        return history.filter { $0.seq <= seq }.suffix(5).map { f in
            let t = f.times
            let go = t.released > 0 ? "go \(ms(t.released)) \(Times.whys[Int(min(t.why, 4))]) " : ""
            return "#\(f.seq) \(go)flush \(ms(t.flush)) got \(ms(t.received)) set \(ms(t.applied))"
        }.joined(separator: "; ")
    }

    /// One frame on the glass.
    struct Frame {
        /// The vsync it showed at, and the time since the frame before.
        var at: UInt64, gap: UInt64
        var seq: UInt64
        /// From the guest's flush reaching underlayd to the app having it,
        /// to the layer having it, to the vsync.
        var transport: UInt64, apply: UInt64, wait: UInt64
        var why: UInt32
    }

    struct Event {
        var at: UInt64, gap: UInt64, cause: Cause
    }

    /// Main thread: one per scanout, fed by its pacer.
    final class Meter {
        let scanout: UInt32
        /// The newest frames, oldest first.
        private(set) var frames: [Frame] = []
        private(set) var period: UInt64 = 8_333_333
        /// A gap that waits for the frames after it to say what it was.
        private var pending: (gap: UInt64, before: UInt64, at: UInt64, after: Int, times: Times?, account: String)?
        private(set) var events: [Event] = []
        private(set) var counts: (shader: Int, host: Int, guest: Int, pause: Int) = (0, 0, 0, 0)
        private(set) var last: Event?
        private(set) var since = uptimeNs()

        static let kept = 360

        init(scanout: UInt32) { self.scanout = scanout }

        var hitches: Int { counts.shader + counts.host + counts.guest }

        func frame(vsync: UInt64, period: UInt64, seq: UInt64, history: [(seq: UInt64, times: Times)]) {
            if period > 0 { self.period = period }
            let full = self.period * 3 / 2
            let times = history.last { $0.seq == seq }?.times
            let prev = frames.last?.at
            let gap = prev.map { vsync &- $0 } ?? 0
            if prev != nil, let p = pending {
                if gap <= full {
                    pending = p.after >= 1 ? nil : (p.gap, p.before, p.at, p.after + 1, p.times, p.account)
                    if p.after >= 1 { settle(p.gap, before: p.before, at: p.at, times: p.times, account: p.account) }
                } else {
                    pending = nil
                }
            }
            if let prev, gap > self.period * 5 / 2, gap <= 250_000_000 {
                // At the full rate before it: three frames a vsync apart.
                let before = frames.suffix(3)
                if before.count == 3, before.dropFirst().allSatisfy({ $0.gap <= full }) {
                    pending = (gap, prev, vsync, 0, times, Stutter.account(history, shown: seq, before: prev))
                }
            }
            var f = Frame(at: vsync, gap: gap, seq: seq, transport: 0, apply: 0, wait: 0, why: 0)
            if let t = times {
                f.transport = t.received &- t.flush
                f.apply = t.applied &- t.received
                f.wait = vsync > t.applied ? vsync - t.applied : 0
                f.why = t.released > 0 ? min(t.why, 4) : 0
            }
            frames.append(f)
            if frames.count > Meter.kept { frames.removeFirst(frames.count - Meter.kept) }
        }

        /// Frames shown in the last second.
        func fps(now: UInt64) -> Int { frames.reduce(0) { $0 + (now &- $1.at <= 1_000_000_000 ? 1 : 0) } }

        /// Frames the guest drew in the last second: more than were shown
        /// when it drew two within a vsync and the first was never seen.
        func drawn(now: UInt64) -> Int {
            let recent = frames.filter { now &- $0.at <= 1_000_000_000 }
            guard let first = recent.first, let last = recent.last, last.seq >= first.seq else { return recent.count }
            return Int(last.seq - first.seq) + 1
        }

        /// The gap confirmed, a moment later so that the driver's report of
        /// a compile in it has arrived.
        private func settle(_ gap: UInt64, before: UInt64, at: UInt64, times: Times?, account: String) {
            let period = self.period
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { [weak self] in
                guard let self else { return }
                let compile = Stutter.waited(from: before, to: at)
                let moved = Stutter.inputs(from: before &- 50_000_000, to: times?.flush ?? at)
                let cause: Cause
                if compile >= period {
                    cause = .shader(ms: Double(compile) / 1e6)
                } else if let t = times, t.flush + period + period / 4 <= at {
                    // Here more than a vsync before it showed.
                    cause = .host
                } else if let t = times, t.released > before + period * 3 / 2, t.why >= 3 {
                    // Let go late, by the deadline: the report of the frame
                    // before never came.
                    cause = .host
                } else if moved.scroll >= 2 {
                    cause = .guest
                } else {
                    cause = .pause
                }
                let e = Event(at: at, gap: gap, cause: cause)
                self.events.append(e)
                if self.events.count > 64 { self.events.removeFirst(32) }
                switch cause {
                case .shader: self.counts.shader += 1
                case .host: self.counts.host += 1
                case .guest: self.counts.guest += 1
                case .pause: self.counts.pause += 1
                }
                if cause.isHitch { self.last = e }
                let ms = Double(gap) / 1e6
                let missed = Int((Double(gap) / Double(period)).rounded()) - 1
                NSLog("Underlay: %@ on screen %d: %.0f ms, %d frames missed, %@; %d pointer reports meanwhile, %d of a scroll; %@",
                      cause.isHitch ? "hitch" : "gap", self.scanout, ms, missed, cause.text, moved.all, moved.scroll, account)
            }
        }
    }

    /// The number of shaders in the log.
    static func shaderCount() -> Int? {
        guard let dir = shaderLog else { return nil }
        return (try? FileManager.default.contentsOfDirectory(atPath: dir.path))?.filter { $0.hasSuffix(".metal") }.count
    }
}

/// The figures over a screen, drawn four times a second, as a table: a
/// label to a row, a number with its unit or name to a cell.
///
///   119 fps                      120 Hz
///   [a bar a frame, three seconds]
///   FRAME    median   p99      max
///   GLASS    total    host     app      vsync
///   PACING   vsync    late
///   HITCHES  total    shader   host     guest
///   SHADERS  built    stalls   stalled
final class StutterHUD: NSObject, CALayerDelegate {
    let layer = CALayer()
    private var timer: Timer?
    private var meter: () -> Stutter.Meter? = { nil }

    static let size = CGSize(width: 340, height: 222)

    override init() {
        super.init()
        layer.backgroundColor = NSColor(white: 0.04, alpha: 0.82).cgColor
        layer.cornerRadius = 10
        layer.borderWidth = 0.5
        layer.borderColor = NSColor(white: 1, alpha: 0.16).cgColor
        layer.isHidden = true
        layer.zPosition = 10
        layer.needsDisplayOnBoundsChange = true
        layer.delegate = self
        layer.actions = ["contents": NSNull(), "hidden": NSNull(), "position": NSNull(), "bounds": NSNull()]
    }

    var isOn: Bool { !layer.isHidden }

    /// Main thread.
    func show(_ on: Bool, meter: @escaping () -> Stutter.Meter?) {
        timer?.invalidate()
        timer = nil
        self.meter = meter
        layer.isHidden = !on
        guard on else { return }
        layer.setNeedsDisplay()
        timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in self?.layer.setNeedsDisplay() }
    }

    /// Top right of `bounds`, inside the notch-free part.
    func place(in bounds: CGRect, scale: CGFloat) {
        layer.contentsScale = scale
        let size = StutterHUD.size
        layer.frame = CGRect(x: bounds.maxX - size.width - 16, y: bounds.maxY - size.height - 48,
                             width: size.width, height: size.height)
    }

    private static let good = NSColor(srgbRed: 0.35, green: 0.85, blue: 0.50, alpha: 1)
    private static let fair = NSColor(srgbRed: 0.98, green: 0.78, blue: 0.25, alpha: 1)
    private static let bad = NSColor(srgbRed: 1.00, green: 0.38, blue: 0.35, alpha: 1)
    private static let dim = NSColor(white: 1, alpha: 0.5)

    private static func median(_ v: [UInt64]) -> Double {
        guard !v.isEmpty else { return 0 }
        return Double(v.sorted()[v.count / 2]) / 1e6
    }

    private static func percentile(_ v: [UInt64], _ q: Double) -> Double {
        guard !v.isEmpty else { return 0 }
        return Double(v.sorted()[min(v.count - 1, Int(Double(v.count) * q))]) / 1e6
    }

    func draw(_ layer: CALayer, in ctx: CGContext) {
        guard let m = meter() else { return }
        let now = uptimeNs()
        let bounds = layer.bounds
        NSGraphicsContext.saveGraphicsState()
        // Top-left origin, as the text is laid out.
        ctx.translateBy(x: 0, y: bounds.height)
        ctx.scaleBy(x: 1, y: -1)
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
        defer { NSGraphicsContext.restoreGraphicsState() }

        let pad: CGFloat = 14
        @discardableResult
        func text(_ s: String, _ x: CGFloat, _ y: CGFloat, size: CGFloat = 12, weight: NSFont.Weight = .medium,
                  color: NSColor = .white, right: Bool = false) -> CGFloat {
            let a = NSAttributedString(string: s, attributes: [
                .font: NSFont.monospacedSystemFont(ofSize: size, weight: weight), .foregroundColor: color,
            ])
            let w = a.size().width
            a.draw(at: CGPoint(x: right ? x - w : x, y: y))
            return w
        }

        let period = Double(m.period) / 1e6
        let hz = period > 0 ? (1000 / period).rounded() : 0
        let frames = m.frames
        // The picture moving: frames no more than a quarter of a second apart.
        let moving = frames.filter { now &- $0.at <= 3_000_000_000 && $0.gap > 0 && $0.gap <= 250_000_000 }
        let gaps = moving.map(\.gap)
        let idle = frames.last.map { now &- $0.at > 300_000_000 } ?? true
        let fps = m.fps(now: now), drawn = m.drawn(now: now)

        // The rate.
        let rateColor: NSColor = idle ? StutterHUD.dim : Double(fps) >= hz * 0.92 ? StutterHUD.good : .white
        let w = text(idle ? "idle" : "\(fps)", pad, 8, size: 28, weight: .semibold, color: rateColor)
        if !idle { text("fps", pad + w + 6, 22, size: 12, color: StutterHUD.dim) }
        text("\(Int(hz)) Hz", bounds.width - pad, 10, color: StutterHUD.dim, right: true)
        if !idle, drawn > fps { text("\(drawn - fps) unseen", bounds.width - pad, 26, size: 11, color: StutterHUD.fair, right: true) }

        // Frame times: a bar a frame, the newest at the right, against one
        // and two refreshes.
        let graph = CGRect(x: pad, y: 48, width: bounds.width - 2 * pad, height: 44)
        ctx.setFillColor(NSColor(white: 1, alpha: 0.06).cgColor)
        ctx.fill(graph)
        let top = max(period * 3, 1)
        func y(_ ms: Double) -> CGFloat { graph.maxY - CGFloat(min(ms, top) / top) * graph.height }
        ctx.setStrokeColor(NSColor(white: 1, alpha: 0.2).cgColor)
        ctx.setLineWidth(0.5)
        for k in [1.0, 2.0] {
            ctx.move(to: CGPoint(x: graph.minX, y: y(period * k)))
            ctx.addLine(to: CGPoint(x: graph.maxX, y: y(period * k)))
        }
        ctx.strokePath()
        let slots = Int(graph.width / 1.5)
        let bars = Array(frames.suffix(slots))
        let barWidth = graph.width / CGFloat(max(1, slots))
        for (i, f) in bars.enumerated() where f.gap > 0 {
            let ms = Double(f.gap) / 1e6
            // A gap this long is the picture at rest, not a late frame.
            let rest = f.gap > 250_000_000
            let color: NSColor = rest ? NSColor(white: 1, alpha: 0.25) : ms <= period * 1.5 ? StutterHUD.good
                : ms <= period * 2.5 ? StutterHUD.fair : StutterHUD.bad
            ctx.setFillColor(color.cgColor)
            let x = graph.maxX - CGFloat(bars.count - i) * barWidth
            let barTop = rest ? graph.maxY - 2 : y(ms)
            ctx.fill(CGRect(x: x, y: barTop, width: max(1, barWidth - 0.5), height: graph.maxY - barTop))
        }

        // The table: a label, then cells of a number over its name.
        let columns: [CGFloat] = [82, 150, 214, 278]
        var row: CGFloat = 102
        func cells(_ label: String, _ values: [(String, String, NSColor)]) {
            text(label, pad, row + 1, size: 10, weight: .semibold, color: StutterHUD.dim)
            for (i, v) in values.prefix(columns.count).enumerated() {
                let w = text(v.0, columns[i], row, color: v.2)
                text(v.1, columns[i] + w + 3, row + 2, size: 9, weight: .regular, color: StutterHUD.dim)
            }
            row += 23
        }
        func ms(_ v: Double) -> String { v >= 100 ? String(format: "%.0f", v) : String(format: "%.1f", v) }
        let none = moving.isEmpty

        cells("FRAME", none ? [("–", "ms", StutterHUD.dim)] : [
            (ms(StutterHUD.median(gaps)), "ms", .white),
            (ms(StutterHUD.percentile(gaps, 0.99)), "p99", .white),
            (ms(Double(gaps.max() ?? 0) / 1e6), "max", .white),
        ])

        let timed = moving.filter { $0.transport > 0 || $0.wait > 0 }
        let host = StutterHUD.median(timed.map(\.transport)), app = StutterHUD.median(timed.map(\.apply))
        let vsync = StutterHUD.median(timed.map(\.wait))
        cells("GLASS", timed.isEmpty ? [("–", "ms", StutterHUD.dim)] : [
            (ms(host + app + vsync), "ms", .white), (ms(host), "host", .white), (ms(app), "app", .white), (ms(vsync), "vsync", .white),
        ])

        let paced = moving.filter { $0.why > 0 }
        if paced.isEmpty {
            cells("PACING", [(none ? "–" : "off", "", StutterHUD.dim)])
        } else {
            let pct = { (n: Int) in "\(Int((Double(n) * 100 / Double(paced.count)).rounded()))%" }
            let on = paced.filter { $0.why == 1 || $0.why == 2 }.count, late = paced.filter { $0.why == 3 }.count
            cells("PACING", [
                (pct(on), "vsync", on * 100 >= paced.count * 95 ? StutterHUD.good : StutterHUD.fair),
                (pct(late), "late", late == 0 ? StutterHUD.dim : StutterHUD.fair),
            ])
        }

        let c = m.counts
        func count(_ n: Int, _ name: String) -> (String, String, NSColor) { ("\(n)", name, n == 0 ? StutterHUD.dim : .white) }
        cells("HITCHES", [
            ("\(m.hitches)", m.last.map { StutterHUD.ago(now &- $0.at) + " ago" } ?? "", m.hitches == 0 ? StutterHUD.good : StutterHUD.bad),
            count(c.shader, "shader"), count(c.host, "host"), count(c.guest, "guest"),
        ])

        let k = Stutter.compiled
        cells("SHADERS", [
            ("\(k.compiles)", "built", .white),
            ("\(k.waits)", "stalls", k.waits == 0 ? StutterHUD.good : .white),
            (String(format: "%.1f", Double(k.waitNs) / 1e9), "s", k.waits == 0 ? StutterHUD.dim : .white),
        ])
    }

    private static func ago(_ ns: UInt64) -> String {
        let s = Int(ns / 1_000_000_000)
        return s < 90 ? "\(s)s" : s < 5400 ? "\(s / 60)m" : "\(s / 3600)h"
    }
}
