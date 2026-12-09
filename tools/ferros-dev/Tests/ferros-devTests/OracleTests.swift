@testable import ferros_dev
import XCTest

/// Marker lookup, the two parsers, normalization and comparison of `ferros-dev oracle`;
/// nothing here launches a debugger.
///
/// Samples under Tests/OracleSamples/ are real output captured with
/// `ferros-dev oracle --save <dir> <fixture> <marker>` (lldb-2103, ferros at 58fb8b0),
/// trimmed to a handful of images and with the worktree path replaced by /Users/me/ferros.
/// Their ORACLE-FRAME lines were then converted field for field to the JSON form the
/// current `Oracle.lldbScript` prints (checked against a fresh `--save` run).
/// soft_faults-after_exception.lldb.txt was captured the same way later (lldb-2103, the
/// `exception=EXC_SOFTWARE` case, #570) and needed no conversion.
/// values_basic-format_locals.{ferros.jsonl,lldb.txt} were captured with
/// `ferros-dev oracle --locals --save <dir> values_basic format_locals` (#638).
final class OracleTests: XCTestCase {
    private func sample(_ name: String) throws -> String {
        let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("OracleSamples")
        return try String(contentsOf: dir.appendingPathComponent(name), encoding: .utf8)
    }

    private func frame(_ function: String?, _ file: String? = nil, _ line: Int? = nil, inlined: Bool = false)
        -> Oracle.Frame {
        Oracle.Frame(function: function, file: file, line: line, inlined: inlined)
    }

    private func normalized(_ c: Oracle.Capture, dedupeImages: Bool = false, fired: inout Set<String>)
        -> Oracle.Capture {
        Oracle.normalize(c, canonical: { $0 }, dedupeImages: dedupeImages, fired: &fired)
    }

    // MARK: Arguments

    func testParseArguments() throws {
        let o = try Oracle.parse(["ferros-fixture-threads", "worker_body", "-v", "--timeout", "5", "--", "a", "-b"])
        XCTAssertEqual(o.fixture, "threads")
        XCTAssertEqual(o.marker, "worker_body")
        XCTAssertTrue(o.verbose)
        XCTAssertEqual(o.timeout, 5)
        XCTAssertEqual(o.programArgs, ["a", "-b"])
        XCTAssertTrue(o.adHoc)
        XCTAssertEqual(try Oracle.parse([]).fixture, "", "no fixture: every case")
        let fixtureOnly = try Oracle.parse(["threads"])
        XCTAssertEqual([fixtureOnly.fixture, fixtureOnly.marker], ["threads", ""])
        XCTAssertFalse(fixtureOnly.adHoc)
        XCTAssertEqual(try Oracle.parse(["--cases", "c.txt", "threads", "m"]).cases, "c.txt")
        XCTAssertFalse(fixtureOnly.noBuild, "fixtures are built by default")
        XCTAssertTrue(try Oracle.parse(["--no-build", "shared_lib"]).noBuild)
        XCTAssertFalse(fixtureOnly.locals, "--locals is opt-in")
        XCTAssertTrue(try Oracle.parse(["--locals", "values_basic"]).locals)
        XCTAssertThrowsError(try Oracle.parse(["a", "b", "c"]))
        XCTAssertThrowsError(try Oracle.parse(["threads", "--", "x"]), "program arguments need a marker")
        XCTAssertThrowsError(try Oracle.parse(["--pass", "SIGUSR1"]), "case options need a marker")
        XCTAssertThrowsError(try Oracle.parse(["threads", "m", "--bogus"]))
        XCTAssertThrowsError(try Oracle.parse(["threads", "m", "--timeout", "0"]))
        for bad in ["inf", "nan", "-inf", "1e999"] {
            XCTAssertThrowsError(try Oracle.parse(["threads", "m", "--timeout", bad]), bad)
        }
        XCTAssertThrowsError(try Oracle.parse(["--help"])) { XCTAssertEqual($0 as? Oracle.Stop, .help) }
    }

    /// Case options on the command line make one case, checked as a table line is.
    func testAdHocCase() throws {
        let o = try Oracle.parse(["signal_handler", "in_handler", "--pass", "USR1", "--send", "SIGUSR1@50",
                                  "--", "--interrupt"])
        XCTAssertEqual(o.caseOptions, ["pass=USR1", "send=SIGUSR1@50"])
        let c = try Oracle.adHocCase(o)
        XCTAssertEqual(c.pass.map(\.name), ["SIGUSR1"])
        XCTAssertEqual(c.send, Oracle.Send(signal: Oracle.Signal(name: "SIGUSR1", number: SIGUSR1), cpuMillis: 50))
        XCTAssertEqual(c.programArgs, ["--interrupt"])
        XCTAssertThrowsError(try Oracle.adHocCase(Oracle.parse(["f", "m", "--send", "SIGUSR1@50"])),
                             "send without pass")
        XCTAssertThrowsError(try Oracle.adHocCase(Oracle.parse(["f", "m", "--pass", "SIGINT"])), "held signal")
        // Command-line errors carry no table line number.
        XCTAssertThrowsError(try Oracle.adHocCase(Oracle.parse(["f", "m", "--pass", "SIGUSR1", "--send", "USR1@0"]))) {
            XCTAssertEqual($0 as? Oracle.Stop,
                           .usage("send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got USR1@0"))
        }
        // An option value is one value: a space in it does not start a second option.
        XCTAssertEqual(try Oracle.adHocCase(Oracle.parse(["f", "m", "--touch", "a b"])).touch, ["a b"])
        XCTAssertThrowsError(try Oracle.adHocCase(Oracle.parse(["f", "m", "--pass", "USR1", "--send", "USR1@5 pass=USR2"]))) {
            XCTAssertEqual($0 as? Oracle.Stop,
                           .usage("send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got USR1@5 pass=USR2"))
        }
    }

    func testHelpListsEveryRule() {
        for rule in Oracle.rules {
            XCTAssertTrue(Oracle.usage.contains("\n  \(rule.id)\n"), rule.id)
        }
        XCTAssertTrue(Oracle.alwaysOn.isSubset(of: Set(Oracle.rules.map(\.id))))
        // Named once in the "never printed" note and once in the rule list.
        for id in Oracle.alwaysOn { XCTAssertEqual(Oracle.usage.components(separatedBy: id).count, 3, id) }
        for entry in Oracle.localAllowlist {
            XCTAssertFalse(entry.id.isEmpty)
            XCTAssertFalse(entry.reason.isEmpty, entry.id)
            XCTAssertTrue(Oracle.usage.contains("\n  \(entry.id)\n"), entry.id)
        }
    }

    // MARK: Case table

    func testParseCases() throws {
        let table = """
            # comment
            nested_calls in_c

              loop_counter loop_final -- 3 --progress
            long_jump in_handler pass=SIGUSR1 -- --handler
            signal_handler in_handler pass=USR1 send=USR1@200 -- --interrupt
            soft_faults after_exception exception=EXC_SOFTWARE -- --software-exception
            step_races step_site touch=run-0,run-1 -- {dir} --block-in-read
            step_races past_header skip: never executed: only its address is taken
            """
        let cases = try Oracle.parseCases(table)
        XCTAssertEqual(cases.map(\.marker), ["in_c", "loop_final", "in_handler", "in_handler", "after_exception",
                                             "step_site", "past_header"])
        XCTAssertEqual(cases.map(\.line), [2, 4, 5, 6, 7, 8, 9])
        XCTAssertEqual(cases[0], Oracle.Case(fixture: "nested_calls", marker: "in_c", line: 2))
        XCTAssertEqual(cases[1].programArgs, ["3", "--progress"])
        XCTAssertEqual(cases[2].pass, [Oracle.Signal(name: "SIGUSR1", number: SIGUSR1)])
        XCTAssertEqual(cases[2].expectedStops, [.signal(Oracle.Signal(name: "SIGUSR1", number: SIGUSR1))])
        XCTAssertEqual(cases[3].send?.cpuMillis, 200)
        XCTAssertEqual(cases[4].exceptions, ["EXC_SOFTWARE"])
        XCTAssertEqual(cases[4].expectedStops, [.exception("EXC_SOFTWARE")])
        XCTAssertEqual(cases[5].touch, ["run-0", "run-1"])
        XCTAssertTrue(cases[5].needsDir)
        XCTAssertFalse(cases[1].needsDir)
        XCTAssertEqual(cases[5].args(dir: "/d"), ["/d", "--block-in-read"])
        XCTAssertEqual(cases[6].skip, "never executed: only its address is taken")
        XCTAssertEqual(cases[3].summary, "-- --interrupt pass=SIGUSR1 send=SIGUSR1@200")
        XCTAssertEqual(try Oracle.parseCases("a b\r\nc d -- x\r\n").map(\.programArgs), [[], ["x"]])
        // `skip:` later in the line (a program argument) is not a skip; a marker spelled
        // like `skip:x` is a marker.
        let later = try Oracle.parseCases("f m -- --x skip: y\nf skipper skip:  why  \n")
        XCTAssertNil(later[0].skip)
        XCTAssertEqual(later[0].programArgs, ["--x", "skip:", "y"])
        XCTAssertEqual(later[1].marker, "skipper")
        XCTAssertEqual(later[1].skip, "why")
    }

    func testParseCasesRejectsBadLines() {
        let bad = [
            "lonely": "line 1: expected <fixture> <marker>",
            "f skip: why": "line 1: expected <fixture> <marker>",
            "f m skip:": "line 1: skip: needs a reason",
            "f m bogus": "line 1: unknown option bogus",
            "f m pass=": "line 1: unknown option pass=",
            "f m pass=SIGINT": "line 1: pass=: unknown or held signal SIGINT",
            "f m pass=SIGKILL": "line 1: pass=: unknown or held signal SIGKILL",
            "f m pass=SIGUSR1 send=SIGUSR1": "line 1: send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got SIGUSR1",
            "f m pass=SIGUSR1 send=SIGUSR1@0": "line 1: send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got SIGUSR1@0",
            "f m pass=SIGUSR1 send=SIGUSR1@x": "line 1: send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got SIGUSR1@x",
            // Above one hour, and above UInt64.max / 1_000_000 (the nanosecond threshold would overflow).
            "f m pass=USR1 send=USR1@3600001": "line 1: send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got USR1@3600001",
            "f m pass=USR1 send=USR1@18446744073710":
                "line 1: send= needs <SIG>@<cpu ms> with 1 to 3600000 ms, got USR1@18446744073710",
            "f m touch=a,,b": "line 1: touch= needs file names, got a,,b",
            "f m touch=a,": "line 1: touch= needs file names, got a,",
            "f m touch=,": "line 1: touch= needs file names, got ,",
            "f m exception=EXC_": "line 1: exception= needs an EXC_ name, got EXC_",
            "f m send=SIGUSR1@5": "line 1: send=SIGUSR1 needs pass=SIGUSR1: the oracle compares at a breakpoint",
            // `skip:` counts only right after the marker.
            "f m pass=USR1 skip: why": "line 1: unknown option skip:",
            "f m pass=USR2 send=USR1@5": "line 1: send=SIGUSR1 needs pass=SIGUSR1: the oracle compares at a breakpoint",
            "f m pass=USR1 send=USR1@5 send=USR1@6": "line 1: send= given twice",
            "f m exception=SOFTWARE": "line 1: exception= needs an EXC_ name, got SOFTWARE",
            "f m exception=EXC_soft": "line 1: exception= needs an EXC_ name, got EXC_soft",
            "f m touch=a/b": "line 1: touch= needs file names, got a/b",
            "f m touch=..": "line 1: touch= needs file names, got ..",
        ]
        for (line, message) in bad {
            XCTAssertThrowsError(try Oracle.parseCases("# first\n" + line), line) {
                XCTAssertEqual($0 as? Oracle.ParseError, .failed(message.replacingOccurrences(of: "line 1", with: "line 2")),
                               line)
            }
        }
    }

    func testSignalNames() {
        XCTAssertEqual(Oracle.Signal.named("SIGUSR1")?.number, SIGUSR1)
        XCTAssertEqual(Oracle.Signal.named("USR2"), Oracle.Signal(name: "SIGUSR2", number: SIGUSR2))
        // ferros's `continue` holds SIGINT and SIGTSTP, so `pass=` refuses them.
        for held in ["SIGINT", "INT", "SIGTSTP", "usr1", ""] { XCTAssertNil(Oracle.Signal.named(held), held) }
    }

    func testExpectedStopMatchesFerrosStops() {
        let usr1 = Oracle.ExpectedStop.signal(Oracle.Signal(name: "SIGUSR1", number: SIGUSR1))
        XCTAssertTrue(usr1.matches(reason: "signal", signal: Int(SIGUSR1), detail: nil))
        XCTAssertFalse(usr1.matches(reason: "signal", signal: Int(SIGUSR2), detail: nil))
        XCTAssertFalse(usr1.matches(reason: "breakpoint", signal: nil, detail: nil))
        let software = Oracle.ExpectedStop.exception("EXC_SOFTWARE")
        XCTAssertTrue(software.matches(reason: "other", signal: nil, detail: "EXC_SOFTWARE, codes [65538, 0]"))
        XCTAssertFalse(software.matches(reason: "other", signal: nil, detail: "EXC_BAD_ACCESS"))
        XCTAssertFalse(software.matches(reason: "signal", signal: 30, detail: "EXC_SOFTWARE"))
        // Exact names: EXC_BAD does not match EXC_BAD_ACCESS.
        let bad = Oracle.ExpectedStop.exception("EXC_BAD")
        XCTAssertFalse(bad.matches(reason: "other", signal: nil, detail: "EXC_BAD_ACCESS, codes [1, 0]"))
        XCTAssertEqual(Oracle.exceptionName("EXC_SOFTWARE (code=65538, subcode=0x0)"), "EXC_SOFTWARE")
        XCTAssertEqual(Oracle.exceptionName("EXC_SOFTWARE, codes [65538, 0]"), "EXC_SOFTWARE")
    }

    func testSelectCases() throws {
        let cases = try Oracle.parseCases("a x\na y\nb x\na x -- 1\n")
        XCTAssertEqual(Oracle.select(cases, fixture: "", marker: "")?.count, 4)
        XCTAssertEqual(Oracle.select(cases, fixture: "a", marker: "")?.map(\.marker), ["x", "y", "x"])
        XCTAssertEqual(Oracle.select(cases, fixture: "a", marker: "x")?.map(\.programArgs), [[], ["1"]])
        XCTAssertNil(Oracle.select(cases, fixture: "c", marker: ""))
        XCTAssertNil(Oracle.select(cases, fixture: "b", marker: "y"))
    }

    func testTallyKeepsTheWorstStatus() {
        var t = Oracle.Tally()
        t.add(0, skipped: false)
        t.add(1, skipped: false)
        t.add(0, skipped: true)
        XCTAssertEqual(t.worst, 1)
        t.add(2, skipped: false)
        t.add(0, skipped: false)
        XCTAssertEqual(t, Oracle.Tally(match: 2, diff: 1, skip: 1, error: 1, worst: 2))
        XCTAssertEqual(t.summary, "oracle: 5 cases: 2 match, 1 diff, 1 skipped, 1 setup errors")
    }

    /// The checked-in table parses, names every `// BREAK:` marker in the fixtures at
    /// least once, and names no marker that is missing; each marker is in its fixture once.
    /// Every fixture file holding a marker must be one `Fixtures.sourceFiles` resolves
    /// (`<name>.rs`, `c/<name>.c`, `<name>/main.rs`, `<name>/lib.rs`), or the oracle could
    /// never stop there.
    func testCheckedInTableCoversEveryMarker() throws {
        let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let cases = try Oracle.parseCases(String(contentsOf: repo.appendingPathComponent(Oracle.casesFile),
                                                 encoding: .utf8))
        let fixtures = repo.appendingPathComponent("crates/ferros-tests/fixtures")
        let files = try XCTUnwrap(FileManager.default.subpathsOfDirectory(atPath: fixtures.path))
            .filter { $0.hasSuffix(".rs") || $0.hasSuffix(".c") || $0.hasSuffix(".s") }.sorted()
        var markers: [String: Int] = [:]
        var unresolved: [String] = []
        for path in files {
            let source = try String(contentsOf: fixtures.appendingPathComponent(path), encoding: .utf8)
            let words = Fixtures.lines(source).compactMap { line -> String? in
                guard let r = line.range(of: "// BREAK:") else { return nil }
                return line[r.upperBound...].split(whereSeparator: { $0.isWhitespace }).first.map(String.init)
            }
            guard !words.isEmpty else { continue }
            let parts = path.split(separator: "/").map(String.init)
            let name = parts.count == 2 && parts[0] != "c" ? parts[0]
                : ((parts.last ?? path) as NSString).deletingPathExtension
            guard Fixtures.sourceFiles(name).contains(path) else {
                unresolved.append(path)
                continue
            }
            for word in words { markers["\(name) \(word)", default: 0] += 1 }
        }
        XCTAssertEqual(unresolved, [], "fixture files with markers the oracle cannot resolve")
        XCTAssertGreaterThanOrEqual(markers.count, 89)
        // A marker twice in one fixture has no line (`find_marker` and `markerLine` refuse it).
        XCTAssertEqual(markers.filter { $0.value != 1 }.keys.sorted(), [], "markers not exactly once per fixture")
        let listed = Set(cases.map { "\($0.fixture) \($0.marker)" })
        XCTAssertEqual(Set(markers.keys).subtracting(listed).sorted(), [], "markers missing from the table")
        XCTAssertEqual(listed.subtracting(markers.keys).sorted(), [], "table cases with no marker")
        // A marker listed more than once must differ in what it runs, or a line is a copy.
        var seen = Set<String>()
        for c in cases {
            let key = "\(c.fixture) \(c.marker) \(c.summary) \(c.skip ?? "")"
            XCTAssertTrue(seen.insert(key).inserted, "line \(c.line) repeats an earlier case")
        }
    }

    // MARK: Markers

    /// A multi-file fixture's markers resolve in `<name>/main.rs` and `<name>/lib.rs`, as
    /// `Fixture::marker_line` and `marker_line_in` find them.
    func testMarkerSourceResolvesMultiFileFixtures() throws {
        let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().path
        let fixtures = "\(repo)/crates/ferros-tests/fixtures"
        for (marker, file) in [("before_call", "shared_lib/main.rs"), ("in_exported", "shared_lib/lib.rs")] {
            let found = try Fixtures.markerSource("shared_lib", marker: marker, repo: repo)
            XCTAssertEqual(found.file, "\(fixtures)/\(file)")
            let source = try String(contentsOfFile: found.file, encoding: .utf8)
            XCTAssertEqual(found.line, Fixtures.markerLine(source: source, marker: marker))
        }
        XCTAssertEqual(try Fixtures.markerSource("long_jump", marker: "after_jump", repo: repo).file,
                       "\(fixtures)/c/long_jump.c")
        XCTAssertThrowsError(try Fixtures.markerSource("shared_lib", marker: "missing", repo: repo))
        XCTAssertThrowsError(try Fixtures.markerSource("no_such_fixture", marker: "m", repo: repo))
    }

    func testMarkerLineMatchesFindMarker() {
        let source = """
            fn a() {
                f(); // BREAK: one
                g(); // BREAK: one_more trailing words
                // BREAK:two
                h(); // BREAK: dup
                i(); // BREAK: dup
            }
            """
        XCTAssertEqual(Fixtures.markerLine(source: source, marker: "one"), 2)
        XCTAssertEqual(Fixtures.markerLine(source: source, marker: " one_more "), 3)
        XCTAssertEqual(Fixtures.markerLine(source: source, marker: "two"), 4)
        XCTAssertNil(Fixtures.markerLine(source: source, marker: "dup"), "duplicate")
        XCTAssertNil(Fixtures.markerLine(source: source, marker: "missing"))
        XCTAssertNil(Fixtures.markerLine(source: source, marker: ""))
        XCTAssertEqual(Fixtures.markerLine(source: "a\r\nb // BREAK: m\r\n", marker: "m"), 2)
    }

    // MARK: ferros parser

    func testParseFerrosInlinedFrame() throws {
        let c = try Oracle.parseFerros(sample("caught_panic-in_inner.ferros.jsonl"))
        XCTAssertEqual(c.frames.count, 15)
        XCTAssertEqual(c.frames[0], frame("ferros_fixture_caught_panic::inner",
                                          "/Users/me/ferros/crates/ferros-tests/fixtures/caught_panic.rs", 9))
        XCTAssertEqual(c.frames[4], frame("__rust_try"))
        XCTAssertTrue(c.frames[5].inlined)
        XCTAssertEqual(c.frames[5].function, "std::panicking::catch_unwind::<u64, ferros_fixture_caught_panic::main::{closure#1}>")
        XCTAssertEqual(c.frames[5].line, 541)
        XCTAssertFalse(c.frames[6].inlined)
        XCTAssertEqual(c.frames.last, frame("start"))
        XCTAssertTrue(c.images.contains(Oracle.Image(path: "/usr/lib/dyld", uuid: "d8104ed6185e3a2fad71b91eddbe2598")))
    }

    func testParseFerrosFrameBelowPthreadStart() throws {
        let c = try Oracle.parseFerros(sample("threads-worker_body.ferros.jsonl"))
        XCTAssertEqual(c.frames.suffix(2).map(\.function), ["_pthread_start", "thread_start"])
    }

    func testParseFerrosRejectsErrorsAndMissedStops() {
        let err = #"{"version":1,"kind":"error","id":null,"command":"break","error":{"code":"source_lookup","message":"no code","detail":null}}"#
        XCTAssertThrowsError(try Oracle.parseFerros(err)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("ferros `break` failed: source_lookup: no code"))
        }
        let exited = #"{"version":1,"kind":"response","id":null,"command":"continue","type":"stop","data":{"reason":"exited","exit_code":0}}"#
        XCTAssertThrowsError(try Oracle.parseFerros(exited)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("ferros did not stop at the breakpoint (stop reason: exited)"))
        }
        XCTAssertThrowsError(try Oracle.parseFerros("not json"))
    }

    // MARK: lldb parser

    func testParseLLDBInlinedFrame() throws {
        let c = try Oracle.parseLLDB(sample("caught_panic-in_inner.lldb.txt"))
        XCTAssertEqual(c.threads.count, 1)
        let frames = c.threads[0]
        XCTAssertEqual(frames.count, 15)
        XCTAssertEqual(frames[4], frame("__rust_try"))
        XCTAssertTrue(frames[5].inlined)
        XCTAssertFalse(frames[6].inlined)
        XCTAssertEqual(frames[6].line, 359)
        XCTAssertTrue(c.images.contains(Oracle.Image(path: "/usr/lib/dyld", uuid: "D8104ED6-185E-3A2F-AD71-B91EDDBE2598")))
    }

    func testParseLLDBTwoThreadsAtTheBreakpoint() throws {
        let c = try Oracle.parseLLDB(sample("threads-worker_body.lldb.txt"))
        XCTAssertEqual(c.threads.count, 2)
        XCTAssertEqual(c.threads.map { $0[1].line }, [60, 70])
        XCTAssertEqual(c.threads[0].last?.function, "_pthread_start")
        XCTAssertEqual(c.threads[0].filter(\.inlined).count, 2)
    }

    func testParseLLDBSharedCacheFramesHaveNoLocation() throws {
        let c = try Oracle.parseLLDB(sample("pthread_once-in_init.lldb.txt"))
        XCTAssertEqual(c.threads[0].map(\.function),
                       ["init_routine", "__pthread_once_handler", "_os_once_callout", "_os_once", "pthread_once", "main", "start"])
        XCTAssertNil(c.threads[0][1].file)
        XCTAssertNil(c.threads[0][1].line)
    }

    func testParseLLDBRejectsExitedProcess() {
        let out = """
            (lldb) run
            Process 1 exited with status = 0 (0x00000000)
            (lldb) script exec("...")
            ORACLE-STATE|exited
            (lldb) image list -u -f
            [  0] 00000000-0000-0000-0000-000000000000 /a
            """
        XCTAssertThrowsError(try Oracle.parseLLDB(out)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("lldb did not stop at the breakpoint (process exited)"))
        }
        XCTAssertThrowsError(try Oracle.parseLLDB("(lldb) run\nerror: something"))
    }

    func testParseLLDBImageWithoutUUID() throws {
        let out = """
            (lldb) script exec("...")
            ORACLE-STATE|stopped
            ORACLE-THREAD|1|main
            ORACLE-FRAME {"frame": 0, "inlined": false, "function": "f", "line": 3, "file": "/a.rs"}
            (lldb) image list -u -f
            [  0]                                      /usr/lib/odd.dylib
            [  1] 0B3C2D50-F0C7-3E78-8175-ADD879E8B1A1 /path with space/lib.dylib
            (lldb) process kill
            """
        let c = try Oracle.parseLLDB(out)
        XCTAssertEqual(c.images, [Oracle.Image(path: "/usr/lib/odd.dylib", uuid: nil),
                                  Oracle.Image(path: "/path with space/lib.dylib",
                                               uuid: "0B3C2D50-F0C7-3E78-8175-ADD879E8B1A1")])
    }

    private func lldbOutput(frames: [String], newline: String = "\n") -> String {
        (["(lldb) script exec(\"...\")", "ORACLE-STATE|stopped", "ORACLE-THREAD|1|main"]
            + frames.map { "ORACLE-FRAME " + $0 }
            + ["(lldb) image list -u -f", "[  0] 0B3C2D50-F0C7-3E78-8175-ADD879E8B1A1 /a", "(lldb) process kill", ""])
            .joined(separator: newline)
    }

    /// A C++ `operator|` (or any `|`, quote or non-ASCII character) in a name or path
    /// survives: frames are JSON, not `|`-separated fields.
    func testParseLLDBFunctionNameWithPipe() throws {
        let c = try Oracle.parseLLDB(lldbOutput(frames: [
            #"{"frame": 0, "inlined": true, "function": "operator|(Flags, Flags)", "line": 4, "file": "/a|b \"c\".cc"}"#,
            #"{"frame": 1, "inlined": false, "function": "main", "line": 9, "file": "/m.cc"}"#,
        ]))
        XCTAssertEqual(c.threads, [[frame("operator|(Flags, Flags)", "/a|b \"c\".cc", 4, inlined: true),
                                    frame("main", "/m.cc", 9)]])
        XCTAssertThrowsError(try Oracle.parseLLDB(lldbOutput(frames: ["0||3|f|/a.rs"])))
    }

    /// lldb's LLDB_INVALID_LINE_NUMBER (0xffffffff) is no location, as is a line without a file.
    func testParseLLDBInvalidLineIsNoLocation() throws {
        let c = try Oracle.parseLLDB(lldbOutput(frames: [
            #"{"frame": 0, "inlined": false, "function": "f", "line": 4294967295, "file": "/a.rs"}"#,
            #"{"frame": 1, "inlined": false, "function": "g", "line": 7, "file": null}"#,
            #"{"frame": 2, "inlined": false, "function": null, "line": null, "file": null}"#,
        ]))
        XCTAssertEqual(c.threads, [[frame("f"), frame("g"), frame(nil)]])
        XCTAssertTrue(Oracle.lldbScript.contains("e.GetLine() != 0xffffffff"))
    }

    func testParseLLDBCRLF() throws {
        let frames = [#"{"frame": 0, "inlined": false, "function": "f", "line": 3, "file": "/a.rs"}"#]
        let lf = try Oracle.parseLLDB(lldbOutput(frames: frames))
        let crlf = try Oracle.parseLLDB(lldbOutput(frames: frames, newline: "\r\n"))
        XCTAssertEqual(crlf, lf)
        XCTAssertEqual(crlf.images, [Oracle.Image(path: "/a", uuid: "0B3C2D50-F0C7-3E78-8175-ADD879E8B1A1")])
    }

    /// The lldb arguments run the oracle script as one `script exec("...")` line with the
    /// newlines escaped, so lldb's Python sees the whole loop.
    func testLLDBArgsEscapeTheScript() {
        let args = Oracle.lldbArgs(file: "/a b/x.rs", line: 7, program: "/p", programArgs: ["--x"])
        XCTAssertEqual(args.prefix(3), ["lldb", "-x", "--batch"])
        XCTAssertTrue(args.contains(#"breakpoint set -f "/a b/x.rs" -l 7"#))
        let script = args.first { $0.hasPrefix("script exec(") }
        XCTAssertNotNil(script)
        XCTAssertFalse(script!.contains("\n"))
        XCTAssertTrue(script!.contains(#"\n  if t.GetStopReason()"#))
        XCTAssertEqual(args.suffix(3), ["--", "/p", "--x"])
        XCTAssertEqual(args.filter { $0 == "run" }.count, 1)
        XCTAssertFalse(args.contains { $0.hasPrefix("process handle") })
    }

    /// `pass=` becomes one `process handle` before the launch (rule `signal-pass`);
    /// `exception=` runs the program inside `script` and continues past it.
    func testLLDBArgsPassSignalsAndContinuePastExceptions() {
        let usr1 = Oracle.Signal(name: "SIGUSR1", number: SIGUSR1)
        let args = Oracle.lldbArgs(file: "/x.c", line: 3, program: "/p", programArgs: [], pass: [usr1, usr1],
                                   exceptions: ["EXC_SOFTWARE"])
        let handle = args.indices.filter { args[$0].hasPrefix("process handle") }
        XCTAssertEqual(handle.map { args[$0] }, ["process handle SIGUSR1 -s false -p true -n false"])
        let breakpoint = args.firstIndex(of: #"breakpoint set -f "/x.c" -l 3"#)!
        XCTAssertLessThan(handle[0], breakpoint)
        XCTAssertFalse(args.contains("run"))
        let scripts = args.filter { $0.hasPrefix("script exec(") }
        XCTAssertEqual(scripts.count, 2)
        XCTAssertTrue(scripts[0].contains(#"HandleCommand('run')"#))
        XCTAssertTrue(scripts[0].contains("for n in ['EXC_SOFTWARE']:"))
        XCTAssertTrue(scripts[1].contains("ORACLE-STATE"))
    }

    /// lldb must report continuing past exactly the case's exceptions, in order; going
    /// straight to the breakpoint is a setup error, as on the ferros side.
    func testParseLLDBChecksTheExpectedExceptions() throws {
        let captured = try sample("soft_faults-after_exception.lldb.txt")
        XCTAssertEqual(try Oracle.parseLLDB(captured, exceptions: ["EXC_SOFTWARE"]).threads[0].first?.function,
                       "raise_software_exception")
        XCTAssertThrowsError(try Oracle.parseLLDB(captured)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed(
                "lldb did not stop for the case's exceptions (expected none, continued past EXC_SOFTWARE)"))
        }
        XCTAssertThrowsError(try Oracle.parseLLDB(captured, exceptions: ["EXC_SOFTWARE", "EXC_SOFTWARE"]))
        let straight = captured.split(separator: "\n", omittingEmptySubsequences: false)
            .filter { !$0.hasPrefix("ORACLE-CONTINUE|") }.joined(separator: "\n")
        XCTAssertThrowsError(try Oracle.parseLLDB(straight, exceptions: ["EXC_SOFTWARE"])) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed(
                "lldb did not stop for the case's exceptions (expected EXC_SOFTWARE, continued past none)"))
        }
        let script = Oracle.lldbRunScript(exceptions: ["EXC_BAD"])
        XCTAssertTrue(script.contains(".group(0) == n"), "exact name, not a substring")
    }

    /// The oracle script's output is read from the last `script` echo, after the one that ran
    /// the program.
    func testParseLLDBReadsTheLastScriptSection() throws {
        let out = """
            (lldb) script exec("lldb.debugger.SetAsync(False)...")
            * thread #1, stop reason = EXC_SOFTWARE (code=65538, subcode=0x0)
            ORACLE-CONTINUE|EXC_SOFTWARE
            """ + "\n" + lldbOutput(frames: [#"{"frame": 0, "inlined": false, "function": "f", "line": 3, "file": "/a.rs"}"#])
        XCTAssertEqual(try Oracle.parseLLDB(out, exceptions: ["EXC_SOFTWARE"]).threads, [[frame("f", "/a.rs", 3)]])
    }

    func testFerrosArgsContinuePastEachExpectedStop() {
        let plain = Oracle.ferrosArgs(file: "/x.rs", line: 2, program: "/p", programArgs: [])
        XCTAssertEqual(plain, ["launch", "--json", "-c", "break /x.rs:2", "-c", "continue", "-c", "backtrace",
                               "-c", "images", "-c", "kill", "/p"])
        let two = Oracle.ferrosArgs(file: "/x.rs", line: 2, program: "/p", programArgs: ["-a"], stopsBefore: 2)
        XCTAssertEqual(two.filter { $0 == "continue" }.count, 3)
        XCTAssertEqual(two.suffix(3), ["/p", "--", "-a"])
    }

    func testParseFerrosContinuesPastExpectedStops() throws {
        func stop(_ reason: String, signal: Int? = nil, detail: String? = nil) -> String {
            let data: [String: Any] = ["reason": reason, "signal": signal ?? NSNull(), "detail": detail ?? NSNull()]
            let obj: [String: Any] = ["version": 1, "kind": "response", "command": "continue", "type": "stop", "data": data]
            return String(decoding: try! JSONSerialization.data(withJSONObject: obj), as: UTF8.self)
        }
        let tail = [#"{"kind":"response","command":"backtrace","data":{"frames":[{"function":"f","kind":"physical"}]}}"#,
                    #"{"kind":"response","command":"images","data":{"images":[]}}"#]
        let usr1 = Oracle.ExpectedStop.signal(Oracle.Signal(name: "SIGUSR1", number: SIGUSR1))
        let software = Oracle.ExpectedStop.exception("EXC_SOFTWARE")
        let good = ([stop("other", detail: "EXC_SOFTWARE, codes [65538, 0]"), stop("signal", signal: 30),
                     stop("breakpoint")] + tail).joined(separator: "\n")
        XCTAssertEqual(try Oracle.parseFerros(good, expected: [usr1, software]).frames, [frame("f")])
        XCTAssertThrowsError(try Oracle.parseFerros(good, expected: [usr1]), "one stop too many") {
            XCTAssertEqual($0 as? Oracle.ParseError,
                           .failed("ferros stopped (reason: other, EXC_SOFTWARE, codes [65538, 0]) where the case expects SIGUSR1"))
        }
        XCTAssertThrowsError(try Oracle.parseFerros(good, expected: [])) {
            XCTAssertEqual($0 as? Oracle.ParseError,
                           .failed("ferros did not stop at the breakpoint (stop reason: other: EXC_SOFTWARE, codes [65538, 0])"))
        }
        let unpassed = ([stop("signal", signal: 30)] + tail).joined(separator: "\n")
        XCTAssertThrowsError(try Oracle.parseFerros(unpassed)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("ferros did not stop at the breakpoint (stop reason: signal 30)"))
        }
        // An expected stop that never came: the breakpoint stop is taken for it.
        let early = ([stop("breakpoint")] + tail).joined(separator: "\n")
        XCTAssertThrowsError(try Oracle.parseFerros(early, expected: [usr1]))
    }

    // MARK: Normalization

    func testHashSuffixAndUnnamedSymbolAndLineZero() {
        var fired = Set<String>()
        let c = normalized(Oracle.Capture(frames: [
            frame("core::fmt::write::h0123456789abcdef", "/x.rs", 3),
            frame("core::fmt::write::hnothex123456789"),
            frame("___lldb_unnamed_symbol42"),
            frame("f", "/x.rs", 0),
        ], images: []), fired: &fired)
        XCTAssertEqual(c.frames, [frame("core::fmt::write", "/x.rs", 3), frame("core::fmt::write::hnothex123456789"),
                                  frame(nil), frame("f")])
        XCTAssertEqual(fired, ["hash-suffix", "unnamed-symbol", "line-zero"])
    }

    func testBelowRootDropsFramesUnderTheStackRoot() {
        var fired = Set<String>()
        let c = normalized(Oracle.Capture(frames: [frame("a"), frame("_pthread_start"), frame("thread_start")],
                                          images: []), fired: &fired)
        XCTAssertEqual(c.frames.map(\.function), ["a", "_pthread_start"])
        XCTAssertEqual(fired, ["below-root"])
        var none = Set<String>()
        _ = normalized(Oracle.Capture(frames: [frame("main"), frame("start")], images: []), fired: &none)
        XCTAssertTrue(none.isEmpty, "nothing below start: the rule did not fire")
    }

    func testImagesUUIDFormatAndDuplicates() {
        var fired = Set<String>()
        let c = normalized(Oracle.Capture(frames: [], images: [
            Oracle.Image(path: "/usr/lib/libRosetta.dylib", uuid: "5C834D15-B729-3F75-AFDA-30B19B63DC44"),
            Oracle.Image(path: "/usr/lib/libRosetta.dylib", uuid: "5C834D15-B729-3F75-AFDA-30B19B63DC44"),
            Oracle.Image(path: "/a", uuid: "deaf20988edd3e5da821f63a14d6c055"),
        ]), dedupeImages: true, fired: &fired)
        XCTAssertEqual(c.images, [Oracle.Image(path: "/usr/lib/libRosetta.dylib", uuid: "5C834D15B7293F75AFDA30B19B63DC44"),
                                  Oracle.Image(path: "/a", uuid: "DEAF20988EDD3E5DA821F63A14D6C055")])
        XCTAssertEqual(fired, ["uuid-format", "image-duplicates"])
        var none = Set<String>()
        _ = normalized(Oracle.Capture(frames: [], images: [Oracle.Image(path: "/a", uuid: "DEAF20988EDD3E5DA821F63A14D6C055"),
                                                           Oracle.Image(path: "/b", uuid: nil)]), fired: &none)
        XCTAssertTrue(none.isEmpty, "already 32 uppercase hex digits: uuid-format did not fire")
    }

    /// Only lldb's list is deduplicated: ferros listing an image twice is a difference.
    func testFerrosDuplicateImageIsADiff() {
        let a = Oracle.Image(path: "/usr/lib/dyld", uuid: "d8104ed6185e3a2fad71b91eddbe2598")
        var fired = Set<String>()
        let f = normalized(Oracle.Capture(frames: [], images: [a, a]), fired: &fired)
        XCTAssertEqual(f.images.count, 2)
        XCTAssertFalse(fired.contains("image-duplicates"))
        let l = normalized(Oracle.Capture(frames: [], images: [a, a]), dedupeImages: true, fired: &fired)
        XCTAssertEqual(l.images.count, 1)
        XCTAssertEqual(Oracle.diff(ferros: f, lldb: l), [
            "images differ (ferros 2, lldb 1):",
            "  listed 2 times by ferros, 1 by lldb: /usr/lib/dyld D8104ED6185E3A2FAD71B91EDDBE2598",
        ])
    }

    func testPathCanonicalFires() {
        var fired = Set<String>()
        let c = Oracle.normalize(Oracle.Capture(frames: [frame("f", "/tmp/x.rs", 1)], images: []),
                                 canonical: { $0.replacingOccurrences(of: "/tmp/", with: "/private/tmp/") }, fired: &fired)
        XCTAssertEqual(c.frames[0].file, "/private/tmp/x.rs")
        XCTAssertEqual(fired, ["path-canonical"])
    }

    func testLLDBVirtualInlineMatchesWhenOnlyLeadingInlinedFramesDiffer() {
        let caller = frame("inlined_calls::caller", "/inlined_calls.rs", 30)
        let main = frame("inlined_calls::main", "/inlined_calls.rs", 37)
        let inlined = frame("core::hint::black_box::<u64>", "/hint.rs", 491, inlined: true)
        var fired = Set<String>()
        var allowed = Set<String>()
        let diff = Oracle.diff(
            ferros: Oracle.Capture(frames: [inlined, caller, main], images: []),
            lldb: Oracle.Capture(frames: [caller, main], images: []),
            fired: &fired,
            allowed: &allowed
        )
        XCTAssertTrue(diff.isEmpty, "unexpected diff: \(diff)")
        XCTAssertEqual(fired, ["lldb-virtual-inline"])

        // A wrong caller line still fails even with a leading inlined frame.
        var badFired = Set<String>()
        var badAllowed = Set<String>()
        let wrongCaller = frame("inlined_calls::caller", "/inlined_calls.rs", 33)
        let badDiff = Oracle.diff(
            ferros: Oracle.Capture(frames: [inlined, wrongCaller, main], images: []),
            lldb: Oracle.Capture(frames: [caller, main], images: []),
            fired: &badFired,
            allowed: &badAllowed
        )
        XCTAssertFalse(badDiff.isEmpty)
        XCTAssertTrue(badFired.isEmpty)
    }

    // MARK: Comparison over the captured samples

    private func compareSamples(_ name: String) throws -> (lines: [String], fired: Set<String>) {
        var fired = Set<String>()
        let f = normalized(try Oracle.parseFerros(sample("\(name).ferros.jsonl")), fired: &fired)
        let lldb = try Oracle.parseLLDB(sample("\(name).lldb.txt"))
        let threads = lldb.threads.map { normalized(Oracle.Capture(frames: $0, images: []), fired: &fired).frames }
        let l = Oracle.Capture(frames: threads[Oracle.chooseThread(threads, like: f.frames)],
                               images: normalized(Oracle.Capture(frames: [], images: lldb.images), dedupeImages: true,
                                                  fired: &fired).images)
        return (Oracle.diff(ferros: f, lldb: l), fired)
    }

    func testSamplesMatch() throws {
        XCTAssertEqual(try compareSamples("caught_panic-in_inner").lines, [])
        XCTAssertEqual(try compareSamples("pthread_once-in_init").lines, [])
        let threads = try compareSamples("threads-worker_body")
        XCTAssertEqual(threads.lines, [])
        XCTAssertTrue(threads.fired.contains("below-root"))
    }

    func testChooseThreadPicksTheMatchingWorker() throws {
        let f = try Oracle.parseFerros(sample("threads-worker_body.ferros.jsonl")).frames
        let lldb = try Oracle.parseLLDB(sample("threads-worker_body.lldb.txt"))
        // ferros stopped worker 2 (closure at line 70), lldb lists worker 1 first.
        XCTAssertEqual(f[1].line, 70)
        XCTAssertEqual(Oracle.chooseThread(lldb.threads, like: f), 1)
    }

    func testDiffIsReadable() {
        let f = Oracle.Capture(frames: [frame("a", "/r/x.rs", 1), frame("b", "/r/x.rs", 2, inlined: true)],
                               images: [Oracle.Image(path: "/m", uuid: "AA"), Oracle.Image(path: "/f", uuid: "BB")])
        let l = Oracle.Capture(frames: [frame("a", "/r/x.rs", 1), frame("b", "/r/x.rs", 2), frame("c")],
                               images: [Oracle.Image(path: "/m", uuid: "AC"), Oracle.Image(path: "/l", uuid: nil)])
        XCTAssertEqual(Oracle.diff(ferros: f, lldb: l, short: { $0.replacingOccurrences(of: "/r/", with: "") }), [
            "backtrace differs (ferros 2 frames, lldb 3):",
            "  = #0 a at x.rs:1",
            "  ! #1 ferros: b at x.rs:2 [inlined]",
            "         lldb: b at x.rs:2",
            "  ! #2 ferros: -",
            "         lldb: c",
            "images differ (ferros 2, lldb 2):",
            "  only ferros: /f BB",
            "  only lldb:  /l none",
            "  uuid differs: /m ferros AA lldb AC",
        ])
        XCTAssertEqual(Oracle.diff(ferros: f, lldb: f), [])
    }

    // MARK: Locals (--locals)

    func testArgsWithLocals() {
        let fArgs = Oracle.ferrosArgs(file: "/x.rs", line: 10, program: "/p", programArgs: [], locals: true)
        XCTAssertEqual(fArgs, ["launch", "--json", "-c", "break /x.rs:10", "-c", "continue", "-c", "backtrace",
                               "-c", "images", "-c", "locals", "-c", "kill", "/p"])
        let lArgs = Oracle.lldbArgs(file: "/x.rs", line: 10, program: "/p", programArgs: [], locals: true)
        let script = lArgs.first { $0.hasPrefix("script exec(") }
        XCTAssertNotNil(script)
        XCTAssertTrue(script!.contains("ORACLE-LOCALS"))
        XCTAssertTrue(script!.contains("GetVariables(True, True, False, True)"))
        XCTAssertFalse(Oracle.lldbScript.contains("ORACLE-LOCALS"))
    }

    func testParseAndCompareLocalsSample() throws {
        let ferrosRaw = try sample("values_basic-format_locals.ferros.jsonl")
        let lldbRaw = try sample("values_basic-format_locals.lldb.txt")
        let fCap = try Oracle.parseFerros(ferrosRaw, requireLocals: true)
        let lCap = try Oracle.parseLLDB(lldbRaw, requireLocals: true)
        XCTAssertEqual(fCap.locals?.count, 10)
        XCTAssertEqual(lCap.locals?.count, 1)
        XCTAssertEqual(lCap.locals?[0].count, 10)

        var fired = Set<String>()
        var allowed = Set<String>()
        let f = normalized(fCap, fired: &fired)
        let lFrames = normalized(Oracle.Capture(frames: lCap.threads[0], images: []), fired: &fired).frames
        let lImages = normalized(Oracle.Capture(frames: [], images: lCap.images), dedupeImages: true, fired: &fired).images
        let lLocals = Oracle.normalizeLocals(lCap.locals![0], fired: &fired)
        let l = Oracle.Capture(frames: lFrames, images: lImages, locals: lLocals)
        let lines = Oracle.diff(ferros: f, lldb: l, fixture: "values_basic", marker: "format_locals",
                                fired: &fired, allowed: &allowed)
        XCTAssertEqual(lines, [])
        XCTAssertTrue(fired.contains("local-char-format"))
        XCTAssertTrue(fired.contains("local-addr"))
        XCTAssertTrue(allowed.isEmpty, "values_basic format_locals needs no allowlist entry")
    }

    func testRequireLocalsRejectsMissingOutput() throws {
        let fNoLocals = try sample("pthread_once-in_init.ferros.jsonl")
        XCTAssertThrowsError(try Oracle.parseFerros(fNoLocals, requireLocals: true)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("ferros printed no locals"))
        }
        let lNoLocals = try sample("pthread_once-in_init.lldb.txt")
        XCTAssertThrowsError(try Oracle.parseLLDB(lNoLocals, requireLocals: true)) {
            XCTAssertEqual($0 as? Oracle.ParseError, .failed("lldb printed no locals"))
        }
    }

    func testNormalizeLocalsCharAndAddr() {
        var fired = Set<String>()
        let normalized = Oracle.normalizeLocals([
            Oracle.Local(name: "c1", scope: "local", typeName: "char32_t", value: "U+03BB", available: true),
            Oracle.Local(name: "c2", scope: "local", typeName: "char32_t", value: "(U+1F980, U+000A)", available: true),
            Oracle.Local(name: "p", scope: "local", typeName: "int *", value: "0x000000016fdfd404 -> -17", available: true),
            Oracle.Local(name: "z", scope: "local", typeName: "int *", value: "0x0000000000000000", available: true),
            Oracle.Local(name: "z0", scope: "local", typeName: "*const i32", value: "0x0", available: true),
        ], fired: &fired)
        XCTAssertEqual(normalized.map(\.value), ["'λ'", "('🦀', '\\n')", "<addr> -> -17", "0x0", "0x0"])
        XCTAssertEqual(fired, ["local-char-format", "local-addr"])
        var none = Set<String>()
        _ = Oracle.normalizeLocals([
            Oracle.Local(name: "x", scope: "local", typeName: "i32", value: "42", available: true),
            Oracle.Local(name: "z0", scope: "local", typeName: "*const i32", value: "0x0", available: true),
        ], fired: &none)
        XCTAssertTrue(none.isEmpty)
    }

    func testDiffLocalsReportsMismatchesAndAppliesAllowlist() {
        func loc(_ name: String, _ value: String?, scope: String = "local", type: String? = "i32",
                 available: Bool = true) -> Oracle.Local {
            Oracle.Local(name: name, scope: scope, typeName: type, value: value, available: available)
        }
        // Order-independent match.
        var fired = Set<String>()
        var allowed = Set<String>()
        XCTAssertEqual(Oracle.diffLocals(ferros: [loc("b", "2"), loc("a", "1", scope: "argument")],
                                         lldb: [loc("a", "1", scope: "argument"), loc("b", "2")],
                                         fired: &fired, allowed: &allowed), [])
        XCTAssertTrue(fired.isEmpty)

        // Missing, extra, value diff, and scope diff (even for an allowlisted std type).
        let diff = Oracle.diffLocals(
            ferros: [
                loc("only_f", "1"),
                loc("val", "10"),
                loc("scope_std", "\"hi\"", scope: "argument", type: "alloc::string::String"),
            ],
            lldb: [
                loc("only_l", "2"),
                loc("val", "11"),
                loc("scope_std", "alloc::string::String { len: 2 }", scope: "local", type: "alloc::string::String"),
            ],
            fired: &fired, allowed: &allowed
        )
        XCTAssertEqual(diff, [
            "locals differ (ferros 3, lldb 3):",
            "  only ferros: (local) only_f = 1",
            "  only lldb:   (local) only_l = 2",
            "  ! ferros: (argument) scope_std = \"hi\"",
            "    lldb:   (local) scope_std = alloc::string::String { len: 2 }",
            "  ! ferros: (local) val = 10",
            "    lldb:   (local) val = 11",
        ])

        // Allowlist forgives documented value/availability diffs and records the rule ids.
        fired = []
        allowed = []
        let ok = Oracle.diffLocals(
            ferros: [
                loc("huge", "<unavailable: value exceeds the 1048576-byte read limit>", type: "[u8; 2000000]", available: false),
                loc("s", "\"hi\"", type: "alloc::string::String"),
                loc("shape", "Circle(12)", type: "Shape"),
                loc("cb", "<addr> <add>", type: "fn()"),
                loc("raw", "<addr>", type: "*const i32"),
                loc("g", "Gen<u8> { v: 2 }", type: "Gen<u8>"),
            ],
            lldb: [
                loc("huge", "<addr>", type: "unsigned char *"),
                loc("s", "alloc::string::String { len: 2 }", type: "alloc::string::String"),
                loc("shape", "Shape { $variants$: ... }", type: "Shape"),
                loc("cb", "<addr>", type: "void (*)()"),
                loc("raw", "<addr> -> 5", type: "int *"),
                loc("g", "Gen<unsigned char> { v: 2 }", type: "Gen<unsigned char>"),
            ],
            fired: &fired, allowed: &allowed
        )
        XCTAssertEqual(ok, [])
        XCTAssertEqual(fired, ["local-allowlist"])
        XCTAssertEqual(allowed, ["ferros-read-limit", "lldb-no-rust-std", "lldb-rust-enum",
                                 "ferros-fn-ptr-symbol", "ferros-raw-ptr-no-deref", "lldb-c-generic-type-name"])

        // Tightness: ferros-fn-ptr-symbol does NOT forgive when another field differs.
        fired = []
        allowed = []
        let badFn = Oracle.diffLocals(
            ferros: [loc("h", "Handler { id: 1, on_event: <addr> <add> }", type: "Handler")],
            lldb: [loc("h", "Handler { id: 2, on_event: <addr> }", type: "Handler")],
            fired: &fired, allowed: &allowed
        )
        XCTAssertFalse(badFn.isEmpty)
        XCTAssertTrue(allowed.isEmpty)
    }
}
