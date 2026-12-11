import Darwin
import XCTest
@testable import Underlay

final class WebcamTests: XCTestCase {
    func testCaptureDemandEndsOnStopOrMissingFrameRequests() {
        var demand = WebcamDemand()
        let now = ContinuousClock.now

        XCTAssertFalse(demand.active(at: now))
        demand.accept(.frame, at: now)
        XCTAssertTrue(demand.active(at: now))

        demand.accept(.stop, at: now)
        XCTAssertFalse(demand.active(at: now))

        demand.accept(.frame, at: now)
        XCTAssertFalse(demand.active(at: now + .seconds(3)))
    }

    func testReconnectRequiresTheExpectedProcessAtTheSocketPath() throws {
        let directory = URL(fileURLWithPath: "/tmp/underlay-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let path = directory.appendingPathComponent("camera.sock").path

        let helper = try listen(at: path)
        defer { helper.terminate(); helper.waitUntilExit() }
        let endpoint = WebcamEndpoint(path: path, process: helper)
        checkConnection(to: endpoint)

        try FileManager.default.removeItem(atPath: path)
        let replacement = try listen(at: path)
        defer { replacement.terminate(); replacement.waitUntilExit() }
        let newEndpoint = WebcamEndpoint(path: path, process: replacement)
        checkConnection(to: newEndpoint)

        let unexpectedSocket = endpoint.openSocket()
        if let unexpectedSocket { close(unexpectedSocket) }
        XCTAssertNil(unexpectedSocket)
        checkConnection(to: newEndpoint)
    }

    private func listen(at path: String) throws -> Process {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/nc")
        process.arguments = ["-lkU", path]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        try process.run()
        return process
    }

    private func checkConnection(to endpoint: WebcamEndpoint, file: StaticString = #filePath, line: UInt = #line) {
        let deadline = ContinuousClock.now + .seconds(2)
        repeat {
            if let fd = endpoint.openSocket() {
                close(fd)
                return
            }
            Thread.sleep(forTimeInterval: 0.01)
        } while ContinuousClock.now < deadline && endpoint.process.isRunning
        XCTFail("Could not connect to the expected webcam process", file: file, line: line)
    }
}
