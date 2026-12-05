// swift-tools-version:5.9
// ferros-dev: developer tools for ferros worktrees (`ferros-dev help` lists them).
// System frameworks only (Foundation, OSLog, Security): no package dependencies, so `swift build`
// needs no network.
import PackageDescription

let package = Package(
    name: "ferros-dev",
    platforms: [.macOS(.v13)],
    targets: [
        // Shared helpers: process running, terminal output, worktree discovery, the router.
        .target(name: "FerrosDevKit", path: "Sources/FerrosDevKit"),
        // The router's table (main.swift) and one file per subcommand under Commands/.
        .executableTarget(name: "ferros-dev", dependencies: ["FerrosDevKit"], path: "Sources/ferros-dev"),
        .testTarget(name: "ferros-devTests", dependencies: ["FerrosDevKit", "ferros-dev"], path: "Tests/ferros-devTests"),
    ]
)
