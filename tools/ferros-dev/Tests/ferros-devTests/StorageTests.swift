@testable import ferros_dev
import XCTest

/// Argument handling only: these never reach the scan, so they touch no worktree.
final class StorageTests: XCTestCase {
    func testUnknownArgumentReturnsUsageStatus() {
        XCTAssertEqual(Commands.storage.run(["--nope"]), 2)
    }

    func testHelpReturnsZero() {
        for word in ["--help", "-h", "help"] {
            XCTAssertEqual(Commands.storage.run([word]), 0, word)
        }
    }

    func testBadOptionsReturnUsageStatus() {
        for args in [["--base"], ["--idle-days", "x"], ["clean"], ["clean", "--sweep", "--discard-dirty"]] {
            XCTAssertEqual(Commands.storage.run(args), 2, "\(args)")
        }
    }

    func testParsesOptions() throws {
        let o = try Storage.parseStorageOptions(["clean", "--targets", "--ignore", "a, b", "--idle-days", "3"])
        XCTAssertEqual(o.command, "clean")
        XCTAssertTrue(o.targets)
        XCTAssertFalse(o.sweep || o.worktrees || o.apply)
        XCTAssertEqual(o.ignore, ["a", "b"])
        XCTAssertEqual(o.idleDays, 3)
    }

    /// Git's maintenance rewrites every worktree's reflog, so the file's own time says nothing.
    func testReflogTimeIsTheLastEntrysNotTheFiles() throws {
        let path = NSTemporaryDirectory() + "ferros-reflog-\(UUID().uuidString)"
        defer { try? FileManager.default.removeItem(atPath: path) }
        let log = """
        0000 aaaa A Name <a@example.com> 1700000000 -0500\tcheckout: moving from 1 to 2
        aaaa bbbb A Name <a@example.com> 1700000900 -0500\tcommit: a\ttab and 99 numbers

        """
        try log.write(toFile: path, atomically: true, encoding: .utf8)
        XCTAssertEqual(Storage.lastReflogEntry(path), Date(timeIntervalSince1970: 1_700_000_900))

        // Nothing to read: the file's time, which counts as active.
        try "".write(toFile: path, atomically: true, encoding: .utf8)
        let written = try XCTUnwrap(Storage.lastReflogEntry(path))
        XCTAssertLessThan(abs(written.timeIntervalSinceNow), 60)
        XCTAssertNil(Storage.lastReflogEntry(path + "-missing"))
    }
}
