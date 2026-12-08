@testable import ferros_dev
import XCTest

/// Statistics, comparison, JSON, the table and argument parsing of `ferros-dev bench`;
/// nothing here launches ferros.
final class BenchTests: XCTestCase {
    private let machine = Bench.Machine(model: "Mac16,1", cpu: "Apple M4", cpuCount: 10, memoryBytes: 16 << 30,
                                        os: "macOS 27.2.1 (26B131)", arch: "arm64")

    private func sample(rss: UInt64 = 20 << 20, footprint: UInt64 = 8 << 20, cpu: UInt64 = 10_000_000,
                        wall: UInt64 = 30_000_000) -> Bench.Sample {
        Bench.Sample(rssBytes: rss, footprintBytes: footprint, cpuNs: cpu, wallNs: wall)
    }

    private func report(_ scenarios: [(String, [Bench.Sample])], profile: String = "release",
                        machine: Bench.Machine? = nil) -> Bench.Report {
        Bench.Report(date: "2026-12-05T00:00:00Z", commit: "abc1234", profile: profile, runs: 3,
                     machine: machine ?? self.machine,
                     scenarios: scenarios.map { name, samples in
                         Bench.result(Bench.Scenario(name: name, summary: "s", fixture: "f", marker: "m", commands: []),
                                      samples: samples)
                     })
    }

    // MARK: Statistics

    func testMedianOddCount() {
        XCTAssertEqual(Bench.stats([5, 1, 3]), Bench.Stats(median: 3, min: 1, max: 5))
    }

    func testMedianEvenCountIsMeanOfMiddleTwo() {
        XCTAssertEqual(Bench.stats([4, 1, 10, 2]), Bench.Stats(median: 3, min: 1, max: 10))
    }

    func testStatsOfOneAndNone() {
        XCTAssertEqual(Bench.stats([7]), Bench.Stats(median: 7, min: 7, max: 7))
        XCTAssertEqual(Bench.stats([]), Bench.Stats(median: 0, min: 0, max: 0))
    }

    /// Large values convert by value, not by bit pattern.
    func testStatsKeepMagnitude() {
        XCTAssertEqual(Bench.stats([15_012_041]).median, 15_012_041)
    }

    func testResultHasEveryMetric() {
        let r = Bench.result(Bench.Scenario(name: "x", summary: "", fixture: "", marker: "", commands: []),
                             samples: [sample(cpu: 1), sample(cpu: 3), sample(cpu: 2)])
        XCTAssertEqual(Set(r.stats.keys), Set(Bench.Metric.allCases.map(\.rawValue)))
        XCTAssertEqual(r.stats(.cpu), Bench.Stats(median: 2, min: 1, max: 3))
        XCTAssertEqual(r.stats(.rss)?.median, Double(20 << 20))
    }

    func testMachTicksToNanos() {
        // Apple silicon: 125/3 (24 MHz ticks); Intel: 1/1.
        XCTAssertEqual(Bench.nanos(ticks: 24_000_000, numer: 125, denom: 3), 1_000_000_000)
        XCTAssertEqual(Bench.nanos(ticks: 42, numer: 1, denom: 1), 42)
        // Product beyond 64 bits, quotient within: exact.
        XCTAssertEqual(Bench.nanos(ticks: UInt64.max / 125, numer: 125, denom: 3), 6_148_914_691_236_517_166)
        XCTAssertEqual(Bench.nanos(ticks: UInt64.max / 2, numer: 125, denom: 3), .max, "saturates")
        XCTAssertEqual(Bench.nanos(ticks: 9, numer: 1, denom: 0), 9)
    }

    // MARK: Comparison

    func testWithinToleranceIsNotARegression() {
        let base = report([("a", [sample(cpu: 20_000_000)])])
        let now = report([("a", [sample(cpu: 24_000_000)])])  // +20%
        XCTAssertEqual(Bench.compare(now, baseline: base, tolerance: 25), Bench.Comparison())
    }

    func testBeyondToleranceAndFloorIsARegression() {
        let base = report([("a", [sample(cpu: 20_000_000, wall: 100_000_000)])])
        let now = report([("a", [sample(cpu: 30_000_000, wall: 100_000_000)])])  // +50%, +10 ms
        let c = Bench.compare(now, baseline: base, tolerance: 25)
        XCTAssertEqual(c.regressions, [Bench.Regression(scenario: "a", metric: .cpu, baseline: 20_000_000, current: 30_000_000)])
        XCTAssertEqual(c.regressions[0].percent, 50)
        XCTAssertEqual(c.regressions[0].text, "a CPU: 30.0 ms vs baseline 20.0 ms (+50%)")
    }

    func testBelowAbsoluteFloorIsNotARegression() {
        // +100% CPU, but only 1 ms: under the 3 ms floor.
        let base = report([("a", [sample(cpu: 1_000_000)])])
        let now = report([("a", [sample(cpu: 2_000_000)])])
        XCTAssertTrue(Bench.compare(now, baseline: base, tolerance: 25).regressions.isEmpty)
    }

    func testImprovementIsNotARegression() {
        let base = report([("a", [sample(rss: 40 << 20)])])
        let now = report([("a", [sample(rss: 20 << 20)])])
        XCTAssertTrue(Bench.compare(now, baseline: base, tolerance: 0).regressions.isEmpty)
    }

    func testMemoryRegression() {
        let base = report([("a", [sample(footprint: 8 << 20)])])
        let now = report([("a", [sample(footprint: 12 << 20)])])
        XCTAssertEqual(Bench.compare(now, baseline: base, tolerance: 25).regressions.map(\.metric), [.footprint])
    }

    func testMedianInsideBaselineSpreadIsNotARegression() {
        // Baseline median 20 ms but one run took 40 ms: a 30 ms median is noise.
        let base = report([("a", [sample(cpu: 20_000_000), sample(cpu: 20_000_000), sample(cpu: 40_000_000)])])
        let now = report([("a", [sample(cpu: 30_000_000)])])
        XCTAssertTrue(Bench.compare(now, baseline: base, tolerance: 25).regressions.isEmpty)
    }

    func testComparesMediansNotOutliers() {
        let base = report([("a", [sample(cpu: 10_000_000), sample(cpu: 10_000_000), sample(cpu: 10_000_000)])])
        let now = report([("a", [sample(cpu: 10_000_000), sample(cpu: 11_000_000), sample(cpu: 90_000_000)])])
        XCTAssertTrue(Bench.compare(now, baseline: base, tolerance: 25).regressions.isEmpty)
    }

    func testScenarioMissingFromBaselineIsUnmatched() {
        let c = Bench.compare(report([("a", [sample()]), ("new", [sample()])]), baseline: report([("a", [sample()])]),
                              tolerance: 25)
        XCTAssertEqual(c.unmatched, ["new"])
        XCTAssertTrue(c.regressions.isEmpty)
    }

    func testAnnotations() {
        let c = Bench.Comparison(regressions: [Bench.Regression(scenario: "step", metric: .wall, baseline: 40_000_000,
                                                                current: 60_000_000)])
        XCTAssertEqual(Bench.annotations(c, tolerance: 25),
                       ["::warning title=ferros bench regression::step wall: 60.0 ms vs baseline 40.0 ms (+50%); tolerance 25%"])
    }

    func testCIAnnotationsEmitOnMatchingMachineAndProfile() {
        let ciRunner = Bench.Machine(model: "VirtualMac2,1", cpu: "Apple M1 (Virtual)", cpuCount: 3,
                                     memoryBytes: 7 << 30, os: "macOS 15.8.2", arch: "arm64")
        let base = report([("deep-backtrace", [sample(wall: 40_000_000)])], profile: "release", machine: ciRunner)
        let now = report([("deep-backtrace", [sample(wall: 60_000_000)])], profile: "release", machine: ciRunner)
        let c = Bench.compare(now, baseline: base, tolerance: 25)
        XCTAssertEqual(
            Bench.ciAnnotations(now, baseline: base, comparison: c, tolerance: 25, githubActions: true),
            ["::warning title=ferros bench regression::deep-backtrace wall: 60.0 ms vs baseline 40.0 ms (+50%); tolerance 25%"]
        )
        XCTAssertEqual(Bench.ciAnnotations(now, baseline: base, comparison: c, tolerance: 25, githubActions: false), [])
        let otherMachine = report([("deep-backtrace", [sample(wall: 40_000_000)])], profile: "release", machine: machine)
        XCTAssertEqual(Bench.ciAnnotations(now, baseline: otherMachine, comparison: c, tolerance: 25, githubActions: true), [])
        let debugBase = report([("deep-backtrace", [sample(wall: 40_000_000)])], profile: "debug", machine: ciRunner)
        XCTAssertEqual(Bench.ciAnnotations(now, baseline: debugBase, comparison: c, tolerance: 25, githubActions: true), [])
    }

    // MARK: JSON

    func testJSONRoundTrip() throws {
        let r = report([("a", [sample(), sample(cpu: 12_000_000)]), ("b", [sample(wall: 1)])])
        XCTAssertEqual(try Bench.decode(Bench.encode(r)), r)
    }

    func testJSONKeys() throws {
        let text = String(decoding: try Bench.encode(report([("a", [sample()])])), as: UTF8.self)
        for key in ["\"schema\" : 1", "\"cpu_count\" : 10", "\"memory_bytes\"", "\"rss_bytes\"", "\"footprint_bytes\"",
                    "\"cpu_ns\"", "\"wall_ns\"", "\"median\"", "\"min\"", "\"max\"", "\"model\" : \"Mac16,1\""] {
            XCTAssertTrue(text.contains(key), key)
        }
        XCTAssertTrue(text.hasSuffix("\n"))
    }

    func testDecodeRejectsGarbage() {
        XCTAssertThrowsError(try Bench.decode(Data("{\"schema\":1}".utf8)))
    }

    /// The checked-in baseline parses, matches the default profile, and names every scenario.
    func testCheckedInBaselineParses() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("baselines/bench.json")
        let baseline = try Bench.decode(Data(contentsOf: url))
        XCTAssertEqual(baseline.profile, "release")
        XCTAssertEqual(baseline.scenarios.map(\.name), Bench.scenarios.map(\.name))
    }

    // MARK: Table

    func testCell() {
        XCTAssertEqual(Bench.cell(.rss, Bench.Stats(median: 20 * 1_048_576, min: 19 * 1_048_576, max: 21 * 1_048_576)), "20.0 MB [19.0-21.0]")
        XCTAssertEqual(Bench.cell(.wall, Bench.Stats(median: 30_500_000, min: 25_000_000, max: 31_000_000)),
                       "30.5 ms [25.0-31.0]")
        XCTAssertEqual(Bench.cell(.cpu, nil), "-")
    }

    func testTableFlagsRegressions() {
        let now = report([("a", [sample(cpu: 30_000_000)]), ("b", [sample()]), ("c", [sample()])])
        let c = Bench.Comparison(regressions: [Bench.Regression(scenario: "a", metric: .cpu, baseline: 20_000_000,
                                                                current: 30_000_000)], unmatched: ["c"])
        let text = Bench.table(now, comparison: c).render()
        XCTAssertTrue(text.contains("CPU median [min-max]"), text)
        XCTAssertTrue(text.contains("REGRESSION CPU +50%"), text)
        // Color-insensitive: with color on, the cell is wrapped in escape codes.
        XCTAssertTrue(text.contains("ok"), text)
        XCTAssertTrue(text.contains("not in baseline"), text)
        XCTAssertTrue(text.contains("30.0 ms [30.0-30.0]"), text)
    }

    func testTableWithoutBaseline() {
        XCTAssertTrue(Bench.table(report([("a", [sample()])]), comparison: nil).render().contains("no baseline"))
    }

    // MARK: Scenarios and output check

    func testFerrosArgs() {
        let s = Bench.Scenario(name: "n", summary: "", fixture: "f", marker: "m", commands: ["continue", "kill"],
                               programArgs: ["1"])
        XCTAssertEqual(Bench.ferrosArgs(s, file: "/r/f.rs", line: 7, program: "/t/prog"),
                       ["launch", "--json", "-c", "break /r/f.rs:7", "-c", "continue", "-c", "kill", "/t/prog", "--", "1"])
    }

    func testEveryScenarioEndsWithKill() {
        for s in Bench.scenarios { XCTAssertEqual(s.commands.last, "kill", s.name) }
        XCTAssertEqual(Set(Bench.scenarios.map(\.name)).count, Bench.scenarios.count)
        for required in ["launch-to-breakpoint", "backtrace", "step", "dwarf-load", "deep-backtrace",
                         "value-formatting", "images-uuid"] {
            XCTAssertTrue(Bench.scenarios.contains(where: { $0.name == required }), "missing scenario \(required)")
        }
    }

    func testCheckOutput() {
        let ok = """
            {"version":1,"kind":"event","event":"launched","data":{"pid":1}}
            {"version":1,"kind":"response","command":"continue","data":{"reason":"breakpoint"}}
            {"version":1,"kind":"response","command":"next","data":{"reason":"single_step"}}
            {"version":1,"kind":"response","command":"kill","data":{"reason":"killed"}}
            """
        XCTAssertNil(Bench.checkOutput(ok))
        XCTAssertEqual(Bench.checkOutput(ok.replacingOccurrences(of: "\"breakpoint\"", with: "\"exited\"")),
                       "ferros did not stop at the breakpoint (stop reason: exited)")
        XCTAssertEqual(Bench.checkOutput(String(ok.split(separator: "\n").dropLast().joined(separator: "\n"))),
                       "ferros never answered `kill`")
        XCTAssertEqual(Bench.checkOutput("{\"kind\":\"error\",\"command\":\"break\",\"error\":{\"code\":\"x\",\"message\":\"y\"}}"),
                       "ferros `break` failed: x: y")
        XCTAssertEqual(Bench.checkOutput("not json"), "ferros printed a line that is not a JSON object: not json")
        XCTAssertEqual(Bench.checkOutput(""), "ferros never reported the breakpoint stop")
    }

    // MARK: Arguments

    func testParseDefaults() throws {
        XCTAssertEqual(try Bench.parse([]), Bench.Options())
        XCTAssertTrue(Bench.Options().release)
        XCTAssertEqual(Bench.Options().profile, "release")
        XCTAssertEqual(Bench.Options().runs, 5)
        XCTAssertEqual(Bench.Options().tolerance, 25)
    }

    func testParseAll() throws {
        let o = try Bench.parse(["--debug", "--runs", "3", "--out", "o.json", "--baseline", "b.json", "--update-baseline",
                                 "--tolerance", "10", "--ferros", "bin", "--timeout", "9"])
        XCTAssertEqual(o, Bench.Options(release: false, runs: 3, out: "o.json", baseline: "b.json", updateBaseline: true,
                                        tolerance: 10, ferros: "bin", timeout: 9))
        XCTAssertEqual(o.profile, "debug")
        XCTAssertTrue(try Bench.parse(["--debug", "--release"]).release)
        XCTAssertFalse(try Bench.parse(["--release", "--debug"]).release)
    }

    func testParseErrors() {
        for bad in [["--runs", "0"], ["--runs"], ["--runs", "x"], ["--tolerance", "-1"], ["--timeout", "0"], ["--out"],
                    ["--bogus"]] {
            XCTAssertThrowsError(try Bench.parse(bad), "\(bad)") { XCTAssertNotEqual($0 as? Bench.Stop, .help) }
        }
        XCTAssertThrowsError(try Bench.parse(["--help"])) { XCTAssertEqual($0 as? Bench.Stop, .help) }
        XCTAssertThrowsError(try Bench.parse(["--allow-dirty"])) {
            XCTAssertEqual($0 as? Bench.Stop, .usage("--allow-dirty only applies with --update-baseline"))
        }
    }

    func testParseAllowDirty() throws {
        XCTAssertEqual(try Bench.parse(["--update-baseline", "--allow-dirty"]),
                       Bench.Options(updateBaseline: true, allowDirty: true))
    }

    func testBaselineRefusal() throws {
        let porcelain = " M crates/ferros/src/main.rs\n"
        let update = try Bench.parse(["--update-baseline"])
        XCTAssertEqual(Bench.baselineRefusal(update, statusOK: true, porcelain: porcelain, stderr: "", ignoring: nil),
                       "--update-baseline needs a clean tree (commit first, or pass --allow-dirty); uncommitted:\n"
                           + "  crates/ferros/src/main.rs")
        XCTAssertNil(Bench.baselineRefusal(update, statusOK: true, porcelain: "", stderr: "", ignoring: nil))
        let allow = try Bench.parse(["--update-baseline", "--allow-dirty"])
        XCTAssertNil(Bench.baselineRefusal(allow, statusOK: true, porcelain: porcelain, stderr: "", ignoring: nil))
        XCTAssertNil(Bench.baselineRefusal(Bench.Options(), statusOK: true, porcelain: porcelain, stderr: "",
                                           ignoring: nil), "a plain run does not care")
    }

    func testBaselineRefusalWhenGitStatusFails() throws {
        let update = try Bench.parse(["--update-baseline"])
        let why = Bench.baselineRefusal(update, statusOK: false, porcelain: "",
                                        stderr: "fatal: Unable to create '.git/index.lock'\n", ignoring: nil)
        XCTAssertEqual(why, "--update-baseline cannot tell whether the tree is clean (git status failed: "
            + "fatal: Unable to create '.git/index.lock'); pass --allow-dirty to write anyway")
        // --allow-dirty writes, but a failed status is never recorded as a clean commit.
        let allow = try Bench.parse(["--update-baseline", "--allow-dirty"])
        XCTAssertNil(Bench.baselineRefusal(allow, statusOK: false, porcelain: "", stderr: "x", ignoring: nil))
        XCTAssertTrue(Bench.isDirty(statusOK: false, porcelain: "", ignoring: nil))
    }

    func testBaselineFileItselfDoesNotBlockRerecording() throws {
        let baseline = "tools/ferros-dev/baselines/bench.json"
        let update = try Bench.parse(["--update-baseline"])
        XCTAssertNil(Bench.baselineRefusal(update, statusOK: true, porcelain: " M \(baseline)\n", stderr: "",
                                           ignoring: baseline))
        XCTAssertFalse(Bench.isDirty(statusOK: true, porcelain: " M \(baseline)\n", ignoring: baseline))
        XCTAssertNotNil(Bench.baselineRefusal(update, statusOK: true,
                                              porcelain: " M \(baseline)\nM  tools/ferros-dev/baselines/README.md\n",
                                              stderr: "", ignoring: baseline))
    }

    func testDirtyPaths() {
        XCTAssertEqual(Bench.dirtyPaths(" M a.rs\nM  b.rs\nR  old.rs -> new.rs\n M \"sp ace.rs\"\n", ignoring: "b.rs"),
                       ["a.rs", "new.rs", "sp ace.rs"])
        XCTAssertEqual(Bench.dirtyPaths("", ignoring: nil), [])
    }
}
