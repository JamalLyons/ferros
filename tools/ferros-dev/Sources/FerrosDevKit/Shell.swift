import Darwin
import Foundation

/// Output of a finished child process.
public struct Output {
    public let status: Int32
    public let stdout: String
    public let stderr: String
    /// Raw stdout bytes, for output that may not be UTF-8 (patches).
    public var data = Data()
    /// `run(_:_:timeout:)` killed the child's process group at the timeout.
    public var timedOut = false
    /// The child's resource usage from wait4 (`ru_maxrss` is in bytes on macOS).
    public var usage = rusage()

    public var ok: Bool { status == 0 }
    public var text: String { stdout.trimmingCharacters(in: .whitespacesAndNewlines) }
}

/// Builds a NULL-terminated C argv, calls `body`, frees it.
private func withArgv<R>(_ args: [String], _ body: (UnsafePointer<UnsafeMutablePointer<CChar>?>) -> R) -> R {
    let argv: [UnsafeMutablePointer<CChar>?] = args.map { strdup($0) } + [nil]
    defer { argv.forEach { free($0) } }
    return argv.withUnsafeBufferPointer { body($0.baseAddress!) }
}

/// Seconds `run(_:_:timeout:)` keeps reading the pipes after killing a timed-out group.
public let drainAfterKill = 5.0

/// Runs `executable args...` (found on `PATH`) with `posix_spawnp` and waits for it.
///
/// `POSIX_SPAWN_CLOEXEC_DEFAULT` gives the child only stdin (`/dev/null`) and the two
/// pipes. Without it, a child spawned on one thread inherits another thread's pipe ends
/// and holds them open, so that reader never sees end-of-file.
///
/// With `timeout` (seconds), the child runs in its own process group, and the whole group
/// gets SIGKILL when the timeout passes; the status is then 128 + SIGKILL and `timedOut`
/// is set. Output is read for at most `drainAfterKill` seconds after the kill.
///
/// `onExit`, when given, is called with the child's pid once it has exited but before it
/// is reaped (`waitid` with `WNOWAIT`), so the caller can still read its accounting
/// (`proc_pid_rusage` works on the zombie).
@discardableResult
public func run(_ executable: String, _ args: [String], timeout: Double? = nil,
                onExit: ((pid_t) -> Void)? = nil) -> Output {
    var outPipe: [Int32] = [-1, -1]
    var errPipe: [Int32] = [-1, -1]
    guard pipe(&outPipe) == 0, pipe(&errPipe) == 0 else {
        return Output(status: 127, stdout: "", stderr: "pipe: \(String(cString: strerror(errno)))")
    }
    var actions: posix_spawn_file_actions_t?
    posix_spawn_file_actions_init(&actions)
    defer { posix_spawn_file_actions_destroy(&actions) }
    posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
    posix_spawn_file_actions_adddup2(&actions, outPipe[1], 1)
    posix_spawn_file_actions_adddup2(&actions, errPipe[1], 2)
    var attr: posix_spawnattr_t?
    posix_spawnattr_init(&attr)
    defer { posix_spawnattr_destroy(&attr) }
    posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT | (timeout == nil ? 0 : POSIX_SPAWN_SETPGROUP)))
    if timeout != nil { posix_spawnattr_setpgroup(&attr, 0) }

    var pid = pid_t()
    let rc = withArgv([executable] + args) { posix_spawnp(&pid, executable, &actions, &attr, $0, environ) }
    close(outPipe[1])
    close(errPipe[1])
    guard rc == 0 else {
        close(outPipe[0])
        close(errPipe[0])
        return Output(status: 127, stdout: "", stderr: "\(executable): \(String(cString: strerror(rc)))")
    }

    // Drain both pipes on this thread so neither can fill and block the child.
    var fds = [pollfd(fd: outPipe[0], events: Int16(POLLIN), revents: 0),
               pollfd(fd: errPipe[0], events: Int16(POLLIN), revents: 0)]
    var data = [Data(), Data()]
    let chunk = UnsafeMutableRawPointer.allocate(byteCount: 65536, alignment: 1)
    defer { chunk.deallocate() }
    var open = 2
    let deadline = timeout.map { Date().addingTimeInterval($0) }
    var timedOut = false
    // Set at the kill: a process outside the killed group (a grandchild that left it) may
    // hold a pipe and keep writing. Reading stops at this fixed point, however much it writes.
    var drainDeadline: Date?
    while open > 0 {
        var wait: Int32 = -1
        if let drainDeadline {
            let left = drainDeadline.timeIntervalSinceNow
            if left <= 0 { break }
            wait = Int32(min(left * 1000 + 1, 60_000))
        } else if let deadline {
            let left = deadline.timeIntervalSinceNow
            if left <= 0 {
                // The group is the child's pid (POSIX_SPAWN_SETPGROUP with pgroup 0).
                killpg(pid, SIGKILL)
                timedOut = true
                drainDeadline = Date().addingTimeInterval(drainAfterKill)
                continue
            }
            wait = Int32(min(left * 1000 + 1, 60_000))
        }
        let ready = poll(&fds, 2, wait)
        if ready < 0 {
            if errno == EINTR { continue }
            break
        }
        for i in 0..<2 where fds[i].fd >= 0 && fds[i].revents != 0 {
            let n = read(fds[i].fd, chunk, 65536)
            if n > 0 {
                data[i].append(chunk.assumingMemoryBound(to: UInt8.self), count: n)
            } else if n == 0 || errno != EINTR {
                close(fds[i].fd)
                fds[i].fd = -1
                open -= 1
            }
        }
    }
    for fd in fds where fd.fd >= 0 { close(fd.fd) }
    if let onExit {
        var info = siginfo_t()
        while waitid(P_PID, id_t(pid), &info, WEXITED | WNOWAIT) < 0 && errno == EINTR {}
        onExit(pid)
    }
    var status: Int32 = 0
    var usage = rusage()
    while wait4(pid, &status, 0, &usage) < 0 && errno == EINTR {}
    // WIFEXITED / WEXITSTATUS: low 7 bits zero means a normal exit.
    let code = status & 0x7f == 0 ? (status >> 8) & 0xff : 128 + (status & 0x7f)
    return Output(status: code, stdout: String(decoding: data[0], as: UTF8.self),
                  stderr: String(decoding: data[1], as: UTF8.self), data: data[0], timedOut: timedOut,
                  usage: usage)
}

/// Starts `executable args...` in its own session with stdio on `/dev/null` and does
/// not wait. It keeps running after this process exits.
public func spawnDetached(_ executable: String, _ args: [String]) -> Bool {
    var actions: posix_spawn_file_actions_t?
    posix_spawn_file_actions_init(&actions)
    defer { posix_spawn_file_actions_destroy(&actions) }
    posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
    posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0)
    posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0)
    var attr: posix_spawnattr_t?
    posix_spawnattr_init(&attr)
    defer { posix_spawnattr_destroy(&attr) }
    posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSID))
    var pid = pid_t()
    return withArgv([executable] + args) { posix_spawn(&pid, executable, &actions, &attr, $0, environ) } == 0
}

/// `git -C repo args...`.
@discardableResult
public func git(_ repo: String, _ args: String...) -> Output {
    run("git", ["-C", repo] + args)
}

public func gitArgs(_ repo: String, _ args: [String]) -> Output {
    run("git", ["-C", repo] + args)
}

/// Prints `message` to stderr. Uses write(2) and ignores errors: `FileHandle.write` raises an
/// exception when stderr is gone (a closed terminal), which would skip the caller's cleanup.
public func warn(_ message: String) {
    let bytes = Array((message + "\n").utf8)
    var sent = 0
    while sent < bytes.count {
        let n = bytes.withUnsafeBytes { write(STDERR_FILENO, $0.baseAddress! + sent, bytes.count - sent) }
        if n > 0 { sent += n } else if n == 0 || errno != EINTR { return }
    }
}
