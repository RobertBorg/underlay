// The built-in trackpad's contacts from MultitouchSupport, the private
// framework under AppKit's touches. AppKit gives each touch's position only;
// this gives its size too, which the guest's libinput needs to tell a
// resting palm or thumb from a finger. Loaded at run time: without it, or
// on a Mac where it changed, the app keeps using AppKit's touches.
import Foundation

/// One contact on the trackpad: position as a fraction of the surface
/// (origin bottom left, as NSTouch), the ellipse's axes in millimetres.
struct Contact {
    let id: AnyHashable
    let x: Double
    let y: Double
    let major: Double
    let minor: Double
}

final class Multitouch {
    /// Called on the framework's thread with the contacts down now, every
    /// frame while any are, and once with none after the last lifts.
    private static var onFrame: (([Contact]) -> Void)?

    /// The framework's per-contact record, MTTouch, as read by offset.
    private enum Touch {
        static let stride = 96
        static let pathIndex = 16, state = 20
        static let x = 32, y = 36
        static let majorAxis = 60, minorAxis = 64
    }

    /// MTTouchState: the finger made contact, or is touching.
    private static let touching: ClosedRange<Int32> = 3...4

    /// With UNDERLAY_INPUT_LOG=1, the trackpad's frame rate: every 500
    /// frames, the intervals between them (those under 50 ms).
    private static let logRate = ProcessInfo.processInfo.environment["UNDERLAY_INPUT_LOG"] == "1"
    private static var lastFrame = 0.0
    private static var intervals: [Double] = []

    private static func rate(_ timestamp: Double) {
        guard logRate else { return }
        let d = (timestamp - lastFrame) * 1000
        lastFrame = timestamp
        if d > 0 && d < 50 { intervals.append(d) }
        guard intervals.count >= 500 else { return }
        let sorted = intervals.sorted()
        intervals = []
        NSLog("Underlay: trackpad frames every %.2f ms (5%% %.2f, 95%% %.2f, longest %.2f)",
              sorted[250], sorted[25], sorted[475], sorted[499])
    }

    private typealias Callback = @convention(c) (UnsafeMutableRawPointer?, UnsafeMutableRawPointer?, Int32, Double, Int32) -> Int32

    private let device: UnsafeMutableRawPointer

    /// Starts reading the built-in trackpad, or nil when there is none or
    /// the framework is not as expected.
    init?(onFrame: @escaping ([Contact]) -> Void) {
        guard let h = dlopen("/System/Library/PrivateFrameworks/MultitouchSupport.framework/MultitouchSupport", RTLD_NOW),
              let createList = dlsym(h, "MTDeviceCreateList"),
              let isBuiltIn = dlsym(h, "MTDeviceIsBuiltIn"),
              let register = dlsym(h, "MTRegisterContactFrameCallback"),
              let start = dlsym(h, "MTDeviceStart")
        else { return nil }
        typealias CreateList = @convention(c) () -> Unmanaged<CFArray>?
        typealias IsBuiltIn = @convention(c) (UnsafeMutableRawPointer) -> Bool
        typealias Register = @convention(c) (UnsafeMutableRawPointer, Callback) -> Void
        typealias Start = @convention(c) (UnsafeMutableRawPointer, Int32) -> Int32
        guard let list = unsafeBitCast(createList, to: CreateList.self)()?.takeRetainedValue() as? [AnyObject]
        else { return nil }
        let devices = list.map { Unmanaged.passUnretained($0).toOpaque() }
        guard let device = devices.first(where: { unsafeBitCast(isBuiltIn, to: IsBuiltIn.self)($0) }) else { return nil }
        self.device = device
        // The list holds the device; keep it alive with the reader.
        _ = Unmanaged.passRetained(list as CFArray)
        Multitouch.onFrame = onFrame
        unsafeBitCast(register, to: Register.self)(device, { _, touches, count, timestamp, _ in
            Multitouch.rate(timestamp)
            var contacts: [Contact] = []
            if let touches {
                for i in 0..<Int(max(count, 0)) {
                    let t = touches + i * Touch.stride
                    func int(_ o: Int) -> Int32 { t.loadUnaligned(fromByteOffset: o, as: Int32.self) }
                    func float(_ o: Int) -> Double { Double(t.loadUnaligned(fromByteOffset: o, as: Float.self)) }
                    guard Multitouch.touching.contains(int(Touch.state)) else { continue }
                    contacts.append(Contact(id: AnyHashable(int(Touch.pathIndex)), x: float(Touch.x), y: float(Touch.y),
                                            major: float(Touch.majorAxis), minor: float(Touch.minorAxis)))
                }
            }
            Multitouch.onFrame?(contacts)
            return 0
        })
        guard unsafeBitCast(start, to: Start.self)(device, 0) == 0 else { return nil }
    }
}
