// `ferros-dev test-times`: which tests cost CPU, and which only wait.
//
// Runs `just test` and `just test-integration` with itself as the Cargo target runner
// (`--record`). For each test nextest starts, the recorder starts the test as Cargo's usual
// runner would, waits for it with wait4 and writes one JSON record: wall time, and the user +
// system time of the test process and every descendant that was waited for (`ferros`, the
// fixtures). A process nobody waited for is missing. Nextest names the test in
// NEXTEST_BINARY_ID and NEXTEST_TEST_NAME; an executable run without them (a doctest, a
// `--list` call) is started without being recorded.
//
// "Waiting" is wall time minus CPU time, never below zero: sleeps, timeouts, settle windows
// and waiting for the debuggee, but also time spent runnable without a core. A test that uses
// several cores at once can hide waiting behind its CPU time.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let testTimes = Command(
        name: "test-times", summary: "list the tests that use the most CPU and the ones that wait longest",
        run: TestTimes.main)
}

/// Namespace for `ferros-dev test-times`.
enum TestTimes {
    /// The directory the recorder writes to.
    static let recordsVariable = "FERROS_TEST_TIMES_DIR"
    static let runnerVariable = "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER"
    static let suites = ["test", "test-integration"]

    static let usage = """
        usage: ferros-dev test-times [--suite <recipe>] [--filter <filterset>] [--runs <r>] [--top <n>] [--out <json>]

        Runs `just test` (without doctests) and `just test-integration`, one after the other,
        and records each test's wall time and CPU time (user + system, with the ferros and
        fixture processes it started and waited for). Prints the areas that use the most CPU,
        the <n> tests that use the most CPU and the <n> that wait longest (wall minus CPU).

        options:
          --suite <recipe>      only `test` or only `test-integration`
          --filter <filterset>  nextest filterset (default all(): every test)
          --runs <r>            runs of each suite; times are medians (default 1)
          --top <n>             tests per list (default 50)
          --out <json>          every test's times (default <target>/test-times/test-times.json)

        Run it on an otherwise idle machine: under load, waiting includes time spent queued
        for a core.

        Exit status: 0 measured (test failures are reported, not an error), 1 a suite failed
        for another reason (a build error, a leaked fixture) or no test ran, 2 usage or
        setup error.
        """

    // MARK: - Arguments (pure)

    struct Options: Equatable {
        var suites = TestTimes.suites
        var filter = "all()"
        var runs = 1
        var top = 50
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
            case "--suite":
                let suite = try value(arg, "a recipe")
                guard suites.contains(suite) else { throw Bench.Stop.usage("--suite is \(suites.joined(separator: " or "))") }
                o.suites = [suite]
            case "--filter": o.filter = try value(arg, "a filterset")
            case "--runs": o.runs = try count(arg)
            case "--top": o.top = try count(arg)
            case "--out": o.out = try value(arg, "a file")
            case "-h", "--help", "help": throw Bench.Stop.help
            default: throw Bench.Stop.usage("unknown argument \(arg)")
            }
        }
        return o
    }

    // MARK: - Model

    /// One test process, as the recorder writes it.
    struct Record: Equatable, Codable {
        var binary: String
        var test: String
        var wallSeconds: Double
        var cpuSeconds: Double
        /// The test's exit status, 128 + signal for a signal death.
        var status: Int32

        enum CodingKeys: String, CodingKey {
            case binary, test, wallSeconds = "wall_s", cpuSeconds = "cpu_s", status
        }
    }

    /// One test's medians over the runs.
    struct Test: Equatable, Codable {
        var suite: String
        var binary: String
        var test: String
        var wallSeconds: Double
        var cpuSeconds: Double
        /// Median of each run's wall minus CPU, not the difference of the medians.
        var waitSeconds: Double
        /// Runs in which it failed.
        var failures: Int

        enum CodingKeys: String, CodingKey {
            case suite, binary, test, wallSeconds = "wall_s", cpuSeconds = "cpu_s", waitSeconds = "wait_s", failures
        }

        /// The binary and the test's first module: `ferros-tests::native tui`.
        var area: String {
            let parts = test.components(separatedBy: "::")
            return parts.count > 1 ? "\(binary) \(parts[0])" : binary
        }
    }

    struct Area: Equatable {
        var name: String
        var tests = 0
        var cpuSeconds = 0.0
        var waitSeconds = 0.0
    }

    /// The JSON file.
    struct Report: Codable {
        /// Bumped when a key is renamed or removed.
        var schema = 1
        var date: String
        var commit: String
        var runs: Int
        var filter: String
        var machine: Bench.Machine
        /// By CPU, most first.
        var tests: [Test]
    }

    // MARK: - Statistics (pure)

    /// Groups `records` (each with its suite) by test, most CPU first.
    static func summarize(_ records: [(suite: String, record: Record)]) -> [Test] {
        Dictionary(grouping: records) { "\($0.suite)\n\($0.record.binary)\n\($0.record.test)" }.values.map { group in
            let r = group.map(\.record)
            return Test(suite: group[0].suite, binary: r[0].binary, test: r[0].test,
                        wallSeconds: Bench.stats(doubles: r.map(\.wallSeconds)).median,
                        cpuSeconds: Bench.stats(doubles: r.map(\.cpuSeconds)).median,
                        waitSeconds: Bench.stats(doubles: r.map { max(0, $0.wallSeconds - $0.cpuSeconds) }).median,
                        failures: r.filter { $0.status != 0 }.count)
        }.sorted { ($1.cpuSeconds, $0.binary, $0.test) < ($0.cpuSeconds, $1.binary, $1.test) }
    }

    /// Per-area sums, most CPU first.
    static func areas(_ tests: [Test]) -> [Area] {
        var byName: [String: Area] = [:]
        for t in tests {
            var a = byName[t.area] ?? Area(name: t.area)
            a.tests += 1
            a.cpuSeconds += t.cpuSeconds
            a.waitSeconds += t.waitSeconds
            byName[t.area] = a
        }
        return byName.values.sorted { ($1.cpuSeconds, $0.name) < ($0.cpuSeconds, $1.name) }
    }

    private static func format(_ s: Double) -> Table.Cell { Table.Cell(String(format: "%.2f", s)) }

    static func table(_ tests: [Test]) -> Table {
        var t = Table(header: ["#", "test", "CPU s", "wait s", "wall s"])
        t.rightAligned = [0, 2, 3, 4]
        for (n, test) in tests.enumerated() {
            t.rows.append([Table.Cell("\(n + 1)"), Table.Cell("\(test.binary) \(test.test)"),
                           format(test.cpuSeconds), format(test.waitSeconds), format(test.wallSeconds)])
        }
        return t
    }

    static func table(_ areas: [Area]) -> Table {
        var t = Table(header: ["area", "tests", "CPU s", "wait s"])
        t.rightAligned = [1, 2, 3]
        for a in areas {
            t.rows.append([Table.Cell(a.name), Table.Cell("\(a.tests)"), format(a.cpuSeconds), format(a.waitSeconds)])
        }
        return t
    }

    static func render(_ tests: [Test], top: Int) -> String {
        func share(_ n: Int, of all: [Double]) -> String {
            let total = all.reduce(0, +)
            let part = all.sorted(by: >).prefix(n).reduce(0, +)
            return String(format: "%.0f%% of %.1f s", total > 0 ? 100 * part / total : 0, total)
        }
        let areas = areas(tests)
        let waiting = tests.sorted { ($1.waitSeconds, $0.binary, $0.test) < ($0.waitSeconds, $1.binary, $1.test) }
        return """
            Areas by CPU, \(min(20, areas.count)) of \(areas.count):
            \(table(Array(areas.prefix(20))).render())

            Tests by CPU, \(min(top, tests.count)) of \(tests.count) (\(share(top, of: tests.map(\.cpuSeconds)))):
            \(table(Array(tests.prefix(top))).render())

            Tests by waiting, \(min(top, tests.count)) of \(tests.count) (\(share(top, of: tests.map(\.waitSeconds)))):
            \(table(Array(waiting.prefix(top))).render())
            """
    }

    // MARK: - Recorder

    /// Runs `command` (inherited stdio, same process group) and waits for it. nil when it
    /// could not be started.
    static func time(_ command: [String]) -> (wall: Double, cpu: Double, status: Int32)? {
        // A handler, not SIG_IGN, which the test would inherit. nextest signals the whole
        // process group, so the test gets the signal too, and its record is still written.
        for sig in [SIGINT, SIGQUIT, SIGTERM, SIGHUP] { signal(sig) { _ in } }
        var argv: [UnsafeMutablePointer<CChar>?] = command.map { strdup($0) } + [nil]
        defer { argv.forEach { free($0) } }
        var pid = pid_t()
        let started = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        guard posix_spawn(&pid, command[0], nil, nil, &argv, environ) == 0 else { return nil }
        var raw: Int32 = 0
        var usage = rusage()
        while wait4(pid, &raw, 0, &usage) < 0 { if errno != EINTR { return nil } }
        let wall = Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - started) / 1e9
        return (wall, BenchAgents.seconds(usage.ru_utime) + BenchAgents.seconds(usage.ru_stime), Watch.exitStatus(wait: raw))
    }

    /// `test-times --record <executable> [args...]`: the Cargo target runner of a measured run.
    static func record(_ args: [String], environment env: [String: String] = ProcessInfo.processInfo.environment) -> Int32 {
        guard let dir = env[recordsVariable], !args.isEmpty else {
            warn("ferros-dev test-times: --record is for its own test runs")
            return 2
        }
        guard let binary = env["NEXTEST_BINARY_ID"], let test = env["NEXTEST_TEST_NAME"] else {
            return Runner.main(args)
        }
        var command = args
        if env["FERROS_RUNNER_SKIP"] != "1" {
            guard let me = Runner.currentExecutablePath() else {
                warn("ferros-dev test-times: cannot find my own executable")
                return 2
            }
            command = [me, "runner"] + args
        }
        guard let t = time(command) else {
            warn("ferros-dev test-times: cannot run \(command[0]): \(String(cString: strerror(errno)))")
            return 126
        }
        let record = Record(binary: binary, test: test, wallSeconds: t.wall, cpuSeconds: t.cpu, status: t.status)
        do {
            try JSONEncoder().encode(record).write(to: URL(fileURLWithPath: "\(dir)/\(getpid())-\(UUID().uuidString).json"))
        } catch { warn("ferros-dev test-times: cannot record \(test): \(error.localizedDescription)") }
        return t.status
    }

    static func readRecords(_ dir: String) throws -> [Record] {
        try FileManager.default.contentsOfDirectory(atPath: dir).filter { $0.hasSuffix(".json") }.map {
            try JSONDecoder().decode(Record.self, from: Data(contentsOf: URL(fileURLWithPath: "\(dir)/\($0)")))
        }
    }

    // MARK: - Command

    static func main(_ args: [String]) -> Int32 {
        if args.first == "--record" { return record(Array(args.dropFirst())) }
        do {
            return try measure(try parse(args))
        } catch Bench.Stop.help {
            print(usage)
            return 0
        } catch Bench.Stop.usage(let message) {
            warn("ferros-dev test-times: \(message)\n\n\(usage)")
            return 2
        } catch let e as Fixtures.Setup {
            warn("ferros-dev test-times: \(e.message)")
            return 2
        } catch {
            warn("ferros-dev test-times: \(error)")
            return 2
        }
    }

    private static func measure(_ o: Options) throws -> Int32 {
        let fm = FileManager.default
        let repo = try Fixtures.repoRoot()
        guard let prefix = Reap.defaultPrefix() else { throw Fixtures.Setup(message: "not inside a ferros worktree") }
        guard let me = Runner.currentExecutablePath() else { throw Fixtures.Setup(message: "cannot find my own executable") }
        // Cargo splits the variable at spaces and has no way to quote them.
        guard !me.contains(" ") else { throw Fixtures.Setup(message: "cannot measure in a directory with a space in its path: \(me)") }
        let dir = "\(prefix)test-times"
        let outPath = Reap.canonical(o.out ?? "\(dir)/test-times.json")
        setenv(runnerVariable, "\(me) test-times --record", 1)

        var status: Int32 = 0
        var all: [(suite: String, record: Record)] = []
        for run in 1...o.runs {
            for suite in o.suites {
                warn("test-times: run \(run)/\(o.runs): just \(suite)")
                let records = "\(dir)/records"
                do {
                    try? fm.removeItem(atPath: records)
                    try fm.createDirectory(atPath: records, withIntermediateDirectories: true)
                } catch { throw Fixtures.Setup(message: "create \(records): \(error.localizedDescription)") }
                setenv(recordsVariable, records, 1)
                let out = FerrosDevKit.run("just", ["--justfile", "\(repo)/JustFile", suite, o.filter])
                let found = try readRecords(records)
                all += found.map { (suite, $0) }
                let failed = found.filter { $0.status != 0 }.map(\.test)
                // nextest exits 100 for failed tests.
                if out.status != 0 && !(out.status == 100 && !failed.isEmpty) {
                    status = 1
                    warn("ferros-dev test-times: `just \(suite)` exited \(out.status):\n\(out.stdout.suffix(2000))\(out.stderr.suffix(4000))")
                }
                for test in failed.sorted() { warn("ferros-dev test-times: failed: \(test)") }
            }
        }
        guard !all.isEmpty else {
            warn("ferros-dev test-times: no test ran")
            return max(status, 1)
        }
        let report = Report(date: ISO8601DateFormatter().string(from: Date()), commit: git(repo, "rev-parse", "--short", "HEAD").text,
                            runs: o.runs, filter: o.filter, machine: Bench.machine(), tests: summarize(all))
        do {
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
            try fm.createDirectory(atPath: (outPath as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
            try (encoder.encode(report) + Data("\n".utf8)).write(to: URL(fileURLWithPath: outPath))
        } catch { throw Fixtures.Setup(message: "write \(outPath): \(error.localizedDescription)") }
        print("ferros \(report.commit), runs: \(o.runs), \(report.machine.display)\n")
        print(render(report.tests, top: o.top))
        print("wrote \(outPath)")
        return status
    }
}
