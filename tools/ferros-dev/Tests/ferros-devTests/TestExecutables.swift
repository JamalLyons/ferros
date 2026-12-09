import FerrosDevKit
import Foundation

/// Builds small native test executables with the Xcode toolchain's `cc`.
///
/// Tests that run, sign or reap a real process use these instead of copying a system
/// binary such as /usr/bin/true or /bin/sleep: those are arm64e platform binaries, and
/// an ad-hoc re-signed copy of one loses its platform status, so some macOS releases
/// (the GitHub-hosted macOS 15 runners among them) kill it at exec. A binary built here
/// is plain arm64 and ad-hoc signed by the linker, like the Cargo artifacts the runner
/// signs in practice.
enum TestExecutables {
    struct BuildError: Error, CustomStringConvertible {
        let description: String
    }

    /// Exits 0 at once.
    static let trueSource = "int main(void) { return 0; }\n"

    /// Sleeps for `argv[1]` seconds (60 without one), then exits 0.
    static let sleepSource = """
        #include <stdlib.h>
        #include <unistd.h>
        int main(int argc, char **argv) { sleep(argc > 1 ? (unsigned)atoi(argv[1]) : 60); return 0; }

        """

    private static let lock = NSLock()
    private static var built: [String: String] = [:]

    /// Copies a binary built from `source` to `path`, compiling it once per test run.
    /// The copy keeps the linker's ad-hoc signature.
    static func copy(_ source: String, to path: String) throws {
        lock.lock()
        defer { lock.unlock() }
        let cached: String
        if let hit = built[source] {
            cached = hit
        } else {
            let dir = FileManager.default.temporaryDirectory.path + "/ferros-dev-test-bin-\(UUID().uuidString)"
            try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            cached = dir + "/bin"
            try build(source, at: cached)
            built[source] = cached
        }
        try FileManager.default.copyItem(atPath: cached, toPath: path)
    }

    /// Compiles `source` (C) into an executable at `path`.
    static func build(_ source: String, at path: String) throws {
        let src = path + ".c"
        try source.write(toFile: src, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(atPath: src) }
        let out = FerrosDevKit.run("/usr/bin/xcrun", ["cc", "-O0", "-o", path, src], timeout: 120)
        guard out.status == 0 else {
            throw BuildError(description: "cc \(src): \(out.stderr)")
        }
    }
}
