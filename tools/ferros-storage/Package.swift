// swift-tools-version:5.9
// Disk-usage report and cleanup for ferros worktrees and their Cargo build caches.
// Foundation only: no package dependencies, so `swift build` needs no network.
import PackageDescription

let package = Package(
    name: "ferros-storage",
    platforms: [.macOS(.v13)],
    targets: [
        .executableTarget(name: "ferros-storage", path: "Sources/ferros-storage"),
    ]
)
