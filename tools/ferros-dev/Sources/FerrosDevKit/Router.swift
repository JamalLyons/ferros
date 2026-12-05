import Foundation

/// One `ferros-dev` subcommand.
public struct Command {
    /// The word after `ferros-dev`.
    public let name: String
    /// One line for `ferros-dev help`.
    public let summary: String
    /// Runs with the arguments after the name; returns the exit status.
    public let run: ([String]) -> Int32

    public init(name: String, summary: String, run: @escaping ([String]) -> Int32) {
        self.name = name
        self.summary = summary
        self.run = run
    }
}

/// Hand-written subcommand router: `<tool> <subcommand> [args]`, `<tool> help`.
///
/// No argument-parser package: the tool is Foundation only, so `swift build` needs no
/// network. Each subcommand parses its own arguments.
public struct Router {
    public let tool: String
    public let commands: [Command]
    private let out: (String) -> Void
    private let err: (String) -> Void

    /// `out` and `err` receive whole messages without a trailing newline; they default
    /// to stdout and stderr.
    public init(tool: String, commands: [Command], out: @escaping (String) -> Void = { print($0) },
                err: @escaping (String) -> Void = warn) {
        precondition(Set(commands.map(\.name)).count == commands.count, "duplicate subcommand name")
        self.tool = tool
        self.commands = commands
        self.out = out
        self.err = err
    }

    /// The `help` text: usage and one line per subcommand, in registration order.
    public var help: String {
        let width = commands.map(\.name.count).max() ?? 0
        let lines = commands.map { "  " + $0.name.padding(toLength: width, withPad: " ", startingAt: 0) + "  " + $0.summary }
        return """
            usage: \(tool) <subcommand> [args]
                   \(tool) help [<subcommand>]

            subcommands:
            \(lines.joined(separator: "\n"))
            """
    }

    /// Runs the subcommand `args[0]` with the rest. `args` excludes the program name.
    /// Returns its exit status; 2 for a missing or unknown subcommand.
    public func dispatch(_ args: [String]) -> Int32 {
        guard let name = args.first else {
            err(help)
            return 2
        }
        switch name {
        case "help", "-h", "--help":
            guard args.count > 1 else {
                out(help)
                return 0
            }
            guard let command = commands.first(where: { $0.name == args[1] }) else { return unknown(args[1]) }
            return command.run(["--help"])
        default:
            guard let command = commands.first(where: { $0.name == name }) else { return unknown(name) }
            return command.run(Array(args.dropFirst()))
        }
    }

    private func unknown(_ name: String) -> Int32 {
        err("\(tool): unknown subcommand \(name)\n\n\(help)")
        return 2
    }
}
