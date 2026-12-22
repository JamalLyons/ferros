import Darwin
import FerrosDevKit
import XCTest

/// `run(_:_:timeout:)` against real child processes.
final class ShellTests: XCTestCase {
    /// A grandchild that left the killed process group keeps the pipes open and writes
    /// every 0.2 s: reading must still stop `drainAfterKill` seconds after the kill, not
    /// restart its wait on every write.
    func testTimeoutStopsDrainingAtAFixedDeadline() throws {
        // The grandchild prints its pid first so the test can kill it afterwards.
        let script = """
            $| = 1;
            if (fork() == 0) { setpgrp(0, 0); print "pid=$$\\n"; for (1..300) { print "x"; select(undef, undef, undef, 0.2) } exit 0 }
            sleep 60;
            """
        let start = Date()
        let out = FerrosDevKit.run("perl", ["-e", script], timeout: 0.5)
        let elapsed = Date().timeIntervalSince(start)
        if let line = out.stdout.split(separator: "\n").first, line.hasPrefix("pid="),
           let pid = pid_t(line.dropFirst(4)) {
            kill(pid, SIGKILL)
        }
        XCTAssertTrue(out.timedOut)
        XCTAssertEqual(out.status, 128 + SIGKILL)
        XCTAssertTrue(out.stdout.hasPrefix("pid="), out.stdout)
        XCTAssertLessThan(elapsed, 0.5 + drainAfterKill + 1.5, "drain did not stop at its deadline")
    }

    func testNoTimeoutReadsToEnd() {
        let out = FerrosDevKit.run("sh", ["-c", "echo out; echo err >&2; exit 3"])
        XCTAssertEqual(out.status, 3)
        XCTAssertEqual(out.stdout, "out\n")
        XCTAssertEqual(out.stderr, "err\n")
        XCTAssertFalse(out.timedOut)
    }

    /// With stderr's reader gone, `warn` returns, so a caller's cleanup still runs.
    func testWarnSurvivesAClosedStderr() {
        let oldHandler = signal(SIGPIPE, SIG_IGN)
        let saved = dup(STDERR_FILENO)
        var ends: [Int32] = [-1, -1]
        XCTAssertEqual(pipe(&ends), 0)
        close(ends[0])
        dup2(ends[1], STDERR_FILENO)
        close(ends[1])
        warn("nobody reads this")
        dup2(saved, STDERR_FILENO)
        close(saved)
        signal(SIGPIPE, oldHandler)
    }
}
