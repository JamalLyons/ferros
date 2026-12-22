// `ferros-dev bench-agents`: measure what N agents running the test loop at once cost.
//
// Creates N detached worktrees of HEAD in a temporary directory, seeds each `target/` with an
// APFS clone of this worktree's, and runs the loop once in each, one after another, to warm
// it. Then, `--runs` times, every worktree runs the loop at the same moment: touch a crate's
// root source file, `just test`, `just test-integration`.
//
// Per phase: wall time, and user + system CPU from wait4 on `just`, which covers every
// descendant that was waited for (cargo, rustc, linkers, nextest, the tests). Work done by a
// process outside that tree (a compiler-cache server) is not counted. Test failures come from
// the JUnit report of nextest's `ci` profile, which the phases run under.
//
// While the loops run, the process table is sampled every `sampleInterval`: `rustc` processes
// are attributed to a worktree by session (each phase gets its own), fixtures by executable
// path. Load average, swap and free memory are the whole machine's; a worktree's row shows
// their extremes while that worktree's loop was running.
//
// Cleanup, on every way out including SIGINT, SIGQUIT, SIGTERM and SIGHUP: SIGKILL the running phases'
// sessions and everything executing from the temporary directory, then remove exactly the
// worktrees created here. It never runs `git worktree prune`, which would also drop other
// worktrees whose directory is only missing for now (an unmounted volume).
//
// Everything runs on one thread: `drive` polls the phases and samples in the same loop.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let benchAgents = Command(
        name: "bench-agents", summary: "measure CPU, wall time and load of N worktrees running the test loop at once",
        run: BenchAgents.main)
}

/// The last SIGINT, SIGQUIT, SIGTERM or SIGHUP received; 0 when none. Written by the signal handler.
private var receivedSignal: sig_atomic_t = 0

/// Namespace for `ferros-dev bench-agents`.
enum BenchAgents {
    static let defaultRuns = 3
    static let defaultTouch = "ferros-core"
    /// The `just` recipes of one loop, in order.
    static let phases = ["test", "test-integration"]
    /// nextest's JUnit report, relative to a worktree (`profile.ci.junit` in .config/nextest.toml).
    static let junitPath = "target/nextest/ci/junit.xml"
    /// Entries of `target/` not worth cloning: scratch, editor builds, this tool's output.
    static let unseeded: Set<String> = ["tmp", "flycheck0", "rust-analyzer", "bench-agents"]
    private static let pollMicros: useconds_t = 50_000
    private static let sampleInterval: UInt64 = 250_000_000

    static let usage = """
        usage: ferros-dev bench-agents --worktrees <n> [--runs <r>] [--touch <crate>] [--out <json>]

        Creates <n> temporary worktrees of HEAD (uncommitted changes are not measured), clones
        this worktree's target/ into each, runs the loop once in each to warm it, then <r>
        times runs the loop in all of them at once: touch <crate>, `just test`,
        `just test-integration`. Prints per worktree, and for all together, the median wall
        and CPU seconds of each phase, peak concurrent rustc and fixture processes, peak load
        average, peak swap, lowest free memory, and test failures. The worktrees are removed
        afterwards, also after Ctrl-C.

        options:
          --worktrees <n>  worktrees that run the loop at the same time (required)
          --runs <r>       measured runs, after the warm-up (default \(defaultRuns))
          --touch <crate>  crate under crates/ to touch before each loop (default \(defaultTouch))
          --out <json>     result file (default <target>/bench-agents/bench-agents.json);
                           each phase's output is in <target>/bench-agents/logs/

        Run it on an otherwise idle machine; load, swap and free memory are machine-wide.

        Exit status: 0 measured (test failures are reported, not an error), 1 a phase failed
        for another reason (a build error, a failed doctest, a leaked fixture), 2 usage or setup error,
        128 + signal when interrupted.
        """

    // MARK: - Arguments (pure)

    struct Options: Equatable {
        var worktrees = 0
        var runs = BenchAgents.defaultRuns
        var touch = BenchAgents.defaultTouch
        var out: String?
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var rest = args[...]
        func value(_ flag: String, _ what: String) throws -> String {
            guard let v = rest.popFirst(), !v.isEmpty else { throw Bench.Stop.usage("\(flag) needs \(what)") }
            return v
        }
        func count(_ flag: String) throws -> Int {
            guard let n = Int(try value(flag, "a count")), n > 0 else { throw Bench.Stop.usage("\(flag) needs a positive integer") }
            return n
        }
        while let arg = rest.popFirst() {
            switch arg {
            case "--worktrees": o.worktrees = try count(arg)
            case "--runs": o.runs = try count(arg)
            case "--touch":
                o.touch = try value(arg, "a crate")
                guard !o.touch.contains("/"), !o.touch.hasPrefix(".") else {
                    throw Bench.Stop.usage("--touch needs a crate name, not a path")
                }
            case "--out": o.out = try value(arg, "a file")
            case "-h", "--help", "help": throw Bench.Stop.help
            default: throw Bench.Stop.usage("unknown argument \(arg)")
            }
        }
        guard o.worktrees > 0 else { throw Bench.Stop.usage("--worktrees is required") }
        return o
    }

    /// The environment of a phase: the caller's, without variables that would point it at
    /// another worktree's build or change what it runs, under nextest's `ci` profile.
    static func phaseEnvironment(_ base: [String: String]) -> [String: String] {
        var env = base
        for key in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "FERROS_BIN", "FERROS_MCP_BIN", "FERROS_FIXTURE_TOOLCHAIN_DIR",
                    "FERROS_FIXTURE_SOURCES_VERIFIED", "FERROS_VALUES_BUNDLE", "FERROS_CHECK_SKIP_BOUNDARY",
                    "VERBOSE", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            env.removeValue(forKey: key)
        }
        env["NEXTEST_PROFILE"] = "ci"
        return env
    }

    // MARK: - JUnit (pure)

    struct JUnit: Equatable {
        var tests = 0
        /// `<suite> <test>` of each test case with a failure or an error.
        var failed: [String] = []
    }

    private final class JUnitParser: NSObject, XMLParserDelegate {
        var result = JUnit()
        private var suite = ""
        private var test = ""
        private var failed = false

        func parser(_: XMLParser, didStartElement name: String, namespaceURI _: String?, qualifiedName _: String?,
                    attributes: [String: String]) {
            switch name {
            case "testsuite": suite = attributes["name"] ?? "?"
            case "testcase":
                test = attributes["name"] ?? "?"
                failed = false
            case "failure", "error": failed = true
            default: break
            }
        }

        func parser(_: XMLParser, didEndElement name: String, namespaceURI _: String?, qualifiedName _: String?) {
            guard name == "testcase" else { return }
            result.tests += 1
            if failed { result.failed.append("\(suite) \(test)") }
        }
    }

    /// nil when `data` is not well-formed XML.
    static func parseJUnit(_ data: Data) -> JUnit? {
        let delegate = JUnitParser()
        let parser = XMLParser(data: data)
        parser.delegate = delegate
        return parser.parse() ? delegate.result : nil
    }

    // MARK: - Model

    /// Extremes over the samples taken while something ran.
    struct Peaks: Equatable, Codable {
        var rustc = 0
        var fixtures = 0
        /// 1-minute load average.
        var load = 0.0
        var swapBytes: UInt64 = 0
        /// Lowest seen; nil before the first sample.
        var freeBytes: UInt64?

        enum CodingKeys: String, CodingKey {
            case rustc = "peak_rustc", fixtures = "peak_fixtures", load = "peak_load", swapBytes = "peak_swap_bytes"
            case freeBytes = "min_free_bytes"
        }

        mutating func add(rustc: Int, fixtures: Int, system: SystemSample) {
            self.rustc = max(self.rustc, rustc)
            self.fixtures = max(self.fixtures, fixtures)
            load = max(load, system.load)
            swapBytes = max(swapBytes, system.swapBytes)
            freeBytes = min(freeBytes ?? .max, system.freeBytes)
        }
    }

    struct SystemSample: Equatable {
        var load: Double
        var swapBytes: UInt64
        var freeBytes: UInt64
    }

    struct Phase: Equatable, Codable {
        var name: String
        var wallSeconds: Double
        var cpuSeconds: Double
        /// `just`'s exit status, 128 + signal for a signal death.
        var status: Int32
        /// Tests in the JUnit report; nil when the phase wrote none.
        var tests: Int?
        var failed: [String]

        enum CodingKeys: String, CodingKey {
            case name, wallSeconds = "wall_s", cpuSeconds = "cpu_s", status, tests, failed
        }

        /// Why this phase is not a valid measurement; nil when it ran its tests, whether or
        /// not some failed. nextest exits 100 for failed tests; anything else (86 for a leaked
        /// fixture, 101 for a build error or a failed doctest) is reported even beside them.
        var problem: String? {
            if tests == nil { return "`just \(name)` exited \(status) without a test report" }
            if status == 0 || (status == 100 && !failed.isEmpty) { return nil }
            return "`just \(name)` exited \(status), which its \(failed.count) failed tests do not explain"
        }
    }

    /// One worktree's loop in one run.
    struct Loop: Equatable, Codable {
        /// 1-based.
        var worktree: Int
        var phases: [Phase] = []
        var peaks = Peaks()

        var wallSeconds: Double { phases.reduce(0) { $0 + $1.wallSeconds } }
        var cpuSeconds: Double { phases.reduce(0) { $0 + $1.cpuSeconds } }
        var failures: Int { phases.reduce(0) { $0 + $1.failed.count } }
        func phase(_ name: String) -> Phase? { phases.first { $0.name == name } }
    }

    /// Every worktree's loop in one run, and the extremes over all of them together.
    struct Run: Equatable, Codable {
        var loops: [Loop]
        var peaks: Peaks
    }

    /// Medians over the runs for one worktree, or for all of them together: then a wall time
    /// is the slowest worktree's and CPU and failures are sums.
    struct Row: Equatable, Codable {
        var worktree: String
        /// Keyed by phase name, plus `loop` for the whole loop.
        var wallSeconds: [String: Bench.Stats]
        var cpuSeconds: [String: Bench.Stats]
        var rustc: Bench.Stats
        var fixtures: Bench.Stats
        var load: Bench.Stats
        var swapBytes: Bench.Stats
        var freeBytes: Bench.Stats
        /// Summed over the runs, not a median: one flake in five runs must show.
        var failures: Int

        enum CodingKeys: String, CodingKey {
            case worktree, wallSeconds = "wall_s", cpuSeconds = "cpu_s", rustc = "peak_rustc", fixtures = "peak_fixtures"
            case load = "peak_load", swapBytes = "peak_swap_bytes", freeBytes = "min_free_bytes", failures
        }
    }

    /// The JSON file.
    struct Report: Equatable, Codable {
        /// Bumped when a key is renamed or removed.
        var schema = 1
        var date: String
        var commit: String
        var worktrees: Int
        var touch: String
        var machine: Bench.Machine
        /// 1-minute load average before anything was started.
        var startLoad: Double
        var summary: [Row]
        var runs: [Run]

        enum CodingKeys: String, CodingKey {
            case schema, date, commit, worktrees, touch, machine, startLoad = "start_load", summary, runs
        }
    }

    // MARK: - Statistics (pure)

    /// One row per worktree, then `all`.
    static func summarize(_ runs: [Run]) -> [Row] {
        func row(_ name: String, _ groups: [(loops: [Loop], peaks: Peaks)]) -> Row {
            func stats(_ value: ((loops: [Loop], peaks: Peaks)) -> Double) -> Bench.Stats { Bench.stats(doubles: groups.map(value)) }
            var wall: [String: Bench.Stats] = [:]
            var cpu: [String: Bench.Stats] = [:]
            for p in phases {
                wall[p] = stats { $0.loops.map { $0.phase(p)?.wallSeconds ?? 0 }.max() ?? 0 }
                cpu[p] = stats { $0.loops.reduce(0) { $0 + ($1.phase(p)?.cpuSeconds ?? 0) } }
            }
            wall["loop"] = stats { $0.loops.map(\.wallSeconds).max() ?? 0 }
            cpu["loop"] = stats { $0.loops.reduce(0) { $0 + $1.cpuSeconds } }
            return Row(worktree: name, wallSeconds: wall, cpuSeconds: cpu,
                       rustc: stats { Double($0.peaks.rustc) }, fixtures: stats { Double($0.peaks.fixtures) },
                       load: stats { $0.peaks.load }, swapBytes: stats { Double($0.peaks.swapBytes) },
                       freeBytes: stats { Double($0.peaks.freeBytes ?? 0) },
                       failures: groups.reduce(0) { $0 + $1.loops.reduce(0) { $0 + $1.failures } })
        }
        let count = runs.first?.loops.count ?? 0
        return (0..<count).map { i in row("\(i + 1)", runs.map { ([$0.loops[i]], $0.loops[i].peaks) }) }
            + [row("all", runs.map { ($0.loops, $0.peaks) })]
    }

    /// Each failed test with how often it failed, most often first.
    static func failureCounts(_ runs: [Run]) -> [(test: String, count: Int)] {
        var counts: [String: Int] = [:]
        for name in runs.flatMap(\.loops).flatMap(\.phases).flatMap(\.failed) { counts[name, default: 0] += 1 }
        return counts.map { ($0.key, $0.value) }.sorted { ($1.count, $0.test) < ($0.count, $1.test) }
    }

    static func table(_ rows: [Row]) -> Table {
        let columns = phases + ["loop"]
        var t = Table(header: ["worktree"] + columns.map { "\($0) wall / CPU s" }
            + ["rustc", "fixtures", "load", "swap", "min free", "failures"])
        t.rightAligned = Set(1..<t.header.count)
        for r in rows {
            var cells = [Table.Cell(r.worktree)]
            for c in columns {
                cells.append(Table.Cell(String(format: "%.1f / %.1f", r.wallSeconds[c]?.median ?? 0, r.cpuSeconds[c]?.median ?? 0)))
            }
            cells += [Table.Cell(String(format: "%g", r.rustc.median)), Table.Cell(String(format: "%g", r.fixtures.median)),
                      Table.Cell(String(format: "%.1f", r.load.median)), Table.Cell(human(UInt64(r.swapBytes.median))),
                      Table.Cell(human(UInt64(r.freeBytes.median))),
                      Table.Cell("\(r.failures)", r.failures > 0 ? Term.red : { $0 })]
            t.rows.append(cells)
        }
        return t
    }

    // MARK: - System

    static func systemSample() -> SystemSample {
        var load = 0.0
        getloadavg(&load, 1)
        var swap = xsw_usage()
        var size = MemoryLayout<xsw_usage>.size
        sysctlbyname("vm.swapusage", &swap, &size, nil, 0)
        return SystemSample(load: load, swapBytes: swap.xsu_used, freeBytes: freeMemory())
    }

    /// Physical memory not used by applications, the kernel or the compressor (Activity
    /// Monitor's "Memory Used" subtracted from the total), so cached files count as free.
    private static func freeMemory() -> UInt64 {
        var vm = vm_statistics64()
        var count = mach_msg_type_number_t(MemoryLayout<vm_statistics64>.size / MemoryLayout<integer_t>.size)
        let host = mach_host_self()
        defer { mach_port_deallocate(mach_task_self_, host) }
        let rc = withUnsafeMutablePointer(to: &vm) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { host_statistics64(host, HOST_VM_INFO64, $0, &count) }
        }
        guard rc == KERN_SUCCESS else { return 0 }
        let app = UInt64(vm.internal_page_count) - min(UInt64(vm.internal_page_count), UInt64(vm.purgeable_count))
        let used = (app + UInt64(vm.wire_count) + UInt64(vm.compressor_page_count)) * UInt64(vm_kernel_page_size)
        let total = ProcessInfo.processInfo.physicalMemory
        return total - min(total, used)
    }

    static func seconds(_ t: timeval) -> Double { Double(t.tv_sec) + Double(t.tv_usec) / 1_000_000 }

    struct Interrupted: Error { let signal: Int32 }

    private static func checkInterrupt() throws {
        if receivedSignal != 0 { throw Interrupted(signal: Int32(receivedSignal)) }
    }

    /// What `measure` needs besides the options; tests replace the phase command.
    struct Setting {
        /// The worktree whose HEAD and `target/` are measured.
        var repo: String
        /// Cloned into each worktree's `target/`; skipped when missing.
        var seed: String
        var logs: String
        /// The command for a phase, run by `/bin/sh` in the worktree.
        var command: (String) -> String = { "exec just \($0)" }
    }

    /// The temporary worktrees and the phases running in them.
    final class Fleet {
        let setting: Setting
        /// Canonical, as the process table reports paths.
        let root: String
        private(set) var worktrees: [String] = []
        /// Running phases, by worktree index. Each is its session's leader and not yet
        /// reaped, so its pid cannot name another session.
        private var running: [Int: (pid: pid_t, phase: Int, started: UInt64)] = [:]

        init(_ setting: Setting) throws {
            self.setting = setting
            let dir = NSTemporaryDirectory() + "ferros-bench-agents-\(getpid())-\(UInt32.random(in: 0...UInt32.max))"
            do {
                try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
                try FileManager.default.createDirectory(atPath: setting.logs, withIntermediateDirectories: true)
            } catch { throw Fixtures.Setup(message: "create \(dir): \(error.localizedDescription)") }
            root = Reap.canonical(dir)
        }

        func addWorktree() throws {
            let path = "\(root)/wt\(worktrees.count + 1)"
            // Listed before it exists, so a half-made one is cleaned up too.
            worktrees.append(path)
            let added = git(setting.repo, "worktree", "add", "--quiet", "--detach", path, "HEAD")
            try checkInterrupt()
            guard added.ok else { throw Fixtures.Setup(message: "git worktree add \(path): \(added.stderr)") }
            guard let entries = try? FileManager.default.contentsOfDirectory(atPath: setting.seed) else { return }
            let sources = entries.filter { !unseeded.contains($0) }.map { "\(setting.seed)/\($0)" }
            guard !sources.isEmpty else { return }
            mkdir("\(path)/target", 0o755)
            // -c: clonefile; -p: Cargo compares its outputs' modification times.
            let copied = FerrosDevKit.run("/bin/cp", ["-cRp"] + sources + ["\(path)/target/"])
            try checkInterrupt()
            guard copied.ok else { throw Fixtures.Setup(message: "clone \(setting.seed): \(copied.stderr.suffix(500))") }
        }

        /// Runs the loop in the worktrees `indices` at the same time.
        func drive(_ indices: [Int], touch: String, label: String) throws -> Run {
            var loops = indices.map { Loop(worktree: $0 + 1) }
            var peaks = Peaks()
            for i in indices {
                try touchCrate(touch, in: worktrees[i])
                try start(i, phase: 0, label: label)
            }
            var lastSample: UInt64 = 0
            while !running.isEmpty {
                try checkInterrupt()
                let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
                if now - lastSample >= sampleInterval {
                    lastSample = now
                    sample(indices, &loops, &peaks)
                }
                for (slot, i) in indices.enumerated() {
                    guard let done = try finished(i) else { continue }
                    loops[slot].phases.append(done.result)
                    if done.phase + 1 < phases.count { try start(i, phase: done.phase + 1, label: label) }
                }
                usleep(pollMicros)
            }
            return Run(loops: loops, peaks: peaks)
        }

        private func sample(_ indices: [Int], _ loops: inout [Loop], _ peaks: inout Peaks) {
            var rustc = [Int](repeating: 0, count: indices.count)
            var fixtures = rustc
            for (pid, path) in Reap.processes() {
                if path.hasSuffix("/rustc") {
                    let session = getsid(pid)
                    if let slot = indices.firstIndex(where: { running[$0]?.pid == session }) { rustc[slot] += 1 }
                } else if path.hasPrefix(root),
                          let slot = indices.firstIndex(where: { Reap.matches(path: path, prefix: "\(worktrees[$0])/target") }) {
                    fixtures[slot] += 1
                }
            }
            let system = systemSample()
            for (slot, i) in indices.enumerated() where running[i] != nil {
                loops[slot].peaks.add(rustc: rustc[slot], fixtures: fixtures[slot], system: system)
            }
            peaks.add(rustc: rustc.reduce(0, +), fixtures: fixtures.reduce(0, +), system: system)
        }

        /// Starts a phase as the leader of a new session, its output going to a log file.
        private func start(_ i: Int, phase: Int, label: String) throws {
            let dir = worktrees[i]
            unlink("\(dir)/\(junitPath)")
            let log = "\(setting.logs)/\(label)-wt\(i + 1)-\(phases[phase]).log"
            var actions: posix_spawn_file_actions_t?
            posix_spawn_file_actions_init(&actions)
            defer { posix_spawn_file_actions_destroy(&actions) }
            posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
            posix_spawn_file_actions_addopen(&actions, 1, log, O_WRONLY | O_CREAT | O_TRUNC, 0o644)
            posix_spawn_file_actions_adddup2(&actions, 1, 2)
            var attr: posix_spawnattr_t?
            posix_spawnattr_init(&attr)
            defer { posix_spawnattr_destroy(&attr) }
            posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSID))
            let args = ["/bin/sh", "-c", "cd \"$1\" && \(setting.command(phases[phase]))", "sh", dir]
            var argv: [UnsafeMutablePointer<CChar>?] = args.map { strdup($0) } + [nil]
            var envp: [UnsafeMutablePointer<CChar>?] =
                phaseEnvironment(ProcessInfo.processInfo.environment).map { strdup("\($0.key)=\($0.value)") } + [nil]
            defer { (argv + envp).forEach { free($0) } }
            var pid = pid_t()
            let started = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
            let rc = posix_spawn(&pid, args[0], &actions, &attr, &argv, &envp)
            guard rc == 0 else { throw Fixtures.Setup(message: "start \(phases[phase]): \(String(cString: strerror(rc)))") }
            running[i] = (pid, phase, started)
        }

        /// The phase of worktree `i` when it has just ended, else nil.
        private func finished(_ i: Int) throws -> (phase: Int, result: Phase)? {
            guard let r = running[i] else { return nil }
            var raw: Int32 = 0
            var usage = rusage()
            let w = wait4(r.pid, &raw, WNOHANG, &usage)
            if w == 0 || (w < 0 && errno == EINTR) { return nil }
            let wall = Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - r.started) / 1e9
            running[i] = nil
            guard w == r.pid else { throw Fixtures.Setup(message: "wait4 \(r.pid): \(String(cString: strerror(errno)))") }
            let junit = FileManager.default.contents(atPath: "\(worktrees[i])/\(junitPath)").flatMap(parseJUnit)
            return (r.phase, Phase(name: phases[r.phase], wallSeconds: wall,
                                   cpuSeconds: seconds(usage.ru_utime) + seconds(usage.ru_stime),
                                   status: Watch.exitStatus(wait: raw), tests: junit?.tests, failed: junit?.failed ?? []))
        }

        /// Kills what still runs in the worktrees and removes them.
        func tearDown() {
            killAll()
            for path in worktrees {
                // A timeout gives git its own process group: a second Ctrl-C does not reach it.
                if FerrosDevKit.run("git", ["-C", setting.repo, "worktree", "remove", "--force", path], timeout: 300).ok { continue }
                // Not removable as it is (half-made): delete it, then drop git's entry for it.
                try? FileManager.default.removeItem(atPath: path)
                FerrosDevKit.run("git", ["-C", setting.repo, "worktree", "remove", "--force", path], timeout: 300)
            }
            try? FileManager.default.removeItem(atPath: root)
            let left = git(setting.repo, "worktree", "list", "--porcelain").stdout.contains("worktree \(root)/")
            if left || FileManager.default.fileExists(atPath: root) {
                warn("ferros-dev bench-agents: could not remove everything under \(root); "
                    + "run `git worktree remove --force` on what `git worktree list` shows there")
            }
        }

        private func killAll() {
            let prefix = Reap.directoryPrefix(root)
            // Repeated: a process may fork between the listing and its kill.
            for _ in 0..<200 {
                let sessions = Set(running.values.map(\.pid))
                let victims = Reap.processes().filter { $0.path.hasPrefix(prefix) || sessions.contains(getsid($0.pid)) }
                if victims.isEmpty { break }
                for v in victims { kill(v.pid, SIGKILL) }
                usleep(pollMicros)
            }
            for r in running.values {
                kill(r.pid, SIGKILL)
                var raw: Int32 = 0
                while waitpid(r.pid, &raw, 0) < 0 && errno == EINTR {}
            }
            running = [:]
        }
    }

    /// The crate's root source file, which every target of the crate depends on.
    static func rootSource(_ crate: String, in worktree: String) -> String? {
        ["lib.rs", "main.rs"].map { "\(worktree)/crates/\(crate)/src/\($0)" }.first { FileManager.default.fileExists(atPath: $0) }
    }

    private static func touchCrate(_ crate: String, in worktree: String) throws {
        guard let file = rootSource(crate, in: worktree), utimes(file, nil) == 0 else {
            throw Fixtures.Setup(message: "cannot touch crate \(crate) in \(worktree)")
        }
    }

    /// Warms the worktrees one at a time, then measures. Always removes the worktrees.
    static func measure(_ o: Options, _ setting: Setting) throws -> [Run] {
        guard rootSource(o.touch, in: setting.repo) != nil else {
            throw Fixtures.Setup(message: "no crate crates/\(o.touch) with src/lib.rs or src/main.rs")
        }
        let fleet = try Fleet(setting)
        defer {
            warn("bench-agents: removing the worktrees")
            fleet.tearDown()
        }
        warn("bench-agents: worktrees in \(fleet.root)")
        for i in 0..<o.worktrees {
            try checkInterrupt()
            warn("bench-agents: worktree \(i + 1)/\(o.worktrees): create and warm")
            try fleet.addWorktree()
            let warm = try fleet.drive([i], touch: o.touch, label: "warm").loops[0]
            if let problem = warm.phases.compactMap(\.problem).first {
                throw Bench.RunFailure(message: "warm-up of worktree \(i + 1): \(problem); see \(setting.logs)")
            }
            if warm.failures > 0 { warn("bench-agents: \(warm.failures) test failures in the warm-up (not counted)") }
        }
        var runs: [Run] = []
        for n in 1...o.runs {
            warn("bench-agents: run \(n)/\(o.runs): \(o.worktrees) at once")
            runs.append(try fleet.drive(Array(0..<o.worktrees), touch: o.touch, label: "run\(n)"))
        }
        return runs
    }

    static func main(_ args: [String]) -> Int32 {
        do {
            let o = try parse(args)
            for sig in [SIGINT, SIGQUIT, SIGTERM, SIGHUP] { signal(sig) { receivedSignal = $0 } }
            // Output into a closed pipe must not end the run before its cleanup. A handler, not
            // SIG_IGN, which the phases would inherit.
            signal(SIGPIPE) { _ in }
            return try bench(o)
        } catch Bench.Stop.help {
            print(usage)
            return 0
        } catch Bench.Stop.usage(let message) {
            warn("ferros-dev bench-agents: \(message)\n\n\(usage)")
            return 2
        } catch let e as Interrupted {
            warn("ferros-dev bench-agents: interrupted")
            return 128 + e.signal
        } catch let e as Bench.RunFailure {
            warn("ferros-dev bench-agents: \(e.message)")
            return 1
        } catch let e as Fixtures.Setup {
            warn("ferros-dev bench-agents: \(e.message)")
            return 2
        } catch {
            warn("ferros-dev bench-agents: \(error)")
            return 2
        }
    }

    /// Stands in for a signal in tests; 0 clears it.
    static func interrupt(_ signal: Int32) { receivedSignal = signal }

    private static func bench(_ o: Options) throws -> Int32 {
        let fm = FileManager.default
        let repo = try Fixtures.repoRoot()
        guard let prefix = Reap.defaultPrefix() else { throw Fixtures.Setup(message: "not inside a ferros worktree") }
        let target = String(prefix.dropLast())
        let outPath = Reap.canonical(o.out ?? "\(target)/bench-agents/bench-agents.json")
        let logs = "\(target)/bench-agents/logs"
        try? fm.removeItem(atPath: logs)
        if !git(repo, "status", "--porcelain").text.isEmpty {
            warn("bench-agents: note: uncommitted changes are not measured, only HEAD")
        }
        let commit = git(repo, "rev-parse", "--short", "HEAD").text
        let startLoad = systemSample().load
        let runs = try measure(o, Setting(repo: repo, seed: target, logs: logs))
        let report = Report(date: ISO8601DateFormatter().string(from: Date()), commit: commit, worktrees: o.worktrees,
                            touch: o.touch, machine: Bench.machine(), startLoad: startLoad, summary: summarize(runs), runs: runs)
        do {
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
            try fm.createDirectory(atPath: (outPath as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
            try (encoder.encode(report) + Data("\n".utf8)).write(to: URL(fileURLWithPath: outPath))
        } catch { throw Fixtures.Setup(message: "write \(outPath): \(error.localizedDescription)") }

        print("ferros \(commit), worktrees: \(o.worktrees), runs: \(o.runs) (medians), touched: \(o.touch), \(report.machine.display)")
        print("load average before the start: \(String(format: "%.1f", startLoad))")
        print(table(report.summary).render())
        for f in failureCounts(runs) { print("failed \(f.count)x: \(f.test)") }
        var status: Int32 = 0
        for (n, run) in runs.enumerated() {
            for loop in run.loops {
                for problem in loop.phases.compactMap(\.problem) {
                    status = 1
                    warn("ferros-dev bench-agents: run \(n + 1), worktree \(loop.worktree): \(problem); see \(logs)")
                }
            }
        }
        print("wrote \(outPath); logs in \(logs)")
        return status
    }
}
