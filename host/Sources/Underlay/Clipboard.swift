// The clipboard shared with the guest. The Mac's copy goes to the guest when
// the user comes to it (the app becomes active) and the pasteboard changed
// since; the guest's newest copy, which underlayd sends whenever it changes,
// goes on the Mac's pasteboard when the user leaves. So each side sees the
// other's copy at the moment the user crosses over, and nothing crosses
// while they stay. One representation per copy: PNG if there is a picture,
// else UTF-8 text. `defaults write <bundle id> clipboard -bool NO` turns it
// off.
import AppKit

final class Clipboard {
    static let text = "text/plain;charset=utf-8"
    static let png = "image/png"

    static var enabled: Bool {
        UserDefaults.standard.object(forKey: "clipboard") as? Bool ?? true
    }

    private let lock = NSLock()
    private var pending: (serial: UInt32, mime: String, data: Data, total: Int)?
    /// The guest's newest whole copy, not yet on the pasteboard.
    private var guestCopy: (mime: String, data: Data)?
    /// The pasteboard's change count when last sent to the guest or last
    /// written from it; equal means nothing new to send.
    private var seen = -1
    private var serial: UInt32 = 0

    /// A new boot's underlayd has no copy of the Mac's: send it again.
    func newBoot() { seen = -1 }

    /// The Mac's copy as chunk frames, if the pasteboard changed since the
    /// guest last saw it.
    func comingIn() -> [Data] {
        guard Clipboard.enabled else { return [] }
        let pb = NSPasteboard.general
        guard pb.changeCount != seen else { return [] }
        seen = pb.changeCount
        let copy: (String, Data)?
        if let png = pb.data(forType: .png) {
            copy = (Clipboard.png, png)
        } else if let tiff = pb.data(forType: .tiff), let rep = NSBitmapImageRep(data: tiff),
                  let png = rep.representation(using: .png, properties: [:]) {
            copy = (Clipboard.png, png)
        } else if let s = pb.string(forType: .string) {
            copy = (Clipboard.text, Data(s.utf8))
        } else {
            copy = nil
        }
        guard let (mime, data) = copy, data.count <= Proto.maxClip else { return [] }
        serial &+= 1
        return Proto.clip(serial: serial, mime: mime, data: data)
    }

    /// Puts the guest's newest copy on the pasteboard, if it has one the
    /// Mac has not.
    func leaving() {
        lock.lock()
        let copy = guestCopy
        guestCopy = nil
        lock.unlock()
        guard Clipboard.enabled, let (mime, data) = copy else { return }
        let pb = NSPasteboard.general
        pb.clearContents()
        if mime == Clipboard.png {
            pb.setData(data, forType: .png)
        } else {
            pb.setString(String(decoding: data, as: UTF8.self), forType: .string)
        }
        seen = pb.changeCount
    }

    /// A chunk from the guest (any thread).
    func feed(_ p: Data) {
        guard let c = Proto.Clip(p) else { return }
        lock.lock()
        defer { lock.unlock() }
        if c.offset == 0 {
            pending = (c.serial, c.mime, Data(capacity: Int(c.total)), Int(c.total))
        }
        guard var cur = pending, cur.serial == c.serial, cur.data.count == Int(c.offset),
              cur.total <= Proto.maxClip, cur.data.count + c.data.count <= cur.total else {
            pending = nil
            return
        }
        cur.data.append(c.data)
        if cur.data.count == cur.total {
            guestCopy = (cur.mime, cur.data)
            pending = nil
        } else {
            pending = cur
        }
    }
}
