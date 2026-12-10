// The control socket: the app listens, underlayd connects once per boot.
import Foundation

final class Control {
    let path: String
    private var listenFD: Int32 = -1
    private var fd: Int32 = -1
    private let lock = NSLock()

    private static var boots = 0

    init() throws {
        // One path per boot: the previous socket's deinit unlinks its own.
        Control.boots += 1
        path = (NSTemporaryDirectory() as NSString).appendingPathComponent("underlay-\(getpid())-\(Control.boots).sock")
        unlink(path)
        listenFD = socket(AF_UNIX, SOCK_STREAM, 0)
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else {
            throw NSError(domain: "Underlay", code: 1, userInfo: [NSLocalizedDescriptionKey: "socket path too long: \(path)"])
        }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        let len = socklen_t(MemoryLayout<sockaddr_un>.size)
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listenFD, $0, len) == 0 && listen(listenFD, 1) == 0 }
        }
        if !ok {
            throw NSError(domain: "Underlay", code: Int(errno), userInfo: [NSLocalizedDescriptionKey: "listening on \(path): \(String(cString: strerror(errno)))"])
        }
    }

    deinit { unlink(path) }

    /// Accepts underlayd and reads until it goes away, on a thread of its own.
    /// `onOpen` runs on the main queue once underlayd is connected; `onFrame`
    /// gets each frame underlayd sends (kind and payload) on the reading
    /// thread.
    func serve(onOpen: @escaping () -> Void = {}, onFrame: @escaping (UInt16, Data) -> Void = { _, _ in },
               onClose: @escaping () -> Void) {
        Thread.detachNewThread { [self] in
            let c = accept(listenFD, nil, nil)
            close(listenFD)
            unlink(path)
            guard c >= 0 else { onClose(); return }
            var one: Int32 = 1
            setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
            lock.lock()
            fd = c
            lock.unlock()
            send(Proto.hello())
            DispatchQueue.main.async(execute: onOpen)
            var buf = [UInt8](repeating: 0, count: 64 * 1024)
            var pending = Data()
            while true {
                let n = read(c, &buf, buf.count)
                if n <= 0 { break }
                pending.append(contentsOf: buf[0..<n])
                var at = pending.startIndex
                while pending.endIndex - at >= Proto.headerLength {
                    let h = [UInt8](pending[at..<at + Proto.headerLength])
                    let len = Int(h[0]) | Int(h[1]) << 8 | Int(h[2]) << 16 | Int(h[3]) << 24
                    let kind = UInt16(h[4]) | UInt16(h[5]) << 8
                    guard len <= Proto.maxPayload else { at = pending.endIndex; break }
                    guard pending.endIndex - at >= Proto.headerLength + len else { break }
                    let start = at + Proto.headerLength
                    onFrame(kind, pending.subdata(in: start..<start + len))
                    at = start + len
                }
                pending.removeSubrange(pending.startIndex..<at)
            }
            lock.lock()
            fd = -1
            lock.unlock()
            close(c)
            onClose()
        }
    }

    func send(_ data: Data) {
        lock.lock()
        defer { lock.unlock() }
        guard fd >= 0 else { return }
        data.withUnsafeBytes { raw in
            var off = 0
            while off < raw.count {
                let n = write(fd, raw.baseAddress! + off, raw.count - off)
                if n <= 0 { return }
                off += n
            }
        }
    }
}
