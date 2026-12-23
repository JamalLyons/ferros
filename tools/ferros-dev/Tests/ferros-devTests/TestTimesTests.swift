import FerrosDevKit
@testable import ferros_dev
import XCTest

/// Arguments, statistics, output and the recorder of `ferros-dev test-times`.
final class TestTimesTests: XCTestCase {
    func testParse() throws {
        XCTAssertEqual(try TestTimes.parse([]), TestTimes.Options())
        XCTAssertEqual(try TestTimes.parse(["--suite", "test", "--filter", "test(x)", "--runs", "3", "--top", "5", "--out", "a.json"]),
                       TestTimes.Options(suites: ["test"], filter: "test(x)", runs: 3, top: 5, out: "a.json"))
        XCTAssertThrowsError(try TestTimes.parse(["--help"])) { XCTAssertEqual($0 as? Bench.Stop, .help) }
        for args in [["--suite", "lint"], ["--runs", "0"], ["--top"], ["--filter", ""], ["extra"]] {
            XCTAssertThrowsError(try TestTimes.parse(args), "\(args)") {
                guard case Bench.Stop.usage = $0 else { return XCTFail("\(args): \($0)") }
            }
        }
    }

    private func record(_ test: String, _ wall: Double, _ cpu: Double, status: Int32 = 0) -> (suite: String, record: TestTimes.Record) {
        ("test", TestTimes.Record(binary: "b", test: test, wallSeconds: wall, cpuSeconds: cpu, status: status))
    }

    func testSummaryTakesMediansAndSortsByCPU() {
        let tests = TestTimes.summarize([
            record("a::waits", 5, 1), record("a::waits", 7, 1, status: 101), record("a::waits", 6, 1),
            record("a::spins", 1, 4), record("top", 1, 0.5),
        ])
        XCTAssertEqual(tests.map(\.test), ["a::spins", "a::waits", "top"])
        XCTAssertEqual(tests.map(\.waitSeconds), [0, 5, 0.5])
        XCTAssertEqual(tests[1].wallSeconds, 6)
        XCTAssertEqual(tests[1].failures, 1)
        XCTAssertEqual(TestTimes.areas(tests), [TestTimes.Area(name: "b a", tests: 2, cpuSeconds: 5, waitSeconds: 5),
                                                TestTimes.Area(name: "b", tests: 1, cpuSeconds: 0.5, waitSeconds: 0.5)])
    }

    func testRenderListsTheTopOfEachOrder() {
        let text = TestTimes.render(TestTimes.summarize([record("a::waits", 5, 1), record("a::spins", 3, 3)]), top: 1)
        XCTAssertTrue(text.contains("Tests by CPU, 1 of 2 (75% of 4.0 s)"), text)
        XCTAssertTrue(text.contains("Tests by waiting, 1 of 2 (100% of 4.0 s)"), text)
        XCTAssertEqual(text.components(separatedBy: "a::spins").count, 2, text)
        XCTAssertEqual(text.components(separatedBy: "a::waits").count, 2, text)
    }

    /// A grandchild's CPU time counts, sleeping does not, and the status passes through.
    func testRecorderCountsDescendantsCPU() throws {
        let dir = NSTemporaryDirectory() + "test-times-\(UUID().uuidString)"
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(atPath: dir) }
        let env = [TestTimes.recordsVariable: dir, "NEXTEST_BINARY_ID": "bin", "NEXTEST_TEST_NAME": "m::t", "FERROS_RUNNER_SKIP": "1"]
        let spin = "/usr/bin/perl -e 'while ((times)[0] < 0.3) {}'; sleep 0.4; exit 7"
        XCTAssertEqual(TestTimes.record(["/bin/sh", "-c", spin], environment: env), 7)
        let records = try TestTimes.readRecords(dir)
        XCTAssertEqual(records.count, 1)
        let r = try XCTUnwrap(records.first)
        XCTAssertEqual([r.binary, r.test], ["bin", "m::t"])
        XCTAssertEqual(r.status, 7)
        XCTAssertGreaterThanOrEqual(r.cpuSeconds, 0.3)
        XCTAssertGreaterThanOrEqual(r.wallSeconds - r.cpuSeconds, 0.3)
    }

    func testRecorderReportsASignalDeath() {
        XCTAssertEqual(TestTimes.time(["/bin/sh", "-c", "kill -KILL $$"])?.status, 128 + SIGKILL)
        XCTAssertNil(TestTimes.time(["/nonexistent"]))
    }
}
