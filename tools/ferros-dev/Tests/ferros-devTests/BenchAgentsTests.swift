import FerrosDevKit
@testable import ferros_dev
import XCTest

/// Arguments, JUnit parsing, statistics and the table of `ferros-dev bench-agents`, and its
/// worktree lifecycle on a throwaway repository with a stand-in for `just`.
final class BenchAgentsTests: XCTestCase {
    // MARK: Arguments

    func testParse() throws {
        XCTAssertEqual(try BenchAgents.parse(["--worktrees", "2"]),
                       BenchAgents.Options(worktrees: 2, runs: 3, touch: "ferros-core", out: nil))
        XCTAssertEqual(try BenchAgents.parse(["--runs", "1", "--worktrees", "4", "--touch", "ferros", "--out", "a.json"]),
                       BenchAgents.Options(worktrees: 4, runs: 1, touch: "ferros", out: "a.json"))
    }

    func testParseRejects() {
        for args in [[], ["--worktrees"], ["--worktrees", "0"], ["--worktrees", "x"], ["--worktrees", "1", "--runs", "-1"],
                     ["--worktrees", "1", "--touch", "../x"], ["--worktrees", "1", "extra"]] {
            XCTAssertThrowsError(try BenchAgents.parse(args), "\(args)") {
                guard case Bench.Stop.usage = $0 else { return XCTFail("\(args): \($0)") }
            }
        }
        XCTAssertThrowsError(try BenchAgents.parse(["--help"])) { XCTAssertEqual($0 as? Bench.Stop, .help) }
    }

    func testPhaseEnvironmentDropsOtherBuilds() {
        let env = BenchAgents.phaseEnvironment(["PATH": "/bin", "CARGO_TARGET_DIR": "/x", "FERROS_BIN": "/y",
                                                "NEXTEST_PROFILE": "quiet"])
        XCTAssertEqual(env, ["PATH": "/bin", "NEXTEST_PROFILE": "ci"])
    }

    // MARK: JUnit

    func testJUnitCountsFailuresAndErrors() {
        let xml = """
            <?xml version="1.0" encoding="UTF-8"?>
            <testsuites name="nextest-run" tests="4" failures="1" errors="1">
              <testsuite name="ferros-tests::native" tests="3">
                <testcase name="a::ok" classname="ferros-tests::native" time="0.1"></testcase>
                <testcase name="a::bad" time="0.1"><failure type="test failure">x &lt;error&gt;</failure><system-out>o</system-out></testcase>
                <testcase name="a::also_ok" time="0.1"/>
              </testsuite>
              <testsuite name="ferros-core" tests="1">
                <testcase name="b"><error type="execution failure"/></testcase>
              </testsuite>
            </testsuites>
            """
        XCTAssertEqual(BenchAgents.parseJUnit(Data(xml.utf8)),
                       BenchAgents.JUnit(tests: 4, failed: ["ferros-tests::native a::bad", "ferros-core b"]))
        XCTAssertNil(BenchAgents.parseJUnit(Data("<testsuites><testsuite>".utf8)))
    }

    // MARK: Statistics

    private func phase(_ name: String, _ wall: Double, _ cpu: Double, status: Int32 = 0, tests: Int? = 5,
                       failed: [String] = []) -> BenchAgents.Phase {
        BenchAgents.Phase(name: name, wallSeconds: wall, cpuSeconds: cpu, status: status, tests: tests, failed: failed)
    }

    private func peaks(_ rustc: Int, _ fixtures: Int) -> BenchAgents.Peaks {
        BenchAgents.Peaks(rustc: rustc, fixtures: fixtures, load: Double(rustc), swapBytes: 1 << 20, freeBytes: 2 << 30)
    }

    /// Two worktrees; run `n` scales every time.
    private func run(_ n: Double, failed: [String] = []) -> BenchAgents.Run {
        BenchAgents.Run(loops: [
            BenchAgents.Loop(worktree: 1, phases: [phase("test", 10 * n, 40 * n), phase("test-integration", 30 * n, 60 * n)],
                             peaks: peaks(4, 2)),
            BenchAgents.Loop(worktree: 2, phases: [phase("test", 20 * n, 50 * n),
                                                   phase("test-integration", 15 * n, 70 * n, status: failed.isEmpty ? 0 : 100, failed: failed)],
                             peaks: peaks(6, 3)),
        ], peaks: peaks(9, 5))
    }

    func testSummaryTakesMediansPerWorktreeAndTogether() {
        let rows = BenchAgents.summarize([run(1), run(3, failed: ["s t"]), run(2)])
        XCTAssertEqual(rows.map(\.worktree), ["1", "2", "all"])
        XCTAssertEqual(rows[0].wallSeconds["loop"], Bench.Stats(median: 80, min: 40, max: 120))
        XCTAssertEqual(rows[0].cpuSeconds["test"]?.median, 80)
        XCTAssertEqual(rows[1].wallSeconds["loop"]?.median, 70)
        // Together: the slowest worktree's wall, everyone's CPU, the joint process peak.
        XCTAssertEqual(rows[2].wallSeconds["test"]?.median, 40)
        XCTAssertEqual(rows[2].wallSeconds["loop"]?.median, 80)
        XCTAssertEqual(rows[2].cpuSeconds["loop"]?.median, 440)
        XCTAssertEqual(rows[2].rustc.median, 9)
        // Failures add up, so one bad run in three is not hidden by a median.
        XCTAssertEqual(rows.map(\.failures), [0, 1, 1])
    }

    func testFailureCountsMostFrequentFirst() {
        let counts = BenchAgents.failureCounts([run(1, failed: ["b", "c"]), run(1, failed: ["c", "a"])])
        XCTAssertEqual(counts.map(\.test), ["c", "a", "b"])
        XCTAssertEqual(counts.map(\.count), [2, 1, 1])
    }

    func testPeaksKeepExtremes() {
        var p = BenchAgents.Peaks()
        p.add(rustc: 3, fixtures: 1, system: .init(load: 5, swapBytes: 10, freeBytes: 100))
        p.add(rustc: 1, fixtures: 4, system: .init(load: 2, swapBytes: 30, freeBytes: 50))
        XCTAssertEqual(p, BenchAgents.Peaks(rustc: 3, fixtures: 4, load: 5, swapBytes: 30, freeBytes: 50))
    }

    func testPhaseProblem() {
        XCTAssertNil(phase("test", 1, 1).problem)
        XCTAssertNil(phase("test", 1, 1, status: 100, failed: ["x"]).problem)
        XCTAssertNotNil(phase("test", 1, 1, status: 101, tests: nil).problem)
        XCTAssertNotNil(phase("test-integration", 1, 1, status: 86).problem)
        // A failed test does not hide a leaked fixture.
        XCTAssertNotNil(phase("test-integration", 1, 1, status: 86, failed: ["x"]).problem)
    }

    func testTable() {
        let text = BenchAgents.table(BenchAgents.summarize([run(1)])).render()
        for part in ["test wall / CPU s", "loop wall / CPU s", "40.0 / 100.0", "40.0 / 220.0", "1.0 MB", "2.0 GB", "failures"] {
            XCTAssertTrue(text.contains(part), "\(part) missing in\n\(text)")
        }
    }

    // MARK: Worktree lifecycle

    /// A repository with one crate, one commit and an ignored `target/`.
    private func repository() throws -> String {
        let dir = Reap.canonical(NSTemporaryDirectory()) + "/bench-agents-test-\(UUID().uuidString)"
        let src = "\(dir)/crates/ferros-core/src"
        let fm = FileManager.default
        try fm.createDirectory(atPath: src, withIntermediateDirectories: true)
        try fm.createDirectory(atPath: "\(dir)/target/debug", withIntermediateDirectories: true)
        try "".write(toFile: "\(src)/lib.rs", atomically: true, encoding: .utf8)
        try "target/\n".write(toFile: "\(dir)/.gitignore", atomically: true, encoding: .utf8)
        try "seeded".write(toFile: "\(dir)/target/debug/seed", atomically: true, encoding: .utf8)
        addTeardownBlock { try? fm.removeItem(atPath: dir) }
        for args in [["init", "--quiet"], ["add", "."],
                     ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false",
                      "commit", "--quiet", "--no-verify", "-m", "t"]] {
            let out = gitArgs(dir, args)
            XCTAssertTrue(out.ok, out.stderr)
        }
        return dir
    }

    private func setting(_ repo: String, _ script: String) -> BenchAgents.Setting {
        BenchAgents.Setting(repo: repo, seed: "\(repo)/target", logs: "\(repo)/target/bench-agents/logs",
                            command: { _ in "{ \(script); }" })
    }

    private func worktreeCount(_ repo: String) -> Int {
        worktreeEntries(repo: repo, here: repo).count
    }

    func testMeasureRunsEveryLoopAndRemovesItsWorktrees() throws {
        let repo = try repository()
        let script = """
            pwd; test -f target/debug/seed && mkdir -p target/nextest/ci \
            && echo '<testsuites><testsuite name="s"><testcase name="t"><failure/></testcase></testsuite></testsuites>' \
            > target/nextest/ci/junit.xml; exit 100
            """
        let runs = try BenchAgents.measure(BenchAgents.Options(worktrees: 2, runs: 2), setting(repo, script))
        XCTAssertEqual(runs.count, 2)
        for loop in runs.flatMap(\.loops) {
            XCTAssertEqual(loop.phases.map(\.name), BenchAgents.phases)
            XCTAssertEqual(loop.failures, 2)
            XCTAssertNil(loop.phases.compactMap(\.problem).first)
        }
        XCTAssertEqual(worktreeCount(repo), 1)
        let log = try String(contentsOfFile: "\(repo)/target/bench-agents/logs/run1-wt2-test.log", encoding: .utf8)
        let worktree = log.trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertTrue(worktree.hasSuffix("/wt2"), log)
        XCTAssertFalse(FileManager.default.fileExists(atPath: (worktree as NSString).deletingLastPathComponent))
    }

    func testAPhaseThatRunsNoTestsStopsTheWarmUpAndCleansUp() throws {
        let repo = try repository()
        XCTAssertThrowsError(try BenchAgents.measure(BenchAgents.Options(worktrees: 1, runs: 1), setting(repo, "exit 101"))) {
            XCTAssertTrue($0 is Bench.RunFailure, "\($0)")
        }
        XCTAssertEqual(worktreeCount(repo), 1)
    }

    /// An interrupt kills the phase's processes, a fixture in its own session included, and
    /// still removes the worktree.
    func testInterruptKillsProcessesAndRemovesWorktrees() throws {
        let repo = try repository()
        try TestExecutables.copy(TestExecutables.sleepSource, to: "\(repo)/target/debug/ferros-fixture-sleep")
        let pids = "\(repo)/target/pids"
        // perl's setsid moves the fixture out of the phase's session.
        let script = """
            /usr/bin/perl -MPOSIX=setsid -e 'fork and exit; setsid(); exec @ARGV' target/debug/ferros-fixture-sleep 60 & \
            wait; sleep 60 & echo $! > '\(pids).tmp'; mv '\(pids).tmp' '\(pids)'; wait
            """
        defer { BenchAgents.interrupt(0) }
        var fixtures: [pid_t] = []
        let interrupter = Thread {
            for _ in 0..<400 {
                usleep(50_000)
                guard FileManager.default.fileExists(atPath: pids) else { continue }
                fixtures = Reap.processes().filter { $0.path.contains("ferros-bench-agents-\(getpid())-") }.map(\.pid)
                if !fixtures.isEmpty { break }
            }
            BenchAgents.interrupt(SIGINT)
        }
        interrupter.start()
        XCTAssertThrowsError(try BenchAgents.measure(BenchAgents.Options(worktrees: 1, runs: 1), setting(repo, script))) {
            XCTAssertEqual(($0 as? BenchAgents.Interrupted)?.signal, SIGINT, "\($0)")
        }
        XCTAssertEqual(fixtures.count, 1, "the fixture never started")
        let sleeper = pid_t(try String(contentsOfFile: pids, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines))!
        for pid in fixtures + [sleeper] { XCTAssertNil(Watch.info(pid), "pid \(pid) survived") }
        XCTAssertEqual(worktreeCount(repo), 1)
    }

    func testSystemSampleIsPlausible() {
        let s = BenchAgents.systemSample()
        XCTAssertGreaterThan(s.load, 0)
        XCTAssertGreaterThan(s.freeBytes, 0)
        XCTAssertLessThan(s.freeBytes, ProcessInfo.processInfo.physicalMemory)
    }
}
