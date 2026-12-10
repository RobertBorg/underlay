// Synthetic trackpad contacts, for measuring the way from a finger to a
// scrolled page without a finger. Off unless UNDERLAY_SYNTH names a FIFO;
// each line written to it is a two-finger stroke:
//
//   scroll SECONDS RATE_HZ SPEED_MM_S [JITTER_MS]
//
// Two contacts go down, move along the trackpad's height at the speed for
// the time, with a frame every 1/RATE s (each late by up to JITTER, drawn
// evenly), and lift. A negative speed moves up. The frames take the way
// real contacts take from MultitouchSupport's thread on.
import Foundation

final class SyntheticTouch {
    private let trackpad: TrackpadInput
    private let heightMM: Double

    init?(trackpad: TrackpadInput?) {
        guard let path = ProcessInfo.processInfo.environment["UNDERLAY_SYNTH"], let trackpad else { return nil }
        self.trackpad = trackpad
        heightMM = Double(trackpad.size.height) / 100
        Thread.detachNewThread { [self] in
            Thread.current.qualityOfService = .userInteractive
            while true {
                // Opening blocks until a writer comes; reading ends when it goes.
                guard let f = FileHandle(forReadingAtPath: path) else { sleep(1); continue }
                let text = String(data: f.readDataToEndOfFile(), encoding: .utf8) ?? ""
                for line in text.split(separator: "\n") {
                    let w = line.split(separator: " ")
                    guard w.count >= 4, w[0] == "scroll", let secs = Double(w[1]), let rate = Double(w[2]),
                          let speed = Double(w[3]), rate > 0 else { continue }
                    stroke(seconds: secs, rate: rate, speed: speed, jitter: w.count > 4 ? Double(w[4]) ?? 0 : 0)
                }
            }
        }
    }

    private func stroke(seconds: Double, rate: Double, speed: Double, jitter: Double) {
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        func ticks(_ s: Double) -> UInt64 { UInt64(s * 1e9) * UInt64(tb.denom) / UInt64(tb.numer) }
        let start = mach_absolute_time()
        let frames = Int(seconds * rate)
        let y0 = speed > 0 ? 0.85 : 0.15
        for i in 0...frames {
            let t = Double(i) / rate
            mach_wait_until(start + ticks(t + Double.random(in: 0...max(jitter, 0)) / 1000))
            // Where the fingers are now, not where the frame was due: a
            // late frame of a real trackpad carries the later position.
            let now = Double(mach_absolute_time() - start) * Double(tb.numer) / Double(tb.denom) / 1e9
            let y = min(max(y0 - speed * now / heightMM, 0.02), 0.98)
            trackpad.updateSynthetic([
                Contact(id: AnyHashable(9001), x: 0.42, y: y, major: 11, minor: 7),
                Contact(id: AnyHashable(9002), x: 0.58, y: y, major: 11, minor: 7),
            ])
        }
        trackpad.updateSynthetic([])
        usleep(150_000)
    }
}
