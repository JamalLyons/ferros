// `ferros-dev reap --watch [--prefix DIR] -- <command...>`: run a command (an integration
// test run), then report and kill every ferros fixture it left running.
//
// Leaks were found by nextest's leak-timeout or a pgrep after the run, with no link to what
// started them. This runs the command with inherited stdio and follows its process tree
// with kqueue (EVFILT_PROC: NOTE_FORK adopts new children, NOTE_EXEC notes a fixture
// launch and who launched it, NOTE_EXIT drops a pid). When the command exits, a
// process-table scan (Reap.processes) is the backstop: a test that dies leaves its fixture
// reparented to launchd, outside any tree kqueue follows.
//
// A fixture is reported when its executable is under the prefix (Reap.matches), it started
// at or after the command, and it is ours: walking its parent chain reaches a process of
// the command's tree, or reaches launchd (an orphan) before reaching a process older than
// the command. Fixtures already running when the command started, and fixtures of another
// run that started meanwhile in the same worktree under a shell older than the command,
// are left alone. Other worktrees' fixtures never match the prefix.
//
// Exit status: the command's own (a signal death is 128 + signal) when nothing leaked;
// `Watch.leakStatus` (86) when a fixture survived, whatever the command returned.
// SIGINT and SIGTERM are forwarded to the command; SIGINT is not forwarded when this
// process is in the terminal's foreground group, which delivered it to the command already.
import Darwin
import FerrosDevKit
import Foundation

/// Namespace for `ferros-dev reap --watch`.
enum Watch {
    /// Exit status when a fixture outlived the command. Distinct from nextest's codes
    /// (100 test failure, 101 build failure, 4 no tests) and from 128 + signal.
    static let leakStatus: Int32 = 86

    static let usage = """
        usage: ferros-dev reap --watch [--prefix <dir>] -- <command> [args...]

        Runs <command> with this terminal's stdin, stdout and stderr, following its process
        tree with kqueue. When it exits, reports every ferros fixture it left running
        (executable under <dir>, started after the command, descended from it or orphaned to
        launchd) with pid, parent pid, start time and path, kills it (SIGKILL), and exits
        \(leakStatus). Otherwise exits with the command's status (128 + signal for a signal
        death). Fixtures already running before the command, and other worktrees' fixtures,
        are never touched. SIGINT and SIGTERM are forwarded to the command.

        options:
          --prefix <dir>  directory whose fixtures to watch (default: <this worktree>/target/)
        """

    struct Options: Equatable {
        var prefix: String?
        var command: [String] = []
    }

    /// One process as the report needs it. `start` is the start time in microseconds
    /// since the epoch, from proc_pidinfo PROC_PIDTBSDINFO.
    struct Proc: Equatable {
        var pid: pid_t
        var ppid: pid_t
        var start: UInt64
        var path: String
    }

    /// A fixture seen starting in the command's tree, and the process that launched it.
    struct Launch: Equatable {
        var start: UInt64
        var parent: pid_t
        var parentPath: String
    }

    // MARK: - Arguments (pure)

    /// True when `args` (after `reap`) ask for watch mode: `--watch` before any `--`.
    static func requested(_ args: [String]) -> Bool {
        args.prefix { $0 != "--" }.contains("--watch")
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var rest = args[...]
        while let arg = rest.popFirst() {
            switch arg {
            case "--watch": continue
            case "--prefix":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Reap.Stop.usage("--prefix needs a directory") }
                o.prefix = v
            case "--":
                guard !rest.isEmpty else { throw Reap.Stop.usage("no command after --") }
                o.command = Array(rest)
                return o
            case "-h", "--help", "help": throw Reap.Stop.help
            case "--dry-run", "-n": throw Reap.Stop.usage("--dry-run does not combine with --watch")
            default: throw Reap.Stop.usage("unknown argument \(arg) (the command goes after --)")
            }
        }
        throw Reap.Stop.usage("missing -- <command>")
    }

    // MARK: - Status and survivors (pure)

    /// A waitpid status as a shell reports it: the exit code, or 128 + signal.
    static func exitStatus(wait status: Int32) -> Int32 {
        let signal = status & 0x7f
        return signal == 0 ? (status >> 8) & 0xff : 128 + signal
    }

    /// True when `proc` belongs to the watched command (see the file comment). `tracked`
    /// holds the live processes of the command's tree by pid and start time; `info` reads
    /// a process (nil once it is gone).
    static func isOurs(_ proc: Proc, since: UInt64, tracked: [pid_t: UInt64], info: (pid_t) -> Proc?) -> Bool {
        var node = proc
        for _ in 0..<512 {
            if tracked[node.pid] == node.start { return true }
            if node.start < since { return false }
            if node.ppid <= 1 { return true }
            // A parent gone between reads is an orphan on its way to launchd.
            guard let parent = info(node.ppid) else { return true }
            node = parent
        }
        return false
    }

    /// Splits the fixtures under `prefix` among `candidates` (the process table) into the
    /// command's survivors and those that predate it. `me` (this process) is never one.
    static func survivors(candidates: [(pid: pid_t, path: String)], prefix: String, since: UInt64, me: pid_t,
                          tracked: [pid_t: UInt64], info: (pid_t) -> Proc?) -> (ours: [Proc], older: [Proc]) {
        var ours: [Proc] = []
        var older: [Proc] = []
        for (pid, path) in candidates where pid != me && Reap.matches(path: path, prefix: prefix) {
            guard var proc = info(pid) else { continue }
            proc.path = path
            if proc.start < since {
                older.append(proc)
            } else if isOurs(proc, since: since, tracked: tracked, info: info) {
                ours.append(proc)
            }
        }
        return (ours, older)
    }

    /// The report for `ours`, one block per fixture. `launches` adds who started it.
    static func report(_ ours: [Proc], command: [String], status: Int32, launches: [pid_t: Launch]) -> String {
        let noun = ours.count == 1 ? "fixture" : "fixtures"
        var lines = ["ferros-dev reap --watch: \(ours.count) \(noun) outlived `\(command.joined(separator: " "))` (exit \(status)):"]
        for p in ours {
            let started = LogCapture.iso(Date(timeIntervalSince1970: Double(p.start) / 1_000_000))
            lines.append("  pid \(p.pid)  parent \(p.ppid)  started \(started)  \(p.path)")
            if let l = launches[p.pid], l.start == p.start, l.parent != p.ppid {
                lines.append("    launched by pid \(l.parent) \(l.parentPath)")
            }
        }
        return lines.joined(separator: "\n")
    }

    // MARK: - System

    static func info(_ pid: pid_t) -> Proc? {
        var bsd = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &bsd, size) == size, bsd.pbi_status != UInt32(SZOMB) else {
            return nil
        }
        return Proc(pid: pid, ppid: pid_t(bsd.pbi_ppid), start: bsd.pbi_start_tvsec * 1_000_000 + bsd.pbi_start_tvusec,
                    path: path(pid) ?? "")
    }

    static func path(_ pid: pid_t) -> String? {
        var buf = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        guard proc_pidpath(pid, &buf, UInt32(buf.count)) > 0 else { return nil }
        return String(cString: buf)
    }

    static func children(of pid: pid_t) -> [pid_t] {
        var capacity = 256
        while true {
            var buf = [pid_t](repeating: 0, count: capacity)
            let bytes = Int(proc_listpids(UInt32(PROC_PPID_ONLY), UInt32(pid), &buf, Int32(capacity * MemoryLayout<pid_t>.size)))
            guard bytes > 0 else { return [] }
            let count = bytes / MemoryLayout<pid_t>.size
            if count < capacity { return buf.prefix(count).filter { $0 > 0 } }
            capacity *= 4
        }
    }

    static func nowMicros() -> UInt64 {
        var tv = timeval()
        gettimeofday(&tv, nil)
        return UInt64(tv.tv_sec) * 1_000_000 + UInt64(tv.tv_usec)
    }

    private static let noteExit = UInt32(0x8000_0000) // NOTE_EXIT
    private static let noteFork = UInt32(0x4000_0000) // NOTE_FORK
    private static let noteExec = UInt32(0x2000_0000) // NOTE_EXEC

    /// Follows the command's process tree; owns the kqueue.
    final class Tracker {
        let kq: Int32
        let prefix: String
        var tracked: [pid_t: UInt64] = [:]
        var launches: [pid_t: Launch] = [:]
        /// Forked children that have not exec'd yet: `cmd &` may still become a fixture.
        var forked: Set<pid_t> = []
        /// The process each tracked pid was forked from, read while it was alive: a shell
        /// may exit before its `fixture &` child execs.
        var forkParent: [pid_t: (pid: pid_t, path: String)] = [:]

        init(kq: Int32, prefix: String) {
            self.kq = kq
            self.prefix = prefix
        }

        /// Watches `pid` and, recursively, the children it already has. `fork`: it came
        /// from a NOTE_FORK, so it may still exec.
        func adopt(_ pid: pid_t, fork: Bool = false) {
            guard tracked[pid] == nil, let proc = Watch.info(pid) else { return }
            var ev = kevent(ident: UInt(pid), filter: Int16(EVFILT_PROC), flags: UInt16(EV_ADD),
                            fflags: noteFork | noteExec | noteExit, data: 0, udata: nil)
            guard kevent(kq, &ev, 1, nil, 0, nil) == 0 else { return } // ESRCH: already gone
            tracked[pid] = proc.start
            if fork { forked.insert(pid) }
            if proc.ppid > 1 { forkParent[pid] = (proc.ppid, Watch.path(proc.ppid) ?? "?") }
            noteLaunch(proc)
            for child in Watch.children(of: pid) { adopt(child, fork: fork) }
        }

        /// Records `proc` when it is a fixture under the prefix: who launched it.
        func noteLaunch(_ proc: Proc) {
            guard Reap.matches(path: proc.path, prefix: prefix) else { return }
            let parent = proc.ppid > 1 ? (proc.ppid, Watch.path(proc.ppid) ?? "?") : forkParent[proc.pid] ?? (proc.ppid, "?")
            launches[proc.pid] = Launch(start: proc.start, parent: parent.0, parentPath: parent.1)
        }

        func handle(_ ev: kevent) {
            let pid = pid_t(ev.ident)
            if ev.fflags & noteFork != 0 {
                for child in Watch.children(of: pid) { adopt(child, fork: true) }
            }
            if ev.fflags & noteExec != 0 {
                forked.remove(pid)
                if let proc = Watch.info(pid) {
                    tracked[pid] = proc.start
                    noteLaunch(proc)
                }
            }
            if ev.fflags & noteExit != 0 {
                tracked.removeValue(forKey: pid)
                forked.remove(pid)
                forkParent.removeValue(forKey: pid)
            }
        }
    }

    static func main(_ args: [String]) -> Int32 {
        let o: Options
        do {
            o = try parse(args)
        } catch Reap.Stop.help {
            print(usage)
            return 0
        } catch Reap.Stop.usage(let message) {
            warn("ferros-dev reap --watch: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        let prefix: String
        if let p = o.prefix {
            prefix = Reap.directoryPrefix(Reap.canonical(p))
        } else if let p = Reap.defaultPrefix() {
            prefix = p
        } else {
            warn("ferros-dev reap --watch: not inside a git worktree; pass --prefix <dir>")
            return 2
        }
        let kq = kqueue()
        guard kq >= 0 else {
            warn("ferros-dev reap --watch: kqueue: \(String(cString: strerror(errno)))")
            return 2
        }

        // SIGINT and SIGTERM arrive through kqueue (EVFILT_SIGNAL records a signal even
        // when ignored); this process ignores them so it outlives the command and reports.
        // The command gets the default disposition back, unless it was already ignored.
        var defaults = sigset_t()
        sigemptyset(&defaults)
        var saved: [(Int32, sigaction)] = []
        defer {
            for (sig, old) in saved {
                var old = old
                sigaction(sig, &old, nil)
            }
            close(kq)
        }
        for sig in [SIGINT, SIGTERM] {
            var old = sigaction()
            sigaction(sig, nil, &old)
            saved.append((sig, old))
            let ignored = old.__sigaction_u.__sa_handler.map { unsafeBitCast($0, to: Int.self) == 1 } ?? false
            if !ignored { sigaddset(&defaults, sig) }
            signal(sig, SIG_IGN)
            var ev = kevent(ident: UInt(sig), filter: Int16(EVFILT_SIGNAL), flags: UInt16(EV_ADD), fflags: 0, data: 0, udata: nil)
            kevent(kq, &ev, 1, nil, 0, nil)
        }
        let tty = open("/dev/tty", O_RDONLY | O_NOCTTY | O_CLOEXEC)
        defer { if tty >= 0 { close(tty) } }

        // Start suspended so the tree is watched before the command can fork.
        let since = nowMicros()
        var attr: posix_spawnattr_t?
        posix_spawnattr_init(&attr)
        defer { posix_spawnattr_destroy(&attr) }
        posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_START_SUSPENDED | POSIX_SPAWN_SETSIGDEF))
        posix_spawnattr_setsigdefault(&attr, &defaults)
        var argv: [UnsafeMutablePointer<CChar>?] = o.command.map { strdup($0) } + [nil]
        defer { argv.forEach { free($0) } }
        var root = pid_t()
        let rc = posix_spawnp(&root, o.command[0], nil, &attr, &argv, environ)
        guard rc == 0 else {
            warn("ferros-dev reap --watch: \(o.command[0]): \(String(cString: strerror(rc)))")
            return rc == ENOENT ? 127 : 126
        }
        let tracker = Tracker(kq: kq, prefix: prefix)
        tracker.adopt(root)
        kill(root, SIGCONT)

        var events = [Darwin.kevent](repeating: Darwin.kevent(), count: 64)
        var rootExited = false
        // After the command exits, a child it forked (`fixture &`) may not have exec'd
        // yet; the scan would miss the fixture it becomes. Keep following the tree until
        // no such child is left, for at most `settle`.
        let settle: UInt64 = 1_000_000
        var deadline = UInt64.max
        while !rootExited || (!tracker.forked.isEmpty && nowMicros() < deadline) {
            var timeout = timespec()
            if rootExited {
                let left = deadline - min(deadline, nowMicros())
                timeout = timespec(tv_sec: Int(left / 1_000_000), tv_nsec: Int(left % 1_000_000) * 1000)
            }
            let n = withUnsafePointer(to: &timeout) { ts in
                kevent(kq, nil, 0, &events, Int32(events.count), rootExited ? ts : nil)
            }
            if n < 0 {
                if errno == EINTR { continue }
                warn("ferros-dev reap --watch: kevent: \(String(cString: strerror(errno)))")
                break
            }
            for ev in events.prefix(Int(n)) {
                if ev.filter == Int16(EVFILT_SIGNAL) {
                    let sig = Int32(ev.ident)
                    // The terminal sends Ctrl-C to its whole foreground group, the command included.
                    let fromTerminal = sig == SIGINT && tty >= 0 && tcgetpgrp(tty) == getpgrp()
                    if !fromTerminal { kill(root, sig) }
                } else {
                    tracker.handle(ev)
                    if pid_t(ev.ident) == root && ev.fflags & noteExit != 0 && !rootExited {
                        rootExited = true
                        deadline = nowMicros() + settle
                    }
                }
            }
        }
        var raw: Int32 = 0
        while waitpid(root, &raw, 0) < 0 && errno == EINTR {}
        let status = exitStatus(wait: raw)

        let found = survivors(candidates: Reap.processes(), prefix: prefix, since: since, me: getpid(),
                              tracked: tracker.tracked, info: info)
        if !found.older.isEmpty {
            let noun = found.older.count == 1 ? "fixture" : "fixtures"
            warn("ferros-dev reap --watch: note: \(found.older.count) \(noun) under \(prefix) predate the command; left running (`just kill-fixtures` kills them)")
        }
        guard !found.ours.isEmpty else { return status }
        warn(report(found.ours, command: o.command, status: status, launches: tracker.launches))
        for p in found.ours {
            // Same pid and start time: not a reused pid.
            guard info(p.pid)?.start == p.start else { continue }
            if kill(p.pid, SIGKILL) == 0 {
                warn("killed \(p.pid) \(p.path)")
            } else if errno != ESRCH {
                warn("ferros-dev reap --watch: kill \(p.pid) \(p.path): \(String(cString: strerror(errno)))")
            }
        }
        warn("ferros-dev reap --watch: exiting \(leakStatus) (leaked fixtures); the command exited \(status)")
        return leakStatus
    }
}
