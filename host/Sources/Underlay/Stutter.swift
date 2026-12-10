// Stutter: frames the guest meant to show on time and did not. The pacer
// tells this, at each vsync, which shown frames were new; a hitch is a gap
// of more than two and a half vsyncs between frames that came at the full
// rate on both sides of it. A guest that draws at a steady lower rate (a
// 60 fps video, a 30 fps game) has no hitches, and one that stops drawing
// because nothing moves has none either: the gap must close within 250 ms
// and full-rate frames must follow. Every hitch goes to the log, with a
// note when the shader log grew around it (a Metal compile, shaders.rs in
// underlayd). Ctrl-Opt-Cmd-F shows the figures over the guest's screen.
import AppKit
import QuartzCore

final class Stutter {
    /// The shader log underlayd keeps, to tell a compile's hitch apart.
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

    /// When the newest pointer reports left for the guest, to tell a
    /// frame that came late under a moving finger from a pause of the
    /// finger's own.
    private static let inputLock = NSLock()
    private static var inputs: [UInt64] = []

    /// Any thread: a touchpad or mouse report went to the guest.
    static func input(at ns: UInt64) {
        inputLock.lock()
        inputs.append(ns)
        if inputs.count > 256 { inputs.removeFirst(128) }
        inputLock.unlock()
    }

    private static func inputs(from: UInt64, to: UInt64) -> Int {
        inputLock.lock(); defer { inputLock.unlock() }
        return inputs.reduce(0) { $0 + ($1 >= from && $1 <= to ? 1 : 0) }
    }

    /// The frames up to the late one, each with its times in ms after the
    /// vsync that showed the frame before the gap: when the guest was let
    /// go for it (and why), when its flush reached underlayd, when the app
    /// got it and gave it to the layer.
    static func account(_ history: [(seq: UInt64, times: Times)], shown seq: UInt64, before: UInt64) -> String {
        func ms(_ t: UInt64) -> String { String(format: "%.1f", (Double(t) - Double(before)) / 1e6) }
        let frames = history.filter { $0.seq <= seq }.suffix(5)
        // Reports sent while the late frame was awaited: many mean the
        // finger moved all along and the frame is late; none, that the
        // picture had no reason to change.
        let moved = frames.last.map { inputs(from: $0.times.released > 0 ? $0.times.released : before, to: $0.times.flush) } ?? 0
        return "\(moved) pointer reports meanwhile; " + frames.map { f in
            let t = f.times
            let go = t.released > 0 ? "go \(ms(t.released)) \(Times.whys[Int(min(t.why, 4))]) " : ""
            return "#\(f.seq) \(go)flush \(ms(t.flush)) got \(ms(t.received)) set \(ms(t.applied))"
        }.joined(separator: "; ")
    }

    /// Main thread: one per scanout, fed by its pacer.
    final class Meter {
        let scanout: UInt32
        private(set) var shown: [UInt64] = []
        /// The newest vsyncs a new frame was shown at, newest last.
        private var recent: [UInt64] = []
        private var period: UInt64 = 8_333_333
        private var pending: (gap: UInt64, at: UInt64, after: Int, account: String)?
        private(set) var hitches = 0
        private(set) var last: (gap: UInt64, at: UInt64)?
        /// Worst gaps of the last five seconds, among frames at full rate.
        private var gaps: [(gap: UInt64, at: UInt64)] = []

        init(scanout: UInt32) { self.scanout = scanout }

        func frame(vsync: UInt64, period: UInt64, seq: UInt64, history: [(seq: UInt64, times: Times)]) {
            if period > 0 { self.period = period }
            let full = self.period * 3 / 2
            shown.append(vsync)
            shown.removeAll { vsync - $0 > 1_000_000_000 }
            if let prev = recent.last {
                let gap = vsync - prev
                if gap <= 250_000_000 {
                    gaps.append((gap, vsync))
                }
                if var p = pending {
                    if gap <= full {
                        p.after += 1
                        pending = p.after >= 2 ? nil : p
                        if p.after >= 2 { hitch(p.gap, at: p.at, account: p.account) }
                    } else {
                        pending = nil
                    }
                }
                let before = recent.count >= 3
                    && zip(recent.dropFirst(), recent).allSatisfy { $0 - $1 <= full }
                if before && gap > self.period * 5 / 2 && gap <= 250_000_000 {
                    pending = (gap, vsync, 0, Stutter.account(history, shown: seq, before: prev))
                }
            }
            recent.append(vsync)
            if recent.count > 3 { recent.removeFirst() }
            gaps.removeAll { vsync - $0.at > 5_000_000_000 }
        }

        var fps: Int { shown.count }

        /// The longest gap of the last five seconds, in ms.
        var worst: Double { Double(gaps.map(\.gap).max() ?? 0) / 1e6 }

        private func hitch(_ gap: UInt64, at: UInt64, account: String) {
            hitches += 1
            last = (gap, at)
            let ms = Double(gap) / 1e6
            let missed = Int((Double(gap) / Double(period)).rounded()) - 1
            // Mesa writes a shader's source once it compiled, so look a
            // moment later.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [scanout] in
                let compiled = Stutter.shaderLogChanged(near: at) ? ", a new shader compiled" : ""
                NSLog("Underlay: hitch on screen %d: %.0f ms, %d frames missed%@, shown at %.1f: %@", scanout, ms, missed, compiled, ms, account)
            }
        }
    }

    /// Whether the shader log gained a file within a second of `at`
    /// (CLOCK_UPTIME_RAW ns).
    static func shaderLogChanged(near at: UInt64) -> Bool {
        guard let dir = shaderLog else { return false }
        var st = stat()
        guard stat(dir.path, &st) == 0 else { return false }
        let mtime = Double(st.st_mtimespec.tv_sec) + Double(st.st_mtimespec.tv_nsec) / 1e9
        let ago = Date().timeIntervalSince1970 - mtime
        let hitchAgo = Double(uptimeNs() &- at) / 1e9
        return abs(ago - hitchAgo) < 1
    }

    /// The number of shaders in the log.
    static func shaderCount() -> Int? {
        guard let dir = shaderLog else { return nil }
        return (try? FileManager.default.contentsOfDirectory(atPath: dir.path))?.filter { $0.hasSuffix(".metal") }.count
    }
}

/// The figures over a screen: frames shown in the last second, the longest
/// gap of the last five, the hitches since start, and the shaders Metal
/// compiled since start.
final class StutterHUD {
    let layer = CATextLayer()
    private var timer: Timer?
    private var shadersAtStart: Int?

    init() {
        layer.font = NSFont.monospacedSystemFont(ofSize: 12, weight: .medium)
        layer.fontSize = 12
        layer.foregroundColor = NSColor.white.cgColor
        layer.backgroundColor = NSColor(white: 0, alpha: 0.6).cgColor
        layer.cornerRadius = 6
        layer.alignmentMode = .left
        layer.isHidden = true
        layer.zPosition = 10
        layer.actions = ["contents": NSNull(), "hidden": NSNull(), "position": NSNull(), "bounds": NSNull()]
    }

    var isOn: Bool { !layer.isHidden }

    /// Main thread.
    func show(_ on: Bool, meter: @escaping () -> Stutter.Meter?) {
        timer?.invalidate()
        timer = nil
        layer.isHidden = !on
        guard on else { return }
        shadersAtStart = shadersAtStart ?? Stutter.shaderCount()
        let update = { [weak self] in
            guard let self, let m = meter() else { return }
            var text = String(format: " %3d fps   worst %4.0f ms \n hitches %d", m.fps, m.worst, m.hitches)
            if let l = m.last {
                text += String(format: " (last %.0f ms, %.0f s ago)", Double(l.gap) / 1e6, Double(uptimeNs() &- l.at) / 1e9)
            }
            text += " \n"
            if let now = Stutter.shaderCount(), let start = self.shadersAtStart {
                text += " shaders compiled +\(now - start) \n"
            }
            self.layer.string = text
        }
        update()
        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in update() }
    }

    /// Top right of `bounds`, inside the notch-free part.
    func place(in bounds: CGRect, scale: CGFloat) {
        layer.contentsScale = scale
        let size = CGSize(width: 330, height: 54)
        layer.frame = CGRect(x: bounds.maxX - size.width - 16, y: bounds.maxY - size.height - 48,
                             width: size.width, height: size.height)
    }
}
