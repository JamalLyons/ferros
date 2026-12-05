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

    func testStoppedStatus() {
        XCTAssertTrue(Watch.stopped(wait: SIGTSTP << 8 | 0x7f))
        XCTAssertFalse(Watch.stopped(wait: 0))
        XCTAssertFalse(Watch.stopped(wait: SIGTERM))
    }

    func testLeakStatusIsDistinct() {
        // Not a shell, nextest (4, 100, 101) or signal (128+) status.
        XCTAssertFalse([0, 1, 2, 4, 100, 101, 126, 127].contains(Watch.leakStatus))
        XCTAssertFalse([0, 1, 2, 4, 100, 101, 126, 127, Watch.leakStatus].contains(Watch.failStatus))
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

    private func run(_ procs: [Watch.Proc], seen: [pid_t: UInt64] = [:]) -> (ours: [pid_t], older: [pid_t]) {
        let found = Watch.survivors(candidates: procs.map { ($0.pid, $0.path) }, prefix: prefix, since: since, me: 99,
                                    seen: Set(seen.map { Watch.Seen(pid: $0.key, start: $0.value) }), info: table(procs))
        return (found.ours.map(\.pid), found.older.map(\.pid))
    }

    func testOrphanSeenInTheTreeIsOurs() {
        // The common leak: a test forked the fixture (adopted on NOTE_FORK), then died and
        // left it to launchd.
        XCTAssertEqual(run([fixture(10, ppid: 1, start: since + 5)], seen: [10: since + 5]).ours, [10])
    }

    func testOrphanNeverSeenInTheTreeIsNotOurs() {
        // Another run in this worktree started it during ours, and its test died.
        XCTAssertEqual(run([fixture(10, ppid: 1, start: since + 5)]).ours, [])
    }

    func testOrphanWhoseTestWasSeenIsOurs() {
        // The fixture was never adopted itself, but its parent was; the parent is still alive.
        let test = Watch.Proc(pid: 21, ppid: 1, start: since + 2, path: "/Users/me/wt/target/debug/deps/native-0")
        XCTAssertEqual(run([test, fixture(22, ppid: 21, start: since + 3)], seen: [21: since + 2]).ours, [22])
    }

    func testReparentedFixtureOfAnotherRunIsNotOurs() {
        // During our run another run's test (never in our tree) started a fixture and died:
        // the fixture is reparented to launchd while our tree holds unrelated processes.
        let ourTest = Watch.Proc(pid: 60, ppid: 59, start: since + 1, path: "/Users/me/wt/target/debug/deps/native-0")
        let procs = [ourTest, fixture(61, ppid: 1, start: since + 4)]
        XCTAssertEqual(run(procs, seen: [59: since, 60: since + 1]).ours, [])
    }

    func testParentWithReusedPidIsNotFollowed() {
        // The fixture's parent died and its pid was reused by a process of our tree that
        // started after the fixture: not the fixture's parent.
        let reused = Watch.Proc(pid: 70, ppid: 1, start: since + 9, path: "/bin/sh")
        XCTAssertEqual(run([reused, fixture(71, ppid: 70, start: since + 3)], seen: [70: since + 9]).ours, [])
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
        XCTAssertEqual(run(procs, seen: [20: since + 1]).ours, [22])
    }

    func testFixtureOfAnotherRunUnderAnOlderShellIsNotOurs() {
        // Another `just test-integration` in this worktree, started from a shell older
        // than our command: its test binary is newer, but the chain reaches an old shell.
        let otherShell = Watch.Proc(pid: 30, ppid: 1, start: since - 100, path: "/bin/zsh")
        let otherTest = Watch.Proc(pid: 31, ppid: 30, start: since + 2, path: "/Users/me/wt/target/debug/deps/native-0")
        XCTAssertEqual(run([otherShell, otherTest, fixture(32, ppid: 31, start: since + 3)]).ours, [])
        // Even when that shell is new and reparented: nothing ties it to our tree.
        let newShell = Watch.Proc(pid: 30, ppid: 1, start: since + 1, path: "/bin/zsh")
        XCTAssertEqual(run([newShell, otherTest, fixture(32, ppid: 31, start: since + 3)], seen: [5: since]).ours, [])
    }

    func testReusedPidInTrackedSetDoesNotCount() {
        // pid 40 is tracked with another start time: a reused pid, not our process.
        let old = Watch.Proc(pid: 40, ppid: 1, start: since - 50, path: "/bin/zsh")
        XCTAssertEqual(run([old, fixture(41, ppid: 40, start: since + 3)], seen: [40: since + 1]).ours, [])
    }

    func testMissingParentIsReadTwiceThenNotOurs() {
        let f = fixture(50, ppid: 49, start: since + 3)
        let parent = Watch.Proc(pid: 49, ppid: 48, start: since + 2, path: "/bin/sh")
        var reads = 0
        // First read of the parent fails transiently, the second finds it (seen in the tree).
        let flaky: (pid_t) -> Watch.Proc? = { pid in
            if pid == 50 { return f }
            guard pid == 49 else { return nil }
            reads += 1
            return reads == 1 ? nil : parent
        }
        let seen: Set = [Watch.Seen(pid: 49, start: since + 2)]
        XCTAssertTrue(Watch.isOurs(f, since: since, seen: seen, info: flaky))
        XCTAssertEqual(reads, 2)
        // A parent that stays gone: nothing ties the fixture to the command.
        XCTAssertEqual(run([f]).ours, [])
    }

    func testThisProcessIsNeverReported() {
        XCTAssertEqual(run([fixture(99, ppid: 1, start: since + 3)], seen: [99: since + 3]).ours, [])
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
