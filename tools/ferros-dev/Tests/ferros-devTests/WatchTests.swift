@testable import ferros_dev
import XCTest

/// `reap --watch`: argument parsing, exit-status mapping and survivor selection are pure;
/// the last tests run short shell commands under the watcher (no fixture is started).
final class WatchTests: XCTestCase {
    private let prefix = "/Users/me/wt/target/"
    private let since: UInt64 = 1_000_000_000

    // MARK: Arguments

    func testRequestedOnlyBeforeDoubleDash() {
        XCTAssertTrue(Watch.requested(["--watch", "--", "true"]))
        XCTAssertTrue(Watch.requested(["--prefix", "/a", "--watch", "--", "true"]))
        XCTAssertFalse(Watch.requested(["--", "tool", "--watch"]))
        XCTAssertFalse(Watch.requested(["--dry-run"]))
    }

    func testParse() throws {
        XCTAssertEqual(try Watch.parse(["--watch", "--", "sh", "-c", "exit 3"]),
                       Watch.Options(prefix: nil, command: ["sh", "-c", "exit 3"]))
        XCTAssertEqual(try Watch.parse(["--watch", "--prefix", "/a b/", "--", "cargo", "--prefix", "--"]),
                       Watch.Options(prefix: "/a b/", command: ["cargo", "--prefix", "--"]))
        XCTAssertEqual(try Watch.parse(["--prefix", "/x", "--watch", "--", "true"]).prefix, "/x")
    }

    func testParseErrors() {
        for args in [["--watch"], ["--watch", "--"], ["--watch", "true"], ["--watch", "--prefix"],
                     ["--watch", "--dry-run", "--", "true"]] {
            XCTAssertThrowsError(try Watch.parse(args), "\(args)") {
                guard case Reap.Stop.usage = $0 else { return XCTFail("\(args): \($0)") }
            }
        }
        XCTAssertThrowsError(try Watch.parse(["--watch", "--help"])) { XCTAssertEqual($0 as? Reap.Stop, .help) }
    }

    func testReapRoutesWatchAndReportsUsage() {
        XCTAssertEqual(Commands.reap.run(["--watch"]), 2)
        XCTAssertEqual(Commands.reap.run(["--watch", "--help"]), 0)
    }

    // MARK: Exit status

    func testExitStatusMapping() {
        XCTAssertEqual(Watch.exitStatus(wait: 0), 0)
        XCTAssertEqual(Watch.exitStatus(wait: 3 << 8), 3)
        XCTAssertEqual(Watch.exitStatus(wait: 100 << 8), 100)
        XCTAssertEqual(Watch.exitStatus(wait: SIGTERM), 143)
        XCTAssertEqual(Watch.exitStatus(wait: SIGKILL | 0x80), 137) // core-dump bit
        XCTAssertEqual(Watch.exitStatus(wait: SIGINT), 130)
    }

    func testLeakStatusIsDistinct() {
        // Not a shell, nextest (4, 100, 101) or signal (128+) status.
        XCTAssertFalse([0, 1, 2, 4, 100, 101, 126, 127].contains(Watch.leakStatus))
        XCTAssertLessThan(Watch.leakStatus, 128)
    }

    // MARK: Survivors

    /// A fake process table: pid -> (ppid, start).
    private func table(_ procs: [Watch.Proc]) -> (pid_t) -> Watch.Proc? {
        let byPid = Dictionary(uniqueKeysWithValues: procs.map { ($0.pid, $0) })
        return { byPid[$0] }
    }

    private func fixture(_ pid: pid_t, ppid: pid_t, start: UInt64, dir: String = "/Users/me/wt/target/") -> Watch.Proc {
        Watch.Proc(pid: pid, ppid: ppid, start: start, path: dir + "tmp/ferros-fixtures/a/ferros-fixture-\(pid)")
    }

    private func run(_ procs: [Watch.Proc], tracked: [pid_t: UInt64] = [:]) -> (ours: [pid_t], older: [pid_t]) {
        let found = Watch.survivors(candidates: procs.map { ($0.pid, $0.path) }, prefix: prefix, since: since,
                                    me: 99, tracked: tracked, info: table(procs))
        return (found.ours.map(\.pid), found.older.map(\.pid))
    }

    func testOrphanStartedDuringRunIsOurs() {
        XCTAssertEqual(run([fixture(10, ppid: 1, start: since + 5)]).ours, [10])
    }

    func testFixtureStartedBeforeRunIsLeftAlone() {
        let r = run([fixture(10, ppid: 1, start: since - 1)])
        XCTAssertEqual(r.ours, [])
        XCTAssertEqual(r.older, [10])
    }

    func testOtherWorktreeIsNeverConsidered() {
        let r = run([fixture(10, ppid: 1, start: since + 5, dir: "/Users/me/wt2/target/"),
                     fixture(11, ppid: 1, start: since + 5, dir: "/tmp/other wt/target/")])
        XCTAssertEqual(r.ours, [])
        XCTAssertEqual(r.older, [])
    }

    func testDescendantOfTrackedTreeIsOurs() {
        let shell = Watch.Proc(pid: 20, ppid: 7, start: since + 1, path: "/bin/sh")
        let test = Watch.Proc(pid: 21, ppid: 20, start: since + 2, path: "/Users/me/wt/target/debug/deps/native-0")
        let procs = [shell, test, fixture(22, ppid: 21, start: since + 3)]
        // The shell is still tracked by kqueue: ours, via the test binary.
        XCTAssertEqual(run(procs, tracked: [20: since + 1]).ours, [22])
    }

    func testFixtureOfAnotherRunUnderAnOlderShellIsNotOurs() {
        // Another `just test-integration` in this worktree, started from a shell older
        // than our command: its test binary is newer, but the chain reaches an old shell.
        let otherShell = Watch.Proc(pid: 30, ppid: 1, start: since - 100, path: "/bin/zsh")
        let otherTest = Watch.Proc(pid: 31, ppid: 30, start: since + 2, path: "/Users/me/wt/target/debug/deps/native-0")
        XCTAssertEqual(run([otherShell, otherTest, fixture(32, ppid: 31, start: since + 3)]).ours, [])
    }

    func testReusedPidInTrackedSetDoesNotCount() {
        // pid 40 is tracked with another start time: a reused pid, not our process.
        let old = Watch.Proc(pid: 40, ppid: 1, start: since - 50, path: "/bin/zsh")
        XCTAssertEqual(run([old, fixture(41, ppid: 40, start: since + 3)], tracked: [40: since + 1]).ours, [])
    }

    func testParentGoneBetweenReadsCountsAsOrphan() {
        XCTAssertEqual(run([fixture(50, ppid: 49, start: since + 3)]).ours, [50])
    }

    func testThisProcessIsNeverReported() {
        XCTAssertEqual(run([fixture(99, ppid: 1, start: since + 3)]).ours, [])
    }

    func testReportNamesPidParentStartAndPath() {
        let p = fixture(10, ppid: 1, start: 1_764_967_200_250_000)
        let text = Watch.report([p], command: ["cargo", "nextest", "run"], status: 0,
                                launches: [10: Watch.Launch(start: p.start, parent: 7, parentPath: "/bin/sh")])
        XCTAssertTrue(text.contains("1 fixture outlived `cargo nextest run` (exit 0)"), text)
        XCTAssertTrue(text.contains("pid 10  parent 1  started 2025-12-05T20:40:00.250Z  \(p.path)"), text)
        XCTAssertTrue(text.contains("launched by pid 7 /bin/sh"), text)
    }

    // MARK: Running a command

    func testCleanRunReturnsCommandStatus() {
        let prefix = ["--watch", "--prefix", NSTemporaryDirectory() + "ferros-watch-test-none", "--"]
        XCTAssertEqual(Commands.reap.run(prefix + ["/bin/sh", "-c", "exit 3"]), 3)
        XCTAssertEqual(Commands.reap.run(prefix + ["/usr/bin/true"]), 0)
        XCTAssertEqual(Commands.reap.run(prefix + ["/bin/sh", "-c", "kill -TERM $$"]), 128 + SIGTERM)
        XCTAssertEqual(Commands.reap.run(prefix + ["/no/such/command"]), 127)
    }
}
