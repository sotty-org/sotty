import XCTest
@testable import SottyClientCore

final class ScanGateTests: XCTestCase {
    func testScanGateSkipsDeclinedCodesAndRetriesFailedSaves() {
        var gate = ScanGate()
        let start = Date(timeIntervalSince1970: 1000)
        XCTAssertTrue(gate.admits("A", now: start))
        gate.decline("A")
        XCTAssertFalse(gate.admits("A", now: start.addingTimeInterval(60)), "a declined code stays skipped")
        XCTAssertTrue(gate.admits("B", now: start))
        gate.retryLater("B", now: start)
        XCTAssertFalse(gate.admits("B", now: start.addingTimeInterval(1.9)))
        XCTAssertTrue(gate.admits("B", now: start.addingTimeInterval(2)), "a code that failed to save is tried again")
        gate.retryLater("A", now: start)
        XCTAssertTrue(gate.admits("A", now: start.addingTimeInterval(2)), "a save failure lifts an earlier decline of the same code")
        gate.decline("C")
        XCTAssertTrue(gate.admits("A", now: start.addingTimeInterval(2)))
    }
}
