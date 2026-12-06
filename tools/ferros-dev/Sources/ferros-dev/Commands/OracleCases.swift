// The `ferros-dev oracle` case table (tools/ferros-dev/oracle-cases.txt): which program
// arguments, signals and exceptions each fixture marker needs before both debuggers stop
// there, or why a marker is skipped. Parsing is pure (OracleTests); the signal sender at
// the end is the only system code.
//
// Format, one case per line; `#` starts a comment line, blank lines are ignored:
//
//   <fixture> <marker> [option...] [-- <program args>...]
//   <fixture> <marker> skip: <reason>
//
// Options (rules `signal-pass`, `signal-send`, `exception-continue`, `case-dir` in `Oracle.rules`):
//   pass=<SIG>          the fixture stops once for <SIG> before the breakpoint; the signal is
//                       delivered to the fixture's handler (repeat for several stops)
//   send=<SIG>@<ms>     the oracle sends <SIG> to the fixture once it has used <ms> ms of CPU
//                       (it is spinning; 1 to 3600000, more than its startup before the
//                       handler is installed); needs pass=<SIG>; at most once per case
//   exception=<EXC_...> the fixture stops once for this Mach exception (not a signal) before
//                       the breakpoint; both debuggers continue past it
//   touch=<f>[,<f>...]  create these empty files in the case directory before each launch
// `{dir}` in a program argument is the case directory: a fresh directory per case, inside
// the run's staging directory.
import Darwin
import FerrosDevKit
import Foundation

extension Oracle {
    /// A signal by name and number; only signals ferros's `continue` passes back to the
    /// program (not SIGINT or SIGTSTP, which it holds).
    struct Signal: Equatable, Hashable {
        var name: String
        var number: Int32

        static let known: [String: Int32] = [
            "SIGHUP": SIGHUP, "SIGUSR1": SIGUSR1, "SIGUSR2": SIGUSR2, "SIGALRM": SIGALRM, "SIGTERM": SIGTERM,
        ]

        /// `SIGUSR1` or `USR1`; nil for any other text.
        static func named(_ text: String) -> Signal? {
            let name = text.hasPrefix("SIG") ? text : "SIG" + text
            return known[name].map { Signal(name: name, number: $0) }
        }
    }

    /// An outside signal: sent once the fixture has used `cpuMillis` ms of CPU.
    struct Send: Equatable {
        var signal: Signal
        var cpuMillis: UInt64
    }

    /// A stop each debugger continues past before the breakpoint.
    enum ExpectedStop: Equatable, CustomStringConvertible {
        case signal(Signal)
        case exception(String)

        var description: String {
            switch self {
            case .signal(let s): return s.name
            case .exception(let e): return e
            }
        }

        /// Whether a ferros `continue` stop (reason, signal number, detail) is this one.
        func matches(reason: String, signal: Int?, detail: String?) -> Bool {
            switch self {
            case .signal(let s): return reason == "signal" && signal == Int(s.number)
            case .exception(let e): return reason == "other" && exceptionName(detail ?? "") == e
            }
        }
    }

    /// The exception name a stop description starts with (`EXC_SOFTWARE` in ferros's
    /// `EXC_SOFTWARE, codes [...]` and lldb's `EXC_SOFTWARE (code=...)`), for an exact match.
    static func exceptionName(_ description: String) -> String {
        String(description.prefix(while: { $0 != "," && $0 != " " && $0 != "(" }))
    }

    /// One row of the case table.
    struct Case: Equatable {
        var fixture: String
        var marker: String
        var programArgs: [String] = []
        var pass: [Signal] = []
        var send: Send?
        var exceptions: [String] = []
        var touch: [String] = []
        var skip: String?
        /// 1-based line in the table (0 for a case built from the command line).
        var line = 0

        /// The stops before the breakpoint, in no particular order.
        var expectedStops: [ExpectedStop] { pass.map { .signal($0) } + exceptions.map { .exception($0) } }

        /// Whether the case needs its own directory (`{dir}` or `touch=`).
        var needsDir: Bool { !touch.isEmpty || programArgs.contains { $0.contains("{dir}") } }

        /// `programArgs` with `{dir}` replaced.
        func args(dir: String) -> [String] { programArgs.map { $0.replacingOccurrences(of: "{dir}", with: dir) } }

        /// Options as the table spells them, for the result line.
        var summary: String {
            var parts: [String] = []
            if !programArgs.isEmpty { parts.append("-- " + programArgs.joined(separator: " ")) }
            parts += pass.map { "pass=\($0.name)" }
            if let send { parts.append("send=\(send.signal.name)@\(send.cpuMillis)") }
            parts += exceptions.map { "exception=\($0)" }
            if !touch.isEmpty { parts.append("touch=" + touch.joined(separator: ",")) }
            return parts.joined(separator: " ")
        }
    }

    /// Default table, relative to the worktree.
    static let casesFile = "tools/ferros-dev/oracle-cases.txt"

    /// Longest `send=` CPU threshold: one hour, far beyond any fixture's startup, and small
    /// enough that the nanosecond threshold cannot overflow.
    static let maxSendMillis: UInt64 = 3_600_000

    /// Parses the case table. Errors name the line.
    static func parseCases(_ text: String) throws -> [Case] {
        var cases: [Case] = []
        for (i, raw) in Fixtures.lines(text).enumerated() {
            let lineNumber = i + 1
            let line = raw.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("#") { continue }
            do {
                cases.append(try parseCase(line, lineNumber: lineNumber))
            } catch let CaseError.invalid(message) {
                throw ParseError.failed("line \(lineNumber): \(message)")
            }
        }
        return cases
    }

    /// A case line or command-line case option that is not valid; the message has no position.
    enum CaseError: Error, Equatable {
        case invalid(String)
    }

    /// One table line (already trimmed, not a comment).
    static func parseCase(_ line: String, lineNumber: Int) throws -> Case {
        let isSpace: (Character) -> Bool = { $0 == " " || $0 == "\t" }
        // <fixture> <marker>, then the rest of the line after the marker token.
        var rest = Substring(line)
        func token() -> String? {
            rest = rest.drop(while: isSpace)
            guard !rest.isEmpty else { return nil }
            let word = rest.prefix(while: { !isSpace($0) })
            rest = rest[word.endIndex...]
            return String(word)
        }
        guard let fixture = token(), let marker = token(), !marker.hasSuffix(":") else {
            throw CaseError.invalid("expected <fixture> <marker>")
        }
        var c = Case(fixture: fixture, marker: marker, line: lineNumber)
        let after = rest.drop(while: isSpace)
        if after.hasPrefix("skip:") {
            let reason = after.dropFirst("skip:".count).trimmingCharacters(in: .whitespaces)
            guard !reason.isEmpty else { throw CaseError.invalid("skip: needs a reason") }
            c.skip = reason
            return c
        }
        var words = after.split(whereSeparator: isSpace).map(String.init)[...]
        while let word = words.popFirst() {
            if word == "--" {
                c.programArgs = Array(words)
                break
            }
            try applyOption(word, to: &c)
        }
        try check(c)
        return c
    }

    /// Applies one `name=value` case option (a table word or a command-line option).
    static func applyOption(_ word: String, to c: inout Case) throws {
        let parts = word.split(separator: "=", maxSplits: 1).map(String.init)
        guard parts.count == 2, !parts[1].isEmpty else { throw CaseError.invalid("unknown option \(word)") }
        let value = parts[1]
        switch parts[0] {
        case "pass":
            guard let s = Signal.named(value) else { throw CaseError.invalid("pass=: unknown or held signal \(value)") }
            c.pass.append(s)
        case "send":
            guard c.send == nil else { throw CaseError.invalid("send= given twice") }
            let at = value.split(separator: "@", maxSplits: 1).map(String.init)
            guard at.count == 2, let s = Signal.named(at[0]), let ms = UInt64(at[1]), ms > 0, ms <= maxSendMillis else {
                throw CaseError.invalid("send= needs <SIG>@<cpu ms> with 1 to \(maxSendMillis) ms, got \(value)")
            }
            c.send = Send(signal: s, cpuMillis: ms)
        case "exception":
            guard value.count > 4, value.hasPrefix("EXC_"),
                  value.allSatisfy({ $0.isASCII && ($0.isUppercase || $0.isNumber || $0 == "_") }) else {
                throw CaseError.invalid("exception= needs an EXC_ name, got \(value)")
            }
            c.exceptions.append(value)
        case "touch":
            let files = value.split(separator: ",", omittingEmptySubsequences: false).map(String.init)
            guard files.allSatisfy({ !$0.isEmpty && !$0.contains("/") && $0 != "." && $0 != ".." }) else {
                throw CaseError.invalid("touch= needs file names, got \(value)")
            }
            c.touch += files
        default:
            throw CaseError.invalid("unknown option \(word)")
        }
    }

    /// Rules that span options.
    static func check(_ c: Case) throws {
        if let send = c.send, !c.pass.contains(send.signal) {
            throw CaseError.invalid("send=\(send.signal.name) needs pass=\(send.signal.name): the oracle compares at a breakpoint")
        }
    }

    /// The cases to run for the positional arguments: every case (none), a fixture's (one),
    /// or a marker's (two). `nil` when the table has none for them.
    static func select(_ cases: [Case], fixture: String, marker: String) -> [Case]? {
        let picked = cases.filter { (fixture.isEmpty || $0.fixture == fixture) && (marker.isEmpty || $0.marker == marker) }
        return picked.isEmpty ? nil : picked
    }

    // MARK: - lldb steps for a case (pure)

    /// `script exec("...")` running `python` (newlines and quotes escaped onto one line).
    static func scriptCommand(_ python: String) -> String {
        "script exec(\"" + python.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\n", with: "\\n").replacingOccurrences(of: "\"", with: "\\\"") + "\")"
    }

    /// Python that runs the program and continues past each expected Mach exception stop
    /// (rule `exception-continue`), printing `ORACLE-CONTINUE|<name>` for each (`parseLLDB`
    /// checks them). Batch lldb treats an exception stop after `-o run` as a crash and runs
    /// only the `-k` commands, so the run happens inside `script`.
    static func lldbRunScript(exceptions: [String]) -> String {
        [
            "import re",
            "lldb.debugger.SetAsync(False)",
            "lldb.debugger.HandleCommand('run')",
            "p = lldb.debugger.GetSelectedTarget().GetProcess()",
            "for n in [" + exceptions.map { "'\($0)'" }.joined(separator: ", ") + "]:",
            "  if p.GetState() != lldb.eStateStopped: break",
            "  if not [t for t in p if t.GetStopReason() == lldb.eStopReasonException"
                + " and re.match(r'[^ ,(]*', t.GetStopDescription(256) or '').group(0) == n]: break",
            "  print('ORACLE-CONTINUE|' + n)",
            "  p.Continue()",
        ].joined(separator: "\n")
    }

    // MARK: - Outside signals (system)

    /// Sends `send.signal` once to the first process running from `dir` that has used
    /// `send.cpuMillis` ms of CPU (rule `signal-send`), polling until `finish`.
    final class SignalSender {
        private let send: Send
        private let dir: String
        private let lock = NSLock()
        private var stopping = false
        private var sentTo: pid_t?
        private let finished = DispatchSemaphore(value: 0)

        init(_ send: Send, dir: String) {
            self.send = send
            self.dir = dir
        }

        func start() {
            let thread = Thread { [self] in
                defer { finished.signal() }
                var timebase = mach_timebase_info_data_t()
                mach_timebase_info(&timebase)
                // cpuMillis <= maxSendMillis (parser), so this cannot overflow.
                let threshold = send.cpuMillis * 1_000_000
                while !lock.withLock({ stopping }) {
                    for (pid, path) in Reap.processes() where Reap.matches(path: path, prefix: dir) {
                        var info = rusage_info_v0()
                        let rc = withUnsafeMutablePointer(to: &info) {
                            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                                proc_pid_rusage(pid, RUSAGE_INFO_V0, $0)
                            }
                        }
                        guard rc == 0 else { continue }
                        let cpu = Bench.nanos(ticks: info.ri_user_time + info.ri_system_time,
                                              numer: timebase.numer, denom: timebase.denom)
                        guard cpu >= threshold, let seen = Watch.info(pid) else { continue }
                        // The pid may have been reused since the listing: send only to the same
                        // process (start time and path) as it is just before the kill.
                        guard seen.path == path, let now = Watch.info(pid), now.start == seen.start,
                              now.path == seen.path else { continue }
                        if kill(pid, send.signal.number) == 0 {
                            lock.withLock { sentTo = pid }
                            return
                        }
                    }
                    usleep(20_000)
                }
            }
            thread.start()
        }

        /// Stops polling; returns the pid the signal went to, if it was sent.
        func finish() -> pid_t? {
            lock.withLock { stopping = true }
            finished.wait()
            return lock.withLock { sentTo }
        }
    }
}
