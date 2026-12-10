// The Mac's screen stays on while the guest plays something. A film in
// the guest is no input to the Mac, whose idle timer would dim and turn
// off the screen in the middle of it; what in the guest holds its own idle
// timer back (a player, a browser) does so in ways that differ by desktop
// and never reach the Mac. What the app can see is the picture: a guest
// in front that has drawn at a film's rate or more for half a minute is
// being watched. A desktop at rest draws a few frames a second at most.
//
// `defaults write <bundle id> awakeWhilePlaying -bool NO` leaves the
// screen to the Mac's timer whatever the guest shows.
import AppKit

final class Awake {
    /// Frames shown so far, and whether the guest has the screen.
    private let frames: () -> Int
    private let inFront: () -> Bool
    private var timer: Timer?
    private var last = 0
    private var busy = 0
    private var quiet = 0
    private var activity: NSObjectProtocol?

    private static let tick = 5.0
    /// Frames a second that count as playing: under a film's 24, over
    /// anything a clock, a cursor or a progress bar draws.
    private static let rate = 20.0

    init(frames: @escaping () -> Int, inFront: @escaping () -> Bool) {
        self.frames = frames
        self.inFront = inFront
    }

    func start() {
        guard UserDefaults.standard.object(forKey: "awakeWhilePlaying") as? Bool ?? true else { return }
        last = frames()
        timer = Timer.scheduledTimer(withTimeInterval: Self.tick, repeats: true) { [weak self] _ in self?.look() }
    }

    private func look() {
        let now = frames()
        let playing = inFront() && Double(now - last) / Self.tick >= Self.rate
        last = now
        busy = playing ? busy + 1 : 0
        quiet = playing ? 0 : quiet + 1
        if activity == nil, busy >= 6 {
            activity = ProcessInfo.processInfo.beginActivity(options: .idleDisplaySleepDisabled, reason: "The guest is playing")
            NSLog("Underlay: the guest is playing; the Mac's screen stays on")
        } else if let a = activity, quiet >= 2 || !inFront() {
            ProcessInfo.processInfo.endActivity(a)
            activity = nil
            NSLog("Underlay: the guest is at rest; the screen is the Mac's timer's again")
        }
    }
}
