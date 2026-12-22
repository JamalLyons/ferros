// `ferros-dev jobserver`: one pool of compile permits for every worktree of this user (#1311).
//
// Each `cargo` starts up to one rustc per core, so four worktrees building at once ran 39 of
// them on 10 cores. Cargo inherits a GNU make jobserver from CARGO_MAKEFLAGS: with
// `--jobserver-auth=fifo:<path>` it takes a one-byte token from the FIFO for every job after
// its first, and rustc takes one for every extra codegen thread. `scripts/permits.sh` runs a
// command with the FIFO that `ensure` returns.
//
// A FIFO keeps its bytes only while some process has it open, so `hold` runs in the background
// and keeps it open. It also owns the token count:
//
// - Every cargo runs one job without a token, so the pool shrinks as agents join: `tokens`.
//   Tokens in use cannot be taken back, so the pool starts at the size for `crowd` agents and
//   grows only once it may stay larger for `growAfter` seconds: `Size`. Until an agent that
//   joins later is paid for by a returned token, one rustc more than intended can run.
// - A build that is killed (Ctrl-C, an agent's timeout) never returns its tokens. Nobody can
//   see which tokens are lost, so `Ledger` compares the tokens missing from the FIFO with the
//   most its open clients can hold, and replaces the rest.
//
// Files, in `<ferros-dev cache>/jobserver-v1/` (change the version with the protocol: worktrees
// at different commits share the directory):
//   fifo          the pool
//   holder        a copy of this executable, so the holder outlives the worktree it came from
//   holder.lock   flock held by the holder for its lifetime
//   ensure.lock   flock that serializes `ensure` and the holder's idle exit
//   clients/      a file per command run by scripts/permits.sh, `<pid>-<start time>`, holding
//                 its worktree. An agent is a worktree with a live client.
//
// Without a holder nothing fails. A running cargo has the FIFO open itself, so its tokens
// survive the holder; the next `ensure` starts another. The path must not go away under a
// running build, though: every rustc opens it, and one that cannot prints a warning, which
// cargo stores and repeats. So a new FIFO replaces an old one with rename(2), and none is
// removed while a client lives.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let jobserver = Command(
        name: "jobserver", summary: "share one pool of compile permits between all worktrees' builds",
        run: Jobserver.main)
}

/// Set by the holder's signal handler.
private var stopRequested: sig_atomic_t = 0

enum Jobserver {
    /// How often the holder looks for joined and departed agents.
    static let tick = 0.25
    /// Ticks between two audits while agents build. Finding who has the FIFO open takes about
    /// 35 ms of CPU. Without agents every tick audits: once the next build runs, its processes
    /// could hold the tokens that a killed one lost.
    static let auditEvery = 8
    /// The holder exits after this many seconds without a client.
    static let idleExit = 600.0
    /// Agents to expect while there are none: several often start at the same moment.
    static let crowd = 4
    /// Seconds the pool keeps its size after agents left. One that runs several commands in a
    /// row is gone for a moment between them.
    static let growAfter = 3.0
    /// Seconds `ensure` waits for a holder to come up.
    static let startTimeout = 3.0

    static let usage = """
        usage: ferros-dev jobserver ensure --client <pid> --worktree <dir>
               ferros-dev jobserver status

        One pool of compile permits for every worktree of this user. `scripts/permits.sh
        <command...>` runs a command with it, as the `just` recipes do.

        ensure   starts the background holder of the pool unless it runs, counts process <pid>
                 as a build in <dir> until it exits, and prints a shell `export` line for
                 CARGO_MAKEFLAGS, or nothing when a jobserver is already inherited
        status   prints the holder's pid, the free permits and the active worktrees

        The holder exits after \(Int(idleExit / 60)) minutes without a client, or on SIGTERM.

        Exit status: 0, 1 when the pool could not be set up, 2 on a usage error.
        """

    // MARK: - Sizes (pure)

    /// Tokens in the pool with `agents` active. With each agent's own job that makes at most
    /// `cores` rustc for one agent, as without the pool, and `cores + 1` for more.
    static func tokens(cores: Int, agents: Int) -> Int {
        max(1, min(cores - 1, cores + 1 - agents))
    }

    /// The pool's size over time: shrinks at once when agents join, and changes `growAfter`
    /// seconds after they leave.
    struct Size: Equatable {
        let cores: Int
        private(set) var tokens: Int
        private var leaving: Double?

        init(cores: Int) {
            self.cores = cores
            tokens = Jobserver.tokens(cores: cores, agents: crowd)
        }

        /// The size with `agents` active at `now`, in seconds on any clock.
        mutating func update(agents: Int, now: Double) -> Int {
            let wanted = Jobserver.tokens(cores: cores, agents: agents > 0 ? agents : crowd)
            if wanted > tokens || agents == 0 {
                let since = leaving ?? now
                leaving = since
                guard now - since >= growAfter else { return tokens }
            }
            tokens = wanted
            leaving = nil
            return tokens
        }
    }

    /// The `export` line for the shell; nil when its environment has a jobserver already.
    ///
    /// Nextest's thread count is left alone: most integration tests wait rather than compute, so
    /// 3 threads each for four agents took 119 s where the default takes 77 s (#1311).
    static func export(fifo: String, environment env: [String: String]) throws -> String? {
        let inherited = ["CARGO_MAKEFLAGS", "MAKEFLAGS", "MFLAGS"].contains { env[$0]?.contains("--jobserver-") == true }
        guard !inherited else { return nil }
        guard !fifo.contains(where: \.isWhitespace) else {
            throw Failure(message: "cargo cannot use a jobserver path with a space: \(fifo)")
        }
        return "export CARGO_MAKEFLAGS=" + shellQuoted("-j --jobserver-auth=fifo:\(fifo)")
    }

    static func shellQuoted(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    // MARK: - Token accounting (pure)

    /// The tokens that exist: in the FIFO or held by a client.
    struct Ledger: Equatable {
        /// Audits in a row that must find a token lost before it is replaced. A client's
        /// processes and the FIFO are not read at one instant.
        static let patience = 5

        private(set) var issued = 0
        /// The fewest tokens found lost by each of the last `suspicions` audits.
        private var lost = 0
        private var suspicions = 0

        /// Records an audit: `free` tokens in the FIFO, and the most that the processes having
        /// it open can hold, nil when there are none.
        mutating func audit(free: Int, holdable: Int?) {
            // More than known: a holder before this one issued them, or a loss was overrated.
            issued = max(issued, free)
            guard let holdable else {
                issued = free
                suspicions = 0
                return
            }
            let missing = issued - free - holdable
            guard missing > 0 else {
                suspicions = 0
                return
            }
            lost = suspicions == 0 ? missing : min(lost, missing)
            suspicions += 1
            if suspicions == Ledger.patience {
                issued -= lost
                suspicions = 0
            }
        }

        /// Tokens to add to the FIFO, or to take out when negative, to have `target`.
        func change(to target: Int) -> Int { target - issued }

        mutating func changed(by n: Int) { issued += n }
    }

    // MARK: - Processes

    /// When `pid` started, in microseconds since the epoch; nil when it is not running.
    static func startTime(_ pid: pid_t) -> UInt64? {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size, info.pbi_status != UInt32(SZOMB) else { return nil }
        return info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
    }

    /// Processes other than this one that have `path` open.
    static func openers(of path: String) -> [pid_t] {
        var pids = [pid_t](repeating: 0, count: 4096)
        let bytes = proc_listpidspath(UInt32(PROC_ALL_PIDS), 0, path, 0, &pids, Int32(pids.count * MemoryLayout<pid_t>.size))
        let me = getpid()
        return pids.prefix(max(0, Int(bytes)) / MemoryLayout<pid_t>.size).filter { $0 > 0 && $0 != me }
    }

    /// The most tokens `pid` can hold: one per job after its first. Cargo's jobs are child
    /// processes, rustc's are threads.
    static func holdable(_ pid: pid_t) -> Int {
        let children = childCount(pid)
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        if proc_pidpath(pid, &path, UInt32(path.count)) > 0, String(cString: path).hasSuffix("/cargo") {
            return max(0, children - 1)
        }
        var info = proc_taskinfo()
        let size = Int32(MemoryLayout<proc_taskinfo>.size)
        let threads = proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &info, size) == size ? Int(info.pti_threadnum) : 1
        return max(0, max(children, threads) - 1)
    }

    private static func childCount(_ pid: pid_t) -> Int {
        var pids = [pid_t](repeating: 0, count: 1024)
        return max(0, Int(proc_listchildpids(pid, &pids, Int32(pids.count * MemoryLayout<pid_t>.size))))
    }

    // MARK: - The directory

    struct Failure: Error { let message: String }

    static func failure(_ what: String) -> Failure { Failure(message: "\(what): \(String(cString: strerror(errno)))") }

    /// The pool's files.
    struct Pool {
        let root: String
        var fifo: String { root + "/fifo" }
        var holder: String { root + "/holder" }
        var holderLock: String { root + "/holder.lock" }
        var ensureLock: String { root + "/ensure.lock" }
        var clients: String { root + "/clients" }

        init(root: String) { self.root = root }

        /// In the cache directory `run.sh` uses; nil when there is none.
        init?(environment env: [String: String] = ProcessInfo.processInfo.environment) {
            func value(_ key: String) -> String? { env[key].flatMap { $0.isEmpty ? nil : $0 } }
            guard let cache = value("FERROS_DEV_CACHE") ?? value("XDG_CACHE_HOME").map({ $0 + "/ferros-dev" })
                ?? value("HOME").map({ $0 + "/Library/Caches/ferros-dev" }) else { return nil }
            root = Reap.canonical(cache) + "/jobserver-v1"
        }

        func addClient(_ pid: pid_t, worktree: String) throws {
            guard let start = startTime(pid) else { throw Failure(message: "no process \(pid)") }
            let file = "\(clients)/\(pid)-\(start)"
            guard FileManager.default.createFile(atPath: file, contents: Data(worktree.utf8)) else { throw failure(file) }
        }

        /// Worktrees with a live client. Removes the files of dead ones.
        func agents() -> Set<String> {
            var worktrees = Set<String>()
            for name in (try? FileManager.default.contentsOfDirectory(atPath: clients)) ?? [] {
                let parts = name.split(separator: "-")
                let file = "\(clients)/\(name)"
                // Not a client's file: `createFile` writes under another name first.
                guard parts.count == 2, let pid = pid_t(parts[0]), let start = UInt64(parts[1]) else { continue }
                guard startTime(pid) == start else {
                    unlink(file)
                    continue
                }
                if let data = FileManager.default.contents(atPath: file) { worktrees.insert(String(decoding: data, as: UTF8.self)) }
            }
            return worktrees
        }

        /// The device and inode of the FIFO at `fifo`; nil when there is none.
        func fifoIdentity() -> [UInt64]? {
            var st = stat()
            guard lstat(fifo, &st) == 0, st.st_mode & S_IFMT == S_IFIFO else { return nil }
            return [UInt64(UInt32(bitPattern: st.st_dev)), st.st_ino]
        }
    }

    /// Takes the flock on `path`; nil when `wait` is false and another process has it. Closing
    /// the descriptor releases it.
    static func lock(_ path: String, wait: Bool) throws -> Int32? {
        let fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0o600)
        guard fd >= 0 else { throw failure(path) }
        while flock(fd, wait ? LOCK_EX : LOCK_EX | LOCK_NB) != 0 {
            if errno == EINTR { continue }
            let busy = errno == EWOULDBLOCK
            defer { close(fd) }
            if busy { return nil }
            throw failure(path)
        }
        return fd
    }

    /// True when a holder runs.
    static func held(_ pool: Pool) throws -> Bool {
        guard let fd = try lock(pool.holderLock, wait: false) else { return true }
        close(fd)
        return false
    }

    // MARK: - ensure

    /// Registers `client` and starts the holder unless one runs.
    static func ensure(_ pool: Pool, client: pid_t, worktree: String,
                       start: (Pool) throws -> Void = startHolder) throws {
        do {
            try FileManager.default.createDirectory(atPath: pool.clients, withIntermediateDirectories: true)
        } catch { throw Failure(message: error.localizedDescription) }
        guard let guardLock = try lock(pool.ensureLock, wait: true) else { throw Failure(message: "lock") }
        defer { close(guardLock) }
        try pool.addClient(client, worktree: worktree)
        let deadline = Date().addingTimeInterval(startTimeout)
        var started = false
        /// A FIFO left by a killed holder, whose tokens may be gone.
        var stale: [UInt64]?
        while true {
            // `held` takes the lock for a moment, which would turn away the holder just started.
            // That one shows itself by its FIFO, which it makes once it has the lock.
            if try started || held(pool) {
                if let fifo = pool.fifoIdentity(), fifo != stale { break }
            } else {
                stale = pool.fifoIdentity()
                try start(pool)
                started = true
            }
            guard Date() < deadline else { throw Failure(message: "the holder did not start") }
            usleep(5_000)
        }
    }

    private static func startHolder(_ pool: Pool) throws {
        guard let me = Bundle.main.executablePath else { throw Failure(message: "own executable path unknown") }
        let copy = "\(pool.holder).\(getpid())"
        unlink(copy)
        guard copyfile(me, copy, nil, copyfile_flags_t(COPYFILE_ALL | COPYFILE_CLONE)) == 0, rename(copy, pool.holder) == 0 else {
            throw failure(pool.holder)
        }
        guard spawnDetached(pool.holder, ["jobserver", "hold", pool.root]) else { throw Failure(message: "start \(pool.holder)") }
    }

    // MARK: - hold

    /// Owns the pool until SIGTERM, until its FIFO is replaced or removed, or until no client
    /// was seen for `idleExit` seconds.
    static func hold(_ pool: Pool, cores: Int, idleExit: Double = idleExit) throws {
        guard let lifetime = try lock(pool.holderLock, wait: false) else { return }
        defer { close(lifetime) }
        // Under its final name only once it has its tokens.
        let new = "\(pool.fifo).\(getpid())"
        unlink(new)
        guard mkfifo(new, 0o600) == 0 else { throw failure(new) }
        let fd = open(new, O_RDWR | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else { throw failure(new) }
        defer { close(fd) }
        let gauge = open(new, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        guard gauge >= 0 else { throw failure(new) }
        defer { close(gauge) }
        var ledger = Ledger()
        var size = Size(cores: cores)
        resize(fd, &ledger, to: size.update(agents: pool.agents().count, now: Date().timeIntervalSince1970), wait: 0)
        guard rename(new, pool.fifo) == 0 else { throw failure(pool.fifo) }
        let identity = pool.fifoIdentity()

        var idleSince = Date()
        var ticks = 0
        while pool.fifoIdentity() == identity {
            let agents = pool.agents().count
            if stopRequested != 0 {
                if agents == 0, let guardLock = try lock(pool.ensureLock, wait: false) {
                    defer { close(guardLock) }
                    if pool.agents().isEmpty { unlink(pool.fifo) }
                }
                return
            }
            if agents > 0 {
                idleSince = Date()
            } else if Date().timeIntervalSince(idleSince) >= idleExit, let guardLock = try lock(pool.ensureLock, wait: false) {
                // No `ensure` can hand out the FIFO now.
                defer { close(guardLock) }
                if pool.agents().isEmpty {
                    unlink(pool.fifo)
                    return
                }
            }
            if agents == 0 || ticks % auditEvery == 0 { audit(gauge, pool.fifo, &ledger) }
            ticks += 1
            resize(fd, &ledger, to: size.update(agents: agents, now: Date().timeIntervalSince1970), wait: tick)
        }
    }

    private static func audit(_ gauge: Int32, _ fifo: String, _ ledger: inout Ledger) {
        guard let free = available(gauge) else { return }
        // All there: nobody holds any, so who has the FIFO open does not matter.
        guard free < ledger.issued else { return ledger.audit(free: free, holdable: 0) }
        let users = openers(of: fifo)
        guard users.isEmpty else { return ledger.audit(free: free, holdable: users.reduce(0) { $0 + holdable($1) }) }
        // Tokens may have been returned since the first reading, but none taken: count again.
        if let settled = available(gauge), openers(of: fifo).isEmpty { ledger.audit(free: settled, holdable: nil) }
    }

    /// Tokens in the FIFO. `fd` must be open for reading only: macOS answers 0 for O_RDWR.
    static func available(_ fd: Int32) -> Int? {
        // FIONREAD, a macro Swift does not import: _IOR('f', 127, int).
        let fionread: UInt = 0x4004_667F
        var n: Int32 = 0
        return ioctl(fd, fionread, &n) == 0 ? Int(n) : nil
    }

    /// Adds tokens, or takes them out as they come free, for `wait` seconds.
    private static func resize(_ fd: Int32, _ ledger: inout Ledger, to target: Int, wait: Double) {
        let deadline = Date().addingTimeInterval(wait)
        let missing = ledger.change(to: target)
        if missing > 0 {
            let n = write(fd, [UInt8](repeating: UInt8(ascii: "+"), count: missing), missing)
            if n > 0 { ledger.changed(by: n) }
        }
        while stopRequested == 0 {
            let left = deadline.timeIntervalSinceNow
            guard ledger.change(to: target) < 0 else {
                if left > 0 { usleep(useconds_t(left * 1e6)) }
                return
            }
            // Waits beside the builds: they take every token the moment it is free.
            var p = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            guard poll(&p, 1, Int32(max(0, left) * 1000)) > 0 else { return }
            var byte: UInt8 = 0
            if read(fd, &byte, 1) == 1 { ledger.changed(by: -1) } else if left <= 0 { return }
        }
    }

    // MARK: - Command line

    enum Action: Equatable {
        case ensure(client: pid_t, worktree: String)
        case status
        /// Started by `ensure`; not in the usage text.
        case hold(root: String)
    }

    static func parse(_ args: [String]) throws -> Action {
        var rest = args[...]
        switch rest.popFirst() {
        case "ensure":
            var client: pid_t?
            var worktree: String?
            while let arg = rest.popFirst() {
                switch arg {
                case "--client":
                    guard let pid = rest.popFirst().flatMap({ pid_t($0) }), pid > 0 else { throw Bench.Stop.usage("--client needs a pid") }
                    client = pid
                case "--worktree":
                    guard let dir = rest.popFirst(), !dir.isEmpty else { throw Bench.Stop.usage("--worktree needs a directory") }
                    worktree = dir
                case "-h", "--help", "help": throw Bench.Stop.help
                default: throw Bench.Stop.usage("unknown argument \(arg)")
                }
            }
            guard let client, let worktree else { throw Bench.Stop.usage("ensure needs --client and --worktree") }
            return .ensure(client: client, worktree: worktree)
        case "status" where rest.isEmpty: return .status
        case "hold" where rest.count == 1: return .hold(root: rest.first!)
        case "-h", "--help", "help": throw Bench.Stop.help
        case let other: throw Bench.Stop.usage(other.map { "unknown or incomplete: \($0)" } ?? "ensure or status?")
        }
    }

    static func main(_ args: [String]) -> Int32 {
        let env = ProcessInfo.processInfo.environment
        let cores = ProcessInfo.processInfo.activeProcessorCount
        do {
            switch try parse(args) {
            case .ensure(let client, let worktree):
                guard let pool = Pool(environment: env) else { throw Failure(message: "no cache directory: HOME is not set") }
                try ensure(pool, client: client, worktree: Reap.canonical(worktree))
                if let line = try export(fifo: pool.fifo, environment: env) { print(line) }
            case .status:
                guard let pool = Pool(environment: env) else { throw Failure(message: "no cache directory: HOME is not set") }
                printStatus(pool)
            case .hold(let root):
                chdir("/")
                for sig in [SIGTERM, SIGINT, SIGHUP] { signal(sig) { _ in stopRequested = 1 } }
                try hold(Pool(root: root), cores: cores)
            }
            return 0
        } catch Bench.Stop.help {
            print(usage)
            return 0
        } catch Bench.Stop.usage(let message) {
            warn("ferros-dev jobserver: \(message)\n\n\(usage)")
            return 2
        } catch let e as Failure {
            warn("ferros-dev jobserver: \(e.message)")
            return 1
        } catch {
            warn("ferros-dev jobserver: \(error)")
            return 1
        }
    }

    private static func printStatus(_ pool: Pool) {
        let holders = Reap.processes().filter { $0.path == pool.holder }.map { "\($0.pid)" }
        print("holder: \(holders.isEmpty ? "not running" : "pid " + holders.joined(separator: ", "))")
        let fd = open(pool.fifo, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        if fd >= 0, !holders.isEmpty, let free = available(fd) { print("free permits: \(free)") }
        if fd >= 0 { close(fd) }
        let agents = pool.agents().sorted()
        print("active worktrees: \(agents.count)")
        for a in agents { print("  \(a)") }
    }
}
