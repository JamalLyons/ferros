// `ferros-dev runner`: Cargo target runner for aarch64-apple-darwin.
//
// Cargo invokes this for every executable it runs on arm64 macOS (`cargo test`,
// `cargo nextest run`, `cargo run`, doctests): `<executable> [args...]`. It ad-hoc
// signs the executable with the debugger entitlement (crates/ferros-macos/ferros.entitlements)
// so integration tests in crates/ferros-tests can call task_for_pid() without sudo, then
// replaces itself with the executable via `execvp` so exit status and signals pass through
// unchanged.
//
// Hot path (warm stamp hit): stats the binary and entitlements file, acquires a shared
// flock (O_CLOEXEC) on the cache directory, verifies `.stamp` and the cached copy, and
// calls `execvp` directly — no shell, no perl, no codesign subprocesses.
//
// Semantics match `scripts/cargo-test-runner.sh` (which dispatches here once ferros-dev
// is built and stays as the fallback before the first Swift build).
import CryptoKit
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let runner = Command(
        name: "runner", summary: "Cargo target runner that ad-hoc signs test binaries",
        run: Runner.main)
}

/// Namespace for `ferros-dev runner`.
enum Runner {
    static let entitlementKey = "com.apple.security.cs.debugger"
    static let staleStagingAgeSeconds: TimeInterval = 60 * 60

    static let usage = """
        usage: ferros-dev runner <executable> [args...]

        Cargo target runner for aarch64-apple-darwin. Ad-hoc signs <executable> with
        crates/ferros-macos/ferros.entitlements in a per-executable cache under
        `<exe dir>/.ferros-runner/<exe>/{signed,unsigned}/` and execs it with [args...].

        Environment:
          FERROS_TEST_UNSIGNED=1  Run without the debugger entitlement.
          FERROS_RUNNER_SKIP=1    Exec <executable> directly without signature checks.

        Exit status: exec'd process's status, 126/127 if exec fails, 2 usage.
        """

    enum Mode: String {
        case signed
        case unsigned
    }

    /// Seam for codesign operations so unit tests can count and simulate signing without
    /// spawning codesign or needing real Mach-O binaries.
    struct Signer {
        let isAvailable: () -> Bool
        let hasDebuggerEntitlement: (String) -> Bool
        /// Signs `path` (with `entitlements` when non-nil, else unsigned ad-hoc).
        /// Returns codesign's combined output on failure, or nil on success.
        let sign: (_ path: String, _ entitlements: String?) -> String?

        static let live = Signer(
            isAvailable: { Runner.findOnPath("codesign") != nil },
            hasDebuggerEntitlement: { path in
                let out = run("codesign", ["-d", "--entitlements", "-", path])
                return out.ok && out.data.range(of: Data(Runner.entitlementKey.utf8)) != nil
            },
            sign: { path, entitlements in
                var args: [String] = []
                if let entitlements {
                    args += ["--entitlements", entitlements]
                }
                args += ["--force", "--sign", "-", path]
                let out = run("codesign", args)
                if out.ok { return nil }
                let combined = [out.stdout, out.stderr].filter { !$0.isEmpty }.joined(separator: "\n")
                return combined.trimmingCharacters(in: .whitespacesAndNewlines)
            }
        )
    }

    /// Result of resolving which executable to run. `lockFd`, when non-nil, holds an
    /// `O_CLOEXEC` flock on the cache directory so a concurrent prepare cannot prune
    /// `executable` before `execvp` opens it.
    struct Prepared {
        let executable: String
        let lockFd: Int32?

        func releaseLock() {
            if let fd = lockFd { close(fd) }
        }
    }

    struct PrepareError: Error { let message: String }

    static func main(_ args: [String]) -> Int32 {
        let env = ProcessInfo.processInfo.environment
        if args.count == 1 && (args[0] == "-h" || args[0] == "--help") {
            print(usage)
            return 0
        }
        guard let exe = args.first else {
            warn("cargo-test-runner: usage: ferros-dev runner <executable> [args...]")
            return 2
        }
        let rest = Array(args.dropFirst())
        if env["FERROS_RUNNER_SKIP"] == "1" {
            execReplacingProcess(exe, args: rest)
        }

        let unsigned = env["FERROS_TEST_UNSIGNED"] == "1"
        let entitlements = resolveEntitlements()
        let prepared = resolve(
            exe: exe,
            entitlements: entitlements,
            unsigned: unsigned,
            signer: .live,
            warn: warn
        )
        // `prepared.lockFd` has O_CLOEXEC set: it stays held until execvp succeeds
        // and the kernel closes it automatically.
        execReplacingProcess(prepared.executable, args: rest)
    }

    /// Resolves the executable to exec, preparing and caching a signed (or unsigned) copy
    /// when needed. Never throws: on signing or preparation failure, warns and falls back
    /// to `exe` (matching `scripts/cargo-test-runner.sh`).
    static func resolve(
        exe: String,
        entitlements: String?,
        unsigned: Bool,
        signer: Signer = .live,
        warn: (String) -> Void = FerrosDevKit.warn
    ) -> Prepared {
        let (exeDir, basename) = splitPath(exe)
        let identity = entitlements.flatMap { fileIdentity(exe: exe, entitlements: $0) }
        let wantedMode: Mode = unsigned ? .unsigned : .signed
        let wantedCacheDir = cacheDirectory(exeDir: exeDir, basename: basename, mode: wantedMode)

        // Fast path: if the cache directory already exists and its `.stamp` matches our
        // pre-read identity under a shared lock, reuse the cached copy immediately without
        // invoking codesign or taking an exclusive lock.
        if let identity, let hit = tryStampHit(cacheDir: wantedCacheDir, identity: identity) {
            return hit
        }

        // Slow path: decide whether a copy is needed.
        let mode: Mode?
        if !signer.isAvailable() {
            warn("cargo-test-runner: warning: codesign not found; running \(exe) unsigned")
            mode = nil
        } else if unsigned {
            mode = signer.hasDebuggerEntitlement(exe) ? .unsigned : nil
        } else if !signer.hasDebuggerEntitlement(exe) {
            guard let entitlements, isRegularFile(entitlements) else {
                let shown = entitlements ?? "crates/ferros-macos/ferros.entitlements"
                warn("cargo-test-runner: warning: entitlements file not found: \(shown)")
                mode = nil
                return Prepared(executable: exe, lockFd: nil)
            }
            mode = .signed
        } else {
            mode = nil
        }

        guard let mode else {
            return Prepared(executable: exe, lockFd: nil)
        }

        let cacheDir = cacheDirectory(exeDir: exeDir, basename: basename, mode: mode)
        do {
            try FileManager.default.createDirectory(atPath: cacheDir, withIntermediateDirectories: true)
            let lockFd = open(cacheDir, O_RDONLY | O_CLOEXEC)
            guard lockFd >= 0 else {
                throw PrepareError(message: "open \(cacheDir): \(String(cString: strerror(errno)))")
            }
            guard flockRetry(lockFd, LOCK_EX) else {
                let err = errno
                close(lockFd)
                throw PrepareError(message: "flock \(cacheDir): \(String(cString: strerror(err)))")
            }

            // Re-check `.stamp` under LOCK_EX: a concurrent runner may have finished
            // preparing while we waited for the lock.
            if let identity, let stampedExe = readValidStamp(cacheDir: cacheDir, identity: identity) {
                return Prepared(executable: stampedExe, lockFd: lockFd)
            }

            do {
                let target = try prepareExecutable(
                    mode: mode,
                    cacheDir: cacheDir,
                    exe: exe,
                    basename: basename,
                    entitlements: entitlements,
                    identity: identity,
                    signer: signer,
                    warn: warn
                )
                return Prepared(executable: target, lockFd: lockFd)
            } catch {
                close(lockFd)
                throw error
            }
        } catch {
            let reason = (error as? PrepareError)?.message ?? "\(error)"
            warn("cargo-test-runner: warning: could not prepare \(mode.rawValue) copy of \(exe): \(reason); running original")
            return Prepared(executable: exe, lockFd: nil)
        }
    }

    // MARK: - Stamp & Lock

    static func cacheDirectory(exeDir: String, basename: String, mode: Mode) -> String {
        "\(exeDir)/.ferros-runner/\(basename)/\(mode.rawValue)"
    }

    static func splitPath(_ path: String) -> (dir: String, basename: String) {
        let ns = path as NSString
        let dir = ns.deletingLastPathComponent
        let base = ns.lastPathComponent
        return (dir.isEmpty ? "." : dir, base)
    }

    /// `dev:ino:size:mtime:ctime` for both `exe` and `entitlements`, matching
    /// `stat -f '%d:%i:%z:%Fm:%Fc' -- "$exe" "$entitlements" | tr '\n' ' '` in
    /// `scripts/cargo-test-runner.sh`. Returns nil if either file cannot be stat'd.
    static func fileIdentity(exe: String, entitlements: String) -> String? {
        guard let a = statIdentity(exe), let b = statIdentity(entitlements) else { return nil }
        return "\(a) \(b) "
    }

    private static func statIdentity(_ path: String) -> String? {
        var st = stat()
        guard stat(path, &st) == 0 else { return nil }
        let mtime = String(format: "%ld.%09ld", st.st_mtimespec.tv_sec, st.st_mtimespec.tv_nsec)
        let ctime = String(format: "%ld.%09ld", st.st_ctimespec.tv_sec, st.st_ctimespec.tv_nsec)
        return "\(st.st_dev):\(st.st_ino):\(st.st_size):\(mtime):\(ctime)"
    }

    private static func tryStampHit(cacheDir: String, identity: String) -> Prepared? {
        let lockFd = open(cacheDir, O_RDONLY | O_CLOEXEC)
        guard lockFd >= 0 else { return nil }
        guard flockRetry(lockFd, LOCK_SH) else {
            close(lockFd)
            return nil
        }
        if let stampedExe = readValidStamp(cacheDir: cacheDir, identity: identity) {
            return Prepared(executable: stampedExe, lockFd: lockFd)
        }
        close(lockFd)
        return nil
    }

    /// Reads `<cacheDir>/.stamp` and returns line 2 if line 1 equals `identity` and line 2
    /// points to an executable file.
    static func readValidStamp(cacheDir: String, identity: String) -> String? {
        guard let content = try? String(contentsOfFile: "\(cacheDir)/.stamp", encoding: .utf8) else {
            return nil
        }
        var lines = content.split(separator: "\n", omittingEmptySubsequences: false)
        if lines.last == "" { lines.removeLast() }
        guard lines.count == 2, lines[0] == identity else { return nil }
        let target = String(lines[1])
        guard access(target, X_OK) == 0 else { return nil }
        return target
    }

    private static func flockRetry(_ fd: Int32, _ op: Int32) -> Bool {
        while flock(fd, op) != 0 {
            if errno == EINTR { continue }
            return false
        }
        return true
    }

    // MARK: - Prepare (under LOCK_EX)

    private static func prepareExecutable(
        mode: Mode,
        cacheDir: String,
        exe: String,
        basename: String,
        entitlements: String?,
        identity: String?,
        signer: Signer,
        warn: (String) -> Void
    ) throws -> String {
        let fm = FileManager.default
        sweepStaleStaging(cacheDir: cacheDir, maxAge: staleStagingAgeSeconds)

        var entitlementsHash = ""
        if mode == .signed {
            guard let entitlements else { throw PrepareError(message: "missing entitlements path") }
            entitlementsHash = try sha256File(entitlements)
        }

        let initialArtifactHash = try sha256File(exe)
        var cached = "\(cacheDir)/\(cacheKey(artifactHash: initialArtifactHash, entitlementsHash: entitlementsHash))"

        if !cacheMatchesMode("\(cached)/\(basename)", mode: mode, signer: signer) {
            let tempDir = try makeTempDir(in: cacheDir)
            defer { try? fm.removeItem(atPath: tempDir) }

            let binDir = "\(tempDir)/bin"
            try fm.createDirectory(atPath: binDir, withIntermediateDirectories: false)
            let candidate = "\(binDir)/\(basename)"
            try fm.copyItem(atPath: exe, toPath: candidate)

            var tempEntitlements: String?
            if mode == .signed {
                guard let entitlements else { throw PrepareError(message: "missing entitlements path") }
                let copied = "\(tempDir)/entitlements.plist"
                try fm.copyItem(atPath: entitlements, toPath: copied)
                entitlementsHash = try sha256File(copied)
                tempEntitlements = copied
            }

            // Cargo can rebuild the source after the initial cache lookup. Key the
            // published copy by the exact bytes that will be signed.
            let candidateHash = try sha256File(candidate)
            cached = "\(cacheDir)/\(cacheKey(artifactHash: candidateHash, entitlementsHash: entitlementsHash))"
            if !cacheMatchesMode("\(cached)/\(basename)", mode: mode, signer: signer) {
                if let failure = signer.sign(candidate, tempEntitlements) {
                    warn("cargo-test-runner: warning: codesign failed for \(exe):\n\(failure)")
                    return exe
                }
                if fm.fileExists(atPath: cached) {
                    try fm.removeItem(atPath: cached)
                }
                guard rename(binDir, cached) == 0 else {
                    throw PrepareError(message: "rename \(binDir) -> \(cached): \(String(cString: strerror(errno)))")
                }
            }
        }

        let target = "\(cached)/\(basename)"
        if let identity {
            let stampTemp = "\(cacheDir)/.stamp.\(getpid())"
            let stampPath = "\(cacheDir)/.stamp"
            let payload = "\(identity)\n\(target)\n"
            do {
                try payload.write(toFile: stampTemp, atomically: false, encoding: .utf8)
                guard rename(stampTemp, stampPath) == 0 else {
                    throw PrepareError(message: "rename stamp: \(String(cString: strerror(errno)))")
                }
            } catch {
                try? fm.removeItem(atPath: stampTemp)
                try? fm.removeItem(atPath: stampPath)
            }
        }

        prunePreviousCopies(cacheDir: cacheDir, keep: cached)
        return target
    }

    private static func cacheMatchesMode(_ path: String, mode: Mode, signer: Signer) -> Bool {
        guard access(path, X_OK) == 0 else { return false }
        let hasEnt = signer.hasDebuggerEntitlement(path)
        return mode == .signed ? hasEnt : !hasEnt
    }

    /// Removes `.ferros-signing.*` staging directories in `cacheDir` older than `maxAge`.
    static func sweepStaleStaging(cacheDir: String, maxAge: TimeInterval, now: Date = Date()) {
        let fm = FileManager.default
        guard let entries = try? fm.contentsOfDirectory(atPath: cacheDir) else { return }
        for entry in entries where entry.hasPrefix(".ferros-signing.") {
            let full = "\(cacheDir)/\(entry)"
            var st = stat()
            guard stat(full, &st) == 0, (st.st_mode & S_IFMT) == S_IFDIR else { continue }
            let mtime = Date(timeIntervalSince1970: Double(st.st_mtimespec.tv_sec)
                + Double(st.st_mtimespec.tv_nsec) / 1_000_000_000)
            if now.timeIntervalSince(mtime) > maxAge {
                try? fm.removeItem(atPath: full)
            }
        }
    }

    private static func prunePreviousCopies(cacheDir: String, keep: String) {
        let fm = FileManager.default
        guard let entries = try? fm.contentsOfDirectory(atPath: cacheDir) else { return }
        for entry in entries where !entry.hasPrefix(".") {
            let full = "\(cacheDir)/\(entry)"
            guard full != keep else { continue }
            var st = stat()
            if stat(full, &st) == 0, (st.st_mode & S_IFMT) == S_IFDIR {
                try? fm.removeItem(atPath: full)
            }
        }
    }

    private static func makeTempDir(in parent: String) throws -> String {
        var template = Array("\(parent)/.ferros-signing.XXXXXXXX".utf8CString)
        // Read the path inside the closure: `mkdtemp` returns a pointer into `template`'s
        // buffer, which is only valid there. Reading it after the closure returned an empty
        // path with some Swift toolchains (the macOS 15 runners' Xcode), so the copy went to `/bin`.
        let result: String? = template.withUnsafeMutableBufferPointer { buf in
            mkdtemp(buf.baseAddress).map { String(cString: $0) }
        }
        guard let result, !result.isEmpty else {
            throw PrepareError(message: "mkdtemp in \(parent): \(String(cString: strerror(errno)))")
        }
        return result
    }

    // MARK: - Hashing

    /// Matches `printf '%s\n' "$artifact_hash" "$entitlements_hash" | sha256`.
    static func cacheKey(artifactHash: String, entitlementsHash: String) -> String {
        let payload = "\(artifactHash)\n\(entitlementsHash)\n"
        return sha256Hex(SHA256.hash(data: Data(payload.utf8)))
    }

    static func sha256File(_ path: String) throws -> String {
        let fd = open(path, O_RDONLY)
        guard fd >= 0 else {
            throw PrepareError(message: "open \(path): \(String(cString: strerror(errno)))")
        }
        defer { close(fd) }
        var hasher = SHA256()
        let bufSize = 65_536
        let buf = UnsafeMutableRawPointer.allocate(byteCount: bufSize, alignment: 1)
        defer { buf.deallocate() }
        while true {
            let n = read(fd, buf, bufSize)
            if n > 0 {
                hasher.update(bufferPointer: UnsafeRawBufferPointer(start: buf, count: n))
            } else if n == 0 {
                break
            } else if errno != EINTR {
                throw PrepareError(message: "read \(path): \(String(cString: strerror(errno)))")
            }
        }
        return sha256Hex(hasher.finalize())
    }

    private static func sha256Hex(_ digest: SHA256.Digest) -> String {
        digest.map { String(format: "%02x", $0) }.joined()
    }

    // MARK: - Environment & Path Helpers

    /// Walks up from this binary's real path (then cwd as fallback) to locate
    /// `crates/ferros-macos/ferros.entitlements` without spawning `git`.
    static func resolveEntitlements(startPath: String? = nil) -> String? {
        let rel = "crates/ferros-macos/ferros.entitlements"
        if let start = startPath ?? currentExecutablePath() {
            if let found = walkUp(from: start, lookingFor: rel) { return found }
        }
        return walkUp(from: FileManager.default.currentDirectoryPath + "/_", lookingFor: rel)
    }

    private static func walkUp(from path: String, lookingFor relative: String) -> String? {
        var dir = (path as NSString).deletingLastPathComponent
        while !dir.isEmpty {
            let candidate = dir == "/" ? "/\(relative)" : "\(dir)/\(relative)"
            if isRegularFile(candidate) { return candidate }
            let parent = (dir as NSString).deletingLastPathComponent
            if parent == dir { break }
            dir = parent
        }
        return nil
    }

    private static func currentExecutablePath() -> String? {
        var size: UInt32 = 0
        _NSGetExecutablePath(nil, &size)
        guard size > 0 else { return nil }
        var buf = [CChar](repeating: 0, count: Int(size))
        guard _NSGetExecutablePath(&buf, &size) == 0 else { return nil }
        if let resolved = realpath(buf, nil) {
            defer { free(resolved) }
            return String(cString: resolved)
        }
        return String(cString: buf)
    }

    private static func isRegularFile(_ path: String) -> Bool {
        var st = stat()
        return stat(path, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG
    }

    static func findOnPath(_ tool: String) -> String? {
        if tool.contains("/") {
            return access(tool, X_OK) == 0 ? tool : nil
        }
        let pathEnv = ProcessInfo.processInfo.environment["PATH"] ?? "/usr/bin:/bin"
        for dir in pathEnv.split(separator: ":") {
            let candidate = "\(dir)/\(tool)"
            if access(candidate, X_OK) == 0 { return candidate }
        }
        return nil
    }

    // MARK: - Exec

    private static func execReplacingProcess(_ executable: String, args: [String]) -> Never {
        let argv: [UnsafeMutablePointer<CChar>?] = ([executable] + args).map { strdup($0) } + [nil]
        argv.withUnsafeBufferPointer { buf in
            _ = execvp(executable, buf.baseAddress!)
        }
        let err = errno
        argv.forEach { free($0) }
        let status: Int32 = (err == ENOENT) ? 127 : 126
        warn("cargo-test-runner: \(executable): \(String(cString: strerror(err)))")
        exit(status)
    }
}
