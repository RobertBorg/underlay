// The Mac's mains and battery, for the guest's AC and BAT0 (through its
// agent). Read from the AppleSmartBattery registry entry, as `ioreg` shows
// it, on every power-source change IOKit reports and every 30 seconds for
// the power draw, which changes without one. Sent only when it changed.
import Foundation
import IOKit
import IOKit.ps

struct PowerState: Equatable {
    var acOnline = true
    var present = false
    /// Linux's POWER_SUPPLY_STATUS_*: 0 unknown, 1 charging, 2 discharging,
    /// 3 not charging, 4 full.
    var status: UInt32 = 0
    var capacity: UInt32 = 0
    var energyNowUWh: UInt32 = 0
    var energyFullUWh: UInt32 = 0
    var powerNowUW: UInt32 = 0
    var voltageNowUV: UInt32 = 0
    var timeToEmptyS: UInt32 = 0
    var timeToFullS: UInt32 = 0

    /// Now. A Mac without a battery is on mains with none present.
    static func read() -> PowerState {
        var s = PowerState()
        let service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("AppleSmartBattery"))
        guard service != 0 else { return s }
        defer { IOObjectRelease(service) }
        var props: Unmanaged<CFMutableDictionary>?
        guard IORegistryEntryCreateCFProperties(service, &props, kCFAllocatorDefault, 0) == KERN_SUCCESS,
              let d = props?.takeRetainedValue() as? [String: Any] else { return s }
        let data = d["BatteryData"] as? [String: Any] ?? [:]
        func int(_ v: Any?) -> Int? { (v as? NSNumber)?.intValue }
        s.present = d["BatteryInstalled"] as? Bool ?? true
        s.acOnline = d["ExternalConnected"] as? Bool ?? true
        let charging = d["IsCharging"] as? Bool ?? false
        let full = d["FullyCharged"] as? Bool ?? false
        // macOS keeps calling the battery fully charged for a while after
        // it is unplugged: off the charger, it is discharging.
        s.status = !s.acOnline ? 2 : charging ? 1 : full ? 4 : 3
        s.capacity = UInt32(clamping: int(d["CurrentCapacity"]) ?? 0)
        let mV = int(d["Voltage"]) ?? 0
        // mAh times mV is µWh; mA times mV is µW.
        // The energy left is put at the percentage macOS shows, not the raw
        // gauge's (a few points apart), since bars in the guest work the
        // percentage out from energy and should agree with the menu bar.
        if let mAh = int(data["FullChargeCapacity"]) {
            s.energyFullUWh = UInt32(clamping: mAh * mV)
            s.energyNowUWh = UInt32(clamping: Int(s.energyFullUWh) * Int(s.capacity) / 100)
        }
        s.powerNowUW = UInt32(clamping: abs(int(d["InstantAmperage"]) ?? int(d["Amperage"]) ?? 0) * mV)
        s.voltageNowUV = UInt32(clamping: mV * 1000)
        // Minutes, 65535 when macOS does not know yet.
        func seconds(_ v: Any?) -> UInt32 {
            guard let m = int(v), m > 0, m < 65535 else { return 0 }
            return UInt32(m * 60)
        }
        if s.status == 2 { s.timeToEmptyS = seconds(d["AvgTimeToEmpty"]) }
        if s.status == 1 { s.timeToFullS = seconds(d["AvgTimeToFull"]) }
        return s
    }
}

final class PowerSource {
    private var source: CFRunLoopSource?
    private var timer: Timer?
    private var last: PowerState?
    private let send: (PowerState) -> Void

    init(send: @escaping (PowerState) -> Void) { self.send = send }

    /// Main thread. Sends the state now, then whenever it changes.
    func start() {
        let me = Unmanaged.passUnretained(self).toOpaque()
        if let s = IOPSNotificationCreateRunLoopSource({ ctx in
            Unmanaged<PowerSource>.fromOpaque(ctx!).takeUnretainedValue().check()
        }, me)?.takeRetainedValue() {
            CFRunLoopAddSource(CFRunLoopGetMain(), s, .defaultMode)
            source = s
        }
        timer = Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { [weak self] _ in self?.check() }
        timer?.tolerance = 5
        check(force: true)
    }

    /// Sends the state again, as to a new boot's VMM.
    func resend() { check(force: true) }

    private func check(force: Bool = false) {
        let s = PowerState.read()
        guard force || s != last else { return }
        last = s
        send(s)
    }
}
