// `ferros-dev bench`: measure ferros's own resource use on fixed fixture scenarios.
//
// Each scenario runs `ferros launch --json -c ...` non-interactively on a ferros-tests
// fixture (launch to a breakpoint, a backtrace at a marker, a few source-line steps). The
// ferros process, not the fixture, is sampled: it is spawned with posix_spawn (FerrosDevKit
// `run`), and once it has exited but before it is reaped (`waitid(WNOWAIT)`), proc_pid_rusage
// (RUSAGE_INFO_V4) gives its lifetime peak physical footprint and its user + system CPU time
// (Mach absolute time units, converted with mach_timebase_info); wait4 then gives its peak
// RSS (`ru_maxrss`). Wall time runs from the spawn to the exit. Every scenario runs once
// untimed (warm-up), then `--runs` times; the median, minimum and maximum of each metric are
// reported.
//
// The result is written as JSON (`--out`, default <target>/bench/bench.json) with the machine
// (model, CPU, CPU count, memory, macOS version) and compared against the checked-in baseline
// tools/ferros-dev/baselines/bench.json (same format): a median more than `--tolerance`
// percent (default 25) and more than a small absolute floor (`Metric.floor`) above the
// baseline's is a regression. `--update-baseline` writes this run as the new baseline, and
// refuses (exit 2) when a tracked file other than the baseline has uncommitted changes, or
// `git status` fails, both before running and again before writing; `--allow-dirty`
// overrides that and records the commit as `<sha>+dirty`.
//
// Regressions are warnings, not failures: the exit status is 0 whether or not one was
// flagged (2 for a usage or setup error, 1 when a scenario's ferros run failed). Under
// GitHub Actions (`GITHUB_ACTIONS=true`) each regression is also printed as a `::warning`
// annotation. Hosted runners are noisy and are not the baseline's machine.
//
// Statistics, comparison, JSON and the table are pure (BenchTests); fixtures and the signed
// ferros copy are resolved by Fixtures.swift, as `oracle` resolves them.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let bench = Command(
        name: "bench", summary: "measure ferros's peak memory, CPU and wall time on fixture scenarios vs a baseline",
        run: Bench.main)
}

/// Namespace for `ferros-dev bench`.
enum Bench {
    static let defaultRuns = 5
    static let defaultTolerance = 25.0
    static let defaultTimeout = 60.0
    /// Relative to the repository root.
    static let defaultBaseline = "tools/ferros-dev/baselines/bench.json"

    static var usage: String {
        let list = scenarios.map { "  \($0.name.padding(toLength: 22, withPad: " ", startingAt: 0))\($0.summary)" }
            .joined(separator: "\n")
        return """
            usage: ferros-dev bench [--release | --debug] [--runs <n>] [--out <file>] [--baseline <file>]
                                    [--update-baseline [--allow-dirty]] [--tolerance <pct>]
                                    [--ferros <bin>] [--timeout <s>]

            Runs ferros non-interactively (`ferros launch --json -c ...`) through fixed
            ferros-tests fixture scenarios and samples the ferros process (not the fixture):
            peak RSS (wait4 ru_maxrss), peak physical footprint and user + system CPU time
            (proc_pid_rusage RUSAGE_INFO_V4, read before the process is reaped), and wall time.
            Each scenario runs once untimed, then <n> times; prints median and [min-max] per
            metric, writes JSON, and compares medians with the baseline. Build fixtures first
            with `cargo build -p ferros-fixtures && cargo nextest run -p ferros-tests --no-run` (`just bench` does).

            scenarios:
            \(list)

            options:
              --release          benchmark a release build (`cargo build --release -p ferros`, default)
              --debug            benchmark a debug build (`cargo build -p ferros`, or `$FERROS_BIN`)
              --runs <n>         timed runs per scenario (default \(defaultRuns))
              --out <file>       JSON result (default <cargo target dir>/bench/bench.json)
              --baseline <file>  baseline to compare with (default \(defaultBaseline))
              --update-baseline  write this run's result to the baseline file; refused (exit 2)
                                 when a tracked file other than the baseline has uncommitted
                                 changes or `git status` fails, checked before running and
                                 again before writing, so the baseline names the commit it measured
              --allow-dirty      with --update-baseline, write it from a dirty tree anyway
                                 (its commit is recorded as <sha>+dirty)
              --tolerance <pct>  a median more than <pct>% above the baseline's (and above
                                 the metric's absolute floor) is a regression (default \(Int(defaultTolerance)))
              --ferros <bin>     ferros binary signed with the debugger entitlement (overrides
                                 the built binary for the selected profile)
              --timeout <s>      seconds one ferros run may take (default \(Int(defaultTimeout)))

            Regressions are warnings: printed in the table, as `::warning` annotations when
            GITHUB_ACTIONS=true and the baseline matches this machine and profile, and never
            change the exit status.
            Absolute floors: \(Metric.allCases.map { "\($0.label) \($0.format(Double($0.floor)))" }.joined(separator: ", ")).

            Exit status: 0 measured (regressions or not), 1 a ferros run failed, 2 usage or
            setup error.
            """
    }

    // MARK: - Scenarios

    /// One fixed ferros session on a fixture, stopped first at `marker`.
    struct Scenario: Equatable {
        let name: String
        let summary: String
        let fixture: String
        let marker: String
        /// Commands after `break <file>:<line>`; `kill` ends every session.
        let commands: [String]
        var programArgs: [String] = []
    }

    static let scenarios: [Scenario] = [
        Scenario(name: "launch-to-breakpoint", summary: "nested_calls: break at in_c, continue, kill",
                 fixture: "nested_calls", marker: "in_c", commands: ["continue", "kill"]),
        Scenario(name: "backtrace", summary: "nested_calls: stop at in_c, backtrace, locals, images, kill",
                 fixture: "nested_calls", marker: "in_c", commands: ["continue", "backtrace", "locals", "images", "kill"]),
        // Steps stay in user code: `step` enters level_a, `next` reaches call_b, `step` enters
        // level_b, `finish` returns to level_a. A `finish` from `main` would run the process to
        // exit, since a step that returns into filtered std code runs on to user code (#1000).
        Scenario(name: "step", summary: "nested_calls: stop at call_a, step, next, step, finish, next, kill",
                 fixture: "nested_calls", marker: "call_a",
                 commands: ["continue", "step", "next", "step", "finish", "next", "kill"]),
        Scenario(name: "dwarf-load", summary: "values_paths: load large DWARF bundle, stop at inspect, kill",
                 fixture: "values_paths", marker: "inspect", commands: ["continue", "kill"]),
        Scenario(name: "deep-backtrace", summary: "recursion(60): stop at bottom, unwind 60+ frames, kill",
                 fixture: "recursion", marker: "bottom", commands: ["continue", "backtrace", "kill"],
                 programArgs: ["60"]),
        Scenario(name: "value-formatting", summary: "values_maps: stop at inspect, format HashMap/BTreeMap locals, kill",
                 fixture: "values_maps", marker: "inspect", commands: ["continue", "locals", "kill"]),
        Scenario(name: "images-uuid",
                 summary: "recursion(60): stop at bottom, cold+warm images UUID cache, deep backtrace, kill",
                 fixture: "recursion", marker: "bottom",
                 commands: ["continue", "images", "images", "images", "backtrace", "kill"],
                 programArgs: ["60"]),
    ]

    static func ferrosArgs(_ s: Scenario, file: String, line: Int, program: String) -> [String] {
        var args = ["launch", "--json", "-c", "break \(file):\(line)"]
        for c in s.commands { args += ["-c", c] }
        return args + [program] + (s.programArgs.isEmpty ? [] : ["--"] + s.programArgs)
    }

    /// nil when ferros's JSON lines show the session ran as planned: no error line, the
    /// first `continue` stopped at the breakpoint, and `kill` answered. Otherwise why not.
    static func checkOutput(_ output: String) -> String? {
        var stoppedAtBreakpoint = false
        var killed = false
        var sawContinue = false
        for line in output.split(separator: "\n") where !line.trimmingCharacters(in: .whitespaces).isEmpty {
            guard let obj = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] else {
                return "ferros printed a line that is not a JSON object: \(line.prefix(200))"
            }
            let command = obj["command"] as? String
            if obj["kind"] as? String == "error" {
                let error = obj["error"] as? [String: Any]
                return "ferros `\(command ?? "?")` failed: \(error?["code"] ?? "?"): \(error?["message"] ?? "?")"
            }
            guard obj["kind"] as? String == "response" else { continue }
            if command == "continue" && !sawContinue {
                sawContinue = true
                let reason = (obj["data"] as? [String: Any])?["reason"] as? String
                guard reason == "breakpoint" else {
                    return "ferros did not stop at the breakpoint (stop reason: \(reason ?? "?"))"
                }
                stoppedAtBreakpoint = true
            }
            if command == "kill" { killed = true }
        }
        if !stoppedAtBreakpoint { return "ferros never reported the breakpoint stop" }
        if !killed { return "ferros never answered `kill`" }
        return nil
    }

    // MARK: - Arguments

    struct Options: Equatable {
        var release = true
        var runs = Bench.defaultRuns
        var out: String?
        var baseline: String?
        var updateBaseline = false
        var allowDirty = false
        var tolerance = Bench.defaultTolerance
        var ferros: String?
        var timeout = Bench.defaultTimeout

        var profile: String { release ? "release" : "debug" }
    }

    enum Stop: Error, Equatable {
        case help
        case usage(String)
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var rest = args[...]
        func value(_ flag: String, _ what: String) throws -> String {
            guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("\(flag) needs \(what)") }
            return v
        }
        while let arg = rest.popFirst() {
            switch arg {
            case "--release": o.release = true
            case "--debug": o.release = false
            case "--runs":
                guard let n = Int(try value(arg, "a count")), n > 0 else { throw Stop.usage("--runs needs a positive integer") }
                o.runs = n
            case "--out": o.out = try value(arg, "a file")
            case "--baseline": o.baseline = try value(arg, "a file")
            case "--update-baseline": o.updateBaseline = true
            case "--allow-dirty": o.allowDirty = true
            case "--tolerance":
                guard let t = Double(try value(arg, "a percentage")), t.isFinite, t >= 0 else {
                    throw Stop.usage("--tolerance needs a non-negative percentage")
                }
                o.tolerance = t
            case "--ferros": o.ferros = try value(arg, "a path")
            case "--timeout":
                guard let t = Double(try value(arg, "seconds")), t.isFinite, t > 0 else {
                    throw Stop.usage("--timeout needs a positive number of seconds")
                }
                o.timeout = t
            case "-h", "--help", "help": throw Stop.help
            default: throw Stop.usage("unknown argument \(arg)")
            }
        }
        if o.allowDirty && !o.updateBaseline { throw Stop.usage("--allow-dirty only applies with --update-baseline") }
        return o
    }

    /// The tracked paths in `git status --porcelain --untracked-files=no` output (repository
    /// relative; a rename's new path), without `ignoring`: the baseline file, which
    /// re-recording rewrites and which is not code being measured.
    static func dirtyPaths(_ porcelain: String, ignoring: String?) -> [String] {
        porcelain.split(separator: "\n").compactMap { line -> String? in
            guard line.count > 3 else { return nil }
            var path = String(line.dropFirst(3))
            if let arrow = path.range(of: " -> ") { path = String(path[arrow.upperBound...]) }
            if path.hasPrefix("\""), path.hasSuffix("\""), path.count >= 2 { path = String(path.dropFirst().dropLast()) }
            return path == ignoring ? nil : path
        }
    }

    /// True when the tree cannot be shown to be clean: `git status` failed, or a tracked
    /// file other than `ignoring` has uncommitted changes.
    static func isDirty(statusOK: Bool, porcelain: String, ignoring: String?) -> Bool {
        !statusOK || !dirtyPaths(porcelain, ignoring: ignoring).isEmpty
    }

    /// Why `--update-baseline` must not write, or nil: a baseline written from a dirty tree
    /// would name a commit that is not the code it measured, and a failed `git status`
    /// proves nothing. `porcelain`/`stderr` are `git status --porcelain --untracked-files=no`'s.
    static func baselineRefusal(_ o: Options, statusOK: Bool, porcelain: String, stderr: String,
                                ignoring: String?) -> String? {
        guard o.updateBaseline, !o.allowDirty else { return nil }
        if !statusOK {
            return "--update-baseline cannot tell whether the tree is clean (git status failed: "
                + stderr.trimmingCharacters(in: .whitespacesAndNewlines) + "); pass --allow-dirty to write anyway"
        }
        let dirty = dirtyPaths(porcelain, ignoring: ignoring)
        guard !dirty.isEmpty else { return nil }
        return "--update-baseline needs a clean tree (commit first, or pass --allow-dirty); uncommitted:\n"
            + dirty.map { "  " + $0 }.joined(separator: "\n")
    }

    // MARK: - Model

    /// What is measured of each ferros run.
    enum Metric: String, CaseIterable, Codable {
        case rss = "rss_bytes"
        case footprint = "footprint_bytes"
        case cpu = "cpu_ns"
        case wall = "wall_ns"

        var label: String {
            switch self {
            case .rss: return "peak RSS"
            case .footprint: return "peak footprint"
            case .cpu: return "CPU"
            case .wall: return "wall"
            }
        }

        /// The smallest increase over the baseline that counts as a regression, whatever
        /// the percentage: below it, scheduler and page-cache noise dominate.
        var floor: UInt64 {
            switch self {
            case .rss, .footprint: return 1 << 20  // 1 MB
            case .cpu: return 3_000_000  // 3 ms
            case .wall: return 10_000_000  // 10 ms
            }
        }

        func format(_ value: Double) -> String {
            switch self {
            case .rss, .footprint: return String(format: "%.1f MB", value / 1_048_576)
            case .cpu, .wall: return String(format: "%.1f ms", value / 1_000_000)
            }
        }

        /// The number without a unit, for the table's [min-max].
        func bare(_ value: Double) -> String {
            switch self {
            case .rss, .footprint: return String(format: "%.1f", value / 1_048_576)
            case .cpu, .wall: return String(format: "%.1f", value / 1_000_000)
            }
        }
    }

    /// One ferros run.
    struct Sample: Equatable, Codable {
        var rssBytes: UInt64
        var footprintBytes: UInt64
        var cpuNs: UInt64
        var wallNs: UInt64

        enum CodingKeys: String, CodingKey {
            case rssBytes = "rss_bytes", footprintBytes = "footprint_bytes", cpuNs = "cpu_ns", wallNs = "wall_ns"
        }

        func value(_ m: Metric) -> UInt64 {
            switch m {
            case .rss: return rssBytes
            case .footprint: return footprintBytes
            case .cpu: return cpuNs
            case .wall: return wallNs
            }
        }
    }

    /// Median and spread of one metric over the runs.
    struct Stats: Equatable, Codable {
        var median: Double
        var min: Double
        var max: Double
    }

    struct ScenarioResult: Equatable, Codable {
        var name: String
        var summary: String
        var samples: [Sample]
        /// Keyed by `Metric.rawValue`.
        var stats: [String: Stats]

        func stats(_ m: Metric) -> Stats? { stats[m.rawValue] }
    }

    struct Machine: Equatable, Codable {
        var model: String
        var cpu: String
        var cpuCount: Int
        var memoryBytes: UInt64
        var os: String
        var arch: String

        enum CodingKeys: String, CodingKey {
            case model, cpu, cpuCount = "cpu_count", memoryBytes = "memory_bytes", os, arch
        }

        var display: String {
            "\(model), \(cpu), \(cpuCount) CPUs, \(memoryBytes >> 30) GB, \(os) \(arch)"
        }
    }

    /// The JSON file: a result and a baseline have the same shape.
    struct Report: Equatable, Codable {
        /// Bumped when a key is renamed or removed.
        var schema = 1
        var date: String
        var commit: String
        /// `release` or `debug`: the Cargo profile of the ferros binary measured.
        var profile: String
        var runs: Int
        var machine: Machine
        var scenarios: [ScenarioResult]
    }

    // MARK: - Statistics (pure)

    /// Median (mean of the middle two for an even count), minimum and maximum.
    static func stats(_ values: [UInt64]) -> Stats {
        stats(doubles: values.map { Double($0) })
    }

    static func stats(doubles values: [Double]) -> Stats {
        guard !values.isEmpty else { return Stats(median: 0, min: 0, max: 0) }
        let sorted = values.sorted()
        let mid = sorted.count / 2
        let median = sorted.count % 2 == 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
        return Stats(median: median, min: sorted.first!, max: sorted.last!)
    }

    static func result(_ s: Scenario, samples: [Sample]) -> ScenarioResult {
        var all: [String: Stats] = [:]
        for m in Metric.allCases { all[m.rawValue] = stats(samples.map { $0.value(m) }) }
        return ScenarioResult(name: s.name, summary: s.summary, samples: samples, stats: all)
    }

    /// Mach absolute time units to nanoseconds (`numer`/`denom` from mach_timebase_info),
    /// without overflowing the intermediate product; saturates at UInt64.max.
    static func nanos(ticks: UInt64, numer: UInt32, denom: UInt32) -> UInt64 {
        guard denom != 0 else { return ticks }
        let (hi, lo) = ticks.multipliedFullWidth(by: UInt64(numer))
        guard hi < UInt64(denom) else { return .max }
        return UInt64(denom).dividingFullWidth((hi, lo)).quotient
    }

    // MARK: - Comparison (pure)

    /// One metric of one scenario that got worse than the baseline allows.
    struct Regression: Equatable {
        var scenario: String
        var metric: Metric
        var baseline: Double
        var current: Double

        var percent: Double { baseline > 0 ? (current - baseline) / baseline * 100 : .infinity }
        var text: String {
            "\(scenario) \(metric.label): \(metric.format(current)) vs baseline \(metric.format(baseline)) "
                + "(+\(String(format: "%.0f", percent))%)"
        }
    }

    struct Comparison: Equatable {
        var regressions: [Regression] = []
        /// Scenarios in the result that the baseline lacks.
        var unmatched: [String] = []
    }

    /// Flags each metric whose median exceeds the baseline's by more than `tolerance`
    /// percent and by more than the metric's absolute floor.
    static func compare(_ current: Report, baseline: Report, tolerance: Double) -> Comparison {
        var c = Comparison()
        for s in current.scenarios {
            guard let base = baseline.scenarios.first(where: { $0.name == s.name }) else {
                c.unmatched.append(s.name)
                continue
            }
            for m in Metric.allCases {
                guard let now = s.stats(m), let was = base.stats(m) else { continue }
                let delta = now.median - was.median
                // Above the tolerance and the floor, and slower than every baseline run: a
                // median inside the baseline's own spread is noise, not a regression.
                if delta > was.median * tolerance / 100 && delta > Double(m.floor) && now.median > was.max {
                    c.regressions.append(Regression(scenario: s.name, metric: m, baseline: was.median, current: now.median))
                }
            }
        }
        return c
    }

    /// GitHub Actions annotations for the regressions.
    static func annotations(_ c: Comparison, tolerance: Double) -> [String] {
        c.regressions.map {
            "::warning title=ferros bench regression::\($0.text); tolerance \(String(format: "%g", tolerance))%"
        }
    }

    /// GitHub Actions annotations when `githubActions` is true and the baseline was recorded
    /// on the same machine model, CPU and build profile as `current`.
    static func ciAnnotations(_ current: Report, baseline: Report, comparison: Comparison, tolerance: Double,
                              githubActions: Bool) -> [String] {
        guard githubActions,
              baseline.machine.model == current.machine.model,
              baseline.machine.cpu == current.machine.cpu,
              baseline.profile == current.profile
        else { return [] }
        return annotations(comparison, tolerance: tolerance)
    }

    // MARK: - JSON (pure)

    static func encode(_ r: Report) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(r) + Data("\n".utf8)
    }

    static func decode(_ data: Data) throws -> Report {
        try JSONDecoder().decode(Report.self, from: data)
    }

    // MARK: - Table (pure)

    /// `12.3 MB [12.1-12.6]`.
    static func cell(_ m: Metric, _ s: Stats?) -> String {
        guard let s else { return "-" }
        return "\(m.format(s.median)) [\(m.bare(s.min))-\(m.bare(s.max))]"
    }

    static func table(_ r: Report, comparison: Comparison?) -> Table {
        var t = Table(header: ["scenario"] + Metric.allCases.map { "\($0.label) median [min-max]" } + ["vs baseline"])
        t.rightAligned = Set(1...Metric.allCases.count)
        for s in r.scenarios {
            var row = [Table.Cell(s.name)]
            let flagged = Set(comparison?.regressions.filter { $0.scenario == s.name }.map(\.metric) ?? [])
            for m in Metric.allCases {
                row.append(Table.Cell(cell(m, s.stats(m)), flagged.contains(m) ? Term.yellow : { $0 }))
            }
            let verdict: Table.Cell
            if let comparison {
                let mine = comparison.regressions.filter { $0.scenario == s.name }
                if comparison.unmatched.contains(s.name) {
                    verdict = Table.Cell("not in baseline", Term.dim)
                } else if mine.isEmpty {
                    verdict = Table.Cell("ok", Term.green)
                } else {
                    let text = mine.map { "\($0.metric.label) +\(String(format: "%.0f", $0.percent))%" }
                    verdict = Table.Cell("REGRESSION " + text.joined(separator: ", "), Term.yellow)
                }
            } else {
                verdict = Table.Cell("no baseline", Term.dim)
            }
            row.append(verdict)
            t.rows.append(row)
        }
        return t
    }

    // MARK: - System

    static func sysctlString(_ name: String) -> String? {
        var size = 0
        guard sysctlbyname(name, nil, &size, nil, 0) == 0, size > 0 else { return nil }
        var buf = [CChar](repeating: 0, count: size)
        guard sysctlbyname(name, &buf, &size, nil, 0) == 0 else { return nil }
        return String(cString: buf)
    }

    static func sysctlInt<T: FixedWidthInteger>(_ name: String, _: T.Type) -> T? {
        var value = T.zero
        var size = MemoryLayout<T>.size
        return sysctlbyname(name, &value, &size, nil, 0) == 0 ? value : nil
    }

    static func machine() -> Machine {
        let sys = Doctor.system()
        return Machine(model: sysctlString("hw.model") ?? "?", cpu: sysctlString("machdep.cpu.brand_string") ?? "?",
                       cpuCount: ProcessInfo.processInfo.processorCount,
                       memoryBytes: sysctlInt("hw.memsize", UInt64.self) ?? 0, os: sys.os, arch: sys.arch)
    }

    /// Runs ferros once and samples it before it is reaped.
    static func measure(ferros: String, args: [String], timeout: Double) -> (Output, Sample?, Int32) {
        var timebase = mach_timebase_info_data_t()
        mach_timebase_info(&timebase)
        var info = rusage_info_v4()
        var sampled = false
        var sampleErrno: Int32 = 0
        var wall: UInt64 = 0
        let start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        let out = run(ferros, args, timeout: timeout) { pid in
            wall = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start
            sampled = withUnsafeMutablePointer(to: &info) {
                $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
            } == 0
            if !sampled { sampleErrno = errno }
        }
        guard sampled else { return (out, nil, sampleErrno) }
        let cpu = nanos(ticks: info.ri_user_time + info.ri_system_time, numer: timebase.numer, denom: timebase.denom)
        return (out, Sample(rssBytes: UInt64(max(0, out.usage.ru_maxrss)), footprintBytes: info.ri_lifetime_max_phys_footprint,
                            cpuNs: cpu, wallNs: wall), 0)
    }

    struct RunFailure: Error { let message: String }

    static func main(_ args: [String]) -> Int32 {
        let o: Options
        do {
            o = try parse(args)
        } catch Stop.help {
            print(usage)
            return 0
        } catch Stop.usage(let message) {
            warn("ferros-dev bench: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        do {
            return try bench(o)
        } catch let e as Fixtures.Setup {
            warn("ferros-dev bench: \(e.message)")
            return 2
        } catch let e as RunFailure {
            warn("ferros-dev bench: \(e.message)")
            return 1
        } catch {
            warn("ferros-dev bench: \(error)")
            return 2
        }
    }

    static func bench(_ o: Options) throws -> Int32 {
        let repo = try Fixtures.repoRoot()
        // Relative paths are relative to where the tool was started.
        // In release mode, ignore $FERROS_BIN (which test recipes set to a debug binary)
        // unless --ferros was explicitly passed.
        let given = o.release ? o.ferros.map { Reap.canonical($0) } : Fixtures.givenFerros(o.ferros)
        let outGiven = o.out.map { Reap.canonical($0) }
        let baselinePath = Reap.canonical(o.baseline ?? "\(repo)/\(defaultBaseline)")
        // The baseline as `git status` names it, when it is inside this repository.
        let repoDir = Reap.directoryPrefix(Reap.canonical(repo))
        let baselineInRepo = baselinePath.hasPrefix(repoDir) ? String(baselinePath.dropFirst(repoDir.count)) : nil
        func refusal() -> String? {
            let status = git(repo, "status", "--porcelain", "--untracked-files=no")
            return baselineRefusal(o, statusOK: status.ok, porcelain: status.stdout, stderr: status.stderr,
                                   ignoring: baselineInRepo)
        }
        if let why = refusal() { throw Fixtures.Setup(message: why) }
        // cargo resolves the workspace from the current directory.
        FileManager.default.changeCurrentDirectoryPath(repo)
        let targetDir = try Fixtures.targetDirectory()
        let outPath = outGiven ?? "\(targetDir)/bench/bench.json"
        // Resolve every scenario before running any, so a missing fixture fails fast.
        var plans: [(Scenario, file: String, line: Int, built: String)] = []
        for s in scenarios {
            let (file, line) = try Fixtures.markerSource(s.fixture, marker: s.marker, repo: repo)
            plans.append((s, file, line, try Fixtures.fixtureBinary(s.fixture, targetDir: targetDir)))
        }
        let ferros = try given ?? Fixtures.signedFerros(repo: repo, release: o.release)
        var staged: [String: (dir: String, binary: String)] = [:]
        defer {
            for dir in staged.values.map(\.dir) {
                for leaked in Fixtures.cleanUp(dir) { warn("ferros-dev bench: killed leftover fixture \(leaked)") }
            }
        }
        for p in plans where staged[p.built] == nil {
            staged[p.built] = try Fixtures.stage(p.built, targetDir: targetDir, tag: "bench")
        }

        let progress = ProgressLine("bench", total: plans.count * (o.runs + 1))
        var results: [ScenarioResult] = []
        for p in plans {
            let args = ferrosArgs(p.0, file: p.file, line: p.line, program: staged[p.built]!.binary)
            var samples: [Sample] = []
            // Run 0 is the untimed warm-up (page cache, dyld closure).
            for i in 0...o.runs {
                let (out, sample, sampleErrno) = measure(ferros: ferros, args: args, timeout: o.timeout)
                progress.step(p.0.name)
                if out.timedOut {
                    progress.finish()
                    throw RunFailure(message: "\(p.0.name): ferros did not finish within \(String(format: "%g", o.timeout)) s")
                }
                if let why = checkOutput(out.stdout) ?? (out.ok ? nil : "ferros exited \(out.status)") {
                    progress.finish()
                    throw RunFailure(message: "\(p.0.name): \(why)\n--- ferros stdout ---\n\(out.stdout.suffix(2000))\n"
                        + "--- ferros stderr ---\n\(out.stderr.suffix(500))")
                }
                guard let sample else {
                    progress.finish()
                    throw RunFailure(message: "\(p.0.name): proc_pid_rusage failed: \(String(cString: strerror(sampleErrno)))")
                }
                if i > 0 { samples.append(sample) }
            }
            results.append(result(p.0, samples: samples))
        }
        progress.finish()

        let commit = git(repo, "rev-parse", "--short", "HEAD").text
        let status = git(repo, "status", "--porcelain", "--untracked-files=no")
        let dirty = isDirty(statusOK: status.ok, porcelain: status.stdout, ignoring: baselineInRepo) ? "+dirty" : ""
        let report = Report(date: ISO8601DateFormatter().string(from: Date()), commit: commit + dirty,
                            profile: o.profile, runs: o.runs, machine: machine(), scenarios: results)

        let fm = FileManager.default
        var baseline: Report?
        if let data = fm.contents(atPath: baselinePath) {
            do { baseline = try decode(data) } catch {
                warn("ferros-dev bench: cannot read baseline \(baselinePath): \(error); not comparing")
            }
        }
        let comparison = baseline.map { compare(report, baseline: $0, tolerance: o.tolerance) }

        let data = try encode(report)
        do {
            try fm.createDirectory(atPath: (outPath as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
            try data.write(to: URL(fileURLWithPath: outPath))
        } catch {
            throw Fixtures.Setup(message: "write \(outPath): \(error.localizedDescription)")
        }

        print("ferros \(report.commit) (\(report.profile)), \(o.runs) runs per scenario, \(report.machine.display)")
        print(table(report, comparison: comparison).render())
        if let baseline, let comparison {
            print("baseline: \(baselinePath) (\(baseline.commit), \(baseline.date), \(baseline.machine.display)); "
                + "tolerance \(String(format: "%g", o.tolerance))%")
            if baseline.machine.model != report.machine.model || baseline.machine.cpu != report.machine.cpu {
                print(Term.dim("note: the baseline was recorded on a different machine; compare with care"))
            }
            if baseline.profile != report.profile {
                print(Term.dim("note: the baseline was recorded with profile '\(baseline.profile)', not '\(report.profile)'; compare with care"))
            }
            for r in comparison.regressions { print(Term.yellow("regression: ") + r.text) }
            // Annotate only against a baseline from the same machine model and profile: on
            // another machine or profile the numbers differ by hardware/build, not this commit.
            let inCI = ProcessInfo.processInfo.environment["GITHUB_ACTIONS"] == "true"
            ciAnnotations(report, baseline: baseline, comparison: comparison, tolerance: o.tolerance,
                          githubActions: inCI).forEach { print($0) }
        } else if !o.updateBaseline {
            print("no baseline at \(baselinePath); create one with --update-baseline")
        }
        print("wrote \(outPath)")
        if o.updateBaseline {
            // The tree may have changed while the scenarios ran.
            if let why = refusal() { throw Fixtures.Setup(message: why + "\nbaseline left unchanged") }
            do {
                try fm.createDirectory(atPath: (baselinePath as NSString).deletingLastPathComponent,
                                       withIntermediateDirectories: true)
                try data.write(to: URL(fileURLWithPath: baselinePath))
            } catch {
                throw Fixtures.Setup(message: "write baseline \(baselinePath): \(error.localizedDescription)")
            }
            print("baseline updated: \(baselinePath)")
        }
        return 0
    }
}
