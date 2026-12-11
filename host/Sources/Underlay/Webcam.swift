import AVFoundation
import Darwin
import Foundation
import VideoToolbox

enum WebcamRequest: UInt8 {
    case stop = 0
    case frame = 1
}

struct WebcamDemand {
    private var expires: ContinuousClock.Instant?

    mutating func accept(_ request: WebcamRequest, at now: ContinuousClock.Instant = .now) {
        expires = request == .frame ? now + .seconds(2) : nil
    }

    func active(at now: ContinuousClock.Instant = .now) -> Bool {
        expires.map { $0 > now } ?? false
    }
}

struct WebcamEndpoint: Equatable {
    let path: String
    let process: Process

    func openSocket() -> Int32? {
        guard process.isRunning else { return nil }
        var address = sockaddr_un()
        let name = path.utf8CString
        let capacity = MemoryLayout.size(ofValue: address.sun_path)
        guard name.count > 1, name.count <= capacity,
              !name.dropLast().contains(0) else { return nil }
        name.withUnsafeBytes { source in
            withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: source) }
        }
        address.sun_family = sa_family_t(AF_UNIX)
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size - capacity + name.count)

        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var verified = false
        defer {
            if !verified { close(fd) }
        }
        var noSignal: Int32 = 1
        guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0,
              fcntl(fd, F_SETFL, O_NONBLOCK) == 0,
              setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSignal, socklen_t(MemoryLayout.size(ofValue: noSignal))) == 0
        else { return nil }
        let addressLength = socklen_t(address.sun_len)
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, addressLength) }
        }
        guard connected == 0 else { return nil }

        // Check the connected descriptor before the greeting or any video goes out.
        // Retain the launched Process so retries also stop when that child exits.
        var peer: pid_t = 0
        var size = socklen_t(MemoryLayout.size(ofValue: peer))
        verified = getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &peer, &size) == 0 &&
            size == MemoryLayout.size(ofValue: peer) && peer == process.processIdentifier && process.isRunning
        return verified ? fd : nil
    }
}

/// A frame is sent only in response to a request. One request at a time
/// bounds buffering even when the guest stops reading.
final class Webcam: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    static let width = 1280
    static let height = 720
    private let queue = DispatchQueue(label: "underlay.camera", qos: .userInitiated)
    private var endpoint: WebcamEndpoint?
    private var connection: DispatchIO?
    private var session: AVCaptureSession?
    private var output: AVCaptureVideoDataOutput?
    private var packer: WebcamFramePacker?
    private var demand = WebcamDemand()
    private var awaitingFrame = false
    private var sendingFrame = false
    private var watchdog: DispatchSourceTimer?

    func useEndpoint(_ endpoint: WebcamEndpoint?) {
        queue.async { [weak self] in
            guard let self, self.endpoint != endpoint else { return }
            self.endpoint = endpoint
            disconnect()
            connect()
        }
    }

    private func connect() {
        guard connection == nil, let endpoint, endpoint.process.isRunning else { return }
        guard let fd = endpoint.openSocket() else { retry(); return }
        let link = DispatchIO(type: .stream, fileDescriptor: fd, queue: queue) { _ in close(fd) }
        connection = link
        let hello = Array("ULCAM1\n".utf8).withUnsafeBytes { DispatchData(bytes: $0) }
        send(hello, to: link)
    }

    private func retry() {
        disconnect()
        queue.asyncAfter(deadline: .now() + .seconds(2)) { [weak self] in self?.connect() }
    }

    private func disconnect() {
        let old = connection
        connection = nil
        old?.close(flags: .stop)
        sendingFrame = false
        stopCapture()
    }

    private func receive(from link: DispatchIO) {
        link.read(offset: 0, length: 1, queue: queue) { [weak self, weak link] done, data, error in
            guard done, let self, let link, connection === link else { return }
            guard error == 0, let byte = data?.first, let request = WebcamRequest(rawValue: byte) else {
                retry()
                return
            }
            switch request {
            case .stop:
                stopCapture()
                receive(from: link)
            case .frame:
                demand.accept(request)
                awaitingFrame = true
                if session == nil, !startCapture() { retry() }
            }
        }
    }

    private func send(_ data: DispatchData, to link: DispatchIO) {
        link.write(offset: 0, data: data, queue: queue) { [weak self, weak link] done, _, error in
            guard done, let self, let link, connection === link else { return }
            sendingFrame = false
            if error == 0 { receive(from: link) }
            else { retry() }
        }
    }

    private func startCapture() -> Bool {
        guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized,
              let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .unspecified),
              let input = try? AVCaptureDeviceInput(device: device),
              let packer = WebcamFramePacker() else { return false }
        let session = AVCaptureSession()
        let output = AVCaptureVideoDataOutput()
        guard session.canAddInput(input) else { return false }
        session.addInput(input)
        if session.canSetSessionPreset(.hd1280x720) { session.sessionPreset = .hd1280x720 }
        guard session.canAddOutput(output) else { return false }
        session.addOutput(output)
        let nv12 = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        if output.availableVideoPixelFormatTypes.contains(nv12) {
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: nv12]
        }
        output.alwaysDiscardsLateVideoFrames = true
        output.setSampleBufferDelegate(self, queue: queue)
        session.startRunning()
        guard session.isRunning else { return false }
        self.session = session
        self.output = output
        self.packer = packer
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .milliseconds(250), repeating: .milliseconds(250))
        timer.setEventHandler { [weak self] in
            guard let self, !demand.active() else { return }
            if connection != nil, awaitingFrame || sendingFrame { retry() }
            else { stopCapture() }
        }
        watchdog = timer
        timer.resume()
        return true
    }

    private func stopCapture() {
        demand.accept(.stop)
        awaitingFrame = false
        watchdog?.cancel()
        watchdog = nil
        output?.setSampleBufferDelegate(nil, queue: nil)
        output = nil
        session?.stopRunning()
        session = nil
        packer = nil
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard output === self.output, awaitingFrame, demand.active(), let link = self.connection,
              let pixelBuffer = CMSampleBufferGetImageBuffer(sample),
              let frame = packer?.pack(pixelBuffer) else { return }
        awaitingFrame = false
        sendingFrame = true
        send(frame, to: link)
    }
}

/// Packs full-range BT.601 NV12 without the Core Video row padding.
private final class WebcamFramePacker {
    let transfer: VTPixelTransferSession
    let frame: CVPixelBuffer

    init?() {
        var transfer: VTPixelTransferSession?
        var frame: CVPixelBuffer?
        guard VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &transfer) == noErr,
              let transfer,
              VTSessionSetProperty(transfer, key: kVTPixelTransferPropertyKey_ScalingMode,
                                   value: kVTScalingMode_Letterbox) == noErr,
              VTSessionSetProperty(transfer, key: kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
                                   value: kCVImageBufferYCbCrMatrix_ITU_R_601_4) == noErr,
              CVPixelBufferCreate(nil, Webcam.width, Webcam.height, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                                  [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &frame) == kCVReturnSuccess,
              let frame else { return nil }
        self.transfer = transfer
        self.frame = frame
    }

    func pack(_ source: CVPixelBuffer) -> DispatchData? {
        guard VTPixelTransferSessionTransferImage(transfer, from: source, to: frame) == noErr,
              CVPixelBufferLockBaseAddress(frame, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(frame, .readOnly) }
        let width = Webcam.width
        let height = Webcam.height
        let lumaSize = width * height
        guard let y = CVPixelBufferGetBaseAddressOfPlane(frame, 0),
              let cbcr = CVPixelBufferGetBaseAddressOfPlane(frame, 1) else { return nil }
        let yStride = CVPixelBufferGetBytesPerRowOfPlane(frame, 0)
        let cbcrStride = CVPixelBufferGetBytesPerRowOfPlane(frame, 1)
        let size = lumaSize * 3 / 2
        let bytes = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: MemoryLayout<UInt64>.alignment)
        for row in 0..<height {
            bytes.advanced(by: row * width).copyMemory(from: y.advanced(by: row * yStride), byteCount: width)
        }
        for row in 0..<(height / 2) {
            bytes.advanced(by: lumaSize + row * width)
                .copyMemory(from: cbcr.advanced(by: row * cbcrStride), byteCount: width)
        }
        return DispatchData(bytesNoCopy: UnsafeRawBufferPointer(start: bytes, count: size),
                            deallocator: .custom(nil) { bytes.deallocate() })
    }
}
