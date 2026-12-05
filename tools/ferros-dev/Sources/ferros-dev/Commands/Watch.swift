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
// at or after the command, and it is ours: it, or a process on its parent chain, was seen
// in the command's tree (same pid and start time). The common leak, a fixture a test
// forked and then left to launchd when the test died, was adopted on NOTE_FORK, so it
// counts. An orphan never seen in the tree does not: it may belong to another run in the
// same worktree. Fixtures already running when the command started are left alone, and
// other worktrees' fixtures never match the prefix.
//
// Exit status: the command's own (a signal death is 128 + signal) when nothing leaked;
// `Watch.leakStatus` (86) when a fixture survived, whatever the command returned;
// `Watch.failStatus` (70) when this tool could not follow or reap the command.
//
// Signals: the command runs in its own process group, so a signal sent to this process's
// group (a CI runner's kill, `kill -INT -<pgid>`) does not reach it directly. SIGINT,
// SIGTERM and SIGHUP that reach this process are forwarded once to the command's group.
// When this process owns the terminal (foreground group of /dev/tty), the command's group
// is made the foreground group while it runs, so Ctrl-C and Ctrl-\ go to the command
// alone (this process never sees them) and it can use the terminal without SIGTTIN or
// SIGTTOU; the terminal is handed back when the command exits. A command stopped by
// Ctrl-Z stops this process's group too and is continued with it.
import Darwin
import FerrosDevKit
import Foundation

/// Namespace for `ferros-dev reap --watch`.
enum Watch {
    /// Exit status when a fixture outlived the command. Distinct from nextest's codes
    /// (100 test failure, 101 build failure, 4 no tests) and from 128 + signal.
    static let leakStatus: Int32 = 86

    /// Exit status when this tool failed (kqueue registration, waitpid): EX_SOFTWARE.
    static let failStatus: Int32 = 70

    /// Signals forwarded to the command's process group.
    static let forwarded = [SIGINT, SIGTERM, SIGHUP]

    static let usage = """
        usage: ferros-dev reap --watch [--prefix <dir>] -- <command> [args...]

        Runs <command> with this terminal's stdin, stdout and stderr, following its process
        tree with kqueue. When it exits, reports every ferros fixture it left running
        (executable under <dir>, started after the command, descended from it or orphaned to
        launchd) with pid, parent pid, start time and path, kills it (SIGKILL), and exits
        \(leakStatus). Otherwise exits with the command's status (128 + signal for a signal
        death). Fixtures already running before the command, orphans never seen in its tree,
        and other worktrees' fixtures are never touched. The command runs in its own process
        group (the terminal's foreground group when this tool had it); SIGINT, SIGTERM and
        SIGHUP sent to this tool are forwarded to that group once. Exits \(failStatus) when
        the command could not be followed.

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

    /// True for a waitpid status that reports a stop (WIFSTOPPED), not an exit.
    static func stopped(wait status: Int32) -> Bool {
        status & 0x7f == 0x7f
    }

    /// True when `proc` belongs to the watched command (see the file comment). `seen` holds
    /// every process seen in the command's tree during the run, by pid and start time; `info`
    /// reads a process (nil once it is gone).
    static func isOurs(_ proc: Proc, since: UInt64, seen: Set<Seen>, info: (pid_t) -> Proc?) -> Bool {
        var node = proc
        for _ in 0..<512 {
            if seen.contains(Seen(pid: node.pid, start: node.start)) { return true }
            if node.start < since { return false }
            // An orphan never seen in the tree may be another run's.
            if node.ppid <= 1 { return false }
            // A parent missing from the table: re-read once (a transient failure), else
            // it is gone and nothing ties this process to the command.
            guard let parent = info(node.ppid) ?? info(node.ppid) else { return false }
            // A parent newer than its child is a reused pid: the real parent is gone.
            if parent.start > node.start { return false }
            node = parent
        }
        return false
    }

    /// Splits the fixtures under `prefix` among `candidates` (the process table) into the
    /// command's survivors and those that predate it. `me` (this process) is never one.
    static func survivors(candidates: [(pid: pid_t, path: String)], prefix: String, since: UInt64, me: pid_t,
                          seen: Set<Seen>, info: (pid_t) -> Proc?) -> (ours: [Proc], older: [Proc]) {
        var ours: [Proc] = []
        var older: [Proc] = []
        for (pid, path) in candidates where pid != me && Reap.matches(path: path, prefix: prefix) {
            guard var proc = info(pid) else { continue }
            proc.path = path
            if proc.start < since {
                older.append(proc)
            } else if isOurs(proc, since: since, seen: seen, info: info) {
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

    /// Why following a process failed.
    struct AdoptError: Error {
        /// errno from kevent(2): not ESRCH (the process being gone).
        var errno: Int32
    }

    /// One process seen in the command's tree: pid and start time, so a reused pid does
    /// not count.
    struct Seen: Hashable {
        var pid: pid_t
        var start: UInt64
    }

    /// Follows the command's process tree; owns the kqueue.
    final class Tracker {
        let kq: Int32
        let prefix: String
        /// Live processes of the tree, by pid and start time.
        var tracked: [pid_t: UInt64] = [:]
        /// Every process ever seen in the tree. A fixture or ancestor in here is ours even
        /// after it was reparented to launchd.
        var seen: Set<Seen> = []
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
        /// from a NOTE_FORK, so it may still exec. Returns false when `pid` is already gone;
        /// throws when kevent fails otherwise.
        @discardableResult
        func adopt(_ pid: pid_t, fork: Bool = false) throws -> Bool {
            guard tracked[pid] == nil, let proc = Watch.info(pid) else { return false }
            // Seen even if it exits before the registration: its children are ours.
            seen.insert(Seen(pid: pid, start: proc.start))
            var ev = kevent(ident: UInt(pid), filter: Int16(EVFILT_PROC), flags: UInt16(EV_ADD),
                            fflags: noteFork | noteExec | noteExit, data: 0, udata: nil)
            var rc: Int32
            repeat { rc = kevent(kq, &ev, 1, nil, 0, nil) } while rc < 0 && errno == EINTR
            if rc < 0 {
                if errno == ESRCH { return false }
                throw AdoptError(errno: errno)
            }
            tracked[pid] = proc.start
            if fork { forked.insert(pid) }
            if proc.ppid > 1 { forkParent[pid] = (proc.ppid, Watch.path(proc.ppid) ?? "?") }
            noteLaunch(proc)
            for child in Watch.children(of: pid) { adoptChild(child, fork: fork) }
            return true
        }

        /// `adopt` for a descendant: a failure is reported and the walk goes on.
        private func adoptChild(_ pid: pid_t, fork: Bool) {
            do {
                try adopt(pid, fork: fork)
            } catch {
                let err = (error as? AdoptError)?.errno ?? 0
                warn("ferros-dev reap --watch: cannot follow pid \(pid): kevent: \(String(cString: strerror(err)))")
            }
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
                for child in Watch.children(of: pid) { adoptChild(child, fork: true) }
            }
            if ev.fflags & noteExec != 0 {
                forked.remove(pid)
                if let proc = Watch.info(pid) {
                    tracked[pid] = proc.start
                    seen.insert(Seen(pid: pid, start: proc.start))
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

    /// The controlling terminal, if any: hands the foreground to the command's process
    /// group while this process holds it, and takes it back.
    final class Terminal {
        let fd: Int32
        /// The command's group, while it holds the foreground this process gave it.
        private var lent: pid_t?

        /// The controlling terminal, or nil when there is none (CI, a daemon).
        init?() {
            fd = open("/dev/tty", O_RDWR | O_NOCTTY | O_CLOEXEC)
            guard fd >= 0 else { return nil }
        }

        deinit { Darwin.close(fd) }

        /// Lends the foreground to `pgrp` when this process's group holds it.
        func lend(to pgrp: pid_t) {
            guard tcgetpgrp(fd) == getpgrp(), set(pgrp) else { return }
            lent = pgrp
        }

        /// Takes the foreground back when `lend` gave it and the command still holds it.
        func reclaim() {
            guard let pgrp = lent else { return }
            lent = nil
            if tcgetpgrp(fd) == pgrp { _ = set(getpgrp()) }
        }

        /// tcsetpgrp with SIGTTOU ignored: this process is in the background while its
        /// command holds the terminal.
        private func set(_ pgrp: pid_t) -> Bool {
            let old = signal(SIGTTOU, SIG_IGN)
            defer { signal(SIGTTOU, old) }
            guard tcsetpgrp(fd, pgrp) == 0 else {
                warn("ferros-dev reap --watch: tcsetpgrp: \(String(cString: strerror(errno)))")
                return false
            }
            return true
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
            return failStatus
        }

        // Forwarded signals arrive through kqueue (EVFILT_SIGNAL records a signal even when
        // ignored); this process ignores them so it outlives the command and reports. The
        // command gets the default disposition back, unless it was already ignored. SIGCHLD
        // keeps its default disposition (ignoring it would reap the command); its event
        // wakes the loop to waitpid.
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
        for sig in forwarded + [SIGCHLD] {
            var ev = kevent(ident: UInt(sig), filter: Int16(EVFILT_SIGNAL), flags: UInt16(EV_ADD), fflags: 0, data: 0, udata: nil)
            guard kevent(kq, &ev, 1, nil, 0, nil) == 0 else {
                warn("ferros-dev reap --watch: kevent EVFILT_SIGNAL \(sig): \(String(cString: strerror(errno)))")
                return failStatus
            }
            guard sig != SIGCHLD else { continue }
            var old = sigaction()
            sigaction(sig, nil, &old)
            saved.append((sig, old))
            let ignored = old.__sigaction_u.__sa_handler.map { unsafeBitCast($0, to: Int.self) == 1 } ?? false
            if !ignored { sigaddset(&defaults, sig) }
            signal(sig, SIG_IGN)
        }
        let terminal = Terminal()
        defer { terminal?.reclaim() }

        // Start suspended so the tree is watched before the command can fork, in a process
        // group of its own (see the file comment).
        let since = nowMicros()
        var attr: posix_spawnattr_t?
        posix_spawnattr_init(&attr)
        defer { posix_spawnattr_destroy(&attr) }
        posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_START_SUSPENDED | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETPGROUP))
        posix_spawnattr_setsigdefault(&attr, &defaults)
        posix_spawnattr_setpgroup(&attr, 0)
        var argv: [UnsafeMutablePointer<CChar>?] = o.command.map { strdup($0) } + [nil]
        defer { argv.forEach { free($0) } }
        var root = pid_t()
        let rc = posix_spawnp(&root, o.command[0], nil, &attr, &argv, environ)
        guard rc == 0 else {
            warn("ferros-dev reap --watch: \(o.command[0]): \(String(cString: strerror(rc)))")
            return rc == ENOENT ? 127 : 126
        }
        let tracker = Tracker(kq: kq, prefix: prefix)
        do {
            guard try tracker.adopt(root) else { throw AdoptError(errno: ESRCH) }
        } catch {
            let err = (error as? AdoptError)?.errno ?? 0
            warn("ferros-dev reap --watch: cannot follow the command (pid \(root)): kevent: \(String(cString: strerror(err)))")
            kill(root, SIGKILL)
            var raw: Int32 = 0
            while waitpid(root, &raw, 0) < 0 && errno == EINTR {}
            return failStatus
        }
        terminal?.lend(to: root)
        kill(root, SIGCONT)

        var events = [Darwin.kevent](repeating: Darwin.kevent(), count: 64)
        var status: Int32?
        var failed = false
        // After the command exits, a child it forked (`fixture &`) may not have exec'd
        // yet; the scan would miss the fixture it becomes. Keep following the tree until
        // no such child is left, for at most `settle`.
        let settle: UInt64 = 1_000_000
        // While the command runs, wake at least this often to waitpid: a missed event must
        // not hang the run.
        let poll: UInt64 = 500_000
        var deadline = UInt64.max
        while status == nil || (!tracker.forked.isEmpty && nowMicros() < deadline) {
            let left = status == nil ? poll : deadline - min(deadline, nowMicros())
            var timeout = timespec(tv_sec: Int(left / 1_000_000), tv_nsec: Int(left % 1_000_000) * 1000)
            let n = kevent(kq, nil, 0, &events, Int32(events.count), &timeout)
            if n < 0 && errno != EINTR {
                warn("ferros-dev reap --watch: kevent: \(String(cString: strerror(errno)))")
                failed = true
                if status == nil {
                    // Cannot follow the tree any more: stop the command, then scan.
                    killpg(root, SIGTERM)
                    var raw: Int32 = 0
                    while waitpid(root, &raw, 0) < 0 && errno == EINTR {}
                    status = exitStatus(wait: raw)
                }
                terminal?.reclaim()
                break
            }
            for ev in events.prefix(Int(max(n, 0))) {
                if ev.filter == Int16(EVFILT_SIGNAL) {
                    let sig = Int32(ev.ident)
                    // Once: the command is in its own group, so it did not get this one.
                    if sig != SIGCHLD && status == nil { killpg(root, sig) }
                } else {
                    tracker.handle(ev)
                }
            }
            guard status == nil else { continue }
            var raw: Int32 = 0
            let w = waitpid(root, &raw, WNOHANG | WUNTRACED)
            if w == root {
                if stopped(wait: raw) {
                    // Job control (Ctrl-Z, SIGTTIN): stop this process's group too, as the
                    // terminal would have, so the shell sees the job stop; on `fg` lend the
                    // terminal again and continue the command. Without a terminal there is
                    // no job control: whoever stopped the command continues it.
                    if let t = terminal {
                        t.reclaim()
                        killpg(getpgrp(), SIGTSTP)
                        t.lend(to: root)
                        killpg(root, SIGCONT)
                    }
                    continue
                }
                status = exitStatus(wait: raw)
                deadline = nowMicros() + settle
                terminal?.reclaim()
            } else if w < 0 && errno != EINTR {
                // Not a status: report it and still scan for leaks, then exit nonzero.
                warn("ferros-dev reap --watch: waitpid \(root): \(String(cString: strerror(errno)))")
                failed = true
                terminal?.reclaim()
                break
            }
        }
        let exit = status ?? failStatus

        let found = survivors(candidates: Reap.processes(), prefix: prefix, since: since, me: getpid(),
                              seen: tracker.seen, info: info)
        if !found.older.isEmpty {
            let noun = found.older.count == 1 ? "fixture" : "fixtures"
            warn("ferros-dev reap --watch: note: \(found.older.count) \(noun) under \(prefix) predate the command; left running (`just kill-fixtures` kills them)")
        }
        guard !found.ours.isEmpty else { return failed ? failStatus : exit }
        warn(report(found.ours, command: o.command, status: exit, launches: tracker.launches))
        for p in found.ours {
            // Same pid and start time: not a reused pid.
            guard info(p.pid)?.start == p.start else { continue }
            if kill(p.pid, SIGKILL) == 0 {
                warn("killed \(p.pid) \(p.path)")
            } else if errno != ESRCH {
                warn("ferros-dev reap --watch: kill \(p.pid) \(p.path): \(String(cString: strerror(errno)))")
            }
        }
        warn("ferros-dev reap --watch: exiting \(leakStatus) (leaked fixtures); the command exited \(exit)")
        return leakStatus
    }
}
