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
}
