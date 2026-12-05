import FerrosDevKit
@testable import ferros_dev
import XCTest

/// Captures what a router prints.
private final class Sink {
    var out: [String] = []
    var err: [String] = []
}

private func router(_ commands: [Command], _ sink: Sink) -> Router {
    Router(tool: "ferros-dev", commands: commands, out: { sink.out.append($0) }, err: { sink.err.append($0) })
}

final class RouterTests: XCTestCase {
    func testUnknownSubcommandFailsWithHelpOnStderr() {
        let sink = Sink()
        let status = router(Commands.all, sink).dispatch(["no-such-command", "--flag"])
        XCTAssertEqual(status, 2)
        XCTAssertTrue(sink.out.isEmpty)
        XCTAssertEqual(sink.err.count, 1)
        XCTAssertTrue(sink.err[0].hasPrefix("ferros-dev: unknown subcommand no-such-command"))
        XCTAssertTrue(sink.err[0].contains("usage: ferros-dev <subcommand>"))
    }

    func testNoSubcommandFails() {
        let sink = Sink()
        XCTAssertEqual(router(Commands.all, sink).dispatch([]), 2)
        XCTAssertTrue(sink.err.first?.contains("usage: ferros-dev") ?? false)
    }

    func testHelpListsStorage() {
        for word in ["help", "-h", "--help"] {
            let sink = Sink()
            XCTAssertEqual(router(Commands.all, sink).dispatch([word]), 0)
            XCTAssertTrue(sink.err.isEmpty)
            XCTAssertEqual(sink.out.count, 1)
            XCTAssertTrue(sink.out[0].contains("\n  storage      "), sink.out[0])
            XCTAssertTrue(sink.out[0].contains("\n  reap         "), sink.out[0])
            XCTAssertTrue(sink.out[0].contains("\n  log-capture  "), sink.out[0])
            XCTAssertTrue(sink.out[0].contains("\n  doctor       "), sink.out[0])
        }
    }

    func testStorageIsRegistered() {
        XCTAssertEqual(Commands.all.map(\.name).filter { $0 == "storage" }.count, 1)
    }

    func testDispatchPassesRemainingArgumentsAndStatus() {
        var seen: [[String]] = []
        let commands = [
            Command(name: "one", summary: "first") { seen.append(["one"] + $0); return 0 },
            Command(name: "two", summary: "second") { seen.append(["two"] + $0); return 7 },
        ]
        let sink = Sink()
        let r = router(commands, sink)
        XCTAssertEqual(r.dispatch(["two", "a", "--b", "c d"]), 7)
        XCTAssertEqual(r.dispatch(["one"]), 0)
        XCTAssertEqual(seen, [["two", "a", "--b", "c d"], ["one"]])
        XCTAssertTrue(sink.out.isEmpty && sink.err.isEmpty)
    }

    func testHelpForSubcommandPassesHelpFlag() {
        var seen: [[String]] = []
        let commands = [Command(name: "one", summary: "first") { seen.append($0); return 0 }]
        let sink = Sink()
        XCTAssertEqual(router(commands, sink).dispatch(["help", "one"]), 0)
        XCTAssertEqual(seen, [["--help"]])
        XCTAssertEqual(router(commands, sink).dispatch(["help", "nope"]), 2)
    }

    func testHelpListsCommandsInOrderAligned() {
        let commands = [
            Command(name: "a", summary: "short name") { _ in 0 },
            Command(name: "longer", summary: "long name") { _ in 0 },
        ]
        let help = Router(tool: "t", commands: commands).help
        XCTAssertTrue(help.hasSuffix("subcommands:\n  a       short name\n  longer  long name"), help)
    }
}

final class WorktreeListTests: XCTestCase {
    func testParsesPorcelainBlocks() {
        let porcelain = """
            worktree /nonexistent/primary
            HEAD 1111111111111111111111111111111111111111
            branch refs/heads/trunk

            worktree /nonexistent/with space
            HEAD 2222222222222222222222222222222222222222
            detached
            prunable gitdir file points to non-existent location

            """
        let entries = parseWorktreeList(porcelain, here: "/nonexistent/with space")
        XCTAssertEqual(entries.map(\.path), ["/nonexistent/primary", "/nonexistent/with space"])
        XCTAssertEqual(entries.map(\.branch), ["trunk", ""])
        XCTAssertEqual(entries.map(\.primary), [true, false])
        XCTAssertEqual(entries.map(\.current), [false, true])
        XCTAssertEqual(entries.map(\.exists), [false, false])
        XCTAssertEqual(entries[1].name, "with space")
    }
}
