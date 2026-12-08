@testable import ferros_dev
import XCTest

/// The matching predicate and argument parsing; nothing here lists or kills processes.
final class ReapTests: XCTestCase {
    private let target = "/Users/me/wt/target/"

    func testMatchesFixtureUnderPrefix() {
        XCTAssertTrue(Reap.matches(path: "/Users/me/wt/target/tmp/ferros-fixtures/abc/ferros-fixture-hello", prefix: target))
        XCTAssertTrue(Reap.matches(path: "/Users/me/wt/target/debug/ferros-fixture-x", prefix: target))
    }

    func testWorktreePathWithSpace() {
        let prefix = "/Users/me/My Worktrees/wt one/target/"
        XCTAssertTrue(Reap.matches(path: "/Users/me/My Worktrees/wt one/target/debug/ferros-fixture-x", prefix: prefix))
        XCTAssertFalse(Reap.matches(path: "/Users/me/My Worktrees/wt/target/debug/ferros-fixture-x", prefix: prefix))
        XCTAssertFalse(Reap.matches(path: "/Users/me/My Worktrees/wt one/target/debug/ferros", prefix: prefix))
    }

    func testSiblingWorktreeWithSharedPrefixDoesNotMatch() {
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt2/target/debug/ferros-fixture-x", prefix: "/Users/me/wt/target/"))
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt2/target/debug/ferros-fixture-x", prefix: "/Users/me/wt/target"))
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt/target2/debug/ferros-fixture-x", prefix: "/Users/me/wt/target"))
    }

    func testNonFixtureDoesNotMatch() {
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt/target/debug/ferros", prefix: target))
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt/target/debug/deps/native-0123", prefix: target))
        XCTAssertFalse(Reap.matches(path: "/usr/bin/ferros-fixture-x", prefix: target))
        // `ferros-fixture-` must start a path component.
        XCTAssertFalse(Reap.matches(path: "/Users/me/wt/target/debug/not-ferros-fixture-x", prefix: target))
    }

    func testFixtureTextInPrefixDoesNotMatchEverything() {
        let prefix = "/tmp/ferros-fixture-scratch/"
        XCTAssertFalse(Reap.matches(path: "/tmp/ferros-fixture-scratch/target/debug/ferros", prefix: prefix))
        XCTAssertTrue(Reap.matches(path: "/tmp/ferros-fixture-scratch/target/debug/ferros-fixture-x", prefix: prefix))
    }

    func testFixtureDirectlyUnderPrefix() {
        XCTAssertTrue(Reap.matches(path: "/tmp/work/ferros-fixture-x", prefix: "/tmp/work"))
    }

    func testTrailingSlashNormalised() {
        XCTAssertEqual(Reap.directoryPrefix("/a/wt/target"), "/a/wt/target/")
        XCTAssertEqual(Reap.directoryPrefix("/a/wt/target/"), "/a/wt/target/")
        XCTAssertEqual(Reap.directoryPrefix("/a/wt/target///"), "/a/wt/target/")
        XCTAssertEqual(Reap.directoryPrefix("/"), "/")
        let path = "/a/wt/target/debug/ferros-fixture-x"
        for prefix in ["/a/wt/target", "/a/wt/target/", "/a/wt/target//"] {
            XCTAssertTrue(Reap.matches(path: path, prefix: prefix), prefix)
        }
    }

    func testCanonicalResolvesSymlinksLikeTheProcessTable() {
        // /tmp is a symlink to /private/tmp; proc_pidpath reports the latter.
        XCTAssertEqual(Reap.canonical("/tmp"), "/private/tmp")
        XCTAssertEqual(Reap.canonical("/tmp/ferros-reap-no-such-dir/target"), "/private/tmp/ferros-reap-no-such-dir/target")
    }

    func testDefaultPrefixHonoursCargoTargetDir() {
        XCTAssertEqual(
            Reap.defaultPrefix(environment: ["CARGO_TARGET_DIR": "/tmp/ferros-custom-target"], cwd: "/unused", worktreeRoot: { nil }),
            "/private/tmp/ferros-custom-target/")
        XCTAssertEqual(
            Reap.defaultPrefix(environment: ["CARGO_TARGET_DIR": "alt-target"], cwd: "/tmp/ferros-cwd", worktreeRoot: { "/tmp/other" }),
            "/private/tmp/ferros-cwd/alt-target/")
        XCTAssertEqual(
            Reap.defaultPrefix(environment: ["CARGO_TARGET_DIR": ""], cwd: "/tmp/ferros-cwd", worktreeRoot: { "/tmp/ferros-wt" }),
            "/private/tmp/ferros-wt/target/")
        XCTAssertEqual(
            Reap.defaultPrefix(environment: [:], cwd: "/tmp/ferros-cwd", worktreeRoot: { "/tmp/ferros-wt" }),
            "/private/tmp/ferros-wt/target/")
        XCTAssertNil(Reap.defaultPrefix(environment: [:], cwd: "/tmp", worktreeRoot: { nil }))
    }

    func testParse() throws {
        XCTAssertEqual(try Reap.parse([]), Reap.Options())
        XCTAssertEqual(try Reap.parse(["--prefix", "/a b/", "--dry-run"]), Reap.Options(prefix: "/a b/", dryRun: true))
        XCTAssertThrowsError(try Reap.parse(["--prefix"]))
        XCTAssertThrowsError(try Reap.parse(["--nope"]))
        XCTAssertThrowsError(try Reap.parse(["--help"])) { XCTAssertEqual($0 as? Reap.Stop, .help) }
    }

    func testUsageErrorsReturnTwo() {
        XCTAssertEqual(Commands.reap.run(["--nope"]), 2)
        XCTAssertEqual(Commands.reap.run(["--help"]), 0)
    }
}
