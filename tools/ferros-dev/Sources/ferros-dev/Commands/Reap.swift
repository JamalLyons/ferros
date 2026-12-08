// `ferros-dev reap`: kill the ferros fixture processes one worktree's tests leaked,
// leaving every other worktree's fixtures running.
//
// `pkill -f ferros-fixture-` kills every agent's fixtures on the machine, so an agent
// cleaning up after itself could fail another agent's integration run. This matches only
// executables under one directory: by default `<this worktree>/target/`, where the test
// harness stages fixtures (target/tmp/ferros-fixtures/...). `just mutants` passes its
// scratch copy with --prefix. Processes come from the process table (proc_listallpids,
// proc_pidpath), so no command line is parsed and paths with spaces match exactly.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let reap = Command(
        name: "reap", summary: "kill fixture processes this worktree leaked (others keep theirs)", run: Reap.main)
}

/// Namespace for `ferros-dev reap`.
enum Reap {
    static let usage = """
        usage: ferros-dev reap [--prefix <dir>] [--dry-run]
               ferros-dev reap --watch [--prefix <dir>] -- <command> [args...]

        Kills (SIGKILL) every process whose executable path starts with <dir> and contains
        /ferros-fixture-, printing `killed <pid> <path>` for each. Exits 0 when nothing
        matched, and also when a kill fails (reported on stderr): hooks such as Worktrunk's
        pre-remove must not abort over a fixture that cannot be killed.

        options:
          --prefix <dir>  directory whose fixtures to kill (default: $CARGO_TARGET_DIR
                          or <this worktree>/target/). Matched as a whole directory:
                          /a/wt/target never matches /a/wt2/target. Symlinks are
                          resolved, as the process table does.
          --dry-run       print `would kill <pid> <path>` instead of killing
          --watch         run <command>, then report and kill the fixtures it leaked;
                          see `ferros-dev reap --watch --help`
        """

    struct Options: Equatable {
        var prefix: String?
        var dryRun = false
    }

    enum Stop: Error, Equatable {
        case help
        case usage(String)
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var rest = args[...]
        while let arg = rest.popFirst() {
            switch arg {
            case "--prefix":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("--prefix needs a directory") }
                o.prefix = v
            case "--dry-run", "-n": o.dryRun = true
            case "-h", "--help", "help": throw Stop.help
            default: throw Stop.usage("unknown argument \(arg)")
            }
        }
        return o
    }

    // MARK: - Matching (pure)

    /// `prefix` as a directory boundary: exactly one trailing slash, so `/a/wt/target`
    /// does not match `/a/wt/target2/...`.
    static func directoryPrefix(_ prefix: String) -> String {
        var p = prefix
        while p.count > 1 && p.hasSuffix("/") { p.removeLast() }
        return p == "/" ? p : p + "/"
    }

    /// True when `path` (an executable path from the process table) is a ferros fixture
    /// under the directory `prefix`. `prefix` must already be canonical (`canonical`).
    /// Only the part below `prefix` is searched for `/ferros-fixture-`, so a worktree
    /// whose own path contains that text does not make every executable in it match.
    static func matches(path: String, prefix: String) -> Bool {
        let dir = directoryPrefix(prefix)
        guard path.hasPrefix(dir) else { return false }
        return ("/" + path.dropFirst(dir.count)).contains("/ferros-fixture-")
    }

    // MARK: - System

    /// `path` made absolute with symlinks resolved by realpath(3), the same form
    /// proc_pidpath reports (`/private/tmp/...`, not `/tmp/...`). A missing tail
    /// (a `target/` not built yet) is kept as written under its resolved parent.
    static func canonical(_ path: String) -> String {
        let absolute = path.hasPrefix("/") ? path : FileManager.default.currentDirectoryPath + "/" + path
        if let real = realpath(absolute, nil) {
            defer { free(real) }
            return String(cString: real)
        }
        let ns = absolute as NSString
        let parent = ns.deletingLastPathComponent
        guard parent != absolute, !parent.isEmpty else { return absolute }
        let last = ns.lastPathComponent
        // Lexical `.`/`..` in a missing tail: leave to the caller; rare for a prefix.
        return directoryPrefix(canonical(parent)) + last
    }

    /// Every running process with its executable path, read from the process table.
    /// Processes whose path cannot be read (exited, or not ours to inspect) are skipped.
    static func processes() -> [(pid: pid_t, path: String)] {
        // proc_listallpids fills at most the buffer and returns how many it wrote, so a
        // full buffer may be truncated: size it from the current count and grow until
        // there is room to spare.
        var capacity = max(Int(proc_listallpids(nil, 0)) + 256, 1024)
        var pids: [pid_t] = []
        var count = 0
        while true {
            pids = [pid_t](repeating: 0, count: capacity)
            count = Int(proc_listallpids(&pids, Int32(capacity * MemoryLayout<pid_t>.size)))
            guard count >= capacity else { break }
            capacity *= 2
        }
        guard count > 0 else { return [] }
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        var result: [(pid: pid_t, path: String)] = []
        for pid in pids.prefix(min(count, pids.count)) where pid > 0 {
            guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { continue }
            result.append((pid, String(cString: path)))
        }
        return result
    }

    /// The default prefix: `CARGO_TARGET_DIR` when set and non-empty (relative paths resolved
    /// against `cwd`, matching Cargo), else `<top level of the worktree>/target/`.
    static func defaultPrefix(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        cwd: String = FileManager.default.currentDirectoryPath,
        worktreeRoot: () -> String? = {
            let top = git(FileManager.default.currentDirectoryPath, "rev-parse", "--show-toplevel")
            return top.ok && !top.text.isEmpty ? top.text : nil
        }
    ) -> String? {
        if let env = environment["CARGO_TARGET_DIR"], !env.isEmpty {
            let path = env.hasPrefix("/") ? env : directoryPrefix(cwd) + env
            return directoryPrefix(canonical(path))
        }
        guard let top = worktreeRoot(), !top.isEmpty else { return nil }
        // Resolve target/ itself, as `--prefix` and storage do: a symlinked target/ is
        // reported by the process table at its real path.
        return directoryPrefix(canonical(directoryPrefix(top) + "target"))
    }

    static func main(_ args: [String]) -> Int32 {
        if Watch.requested(args) { return Watch.main(args) }
        let o: Options
        do {
            o = try parse(args)
        } catch Stop.help {
            print(usage)
            return 0
        } catch Stop.usage(let message) {
            warn("ferros-dev reap: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        let prefix: String
        if let p = o.prefix {
            prefix = directoryPrefix(canonical(p))
        } else if let p = defaultPrefix() {
            prefix = p
        } else {
            warn("ferros-dev reap: not inside a git worktree; pass --prefix <dir>")
            return 2
        }
        let me = getpid()
        for (pid, path) in processes() where pid != me && matches(path: path, prefix: prefix) {
            if o.dryRun {
                print("would kill \(pid) \(path)")
            } else if kill(pid, SIGKILL) == 0 {
                print("killed \(pid) \(path)")
            } else if errno != ESRCH {
                // ESRCH: it exited between listing and kill, which is what we wanted.
                warn("ferros-dev reap: kill \(pid) \(path): \(String(cString: strerror(errno)))")
            }
        }
        return 0
    }
}
