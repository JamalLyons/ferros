// Shared by the subcommands that run ferros on ferros-tests fixtures (`oracle`, `bench`):
// marker lookup, fixture and target-directory resolution, a signed ferros copy, and a
// private staged copy of a fixture that is killed and removed afterwards.
//
// Resolution follows the rest of the repository: the fixture binary is
// `<cargo target dir>/debug/ferros-fixture-<name>` (or the newest build-script copy), as
// scripts/dwarfdump.sh finds it; the marker line is found as `find_marker` in
// crates/ferros-tests/src/fixture.rs does, in fixtures/<name>.rs and then fixtures/c/<name>.c.
import Darwin
import FerrosDevKit
import Foundation

/// Namespace for the fixture helpers.
enum Fixtures {
    struct Setup: Error { let message: String }

    // MARK: - Markers (pure)

    /// The 1-based line holding `// BREAK: <marker>` (first word after the colon), as
    /// `find_marker` in crates/ferros-tests/src/fixture.rs: nil when missing or duplicated.
    static func markerLine(source: String, marker: String) -> Int? {
        let target = marker.trimmingCharacters(in: .whitespaces)
        guard !target.isEmpty else { return nil }
        var found: Int?
        for (i, line) in lines(source).enumerated() {
            guard let r = line.range(of: "// BREAK:") else { continue }
            let word = line[r.upperBound...].split(whereSeparator: { $0.isWhitespace }).first
            if word.map(String.init) == target {
                if found != nil { return nil }
                found = i + 1
            }
        }
        return found
    }

    /// `text` split at "\n" or "\r\n", as Rust's str::lines splits it. Swift reads "\r\n" as
    /// one Character, so it is a separator of its own.
    static func lines(_ text: String) -> [Substring] {
        text.split(omittingEmptySubsequences: false, whereSeparator: { $0 == "\n" || $0 == "\r\n" })
    }

    // MARK: - System

    /// The top level of the worktree holding the current directory.
    static func repoRoot() throws -> String {
        let top = git(FileManager.default.currentDirectoryPath, "rev-parse", "--show-toplevel")
        guard top.ok, !top.text.isEmpty else { throw Setup(message: "not inside a ferros worktree") }
        return top.text
    }

    static func targetDirectory() throws -> String {
        let out = run("cargo", ["metadata", "--format-version", "1", "--no-deps"])
        guard out.ok, let obj = try? JSONSerialization.jsonObject(with: out.data) as? [String: Any],
              let dir = obj["target_directory"] as? String
        else { throw Setup(message: "cannot resolve the Cargo target directory: \(out.stderr.suffix(300))") }
        return dir
    }

    /// `<target>/debug/ferros-fixture-<name>`, else the newest build-script copy, as
    /// scripts/dwarfdump.sh resolves it.
    static func fixtureBinary(_ name: String, targetDir: String) throws -> String {
        let fm = FileManager.default
        let exe = "ferros-fixture-\(name)"
        let direct = "\(targetDir)/debug/\(exe)"
        if fm.isExecutableFile(atPath: direct) { return direct }
        let build = "\(targetDir)/debug/build"
        var best: (path: String, date: Date)?
        for dir in (try? fm.contentsOfDirectory(atPath: build)) ?? [] where dir.hasPrefix("ferros-tests") {
            for candidate in ["\(build)/\(dir)/out/\(exe)"] + ((try? fm.contentsOfDirectory(atPath: "\(build)/\(dir)"))
                ?? []).map({ "\(build)/\(dir)/\($0)/out/\(exe)" }) where fm.isExecutableFile(atPath: candidate) {
                let date = (try? fm.attributesOfItem(atPath: candidate)[.modificationDate] as? Date) ?? .distantPast
                if best == nil || date > best!.date { best = (candidate, date) }
            }
        }
        guard let best else {
            throw Setup(message: "fixture '\(name)' is not built (\(exe) not found under \(targetDir)/debug); "
                + "build it with: cargo nextest run -p ferros-tests --no-run")
        }
        return best.path
    }

    /// The fixture source holding the marker and its line.
    static func markerSource(_ name: String, marker: String, repo: String) throws -> (file: String, line: Int) {
        let dir = "\(repo)/crates/ferros-tests/fixtures"
        var tried: [String] = []
        for file in ["\(dir)/\(name).rs", "\(dir)/c/\(name).c"] {
            guard let source = try? String(contentsOfFile: file, encoding: .utf8) else { continue }
            tried.append(file)
            if let line = markerLine(source: source, marker: marker) { return (file, line) }
        }
        guard !tried.isEmpty else { throw Setup(message: "no fixture source \(dir)/\(name).rs") }
        throw Setup(message: "marker '\(marker)' not found exactly once in \(tried.joined(separator: " or "))")
    }

    /// `--ferros <bin>` or `$FERROS_BIN`, made absolute against the current directory, else nil.
    /// Call before changing directory.
    static func givenFerros(_ option: String?) -> String? {
        let env = ProcessInfo.processInfo.environment["FERROS_BIN"].flatMap { $0.isEmpty ? nil : $0 }
        return (option ?? env).map { Reap.canonical($0) }
    }

    /// A copy of `cargo build -p ferros`'s binary signed with the debugger entitlement,
    /// `<exe>-<tag>-signed` (re-signed only when the build is newer than the copy).
    static func signedFerros(repo: String, tag: String) throws -> String {
        let build = run("cargo", ["build", "--quiet", "--package=ferros", "--bin=ferros", "--message-format=json"])
        guard build.ok else { throw Setup(message: "cargo build -p ferros failed:\n\(build.stderr)") }
        var exe: String?
        for line in build.stdout.split(separator: "\n") {
            guard let obj = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let target = obj["target"] as? [String: Any], (target["kind"] as? [String]) == ["bin"],
                  let path = obj["executable"] as? String else { continue }
            exe = path
        }
        guard let exe else { throw Setup(message: "cargo reported no ferros executable") }
        let signed = exe + "-\(tag)-signed"
        let fm = FileManager.default
        func mtime(_ p: String) -> Date? { try? fm.attributesOfItem(atPath: p)[.modificationDate] as? Date }
        if let s = mtime(signed), let e = mtime(exe), s >= e { return signed }
        let staging = "\(signed).\(getpid()).tmp"
        defer { try? fm.removeItem(atPath: staging) }
        try? fm.removeItem(atPath: staging)
        do { try fm.copyItem(atPath: exe, toPath: staging) } catch {
            throw Setup(message: "copy \(exe): \(error.localizedDescription)")
        }
        let sign = run("codesign", ["--entitlements", "\(repo)/crates/ferros-macos/ferros.entitlements",
                                    "--force", "--sign", "-", staging])
        guard sign.ok else { throw Setup(message: "codesign failed:\n\(sign.stderr)") }
        guard rename(staging, signed) == 0 else {
            throw Setup(message: "rename \(staging): \(String(cString: strerror(errno)))")
        }
        return signed
    }

    /// Copies `binary` and its `.dSYM` into a fresh directory under `<target>/tmp/ferros-<tag>/`,
    /// as the test harness stages fixtures: a cargo command running meanwhile cannot replace
    /// them, and every fixture a debugger launched is found by path afterwards.
    static func stage(_ binary: String, targetDir: String, tag: String) throws -> (dir: String, binary: String) {
        let fm = FileManager.default
        let root = "\(targetDir)/tmp/ferros-\(tag)"
        let dir = "\(root)/\(getpid())-\(UInt32.random(in: 0...UInt32.max))"
        let name = (binary as NSString).lastPathComponent
        do {
            try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try fm.copyItem(atPath: binary, toPath: "\(dir)/\(name)")
            // The uplifted .dSYM is a symlink: copy what it points to.
            let dsym = binary + ".dSYM"
            if fm.fileExists(atPath: dsym) {
                try fm.copyItem(atPath: (dsym as NSString).resolvingSymlinksInPath, toPath: "\(dir)/\(name).dSYM")
            }
        } catch {
            try? fm.removeItem(atPath: dir)
            throw Setup(message: "stage \(binary) in \(dir): \(error.localizedDescription)")
        }
        return (Reap.canonical(dir), Reap.canonical("\(dir)/\(name)"))
    }

    /// Kills every process running from `dir` (a fixture a debugger left behind, for example
    /// after a timeout), then removes it. Returns the processes killed.
    @discardableResult
    static func cleanUp(_ dir: String) -> [String] {
        let killed = killProcesses(in: dir)
        try? FileManager.default.removeItem(atPath: dir)
        return killed
    }

    /// SIGKILLs every fixture running from `dir` and waits until none is left (at most about
    /// a second), so the kernel has released them. Returns the processes killed.
    @discardableResult
    static func killProcesses(in dir: String) -> [String] {
        var killed: [String] = []
        for (pid, path) in Reap.processes() where Reap.matches(path: path, prefix: dir) {
            if kill(pid, SIGKILL) == 0 { killed.append("\(pid) \(path)") }
        }
        guard !killed.isEmpty else { return [] }
        for _ in 0..<50 {
            usleep(20_000)
            if !Reap.processes().contains(where: { Reap.matches(path: $0.path, prefix: dir) }) { break }
        }
        return killed
    }
}
