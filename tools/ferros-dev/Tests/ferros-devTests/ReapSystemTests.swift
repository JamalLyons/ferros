import Darwin
import FerrosDevKit
@testable import ferros_dev
import XCTest

/// `reap` against live processes: a re-signed copy of /bin/sleep named `ferros-fixture-x`
/// runs under `<tmp>/a b/target/`, and a sibling under `<tmp>/a b/target2/` that no
/// command may touch. The command line runs as the built `ferros-dev` binary, so its
/// stdout and exit status are the real ones. Every test kills and waits for its children
/// in teardown, even when an assertion fails.
final class ReapSystemTests: XCTestCase {
    /// `<tmp>/a b/target`, as created (under /var/folders, a symlink to /private/var).
    private var target = ""
    /// `target` with symlinks resolved: the form the process table reports.
    private var canonicalTarget = ""
    private var fixture: Process!
    private var sibling: Process!
    /// Resolved executable paths of `fixture` and `sibling`.
    private var fixturePath = ""
    private var siblingPath = ""

    override func setUpWithError() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.path + "/ferros-reap-e2e-\(UUID().uuidString)"
        addTeardownBlock { try? FileManager.default.removeItem(atPath: root) }
        // Reach the fixtures through a symlink of our own (`link` -> `real`), so the prefix
        // passed to reap is never the path the process table reports, whatever TMPDIR is.
        try fm.createDirectory(atPath: root + "/real", withIntermediateDirectories: true)
        try fm.createSymbolicLink(atPath: root + "/link", withDestinationPath: root + "/real")
        target = root + "/link/a b/target"
        try XCTSkipUnless(fm.fileExists(atPath: "/bin/sleep"), "/bin/sleep missing")
        (fixture, fixturePath) = try start(in: target)
        (sibling, siblingPath) = try start(in: root + "/link/a b/target2")
        canonicalTarget = try realPath(target)
        XCTAssertNotEqual(canonicalTarget, target, "target should be reached through a symlink")
        XCTAssertTrue(fixturePath.hasPrefix(canonicalTarget + "/"), fixturePath)
    }

    // MARK: - Tests

    func testProcessesListsFixtureWithResolvedPath() {
        let listed = Reap.processes()
        XCTAssertTrue(listed.contains { $0.pid == fixture.processIdentifier && $0.path == fixturePath },
                      "pid \(fixture.processIdentifier) at \(fixturePath) not listed")
        XCTAssertTrue(listed.contains { $0.pid == sibling.processIdentifier && $0.path == siblingPath })
        // The prefix as `Fixtures.cleanUp` passes it: canonical, no trailing slash.
        let selected = listed.filter { Reap.matches(path: $0.path, prefix: canonicalTarget) }.map(\.pid)
        XCTAssertEqual(selected, [fixture.processIdentifier])
    }

    func testDryRunReportsAndLeavesProcessRunning() throws {
        let out = try reap(["--dry-run", "--prefix", target])
        XCTAssertEqual(out.status, 0, out.stderr)
        XCTAssertEqual(out.stdout, "would kill \(fixture.processIdentifier) \(fixturePath)\n")
        XCTAssertEqual(out.stderr, "")
        usleep(200_000)
        XCTAssertTrue(fixture.isRunning, "--dry-run killed the fixture")
        XCTAssertTrue(sibling.isRunning, "--dry-run killed the sibling")
    }

    func testKillsWithSIGKILLThenSecondRunIsQuiet() throws {
        let out = try reap(["--prefix", target])
        XCTAssertEqual(out.status, 0, out.stderr)
        XCTAssertEqual(out.stdout, "killed \(fixture.processIdentifier) \(fixturePath)\n")
        XCTAssertEqual(out.stderr, "")
        XCTAssertTrue(waitForExit(fixture), "fixture still running after reap")
        if !fixture.isRunning {
            XCTAssertEqual(fixture.terminationReason, .uncaughtSignal)
            XCTAssertEqual(fixture.terminationStatus, SIGKILL)
        }

        let again = try reap(["--prefix", target])
        XCTAssertEqual(again.status, 0, again.stderr)
        XCTAssertEqual(again.stdout, "")
        XCTAssertEqual(again.stderr, "")
        XCTAssertTrue(sibling.isRunning, "reap killed the sibling under target2")
    }

    func testTrailingSlashPrefixLeavesSiblingRunning() throws {
        let out = try reap(["--prefix", target + "/"])
        XCTAssertEqual(out.status, 0, out.stderr)
        XCTAssertEqual(out.stdout, "killed \(fixture.processIdentifier) \(fixturePath)\n")
        XCTAssertTrue(waitForExit(fixture))
        usleep(200_000)
        XCTAssertTrue(sibling.isRunning, "reap killed the sibling under target2")
    }

    // MARK: - Helpers

    /// Copies /bin/sleep to `<dir>/ferros-fixture-x`, re-signs it ad hoc (a plain copy of
    /// a platform binary is killed at exec), and runs it for 60 s with stdio on /dev/null.
    private func start(in dir: String) throws -> (Process, String) {
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let exe = dir + "/ferros-fixture-x"
        try FileManager.default.copyItem(atPath: "/bin/sleep", toPath: exe)
        let sign = FerrosDevKit.run("codesign", ["--force", "--sign", "-", exe])
        guard sign.status == 0 else { throw Failure(message: "codesign \(exe): \(sign.stderr)") }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = ["60"]
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        try p.run()
        addTeardownBlock {
            if p.isRunning { kill(p.processIdentifier, SIGKILL) }
            p.waitUntilExit()
        }
        return (p, try realPath(exe))
    }

    private func realPath(_ path: String) throws -> String {
        guard let real = realpath(path, nil) else {
            throw Failure(message: "realpath \(path): \(String(cString: strerror(errno)))")
        }
        defer { free(real) }
        return String(cString: real)
    }

    /// Runs the built `ferros-dev reap` (next to the test bundle) with a timeout.
    private func reap(_ args: [String]) throws -> Output {
        let bin = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("ferros-dev").path
        guard FileManager.default.isExecutableFile(atPath: bin) else {
            throw Failure(message: "ferros-dev binary not found at \(bin)")
        }
        return FerrosDevKit.run(bin, ["reap"] + args, timeout: 30)
    }

    private struct Failure: Error { let message: String }

    /// Polls until `p` exits; false when it is still running after `timeout` seconds.
    private func waitForExit(_ p: Process, timeout: Double = 5) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while p.isRunning && Date() < deadline { usleep(20_000) }
        return !p.isRunning
    }
}
