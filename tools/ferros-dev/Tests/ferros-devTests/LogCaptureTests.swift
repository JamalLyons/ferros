@testable import ferros_dev
import XCTest

/// Argument and time parsing, window filtering, and crash-report selection; nothing here
/// reads the unified log or the DiagnosticReports directories.
final class LogCaptureTests: XCTestCase {
    private let t0 = Date(timeIntervalSince1970: 1_764_967_200) // 2025-12-05T20:40:00Z

    // MARK: Time

    func testParsesEpochSeconds() {
        XCTAssertEqual(LogCapture.parseTime("1764967200"), t0)
        XCTAssertEqual(LogCapture.parseTime("1764967200.5"), t0.addingTimeInterval(0.5))
    }

    func testParsesIso8601WithZone() {
        XCTAssertEqual(LogCapture.parseTime("2025-12-05T20:40:00Z"), t0)
        XCTAssertEqual(LogCapture.parseTime("2025-12-05T15:40:00-05:00"), t0)
        XCTAssertEqual(LogCapture.parseTime("2025-12-05T20:40:00.250Z"), t0.addingTimeInterval(0.25))
    }

    func testRejectsZonelessAndGarbage() {
        for text in ["", "2025-12-05T20:40:00", "2025-12-05 20:40:00", "yesterday", "1.2.3", "-5", "1e9"] {
            XCTAssertNil(LogCapture.parseTime(text), text)
        }
    }

    func testIsoRoundTrips() {
        XCTAssertEqual(LogCapture.iso(t0), "2025-12-05T20:40:00.000Z")
        XCTAssertEqual(LogCapture.parseTime(LogCapture.iso(t0.addingTimeInterval(0.125))), t0.addingTimeInterval(0.125))
    }

    func testLogShowArgumentHasZone() {
        let s = LogCapture.logShowArgument(t0)
        // Whatever the local zone, the string must denote t0.
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd HH:mm:ssZ"
        XCTAssertEqual(f.date(from: s), t0, s)
    }

    // MARK: Arguments

    func testParseRequiresSinceAndOut() {
        XCTAssertThrowsError(try LogCapture.parse(["--out", "x"])) {
            XCTAssertEqual($0 as? LogCapture.Stop, .usage("--since is required"))
        }
        XCTAssertThrowsError(try LogCapture.parse(["--since", "1764967200"])) {
            XCTAssertEqual($0 as? LogCapture.Stop, .usage("--out is required"))
        }
    }

    func testParseAllOptions() throws {
        let o = try LogCapture.parse(["--since", "1764967200", "--until", "2025-12-05T20:41:00Z", "--out", "dir x",
                                      "--source", "log-show"])
        XCTAssertEqual(o, LogCapture.Options(since: t0, until: t0.addingTimeInterval(60), out: "dir x", source: .logShow))
        XCTAssertEqual(try LogCapture.parse(["--out", "d", "--since", "1764967200"]).source, .auto)
    }

    func testParseErrors() {
        let cases: [[String]] = [
            ["--since"], ["--since", "soon", "--out", "d"], ["--since", "1", "--out", ""],
            ["--since", "1", "--out", "d", "--source", "kernel"], ["--since", "1", "--out", "d", "--bogus"],
            ["--since", "100", "--until", "99", "--out", "d"],
        ]
        for args in cases {
            XCTAssertThrowsError(try LogCapture.parse(args), "\(args)") {
                guard case .usage = $0 as? LogCapture.Stop else { return XCTFail("\(args): \($0)") }
            }
        }
        XCTAssertThrowsError(try LogCapture.parse(["--help"])) { XCTAssertEqual($0 as? LogCapture.Stop, .help) }
    }

    // MARK: Window

    private func entry(_ offset: TimeInterval, _ process: String = "amfid", _ message: String = "m") -> LogCapture.Entry {
        LogCapture.Entry(date: t0.addingTimeInterval(offset), process: process, pid: 1, kind: "log", level: "default",
                         subsystem: "", category: "", message: message)
    }

    func testSelectKeepsWindowInclusiveAndSorts() {
        let entries = [entry(5, "authd", "b"), entry(-0.001), entry(0, "amfid", "a"), entry(10, "amfid", "c"),
                       entry(10.001), entry(5, "amfid", "b2")]
        let got = LogCapture.select(entries, processes: LogCapture.processes, since: t0, until: t0.addingTimeInterval(10))
        XCTAssertEqual(got.map(\.message), ["a", "b", "b2", "c"])
        XCTAssertTrue(got.allSatisfy { $0.date >= t0 })
    }

    func testSelectDropsOtherProcesses() {
        let got = LogCapture.select([entry(1, "kernel"), entry(1, "taskgated-helper")], processes: LogCapture.processes,
                                    since: t0, until: t0.addingTimeInterval(10))
        XCTAssertEqual(got.map(\.process), ["taskgated-helper"])
    }

    func testTextLineIsOneLine() {
        var e = entry(0, "authd", "line one\nline two \\ end")
        e.subsystem = "com.apple.Authorization"
        e.category = "authd"
        XCTAssertEqual(LogCapture.textLine(e),
                       "2025-12-05T20:40:00.000Z authd[1] default (com.apple.Authorization:authd) line one\\nline two \\\\ end")
        e.kind = "activity"
        e.subsystem = ""
        e.category = ""
        XCTAssertEqual(LogCapture.textLine(e), "2025-12-05T20:40:00.000Z authd[1] activity line one\\nline two \\\\ end")
    }

    func testParsesLogShowNdjson() {
        let line = #"{"eventType":"logEvent","messageType":"Default","timestamp":"2025-12-05 15:40:00.250000-0500","#
            + #""processImagePath":"\/usr\/libexec\/amfid","processID":48220,"subsystem":"com.apple.MobileFileIntegrity","#
            + #""category":"amfid","eventMessage":"not valid"}"#
        XCTAssertEqual(LogCapture.parseLogShowLine(line),
                       LogCapture.Entry(date: t0.addingTimeInterval(0.25), process: "amfid", pid: 48220, kind: "log",
                                        level: "default", subsystem: "com.apple.MobileFileIntegrity", category: "amfid",
                                        message: "not valid"))
        XCTAssertNil(LogCapture.parseLogShowLine(#"{"count":0,"finished":1}"#))
        XCTAssertNil(LogCapture.parseLogShowLine("Timestamp  Ty Process"))
        let activity = #"{"eventType":"activityCreateEvent","timestamp":"2025-12-05 20:40:00.000000+0000","#
            + #""processImagePath":"\/usr\/sbin\/authd","eventMessage":"x"}"#
        XCTAssertEqual(LogCapture.parseLogShowLine(activity)?.kind, "activity")
        XCTAssertEqual(LogCapture.parseLogShowLine(activity)?.level, "")
    }

    // MARK: Crash reports

    func testReportProcessNameFromFileName() {
        XCTAssertEqual(LogCapture.reportProcessName(fileName: "ferros-fixture-hello-2025-12-05-154754.ips"), "ferros-fixture-hello")
        XCTAssertEqual(LogCapture.reportProcessName(fileName: "ferros-2025-12-05-154754.0001.ips"), "ferros")
        XCTAssertEqual(LogCapture.reportProcessName(fileName: "Some App-2025-12-05-154754.ips"), "Some App")
        XCTAssertNil(LogCapture.reportProcessName(fileName: "ferros-2025-12-05-154754.diag"))
        XCTAssertNil(LogCapture.reportProcessName(fileName: "-2025-12-05-154754.ips"))
        XCTAssertNil(LogCapture.reportProcessName(fileName: "ferros.ips"))
    }

    func testFerrosProcessNames() {
        for name in ["ferros", "ferros-fixture-x", "ferros-integration-signed"] {
            XCTAssertTrue(LogCapture.isFerrosProcess(name), name)
        }
        for name in ["ferrosx", "not-ferros", "amfid", ""] {
            XCTAssertFalse(LogCapture.isFerrosProcess(name), name)
        }
    }

    func testHeaderProcessName() {
        XCTAssertEqual(LogCapture.headerProcessName(#"{"app_name":"a","name":"ferros-fixture-x","bug_type":"309"}"#), "ferros-fixture-x")
        XCTAssertEqual(LogCapture.headerProcessName(#"{"procName":"ferros"}"#), "ferros")
        XCTAssertNil(LogCapture.headerProcessName("not json"))
    }

    func testSelectReportByNameAndWindow() {
        let until = t0.addingTimeInterval(60)
        func pick(_ name: String, _ offset: TimeInterval, header: String? = nil) -> Bool {
            LogCapture.selectReport(fileName: name, modified: t0.addingTimeInterval(offset), since: t0, until: until) { header }
        }
        XCTAssertTrue(pick("ferros-fixture-x-2025-12-05-204010.ips", 10))
        XCTAssertTrue(pick("ferros-2025-12-05-204010.ips", 0))
        XCTAssertFalse(pick("ferros-fixture-x-2025-12-05-203000.ips", -1), "older than since")
        XCTAssertFalse(pick("ferros-fixture-x-2025-12-05-204200.ips", 61), "after until")
        XCTAssertFalse(pick("Safari-2025-12-05-204010.ips", 10))
        XCTAssertFalse(pick("ferros-fixture-x-2025-12-05-204010.diag", 10))
        // An odd file name is decided by the header.
        XCTAssertTrue(pick("crash.ips", 10, header: #"{"name":"ferros-fixture-y"}"#))
        XCTAssertFalse(pick("crash.ips", 10, header: #"{"name":"Safari"}"#))
    }

    func testHeaderReadOnlyWhenNeeded() {
        var reads = 0
        _ = LogCapture.selectReport(fileName: "ferros-2025-12-05-204010.ips", modified: t0, since: t0, until: t0) {
            reads += 1
            return nil
        }
        _ = LogCapture.selectReport(fileName: "x-2025-12-05-204010.ips", modified: t0.addingTimeInterval(-1), since: t0,
                                    until: t0) {
            reads += 1
            return nil
        }
        XCTAssertEqual(reads, 0)
    }

    // MARK: Sources

    private struct Refused: Error {}

    func testRefusedStoreFallsBackToLogShow() {
        let c = LogCapture.collect(source: .auto, store: { throw Refused() }, logShow: { [self.entry(1)] })
        XCTAssertEqual(c.used, "log show")
        XCTAssertEqual(c.entries?.count, 1)
        XCTAssertEqual(c.notes.count, 1)
        XCTAssertTrue(c.warnings[0].hasPrefix("OSLogStore(scope: .system) refused:"), c.warnings[0])
        XCTAssertTrue(c.warnings[0].hasSuffix("falling back to `log show`"), c.warnings[0])
    }

    func testWorkingStoreSkipsLogShow() {
        let c = LogCapture.collect(source: .auto, store: { [] }, logShow: { XCTFail("log show ran"); return [] })
        XCTAssertEqual(c.used, "OSLogStore(scope: .system)")
        XCTAssertEqual(c.entries, [])
        XCTAssertTrue(c.notes.isEmpty && c.warnings.isEmpty)
    }

    func testBothRefusedLeavesNoEntries() {
        let c = LogCapture.collect(source: .auto, store: { throw Refused() }, logShow: { throw Refused() })
        XCTAssertNil(c.entries)
        XCTAssertEqual(c.used, "none")
        XCTAssertEqual(c.notes.count, 2)
    }

    func testSourceRestrictsFallback() {
        let store = LogCapture.collect(source: .store, store: { throw Refused() }, logShow: { XCTFail("log show ran"); return [] })
        XCTAssertNil(store.entries)
        XCTAssertFalse(store.warnings[0].contains("falling back"))
        let logShow = LogCapture.collect(source: .logShow, store: { XCTFail("store ran"); return [] }, logShow: { [] })
        XCTAssertEqual(logShow.used, "log show")
    }
}
