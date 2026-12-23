// ferros-dev: developer tools for the ferros repository, one subcommand each.
// `ferros-dev help` lists them. See CONTRIBUTING.md.
import FerrosDevKit
import Foundation

/// Every subcommand, in `help` order. A new subcommand is one file under Commands/
/// (an `extension Commands` with a `static let`) plus one line here.
enum Commands {
    static let all: [Command] = [
        storage,
        reap,
        logCapture,
        doctor,
        oracle,
        bench,
        benchAgents,
        testTimes,
        jobserver,
        signedFerros,
        runner,
    ]
}

exit(Router(tool: "ferros-dev", commands: Commands.all).dispatch(Array(CommandLine.arguments.dropFirst())))
