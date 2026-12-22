import Darwin
import FerrosDevKit
@testable import ferros_dev
import XCTest

/// `jobserver`: sizes and token accounting as pure functions, then a real holder, started by the
/// built `ferros-dev` in a cache directory of its own.
final class JobserverTests: XCTestCase {
    // MARK: - Sizes

    func testTokensKeepOneAgentAtFullSpeedAndManyWithinOneOfTheCores() {
        XCTAssertEqual(Jobserver.tokens(cores: 10, agents: 0), 9)
        XCTAssertEqual((1...8).map { $0 + Jobserver.tokens(cores: 10, agents: $0) }, [10, 11, 11, 11, 11, 11, 11, 11])
        XCTAssertEqual(Jobserver.tokens(cores: 10, agents: 50), 1)
        XCTAssertEqual(Jobserver.tokens(cores: 1, agents: 1), 1)
    }

    func testSizeShrinksAtOnceAndGrowsLate() {
        var size = Jobserver.Size(cores: 10)
        XCTAssertEqual(size.update(agents: 0, now: 0), 7, "room for four that start together")
        XCTAssertEqual(size.update(agents: 1, now: 1), 7)
        XCTAssertEqual(size.update(agents: 4, now: 2), 7)
        XCTAssertEqual(size.update(agents: 3, now: 3), 7, "one is between two commands")
        XCTAssertEqual(size.update(agents: 4, now: 4), 7)
        XCTAssertEqual(size.update(agents: 1, now: 5), 7)
        XCTAssertEqual(size.update(agents: 1, now: 5 + Jobserver.growAfter), 9)
        XCTAssertEqual(size.update(agents: 0, now: 8.5), 9, "between two commands of the only one")
        XCTAssertEqual(size.update(agents: 1, now: 9), 9)
        XCTAssertEqual(size.update(agents: 0, now: 10), 9)
        XCTAssertEqual(size.update(agents: 0, now: 10 + Jobserver.growAfter), 7)
        XCTAssertEqual(size.update(agents: 6, now: 14), 5)
    }

    func testExportKeepsAnInheritedJobserver() throws {
        func export(_ env: [String: String] = [:], fifo: String = "/c/fifo") throws -> String? { try Jobserver.export(fifo: fifo, environment: env) }
        let flags = "export CARGO_MAKEFLAGS='-j --jobserver-auth=fifo:/c/fifo'"
        XCTAssertEqual(try export(), flags)
        XCTAssertNil(try export(["MAKEFLAGS": "-j --jobserver-auth=3,4"]))
        XCTAssertEqual(try export(["MAKEFLAGS": "-k"]), flags)
        XCTAssertThrowsError(try export(fifo: "/a b/fifo"), "cargo splits the variable at spaces")
        XCTAssertEqual(try export(fifo: "/a'b/fifo"), #"export CARGO_MAKEFLAGS='-j --jobserver-auth=fifo:/a'\''b/fifo'"#)
    }

    // MARK: - Ledger

    private func ledger(_ issued: Int) -> Jobserver.Ledger {
        var l = Jobserver.Ledger()
        l.changed(by: issued)
        return l
    }

    func testLedgerCountsWhatIsFreeWhenNobodyHasTheFIFO() {
        var l = ledger(9)
        l.audit(free: 4, holdable: nil)
        XCTAssertEqual(l.change(to: 9), 5)
    }

    func testLedgerReplacesLostTokensOnlyAfterRepeatedAudits() {
        var l = ledger(9)
        for _ in 1..<Jobserver.Ledger.patience {
            l.audit(free: 0, holdable: 5)
            XCTAssertEqual(l.change(to: 9), 0)
        }
        l.audit(free: 0, holdable: 7)
        XCTAssertEqual(l.change(to: 9), 2, "the fewest any audit found lost")
    }

    func testLedgerForgetsASuspicionThatWasExplained() {
        var l = ledger(9)
        for _ in 0..<20 {
            for _ in 1..<Jobserver.Ledger.patience { l.audit(free: 0, holdable: 5) }
            l.audit(free: 2, holdable: 7)
        }
        XCTAssertEqual(l.change(to: 9), 0)
    }

    func testLedgerTakesBackASurplus() {
        var l = ledger(9)
        l.audit(free: 11, holdable: 3)
        XCTAssertEqual(l.change(to: 9), -2)
    }

    // MARK: - Arguments

    func testParse() throws {
        XCTAssertEqual(try Jobserver.parse(["ensure", "--client", "7", "--worktree", "/w"]), .ensure(client: 7, worktree: "/w"))
        XCTAssertEqual(try Jobserver.parse(["status"]), .status)
        for bad in [[], ["ensure"], ["ensure", "--client", "x", "--worktree", "/w"], ["ensure", "--client", "7"], ["status", "x"], ["nope"]] {
            XCTAssertThrowsError(try Jobserver.parse(bad), "\(bad)")
        }
    }

    // MARK: - A real holder

    private var cache = ""
    private var pool: Jobserver.Pool!
    private let cores = ProcessInfo.processInfo.activeProcessorCount

    private struct Failure: Error { let message: String }

    override func setUpWithError() throws {
        cache = FileManager.default.temporaryDirectory.path + "/ferros-jobserver-\(UUID().uuidString)"
        try FileManager.default.createDirectory(atPath: cache, withIntermediateDirectories: true)
        pool = try XCTUnwrap(Jobserver.Pool(environment: ["FERROS_DEV_CACHE": cache]))
        let pool = pool!
        let cache = cache
        addTeardownBlock {
            for pid in Self.holders(pool) { kill(pid, SIGKILL) }
            try? FileManager.default.removeItem(atPath: cache)
        }
    }

    private static func holders(_ pool: Jobserver.Pool) -> [pid_t] {
        Reap.processes().filter { $0.path == pool.holder }.map(\.pid)
    }

    /// A process that lives until the end of the test.
    private func client() throws -> Process {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sleep")
        p.arguments = ["60"]
        try p.run()
        addTeardownBlock {
            p.terminate()
            p.waitUntilExit()
        }
        return p
    }

    private func ensure(_ client: Process, _ worktree: String) throws -> String {
        let bin = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("ferros-dev").path
        let out = FerrosDevKit.run("/usr/bin/env", ["-u", "CARGO_MAKEFLAGS", "-u", "MAKEFLAGS", "-u", "MFLAGS",
                                                    "FERROS_DEV_CACHE=\(cache)", bin, "jobserver", "ensure",
                                                    "--client", "\(client.processIdentifier)", "--worktree", worktree], timeout: 30)
        guard out.ok else { throw Failure(message: out.stderr) }
        return out.stdout
    }

    private func free() -> Int? {
        let fd = open(pool.fifo, O_RDONLY | O_NONBLOCK)
        guard fd >= 0 else { return nil }
        defer { close(fd) }
        return Jobserver.available(fd)
    }

    private func eventually(_ what: String, timeout: Double = 10, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("not within \(timeout) s: \(what)") }
            usleep(20_000)
        }
    }

    func testHolderIsSharedAndResizedAsAgentsComeAndGo() throws {
        let first = try client()
        XCTAssertTrue(try ensure(first, "/w1").contains("--jobserver-auth=fifo:\(pool.fifo)"))
        let holder = Self.holders(pool)
        XCTAssertEqual(holder.count, 1)
        XCTAssertEqual(free(), Jobserver.tokens(cores: cores, agents: Jobserver.crowd))
        eventually("tokens for 1 agent") { free() == Jobserver.tokens(cores: cores, agents: 1) }

        // A second command in the same worktree is the same agent.
        _ = try ensure(try client(), "/w1")
        eventually("tokens for 1 agent") { free() == Jobserver.tokens(cores: cores, agents: 1) }
        var others: [Process] = []
        for i in 2...4 {
            others.append(try client())
            _ = try ensure(others.last!, "/w\(i)")
        }
        XCTAssertEqual(Self.holders(pool), holder, "one holder for all")
        eventually("tokens for 4 agents") { free() == Jobserver.tokens(cores: cores, agents: 4) }
        others.forEach { $0.terminate() }
        eventually("tokens for 1 agent") { free() == Jobserver.tokens(cores: cores, agents: 1) }
    }

    func testTokensOfAKilledBuildComeBack() throws {
        _ = try ensure(try client(), "/w1")
        let full = Jobserver.tokens(cores: cores, agents: 1)
        try XCTSkipIf(full < 3)
        eventually("tokens for 1 agent") { free() == full }
        let build = Process()
        build.executableURL = URL(fileURLWithPath: "/usr/bin/perl")
        build.arguments = ["-e", "open(F, '+<', $ARGV[0]) or die; sysread(F, $b, 1) for 1..3; sleep 60", pool.fifo]
        try build.run()
        eventually("the build has 3 tokens") { free() == full - 3 }
        kill(build.processIdentifier, SIGKILL)
        build.waitUntilExit()
        eventually("all tokens are back") { free() == full }
    }

    func testTokensOfTheOnlyBuildComeBackWhenItIsKilled() throws {
        let full = Jobserver.tokens(cores: cores, agents: 1)
        try XCTSkipIf(full < 3)
        let build = Process()
        build.executableURL = URL(fileURLWithPath: "/usr/bin/perl")
        build.arguments = ["-e", "until (-p $ARGV[0]) { select(undef, undef, undef, 0.05) } sleep 4; "
            + "open(F, '+<', $ARGV[0]) or die; sysread(F, $b, 1) for 1..3; sleep 60", pool.fifo]
        try build.run()
        _ = try ensure(build, "/w1")
        eventually("tokens for 1 agent") { free() == full }
        eventually("the build has 3 tokens") { free() == full - 3 }
        kill(build.processIdentifier, SIGKILL)
        build.waitUntilExit()
        eventually("all tokens are back before the pool changes its size", timeout: Jobserver.growAfter - 1) { free() == full }
        eventually("the idle size") { free() == Jobserver.tokens(cores: cores, agents: Jobserver.crowd) }
    }

    func testAgentsLeavesFilesItDoesNotKnow() throws {
        try FileManager.default.createDirectory(atPath: pool.clients, withIntermediateDirectories: true)
        let unknown = pool.clients + "/.dat.nosync1234.abc", dead = pool.clients + "/1-1"
        for file in [unknown, dead] { XCTAssertTrue(FileManager.default.createFile(atPath: file, contents: nil)) }
        XCTAssertEqual(pool.agents(), [])
        XCTAssertTrue(FileManager.default.fileExists(atPath: unknown), "a client may be writing it")
        XCTAssertFalse(FileManager.default.fileExists(atPath: dead))
    }

    func testAKilledHolderIsReplacedAndTheFIFOStaysWhileAClientLives() throws {
        let c = try client()
        _ = try ensure(c, "/w1")
        // As a running cargo does: the FIFO stays usable without its holder.
        let fd = open(pool.fifo, O_RDWR | O_NONBLOCK)
        defer { close(fd) }
        let first = try XCTUnwrap(Self.holders(pool).first)
        kill(first, SIGKILL)
        eventually("the holder is gone") { Self.holders(pool).isEmpty }
        var byte: UInt8 = 0
        XCTAssertEqual(read(fd, &byte, 1), 1)

        _ = try ensure(c, "/w1")
        let second = try XCTUnwrap(Self.holders(pool).first)
        XCTAssertNotEqual(first, second)
        XCTAssertEqual(free(), Jobserver.tokens(cores: cores, agents: Jobserver.crowd), "a fresh FIFO, not the one a token is missing from")

        kill(second, SIGTERM)
        eventually("the holder is gone") { Self.holders(pool).isEmpty }
        XCTAssertNotNil(pool.fifoIdentity(), "the client's rustc processes still open it by path")

        _ = try ensure(c, "/w1")
        c.terminate()
        c.waitUntilExit()
        kill(try XCTUnwrap(Self.holders(pool).first), SIGTERM)
        eventually("the holder is gone") { Self.holders(pool).isEmpty }
        XCTAssertNil(pool.fifoIdentity())
    }

    func testIdleHolderExitsAndRemovesTheFIFO() throws {
        try FileManager.default.createDirectory(atPath: pool.clients, withIntermediateDirectories: true)
        try Jobserver.hold(pool, cores: 4, idleExit: 0)
        XCTAssertNil(pool.fifoIdentity())
        XCTAssertFalse(try Jobserver.held(pool))
    }
}
