// Ctrl-Option-Cmd-H as a system-wide hot key, so the way back to Linux
// works from any app whether or not the key tap does: the tap needs the
// Accessibility permission and macOS can switch it off; a registered hot
// key needs neither. Where the tap is running it sees the chord first and
// this never fires.
import AppKit
import Carbon.HIToolbox

final class HotKey {
    private var ref: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private let act: () -> Void

    /// `act` runs on the main thread at each press.
    init?(act: @escaping () -> Void) {
        self.act = act
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        let me = Unmanaged.passUnretained(self).toOpaque()
        let installed = InstallEventHandler(GetApplicationEventTarget(), { _, _, me in
            Unmanaged<HotKey>.fromOpaque(me!).takeUnretainedValue().act()
            return noErr
        }, 1, &spec, me, &handler)
        let id = EventHotKeyID(signature: OSType(0x554E_4459), id: 1)
        let registered = RegisterEventHotKey(UInt32(kVK_ANSI_H), UInt32(cmdKey | optionKey | controlKey), id,
                                             GetApplicationEventTarget(), 0, &ref)
        guard installed == noErr, registered == noErr else {
            NSLog("Underlay: no hot key for the way back (%d, %d)", installed, registered)
            return nil
        }
    }
}
