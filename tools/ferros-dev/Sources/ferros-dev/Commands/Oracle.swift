// `ferros-dev oracle [options] [<fixture> [<marker>]]`: cross-check ferros against lldb at fixture breakpoints.
//
// Integration tests compare ferros's output with expectations written by hand. This runs
// both debuggers as subprocesses on the same ferros-tests fixture, stops each at the same
// `// BREAK: <marker>` line, and compares the stopped thread's backtrace (function name,
// source file:line, inlined or not, per frame), the loaded images (path and UUID), and with
// `--locals` the stopped frame's arguments and locals (against lldb's SBFrame.GetVariables).
//
// Which program arguments, signals and exceptions each marker needs (or why it is
// skipped) is the case table tools/ferros-dev/oracle-cases.txt (format and parser in
// OracleCases.swift). With no positional argument every case runs; with a fixture, that
// fixture's cases; with a marker, that marker's (or, when the table has none, the marker
// without arguments). Program arguments after `--`, or a case option (`--pass`, `--send`,
// `--exception`, `--touch`), replace the table with one case built from the command line.
//
//   ferros: `ferros launch --json -c "break <file>:<line>" -c continue -c bt -c images -c kill`
//           (one more `continue` per signal or exception stop the case expects first)
//   lldb:   `xcrun lldb -x --batch`: `breakpoint set -f -l`, `run`, a Python `script` that prints
//           every breakpoint-stopped thread's frames from the SB API, `image list -u -f`,
//           `process kill`
//
// Both sides run a private copy of the fixture under <target>/tmp/ferros-oracle/<run>/; when
// the run ends (or a debugger passes --timeout), every process still running from there is
// killed and the directory removed. Inlined frames are compared, not dropped: both
// debuggers report one frame per inlined call.
//
// Resolution follows the rest of the repository: the fixture binary is
// `<cargo target dir>/debug/ferros-fixture-<name>` (or the newest build-script copy), as
// scripts/dwarfdump.sh finds it; the marker line is found as `find_marker` in
// crates/ferros-tests/src/fixture.rs does, in fixtures/<name>.rs, fixtures/c/<name>.c, and a
// multi-file fixture's fixtures/<name>/main.rs and lib.rs (Fixtures.swift, shared with `bench`).
// The fixtures are built first (`cargo nextest run -p ferros-tests --no-run`) unless --no-build.
// ferros needs the debugger entitlement: without --ferros or FERROS_BIN, this builds it and
// signs a copy (`<exe>-signed`, from `ferros-dev signed-ferros`) as `just test-integration` does.
//
// Parsing, normalization and comparison are pure functions (OracleTests covers them with
// captured output). Every difference the comparison forgives is a named rule in
// `Oracle.rules`, listed by --help, and each rule that changed something is printed
// (`Oracle.alwaysOn` rules describe every run and are not).
//
// Exit status, the worst over the cases run: 0 match (or skip), 1 difference, 2 usage or
// setup error (fixture build failed or not built, marker missing, a debugger failed or did not stop at the
// breakpoint). A sweep of several cases ends with one summary line of counts.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let oracle = Command(
        name: "oracle", summary: "compare ferros's backtrace and image UUIDs with lldb's at a fixture marker",
        run: Oracle.main)
}

/// Namespace for `ferros-dev oracle`.
enum Oracle {
    /// The normalizations applied before comparing, in the order they run. Anything not
    /// listed here is compared exactly.
    /// `lldb-sb-api`, `pc-not-compared` and `image-order` hold on every run and are never
    /// reported as fired (`alwaysOn`).
    static let rules: [(id: String, text: String)] = [
        ("lldb-sb-api", "lldb frames are read through its Python SB API (SBFrame.GetFunctionName, "
            + "IsInlined, GetLineEntry), not `bt` text, so lldb's decorations (`frame #N:`, the `*` "
            + "selection mark, pc, `module``, argument values, `+ offset`, column, `[opt]`) never reach "
            + "the comparison; lldb's own invalid line (0xffffffff, no line entry) counts as no location"),
        ("thread-choice", "lldb may stop several threads at the breakpoint at once, ferros reports one: ferros's "
            + "backtrace is compared with the lldb thread whose frames match it best"),
        ("pc-not-compared", "frame addresses and image load addresses are not compared: lldb launches with ASLR "
            + "off, ferros with it on"),
        ("hash-suffix", "a Rust legacy-mangling hash suffix (`::h` + 16 hex digits) is stripped from function names"),
        ("unnamed-symbol", "lldb's synthesized `___lldb_unnamed_symbol<N>` names count as no name"),
        ("line-zero", "line 0 (compiler-generated code) counts as no source location"),
        ("path-canonical", "source and image paths are compared after resolving symlinks and `.`/`..` "
            + "(/tmp and /private/tmp are the same file)"),
        ("below-root", "frames after the first stack root are dropped from both sides. Roots: `start` (dyld's "
            + "entry, bottom of the main thread), `_pthread_start` and `_pthread_wqthread` (bottom of a "
            + "pthread and a workqueue thread). lldb stops there; ferros also shows the caller below "
            + "(`thread_start`, `start_wqthread`) when the frame chain reaches it"),
        ("lldb-virtual-inline", "when lldb stops at the entry of an inlined call site, its virtual inline depth can "
            + "hide leading `[inlined]` frames that ferros still lists in `backtrace` (while selecting the caller "
            + "frame); if dropping leading `[inlined]` frames from ferros's backtrace makes both stacks identical, "
            + "they match"),
        ("uuid-format", "UUIDs are compared as 32 uppercase hex digits: lldb prints them dashed and uppercase, "
            + "ferros as lowercase hex; ferros's unknown/absent build id and lldb's blank UUID both count as none"),
        ("image-order", "images are compared as a set keyed by path: the two debuggers list them in different orders"),
        ("image-duplicates", "an image lldb lists twice with the same path and UUID counts once (lldb lists "
            + "libRosetta.dylib twice); a duplicate in ferros's list is a difference"),
        ("signal-pass", "a case's `pass=<SIG>` signals reach the fixture's own handler on both sides: ferros stops "
            + "for each and the oracle sends one more `continue` per stop, which passes the signal on; lldb runs "
            + "`process handle <SIG> -s false -p true -n false` and never stops for it. ferros's command list is "
            + "fixed, so the number of signal stops before the breakpoint must be exactly what the case table says "
            + "(a missing or extra stop is a setup error); lldb is not checked for them"),
        ("signal-send", "`send=<SIG>@<ms>`: the oracle sends the signal from outside, once, to the staged fixture "
            + "after it has used <ms> ms of CPU (it is spinning; a process stopped by its debugger uses none), once "
            + "per debugger run; it is then passed as `signal-pass` describes. <ms> (at most one hour) must exceed "
            + "the CPU the fixture uses before it installs its handler, or the signal ends it. The pid is checked "
            + "(path and start time) just before the kill, so a reused pid is never signaled"),
        ("exception-continue", "`exception=<EXC_...>`: a Mach exception that is not a signal stops each debugger "
            + "before the breakpoint and both continue past it (ferros: the stop of reason `other` whose detail "
            + "starts with the name; lldb: `run` inside `script`, then SBProcess.Continue for a thread stopped "
            + "with that exception, because batch lldb treats an exception stop after `run` as a crash)"),
        ("case-dir", "`{dir}` in a case's program arguments is a fresh directory per debugger run inside the "
            + "staging directory, with the case's `touch=` files created empty before the launch, so the two runs "
            + "never share a fixture's control files"),
        ("case-skip", "a marker the case table lists with `skip: <reason>` is not compared; the reason is printed "
            + "and the skip does not change the exit status"),
        ("local-char-format", "with --locals: lldb formats Rust `char` (`char32_t`) as `U+<hex>`, which is "
            + "normalized to Rust's single-quoted character literal (e.g. `U+03BB` -> `'λ'`)"),
        ("local-addr", "with --locals: non-zero hex addresses (`0x...`) in local values are replaced with `<addr>` "
            + "and zero addresses (`0x0000...`) with `0x0` because ferros runs with ASLR on and lldb with ASLR off"),
        ("local-allowlist", "with --locals: a variable whose value or availability differs for a documented reason "
            + "in the locals allowlist is forgiven (its name and scope are still compared strictly)"),
    ]

    /// Known, documented differences in `--locals` value or availability comparison.
    /// Variable names and scopes (`argument` vs `local`) are always compared strictly.
    struct LocalAllowRule {
        var id: String
        var reason: String
        var matches: (_ fixture: String, _ marker: String, _ ferros: Local, _ lldb: Local) -> Bool
    }

    /// Allowlist of known value/availability differences between ferros and Apple lldb
    /// (which has no Rust language plugin). Checked only when normalized values or
    /// availability differ.
    static let localAllowlist: [LocalAllowRule] = [
        LocalAllowRule(
            id: "ferros-read-limit",
            reason: "ferros enforces a 1 MiB value read limit while lldb reads lazily",
            matches: { _, _, f, _ in
                !f.available && (f.value?.contains("exceeds the 1048576-byte read limit") == true)
            }
        ),
        LocalAllowRule(
            id: "ferros-dropped-weak",
            reason: "ferros reports a Weak with zero strong owners as unavailable while lldb prints the raw struct",
            matches: { _, _, f, _ in
                !f.available && (f.value?.contains("shared allocation has no strong owners") == true)
            }
        ),
        LocalAllowRule(
            id: "lldb-rust-enum",
            reason: "Apple lldb has no Rust language plugin and dumps raw `$variants$` DWARF unions for Rust enums "
                + "while ferros selects and formats the active variant",
            matches: { _, _, f, l in
                f.available && (l.value?.contains("$variants$") == true)
            }
        ),
        LocalAllowRule(
            id: "lldb-no-rust-std",
            reason: "Apple lldb has no Rust language plugin and prints raw DWARF fields for std/alloc/core, slice, "
                + "`&str`, `dyn`, and raw fat-pointer types while ferros renders them with Rust formatters",
            matches: { _, _, f, l in
                guard f.available else { return false }
                if let t = f.typeName, isRustStdFormattedType(t) { return true }
                if let lv = l.value, containsLLDBRawRustStd(lv) { return true }
                return false
            }
        ),
        LocalAllowRule(
            id: "lldb-rust-zst",
            reason: "Apple lldb reports zero-sized Rust unit and empty-struct values as unavailable or empty while "
                + "ferros formats them as `()` or `T {}`",
            matches: { _, _, f, l in
                guard f.available, let fv = f.value else { return false }
                let isZST = fv == "()" || fv.hasSuffix(" {}")
                return isZST && (!l.available || l.value == nil)
            }
        ),
        LocalAllowRule(
            id: "ferros-fn-ptr-symbol",
            reason: "ferros symbolizes function pointer values (`<addr> <symbol>`) while lldb returns only the address",
            matches: { _, _, f, l in
                guard f.available, l.available, let fv = f.value, let lv = l.value,
                      fv.contains("<addr> <") else { return false }
                return stripFnPtrSymbols(fv) == lv
            }
        ),
        LocalAllowRule(
            id: "ferros-raw-ptr-no-deref",
            reason: "ferros does not dereference raw pointers (`*const T`, `*mut T`, or C pointers) in `locals`, "
                + "while lldb's SBValue cannot distinguish Rust `&T` from raw pointers",
            matches: { _, _, f, l in
                guard f.available, l.available, f.value == "<addr>",
                      let lv = l.value, lv.hasPrefix("<addr> -> "),
                      let t = f.typeName else { return false }
                return t.hasPrefix("*const ") || t.hasPrefix("*mut ") || t.hasSuffix("*")
            }
        ),
        LocalAllowRule(
            id: "float-subnormal-format",
            reason: "Rust's shortest round-trip float formatter renders subnormal f32::from_bits(1) as `1e-45` "
                + "while lldb formats it to 9 significant digits (`1.40129846E-45`)",
            matches: { _, _, f, l in
                guard f.available, l.available, let fv = f.value, let lv = l.value else { return false }
                return lv.replacingOccurrences(of: "1.40129846E-45", with: "1e-45") == fv
            }
        ),
        LocalAllowRule(
            id: "lldb-c-generic-type-name",
            reason: "Apple lldb substitutes C primitive names (`unsigned char`, etc.) for Rust primitive generic "
                + "parameters in struct type names while all field values match",
            matches: { _, _, f, l in
                guard f.available, l.available, let fv = f.value, let lv = l.value else { return false }
                return matchesIgnoringGenericPrefix(ferros: fv, lldb: lv)
            }
        ),
        LocalAllowRule(
            id: "aslr-address-integer",
            reason: "`values_misc inspect` `stray` (`Callback.raw`) stores a function address cast to `usize`, "
                + "which differs because ferros runs with ASLR on and lldb with ASLR off",
            matches: { fixture, marker, f, l in
                fixture == "values_misc" && marker == "inspect" && f.name == "stray" && f.available && l.available
            }
        ),
        LocalAllowRule(
            id: "nondeterministic-mach-state",
            reason: "`soft_faults after_exception` locals hold live Mach exception-port state, uninitialized stack "
                + "arrays, and C bitfields that differ across launches",
            matches: { fixture, marker, f, _ in
                fixture == "soft_faults" && marker == "after_exception"
                    && ["behaviors", "flavors", "handlers", "masks", "message", "reply_port"].contains(f.name)
            }
        ),
    ]

    /// Types that ferros formats with Rust-specific formatters where Apple lldb (without a
    /// Rust plugin) exposes raw DWARF struct internals.
    static func isRustStdFormattedType(_ typeName: String) -> Bool {
        let prefixes = [
            "alloc::", "std::", "core::",
            "&str", "&mut str", "&[", "&mut [", "&dyn ", "&mut dyn ",
            "*const [", "*mut [", "*const str", "*mut str",
        ]
        if prefixes.contains(where: { typeName.hasPrefix($0) }) { return true }
        // Reference to a std/alloc/core type (e.g. `&alloc::string::String`, `&core::ffi::c_str::CStr`).
        if typeName.hasPrefix("&") {
            let inner = typeName.drop(while: { $0 == "&" })
            let stripped = inner.hasPrefix("mut ") ? inner.dropFirst(4) : inner
            if stripped.hasPrefix("alloc::") || stripped.hasPrefix("std::") || stripped.hasPrefix("core::") {
                return true
            }
        }
        return false
    }

    /// True when lldb's rendered value exposes raw DWARF fields of a Rust std/alloc/core
    /// type or `&str` inside an enclosing struct or array.
    static func containsLLDBRawRustStd(_ lldbValue: String) -> Bool {
        let markers = ["alloc::", "std::", "core::", "&str { data_ptr:"]
        return markers.contains(where: { lldbValue.contains($0) })
    }

    /// Strips `<symbol>` suffixes that ferros appends after `<addr>` for function pointers.
    static func stripFnPtrSymbols(_ text: String) -> String {
        guard let regex = try? NSRegularExpression(pattern: #"<addr> <[^>]+>"#) else { return text }
        let range = NSRange(location: 0, length: (text as NSString).length)
        return regex.stringByReplacingMatches(in: text, range: range, withTemplate: "<addr>")
    }

    /// True when both values are `<prefix><generic> { body }` with identical `{ body }` and
    /// the same unparameterized prefix before `<`.
    static func matchesIgnoringGenericPrefix(ferros: String, lldb: String) -> Bool {
        guard let fBrace = ferros.range(of: " { "), let lBrace = lldb.range(of: " { "),
              ferros[fBrace.lowerBound...] == lldb[lBrace.lowerBound...] else { return false }
        let fHead = ferros[..<fBrace.lowerBound]
        let lHead = lldb[..<lBrace.lowerBound]
        guard let fLt = fHead.firstIndex(of: "<"), let lLt = lHead.firstIndex(of: "<"),
              fHead.hasSuffix(">"), lHead.hasSuffix(">") else { return false }
        return fHead[..<fLt] == lHead[..<lLt]
    }

    /// Rules that describe how every comparison is made: never reported as fired.
    static let alwaysOn: Set<String> = ["lldb-sb-api", "pc-not-compared", "image-order"]

    static var usage: String {
        let rulesText = rules.map { rule in
            "  " + rule.id + "\n" + wrap(rule.text, width: 84, indent: "      ")
        }.joined(separator: "\n")
        let allowText = localAllowlist.map { entry in
            "  " + entry.id + "\n" + wrap(entry.reason, width: 84, indent: "      ")
        }.joined(separator: "\n")
        return """
            usage: ferros-dev oracle [options] [<fixture> [<marker>]] [-- <program args>...]

            Runs ferros (JSON lines) and `xcrun lldb --batch` on the ferros-tests fixture
            <fixture> (`nested_calls` or `ferros-fixture-nested_calls`), stops both at the line
            holding `// BREAK: <marker>` in fixtures/<fixture>.rs, fixtures/c/<fixture>.c, or
            fixtures/<fixture>/main.rs or lib.rs, and compares the stopped thread's backtrace
            (function, file:line, inlined) and the loaded images (path, UUID). Prints `match` or a diff. Builds the fixtures first
            (`cargo nextest run -p ferros-tests --no-run`) unless --no-build. Each debugger
            launches, stops, and kills its own copy of the fixture.

            The case table \(casesFile) gives each marker's program arguments,
            signals and exceptions, or a `skip: <reason>`. With no <fixture>, every case runs
            and a summary line follows; with <fixture>, its cases; with <marker>, that marker's
            cases (a marker the table does not list runs without arguments). Program arguments
            after `--` or any case option below replace the table with that one case.

            options:
              --ferros <bin>  ferros binary signed with the debugger entitlement (default:
                              $FERROS_BIN, relative to the current directory, else `cargo build -p ferros` and a signed copy
                              <exe>-signed, from signed-ferros)
              --timeout <s>   seconds each debugger may run before it and its fixture are
                              killed (default \(Int(defaultTimeout)))
              --save <dir>    also write each debugger's raw output to <dir>/ferros.jsonl and
                              <dir>/lldb.txt (for a bug report or a parser test sample); with
                              several cases, under <dir>/<fixture>-<marker>-<table line>/
              --cases <file>  read cases from <file> instead of the table
              --no-build      do not build the fixtures first; run the binaries already built
              --locals        also compare the stopped frame's arguments and locals against
                              lldb's SBFrame.GetVariables (opt-in)
              -v, --verbose   print both normalized backtraces (and locals with --locals) even
                              when they match

            case options (as in the table, one case from the command line; all but --send repeatable):
              --pass <SIG>         the fixture stops for <SIG> first; pass it to its handler
              --send <SIG>@<ms>    send <SIG> once the fixture has used <ms> ms of CPU (needs --pass)
              --exception <EXC_..> the fixture stops for this Mach exception first; continue past it
              --touch <f>[,<f>]    create empty files in the case directory `{dir}` first

            Normalization rules (applied before comparing; each one that changed something
            is printed under "rules applied", except lldb-sb-api, pc-not-compared and
            image-order, which describe how every run is compared and are never printed):
            \(rulesText)

            Locals allowlist (with --locals; known value/availability differences forgiven by
            `local-allowlist`; variable names and scopes are still compared strictly):
            \(allowText)

            Exit status (the worst over the cases): 0 match or skip, 1 difference, 2 usage or
            setup error.
            """
    }

    static func wrap(_ text: String, width: Int, indent: String) -> String {
        var lines: [String] = []
        var line = indent
        for word in text.split(separator: " ") {
            if line.count > indent.count && line.count + 1 + word.count > width {
                lines.append(line)
                line = indent
            }
            line += (line.count > indent.count ? " " : "") + word
        }
        lines.append(line)
        return lines.joined(separator: "\n")
    }

    // MARK: - Arguments

    struct Options: Equatable {
        /// Empty: every case in the table; with `marker` empty: every case of the fixture.
        var fixture = ""
        var marker = ""
        var ferros: String?
        var verbose = false
        /// `--no-build`: run the fixtures already built instead of building them first.
        var noBuild = false
        /// `--locals`: also compare the stopped frame's arguments and locals.
        var locals = false
        var timeout = Oracle.defaultTimeout
        var save: String?
        var cases: String?
        var programArgs: [String] = []
        /// `--` was given: the program arguments come from the command line, not the table.
        var argsGiven = false
        /// Case options from `--pass`, `--send`, `--exception`, `--touch`, in the table's
        /// `name=value` form.
        var caseOptions: [String] = []

        /// The command line names its own case instead of the table's.
        var adHoc: Bool { argsGiven || !caseOptions.isEmpty }
    }

    enum Stop: Error, Equatable {
        case help
        case usage(String)
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var positional: [String] = []
        var rest = args[...]
        while let arg = rest.popFirst() {
            switch arg {
            case "--ferros":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("--ferros needs a path") }
                o.ferros = v
            case "--timeout":
                guard let v = rest.popFirst(), let t = Double(v), t.isFinite, t > 0 else {
                    throw Stop.usage("--timeout needs a positive number of seconds")
                }
                o.timeout = t
            case "--save":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("--save needs a directory") }
                o.save = v
            case "--cases":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("--cases needs a file") }
                o.cases = v
            case "--pass", "--send", "--exception", "--touch":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("\(arg) needs a value") }
                o.caseOptions.append("\(arg.dropFirst(2))=\(v)")
            case "-v", "--verbose": o.verbose = true
            case "--no-build": o.noBuild = true
            case "--locals": o.locals = true
            case "-h", "--help", "help": throw Stop.help
            case "--":
                o.programArgs = Array(rest)
                o.argsGiven = true
                rest = []
            default:
                if arg.hasPrefix("-") { throw Stop.usage("unknown option \(arg)") }
                positional.append(arg)
            }
        }
        guard positional.count <= 2 else { throw Stop.usage("expected at most <fixture> <marker>") }
        if o.adHoc && positional.count != 2 {
            throw Stop.usage("program arguments and case options need <fixture> <marker>")
        }
        if let first = positional.first {
            o.fixture = first.hasPrefix("ferros-fixture-") ? String(first.dropFirst("ferros-fixture-".count)) : first
        }
        if positional.count == 2 { o.marker = positional[1] }
        return o
    }

    /// The case the command line describes (`adHoc`), checked as a table line would be.
    /// Errors are `Stop.usage`, without a table line number; option values are not split.
    static func adHocCase(_ o: Options) throws -> Case {
        guard !o.fixture.isEmpty, !o.marker.isEmpty else { throw Stop.usage("expected <fixture> <marker>") }
        var c = Case(fixture: o.fixture, marker: o.marker, programArgs: o.programArgs)
        do {
            for option in o.caseOptions { try applyOption(option, to: &c) }
            try check(c)
        } catch CaseError.invalid(let message) {
            throw Stop.usage(message)
        }
        return c
    }

    // MARK: - Model

    /// One backtrace frame, as both debuggers are reduced to.
    struct Frame: Equatable {
        var function: String?
        var file: String?
        var line: Int?
        var inlined: Bool

        var display: String {
            let name = function ?? "<no name>"
            let at = file.map { " at \(($0 as NSString).lastPathComponent):\(line.map(String.init) ?? "?")" } ?? ""
            return name + at + (inlined ? " [inlined]" : "")
        }
    }

    /// One loaded image: path and UUID (32 uppercase hex digits after `uuid-format`).
    struct Image: Hashable {
        var path: String
        var uuid: String?
    }

    /// One argument or local variable of the stopped frame (`--locals`).
    struct Local: Equatable {
        var name: String
        /// `"argument"` or `"local"`, when known.
        var scope: String?
        /// Debugger-reported type name (used by `localAllowlist`; not compared directly
        /// because lldb uses C primitive names like `int` for Rust `i32`).
        var typeName: String?
        /// Normalized rendered value, or nil when unavailable.
        var value: String?
        var available: Bool

        var display: String {
            let sc = scope.map { "(\($0)) " } ?? ""
            let val = available ? (value ?? "<no value>") : (value ?? "<unavailable>")
            return "\(sc)\(name) = \(val)"
        }
    }

    /// What one debugger reported at the breakpoint.
    struct Capture: Equatable {
        var frames: [Frame]
        var images: [Image]
        var locals: [Local]? = nil
    }

    enum ParseError: Error, Equatable, CustomStringConvertible {
        case failed(String)
        var description: String {
            switch self { case .failed(let m): return m }
        }
    }

    // MARK: - ferros (pure)

    /// The ferros commands; `kill` ends the session so no fixture outlives it. One more
    /// `continue` per stop the case expects before the breakpoint (rules `signal-pass`,
    /// `exception-continue`): continuing from a signal stop passes the signal on.
    static func ferrosArgs(file: String, line: Int, program: String, programArgs: [String],
                           stopsBefore: Int = 0, locals: Bool = false) -> [String] {
        var args = ["launch", "--json", "-c", "break \(file):\(line)"]
        for _ in 0..<(1 + stopsBefore) { args += ["-c", "continue"] }
        args += ["-c", "backtrace", "-c", "images"]
        if locals { args += ["-c", "locals"] }
        args += ["-c", "kill", program]
        if !programArgs.isEmpty { args += ["--"] + programArgs }
        return args
    }

    /// Parses `ferros launch --json` output: each `continue` stop before the last must be
    /// one of `expected` (each used once, in any order), the last a breakpoint, then the
    /// `backtrace`, `images`, and (when `requireLocals`) `locals` responses.
    static func parseFerros(_ output: String, expected: [ExpectedStop] = [],
                            requireLocals: Bool = false) throws -> Capture {
        var frames: [Frame]?
        var images: [Image]?
        var locals: [Local]?
        var stopped = false
        var pending = expected
        for line in output.split(separator: "\n") where !line.trimmingCharacters(in: .whitespaces).isEmpty {
            guard let obj = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] else {
                throw ParseError.failed("ferros printed a line that is not a JSON object: \(line.prefix(200))")
            }
            let command = obj["command"] as? String
            if obj["kind"] as? String == "error" {
                let error = obj["error"] as? [String: Any]
                let message = "\(error?["code"] ?? "?"): \(error?["message"] ?? "?")"
                throw ParseError.failed("ferros `\(command ?? "?")` failed: \(message)")
            }
            guard obj["kind"] as? String == "response", let data = obj["data"] as? [String: Any] else { continue }
            switch command {
            case "continue":
                let reason = data["reason"] as? String ?? "?"
                let signal = data["signal"] as? Int
                let detail = data["detail"] as? String
                if !pending.isEmpty {
                    guard let i = pending.firstIndex(where: { $0.matches(reason: reason, signal: signal, detail: detail) })
                    else {
                        throw ParseError.failed("ferros stopped (reason: \(reason)\(signal.map { ", signal \($0)" } ?? "")"
                            + "\(detail.map { ", \($0)" } ?? "")) where the case expects "
                            + pending.map(\.description).joined(separator: " or "))
                    }
                    pending.remove(at: i)
                    continue
                }
                guard reason == "breakpoint" else {
                    let what = signal.map { "\(reason) \($0)" } ?? detail.map { "\(reason): \($0)" } ?? reason
                    throw ParseError.failed("ferros did not stop at the breakpoint (stop reason: \(what))")
                }
                stopped = true
            case "backtrace":
                frames = (data["frames"] as? [[String: Any]] ?? []).map { f in
                    let location = f["location"] as? [String: Any]
                    return Frame(function: f["function"] as? String, file: location?["file"] as? String,
                                 line: location?["line"] as? Int, inlined: f["kind"] as? String == "inlined")
                }
            case "images":
                images = (data["images"] as? [[String: Any]] ?? []).map { i in
                    let build = i["build_id"] as? [String: Any]
                    let uuid = build?["kind"] as? String == "known" ? build?["value"] as? String : nil
                    return Image(path: i["path"] as? String ?? "", uuid: uuid)
                }
            case "locals":
                locals = (data["variables"] as? [[String: Any]] ?? []).map { v in
                    Local(name: v["name"] as? String ?? "",
                          scope: v["scope"] as? String,
                          typeName: v["type_name"] as? String,
                          value: v["value"] as? String,
                          available: v["available"] as? Bool ?? true)
                }
            default: continue
            }
        }
        guard stopped else { throw ParseError.failed("ferros never reported the breakpoint stop") }
        guard let frames else { throw ParseError.failed("ferros printed no backtrace") }
        guard let images else { throw ParseError.failed("ferros printed no image list") }
        if requireLocals && locals == nil { throw ParseError.failed("ferros printed no locals") }
        return Capture(frames: frames, images: images, locals: locals)
    }

    // MARK: - lldb (pure)

    /// Python run inside lldb (`script`) after the stop: the process state, then for every
    /// thread stopped at a breakpoint its frames from the SB API (SBFrame.IsInlined,
    /// GetFunctionName, GetLineEntry), one JSON object per frame so no character in a
    /// function name or path can shift a field. Not lldb's `bt` text: its
    /// `${function.is-inlined}` format variable marks the wrong frame of an inlined chain
    /// (see OracleTests). lldb's invalid line (0xffffffff) is written as no location.
    static let lldbScript = lldbScriptSource(locals: false)

    /// `lldbScript`, optionally also dumping frame 0's variables from
    /// `SBFrame.GetVariables(True, True, False, True)` as `ORACLE-LOCAL <json>` lines.
    static func lldbScriptSource(locals: Bool) -> String {
        var lines = [
            "import json",
            "p = lldb.process",
            "print('ORACLE-STATE|%s' % lldb.SBDebugger.StateAsCString(p.GetState()))",
        ]
        if locals {
            lines += [
                "def _fmt(v, d=0):",
                "  if v.GetError().Fail(): return None",
                "  ty = v.GetType()",
                "  bt = ty.GetCanonicalType().GetBasicType()",
                "  if bt == lldb.eBasicTypeUnsignedChar: return str(v.GetValueAsUnsigned())",
                "  if bt == lldb.eBasicTypeSignedChar: return str(v.GetValueAsSigned())",
                "  if ty.IsPointerType():",
                "    u = v.GetValueAsUnsigned()",
                "    if u == 0: return '0x0'",
                "    val = v.GetValue() or hex(u)",
                "    if d == 0:",
                "      dr = v.Dereference()",
                "      if dr.IsValid() and not dr.GetError().Fail():",
                "        dv = _fmt(dr, 1)",
                "        if dv is not None: return val + ' -> ' + dv",
                "    return val",
                "  if ty.IsArrayType():",
                "    n = v.GetNumChildren()",
                "    els = [_fmt(v.GetChildAtIndex(i), d + 1) or '?' for i in range(min(n, 16))]",
                "    return '[' + ', '.join(els) + (', ...' if n > 16 else '') + ']'",
                "  val = v.GetValue()",
                "  n = v.GetNumChildren()",
                "  if val is not None and n == 0: return val",
                "  if n > 0:",
                "    if d >= 4: return '...'",
                "    tn = v.GetTypeName() or ''",
                "    cs = [(v.GetChildAtIndex(i).GetName() or '', _fmt(v.GetChildAtIndex(i), d + 1) or '?') for i in range(min(n, 16))]",
                "    if tn.startswith('('): return '(' + ', '.join(x[1] for x in cs) + (',' if n == 1 else '') + ')'",
                "    if all(cs[i][0] == '__%d' % i for i in range(len(cs))): return tn + '(' + ', '.join(x[1] for x in cs) + ')'",
                "    return tn + ' { ' + ', '.join('%s: %s' % x for x in cs) + (' }' if n <= 16 else ', ... }')",
                "  return val or v.GetSummary()",
            ]
        }
        lines += [
            "for t in p:",
            "  if t.GetStopReason() != lldb.eStopReasonBreakpoint: continue",
            "  print('ORACLE-THREAD|%d|%s' % (t.GetIndexID(), t.GetName() or ''))",
            "  for f in t:",
            "    e = f.GetLineEntry()",
            "    v = e.IsValid() and e.GetFileSpec().IsValid() and e.GetLine() != 0xffffffff",
            "    print('ORACLE-FRAME ' + json.dumps({'frame': f.GetFrameID(), 'inlined': bool(f.IsInlined()),"
                + " 'function': f.GetFunctionName() or None, 'line': e.GetLine() if v else None,"
                + " 'file': e.GetFileSpec().fullpath if v else None}))",
        ]
        if locals {
            lines += [
                "  print('ORACLE-LOCALS')",
                "  f0 = t.GetFrameAtIndex(0)",
                "  for v in f0.GetVariables(True, True, False, True):",
                "    vt = v.GetValueType()",
                "    sc = 'argument' if vt == lldb.eValueTypeVariableArgument else ('local' if vt == lldb.eValueTypeVariableLocal else None)",
                "    ok = not v.GetError().Fail()",
                "    print('ORACLE-LOCAL ' + json.dumps({'name': v.GetName() or '', 'scope': sc,"
                    + " 'type': v.GetTypeName() or None, 'available': ok, 'value': _fmt(v) if ok else None}))",
            ]
        }
        return lines.joined(separator: "\n")
    }

    /// lldb's line number for "no line" (LLDB_INVALID_LINE_NUMBER).
    static let lldbInvalidLine = 0xffff_ffff

    /// `pass` signals are handed to the fixture without a stop (rule `signal-pass`);
    /// `exceptions` are continued past inside `script` (rule `exception-continue`).
    static func lldbArgs(file: String, line: Int, program: String, programArgs: [String],
                         pass: [Signal] = [], exceptions: [String] = [], locals: Bool = false) -> [String] {
        var args = ["lldb", "-x", "--batch"]
        for signal in Set(pass).sorted(by: { $0.number < $1.number }) {
            args += ["-o", "process handle \(signal.name) -s false -p true -n false"]
        }
        args += ["-o", "breakpoint set -f \"\(file)\" -l \(line)",
                 "-o", exceptions.isEmpty ? "run" : scriptCommand(lldbRunScript(exceptions: exceptions)),
                 "-o", scriptCommand(lldbScriptSource(locals: locals)), "-o", "image list -u -f", "-o", "process kill",
                 "-k", "process kill", "--", program]
        return args + programArgs
    }

    /// Lines lldb printed for the command echoed as `(lldb) <command>`, up to the next echo.
    static func section(_ lines: [Substring], prefix: String, last: Bool = false) -> [Substring]? {
        let echo: (Substring) -> Bool = { $0.hasPrefix("(lldb) " + prefix) }
        guard let start = last ? lines.lastIndex(where: echo) : lines.firstIndex(where: echo) else { return nil }
        let rest = lines[(start + 1)...]
        let end = rest.firstIndex(where: { $0.hasPrefix("(lldb) ") }) ?? lines.endIndex
        return Array(lines[(start + 1)..<end])
    }

    /// What lldb reported: one backtrace per thread stopped at the breakpoint (lldb may
    /// stop several threads at once; ferros reports one), optional per-thread frame-0 locals,
    /// and the image list.
    struct LLDBCapture: Equatable {
        var threads: [[Frame]]
        var images: [Image]
        var locals: [[Local]]? = nil
    }

    /// Parses lldb's batch output: the `script` section's ORACLE lines and `image list -u -f`.
    /// `exceptions`: the case's `exception=` stops, which the run script must have reported
    /// continuing past, in order and by exact name (`ORACLE-CONTINUE|<name>`).
    static func parseLLDB(_ output: String, exceptions: [String] = [],
                          requireLocals: Bool = false) throws -> LLDBCapture {
        let lines = Fixtures.lines(output)
        let continued = lines.filter { $0.hasPrefix("ORACLE-CONTINUE|") }.map { String($0.dropFirst("ORACLE-CONTINUE|".count)) }
        guard continued == exceptions else {
            let saw = continued.isEmpty ? "none" : continued.joined(separator: ", ")
            throw ParseError.failed("lldb did not stop for the case's exceptions (expected "
                + "\(exceptions.isEmpty ? "none" : exceptions.joined(separator: ", ")), continued past \(saw))")
        }
        // The last `script` echo: a case with `exception=` runs the program in an earlier one.
        guard let script = section(lines, prefix: "script ", last: true) else {
            throw ParseError.failed("lldb printed no oracle script output")
        }
        var threads: [[Frame]] = []
        var threadLocals: [[Local]?] = []
        var state: String?
        for line in script {
            if line.hasPrefix("ORACLE-STATE|") {
                state = String(line.dropFirst("ORACLE-STATE|".count))
            } else if line.hasPrefix("ORACLE-THREAD|") {
                threads.append([])
                threadLocals.append(nil)
            } else if line.hasPrefix("ORACLE-FRAME ") {
                let json = line.dropFirst("ORACLE-FRAME ".count)
                guard !threads.isEmpty,
                      let obj = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
                else { throw ParseError.failed("lldb frame line is malformed: \(line)") }
                var frame = Frame(function: obj["function"] as? String, file: obj["file"] as? String,
                                  line: obj["line"] as? Int, inlined: obj["inlined"] as? Bool ?? false)
                if frame.function?.isEmpty == true { frame.function = nil }
                if frame.file?.isEmpty == true { frame.file = nil }
                // Rule lldb-sb-api: lldb's invalid line, or a line without a file, is no location.
                if frame.line == lldbInvalidLine || frame.file == nil {
                    frame.line = nil
                    frame.file = nil
                }
                threads[threads.count - 1].append(frame)
            } else if line == "ORACLE-LOCALS" {
                guard !threads.isEmpty else { throw ParseError.failed("lldb ORACLE-LOCALS before ORACLE-THREAD") }
                threadLocals[threadLocals.count - 1] = []
            } else if line.hasPrefix("ORACLE-LOCAL ") {
                let json = line.dropFirst("ORACLE-LOCAL ".count)
                guard !threads.isEmpty,
                      let obj = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
                else { throw ParseError.failed("lldb local line is malformed: \(line)") }
                if threadLocals[threadLocals.count - 1] == nil {
                    threadLocals[threadLocals.count - 1] = []
                }
                let local = Local(
                    name: obj["name"] as? String ?? "",
                    scope: obj["scope"] as? String,
                    typeName: obj["type"] as? String,
                    value: obj["value"] as? String,
                    available: obj["available"] as? Bool ?? true
                )
                threadLocals[threadLocals.count - 1]?.append(local)
            }
        }
        guard let state else { throw ParseError.failed("lldb's oracle script did not run (no ORACLE-STATE line)") }
        guard state == "stopped" else { throw ParseError.failed("lldb did not stop at the breakpoint (process \(state))") }
        guard !threads.isEmpty, threads.allSatisfy({ !$0.isEmpty }) else {
            throw ParseError.failed("lldb stopped, but no thread is at the breakpoint")
        }
        let hasAnyLocals = threadLocals.contains { $0 != nil }
        if requireLocals && !threadLocals.allSatisfy({ $0 != nil }) {
            throw ParseError.failed("lldb printed no locals")
        }
        let locals: [[Local]]? = hasAnyLocals ? threadLocals.map { $0 ?? [] } : nil
        guard let list = section(lines, prefix: "image list") else { throw ParseError.failed("lldb printed no image list") }
        var images: [Image] = []
        for line in list {
            guard line.hasPrefix("["), let close = line.firstIndex(of: "]") else { continue }
            let rest = line[line.index(after: close)...].trimmingCharacters(in: .whitespaces)
            let first = rest.prefix(while: { !$0.isWhitespace })
            if first.count == 36, first.filter({ $0 == "-" }).count == 4 {
                images.append(Image(path: rest.dropFirst(36).trimmingCharacters(in: .whitespaces), uuid: String(first)))
            } else {
                images.append(Image(path: rest, uuid: nil))
            }
        }
        guard !images.isEmpty else { throw ParseError.failed("lldb listed no images") }
        return LLDBCapture(threads: threads, images: images, locals: locals)
    }

    /// The lldb thread to compare with ferros's: the one whose (normalized) frames match
    /// ferros's at the most indices, the first on a tie (rule `thread-choice`).
    static func chooseThread(_ threads: [[Frame]], like ferros: [Frame]) -> Int {
        func score(_ t: [Frame]) -> Int { zip(t, ferros).filter { $0 == $1 }.count - abs(t.count - ferros.count) }
        var best = 0
        for i in threads.indices.dropFirst() where score(threads[i]) > score(threads[best]) { best = i }
        return best
    }

    // MARK: - Normalization (pure, given a path resolver)

    /// `capture` with every rule applied; `fired` gets each rule id that changed something.
    /// `dedupeImages` (rule `image-duplicates`) is for lldb's list only: a duplicate in
    /// ferros's list stays and shows as a difference.
    static func normalize(_ capture: Capture, canonical: (String) -> String, dedupeImages: Bool = false,
                          fired: inout Set<String>) -> Capture {
        var frames: [Frame] = []
        for var f in capture.frames {
            if let name = f.function {
                let stripped = stripHash(name)
                if stripped != name { fired.insert("hash-suffix") }
                f.function = stripped
                if stripped.hasPrefix("___lldb_unnamed_symbol") {
                    fired.insert("unnamed-symbol")
                    f.function = nil
                }
            }
            if f.line == 0 {
                fired.insert("line-zero")
                f.line = nil
                f.file = nil
            }
            if let file = f.file {
                let c = canonical(file)
                if c != file { fired.insert("path-canonical") }
                f.file = c
            }
            frames.append(f)
        }
        if let start = frames.firstIndex(where: { stackRoots.contains($0.function ?? "") }), start + 1 < frames.count {
            fired.insert("below-root")
            frames.removeSubrange((start + 1)...)
        }
        var images: [Image] = []
        var seen = Set<Image>()
        for var i in capture.images {
            let c = canonical(i.path)
            if c != i.path { fired.insert("path-canonical") }
            i.path = c
            if let u = i.uuid {
                let n = u.replacingOccurrences(of: "-", with: "").uppercased()
                i.uuid = n.isEmpty ? nil : n
                if i.uuid != u { fired.insert("uuid-format") }
            }
            if !dedupeImages || seen.insert(i).inserted {
                images.append(i)
            } else {
                fired.insert("image-duplicates")
            }
        }
        let locals = capture.locals.map { normalizeLocals($0, fired: &fired) }
        return Capture(frames: frames, images: images, locals: locals)
    }

    /// Normalizes local values (rules `local-char-format`, `local-addr`).
    static func normalizeLocals(_ locals: [Local], fired: inout Set<String>) -> [Local] {
        locals.map { local in
            var copy = local
            if let value = copy.value {
                var v = normalizeLLDBChars(value, fired: &fired)
                v = normalizeHexAddresses(v, fired: &fired)
                copy.value = v
            }
            return copy
        }
    }

    /// Replaces lldb's `U+<4..6 hex>` character notation with Rust's single-quoted literal
    /// (rule `local-char-format`).
    static func normalizeLLDBChars(_ text: String, fired: inout Set<String>) -> String {
        guard text.contains("U+") else { return text }
        guard let regex = try? NSRegularExpression(pattern: #"(?<![A-Za-z0-9_])U\+([0-9A-Fa-f]{4,6})(?![A-Za-z0-9_])"#)
        else { return text }
        let ns = text as NSString
        let matches = regex.matches(in: text, range: NSRange(location: 0, length: ns.length))
        guard !matches.isEmpty else { return text }
        var out = text
        for m in matches.reversed() {
            let hex = ns.substring(with: m.range(at: 1))
            guard let cp = UInt32(hex, radix: 16), let scalar = Unicode.Scalar(cp),
                  let range = Range(m.range, in: out) else { continue }
            let rendered: String
            switch scalar.value {
            case 0x00: rendered = "'\\0'"
            case 0x09: rendered = "'\\t'"
            case 0x0A: rendered = "'\\n'"
            case 0x0D: rendered = "'\\r'"
            case 0x27: rendered = "'\\''"
            case 0x5C: rendered = "'\\\\'"
            default: rendered = "'\(scalar)'"
            }
            out.replaceSubrange(range, with: rendered)
            fired.insert("local-char-format")
        }
        return out
    }

    /// Replaces non-zero `0x<hex>` addresses with `<addr>` and zero addresses (`0x0000...`)
    /// with `0x0` (rule `local-addr`).
    static func normalizeHexAddresses(_ text: String, fired: inout Set<String>) -> String {
        guard text.contains("0x") || text.contains("0X") else { return text }
        guard let regex = try? NSRegularExpression(pattern: #"(?<![A-Za-z0-9_])0[xX]([0-9A-Fa-f]+)(?![A-Za-z0-9_])"#)
        else { return text }
        let ns = text as NSString
        let matches = regex.matches(in: text, range: NSRange(location: 0, length: ns.length))
        guard !matches.isEmpty else { return text }
        var out = text
        for m in matches.reversed() {
            let full = ns.substring(with: m.range)
            let hex = ns.substring(with: m.range(at: 1))
            guard let range = Range(m.range, in: out) else { continue }
            let replacement = hex.allSatisfy({ $0 == "0" }) ? "0x0" : "<addr>"
            if replacement != full {
                out.replaceSubrange(range, with: replacement)
                fired.insert("local-addr")
            }
        }
        return out
    }

    /// Functions at the bottom of a thread's stack (rule `below-root`).
    static let stackRoots: Set<String> = ["start", "_pthread_start", "_pthread_wqthread"]

    /// `name` without a trailing `::h<16 hex>` (Rust legacy mangling hash).
    static func stripHash(_ name: String) -> String {
        guard let r = name.range(of: "::h", options: .backwards) else { return name }
        let hash = name[r.upperBound...]
        guard hash.count == 16, hash.allSatisfy({ $0.isHexDigit }) else { return name }
        return String(name[..<r.lowerBound])
    }

    // MARK: - Comparison (pure)

    /// Readable difference lines; empty when the captures match. `short` shortens paths
    /// for display only. When both captures carry `locals`, compares them too (forgiving
    /// documented value/availability diffs in `localAllowlist`).
    static func diff(ferros: Capture, lldb: Capture, short: (String) -> String = { $0 },
                     fixture: String = "", marker: String = "",
                     fired: inout Set<String>, allowed: inout Set<String>) -> [String] {
        var out: [String] = []
        if ferros.frames != lldb.frames {
            let leadingInlined = ferros.frames.prefix(while: \.inlined).count
            let extra = ferros.frames.count - lldb.frames.count
            if extra > 0, extra <= leadingInlined, Array(ferros.frames.dropFirst(extra)) == lldb.frames {
                fired.insert("lldb-virtual-inline")
            } else {
                out.append("backtrace differs (ferros \(ferros.frames.count) frames, lldb \(lldb.frames.count)):")
                out.append(contentsOf: frameTable(ferros: ferros.frames, lldb: lldb.frames, short: short))
            }
        }
        var lldbByPath: [String: [Image]] = [:]
        for i in lldb.images { lldbByPath[i.path, default: []].append(i) }
        var ferrosByPath: [String: [Image]] = [:]
        for i in ferros.images { ferrosByPath[i.path, default: []].append(i) }
        var imageLines: [String] = []
        for path in Set(lldbByPath.keys).union(ferrosByPath.keys).sorted() {
            // Sorted lists, not sets: an image listed twice on one side is a difference.
            let f = (ferrosByPath[path] ?? []).map { $0.uuid ?? "none" }.sorted()
            let l = (lldbByPath[path] ?? []).map { $0.uuid ?? "none" }.sorted()
            if f == l { continue }
            if f.isEmpty {
                imageLines.append("  only lldb:  \(short(path)) \(l.joined(separator: ","))")
            } else if l.isEmpty {
                imageLines.append("  only ferros: \(short(path)) \(f.joined(separator: ","))")
            } else if Set(f) == Set(l) {
                imageLines.append("  listed \(f.count) times by ferros, \(l.count) by lldb: \(short(path)) "
                    + Set(f).sorted().joined(separator: ","))
            } else {
                imageLines.append("  uuid differs: \(short(path)) ferros \(f.joined(separator: ",")) "
                    + "lldb \(l.joined(separator: ","))")
            }
        }
        if !imageLines.isEmpty {
            out.append("images differ (ferros \(ferros.images.count), lldb \(lldb.images.count)):")
            out.append(contentsOf: imageLines)
        }
        if let fLocals = ferros.locals, let lLocals = lldb.locals {
            out.append(contentsOf: diffLocals(ferros: fLocals, lldb: lLocals, fixture: fixture, marker: marker,
                                              fired: &fired, allowed: &allowed))
        }
        return out
    }

    /// Convenience overload for callers that do not track local allowlist rules.
    static func diff(ferros: Capture, lldb: Capture, short: (String) -> String = { $0 }) -> [String] {
        var fired = Set<String>()
        var allowed = Set<String>()
        return diff(ferros: ferros, lldb: lldb, short: short, fired: &fired, allowed: &allowed)
    }

    /// Compares frame-0 locals grouped by variable name. Variable names and scopes are
    /// compared strictly; value/availability differences matching `localAllowlist` are
    /// forgiven and recorded in `allowed` (with `local-allowlist` in `fired`).
    static func diffLocals(ferros: [Local], lldb: [Local], fixture: String = "", marker: String = "",
                           fired: inout Set<String>, allowed: inout Set<String>) -> [String] {
        var fByName: [String: [Local]] = [:]
        for v in ferros { fByName[v.name, default: []].append(v) }
        var lByName: [String: [Local]] = [:]
        for v in lldb { lByName[v.name, default: []].append(v) }
        var lines: [String] = []
        for name in Set(fByName.keys).union(lByName.keys).sorted() {
            let fs = fByName[name] ?? []
            let ls = lByName[name] ?? []
            for i in 0..<max(fs.count, ls.count) {
                let f = i < fs.count ? fs[i] : nil
                let l = i < ls.count ? ls[i] : nil
                if let f, let l {
                    if f.scope != l.scope {
                        lines.append("  ! ferros: \(f.display)")
                        lines.append("    lldb:   \(l.display)")
                    } else if f.available == l.available && f.value == l.value {
                        continue
                    } else if let rule = localAllowlist.first(where: { $0.matches(fixture, marker, f, l) }) {
                        fired.insert("local-allowlist")
                        allowed.insert(rule.id)
                    } else {
                        lines.append("  ! ferros: \(f.display)")
                        lines.append("    lldb:   \(l.display)")
                    }
                } else if let f {
                    lines.append("  only ferros: \(f.display)")
                } else if let l {
                    lines.append("  only lldb:   \(l.display)")
                }
            }
        }
        guard !lines.isEmpty else { return [] }
        return ["locals differ (ferros \(ferros.count), lldb \(lldb.count)):"] + lines
    }

    /// Verbose listing of normalized locals (`=` match, `~` allowlisted, `!` diff).
    static func localTable(ferros: [Local], lldb: [Local], fixture: String = "", marker: String = "") -> [String] {
        var fByName: [String: [Local]] = [:]
        for v in ferros { fByName[v.name, default: []].append(v) }
        var lByName: [String: [Local]] = [:]
        for v in lldb { lByName[v.name, default: []].append(v) }
        var lines: [String] = []
        for name in Set(fByName.keys).union(lByName.keys).sorted() {
            let fs = fByName[name] ?? []
            let ls = lByName[name] ?? []
            for i in 0..<max(fs.count, ls.count) {
                let f = i < fs.count ? fs[i] : nil
                let l = i < ls.count ? ls[i] : nil
                if let f, let l {
                    if f.scope == l.scope && f.available == l.available && f.value == l.value {
                        lines.append("  = \(f.display)")
                    } else if f.scope == l.scope,
                              let rule = localAllowlist.first(where: { $0.matches(fixture, marker, f, l) }) {
                        lines.append("  ~ \(f.display) [allowlisted: \(rule.id)]")
                    } else {
                        lines.append("  ! ferros: \(f.display)")
                        lines.append("    lldb:   \(l.display)")
                    }
                } else if let f {
                    lines.append("  ! only ferros: \(f.display)")
                } else if let l {
                    lines.append("  ! only lldb:   \(l.display)")
                }
            }
        }
        return lines
    }

    /// One row per frame index: `=` when equal, `!` when not, with each side's frame.
    static func frameTable(ferros: [Frame], lldb: [Frame], short: (String) -> String = { $0 }) -> [String] {
        func show(_ f: Frame?) -> String {
            guard var f else { return "-" }
            f.file = f.file.map(short)
            return f.display
        }
        return (0..<max(ferros.count, lldb.count)).flatMap { i -> [String] in
            let f = i < ferros.count ? ferros[i] : nil
            let l = i < lldb.count ? lldb[i] : nil
            if f == l { return ["  = #\(i) \(show(f))"] }
            var lines = ["  ! #\(i) ferros: \(show(f))", "         lldb: \(show(l))"]
            if let f, let l, f.function == l.function, f.line == l.line, f.inlined == l.inlined, f.file != l.file {
                lines.append("         files: ferros \(f.file ?? "-") lldb \(l.file ?? "-")")
            }
            return lines
        }
    }

    // MARK: - System

    /// Resolves symlinks and `.`/`..`; a missing path is only standardized.
    static func canonicalPath(_ path: String) -> String {
        guard path.hasPrefix("/") else { return path }
        if let real = realpath(path, nil) {
            defer { free(real) }
            return String(cString: real)
        }
        return (path as NSString).standardizingPath
    }

    /// Seconds each debugger may take before its process group is killed.
    static let defaultTimeout = 60.0

    static func main(_ args: [String]) -> Int32 {
        let o: Options
        do {
            o = try parse(args)
        } catch Stop.help {
            print(usage)
            return 0
        } catch Stop.usage(let message) {
            warn("ferros-dev oracle: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        let context: Context
        let cases: [Case]
        do {
            (context, cases) = try prepare(o)
        } catch let e as Fixtures.Setup {
            warn("ferros-dev oracle: \(e.message)")
            return 2
        } catch Stop.usage(let message) {
            warn("ferros-dev oracle: \(message)")
            return 2
        } catch {
            warn("ferros-dev oracle: \(error)")
            return 2
        }
        var tally = Tally()
        for c in cases {
            let status = runCase(c, context: context, options: o, sweep: cases.count > 1)
            tally.add(status, skipped: c.skip != nil)
        }
        if cases.count > 1 { print(tally.summary) }
        return tally.worst
    }

    /// What every case of one invocation shares.
    struct Context {
        var repo: String
        var targetDir: String
        var ferros: String
        var save: String?
    }

    /// Counts of a run of cases; `worst` is the exit status (2 over 1 over 0).
    struct Tally: Equatable {
        var match = 0
        var diff = 0
        var skip = 0
        var error = 0
        var worst: Int32 = 0

        mutating func add(_ status: Int32, skipped: Bool) {
            if skipped {
                skip += 1
            } else {
                switch status {
                case 0: match += 1
                case 1: diff += 1
                default: error += 1
                }
            }
            worst = max(worst, status)
        }

        var summary: String {
            "oracle: \(match + diff + skip + error) cases: \(match) match, \(diff) diff, \(skip) skipped, \(error) setup errors"
        }
    }

    /// Resolves the repository, ferros and the cases to run.
    static func prepare(_ o: Options) throws -> (Context, [Case]) {
        let repo = try Fixtures.repoRoot()
        // A relative --ferros, FERROS_BIN, --save or --cases is relative to where the tool was started.
        let given = Fixtures.givenFerros(o.ferros)
        let save = o.save.map { Reap.canonical($0) }
        let casesPath = o.cases.map { Reap.canonical($0) } ?? "\(repo)/\(casesFile)"
        // cargo resolves the workspace from the current directory.
        FileManager.default.changeCurrentDirectoryPath(repo)
        let cases: [Case]
        if o.adHoc {
            cases = [try adHocCase(o)]
        } else {
            guard let text = try? String(contentsOfFile: casesPath, encoding: .utf8) else {
                throw Fixtures.Setup(message: "cannot read the case table \(casesPath)")
            }
            let table: [Case]
            do { table = try parseCases(text) } catch let e as ParseError {
                throw Fixtures.Setup(message: "\(casesPath): \(e)")
            }
            if let picked = select(table, fixture: o.fixture, marker: o.marker) {
                cases = picked
            } else if !o.marker.isEmpty {
                // A marker the table does not list runs with no arguments.
                cases = [Case(fixture: o.fixture, marker: o.marker)]
            } else {
                throw Fixtures.Setup(message: "no case for fixture '\(o.fixture)' in \(casesPath)")
            }
        }
        if !o.noBuild { try buildFixtures() }
        let targetDir = try Fixtures.targetDirectory()
        let ferros = try given ?? Fixtures.signedFerros(repo: repo)
        return (Context(repo: repo, targetDir: targetDir, ferros: ferros, save: save), cases)
    }

    /// The commands that build every fixture (and the test binaries) without running a test.
    static let buildCommand = ["cargo", "nextest", "run", "--cargo-quiet", "-p", "ferros-tests", "--no-run"]
    static let fixturesBuildCommand = ["cargo", "build", "--quiet", "-p", "ferros-fixtures"]

    /// Builds the fixtures, so a case never runs a stale binary; `--no-build` skips it.
    static func buildFixtures() throws {
        for cmd in [fixturesBuildCommand, buildCommand] {
            let out = run(cmd[0], Array(cmd.dropFirst()))
            guard out.ok else {
                throw Fixtures.Setup(message: "building the fixtures failed (\(cmd.joined(separator: " "))):\n"
                    + "\(out.stderr.suffix(2000))")
            }
        }
    }

    /// Runs one case and prints its result; returns 0 match (or skip), 1 difference, 2 setup error.
    static func runCase(_ c: Case, context: Context, options o: Options, sweep: Bool) -> Int32 {
        let options = c.summary.isEmpty ? "" : " [\(c.summary)]"
        if let reason = c.skip {
            print("\(Term.yellow("skip")) \(c.fixture) \(c.marker): \(reason)")
            return 0
        }
        do {
            return try compare(c, context: context, options: o, sweep: sweep)
        } catch let e as Fixtures.Setup {
            if sweep { print("\(Term.red("error")) \(c.fixture) \(c.marker)\(options)") }
            warn("ferros-dev oracle: \(c.fixture) \(c.marker): \(e.message)")
        } catch {
            if sweep { print("\(Term.red("error")) \(c.fixture) \(c.marker)\(options)") }
            warn("ferros-dev oracle: \(c.fixture) \(c.marker): \(error)")
        }
        return 2
    }

    /// The case directory for one debugger run (rule `case-dir`), or nil when the case needs none.
    static func caseDirectory(_ c: Case, staged: String, side: String) throws -> String? {
        guard c.needsDir else { return nil }
        let dir = "\(staged)/case-\(side)"
        let fm = FileManager.default
        do {
            try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
            for name in c.touch where !fm.createFile(atPath: "\(dir)/\(name)", contents: Data()) {
                throw Fixtures.Setup(message: "cannot create \(dir)/\(name)")
            }
        } catch let e as Fixtures.Setup {
            throw e
        } catch {
            throw Fixtures.Setup(message: "case directory \(dir): \(error.localizedDescription)")
        }
        return dir
    }

    /// Runs one debugger, sending the case's outside signal meanwhile (rule `signal-send`).
    static func runDebugger(_ name: String, _ executable: String, _ args: [String], send: Send?, staged: String,
                            timeout: Double) throws -> Output {
        let sender = send.map { SignalSender($0, dir: staged) }
        sender?.start()
        let out = run(executable, args, timeout: timeout)
        let sentTo = sender?.finish()
        guard !out.timedOut else {
            let signalNote = send.map { s in
                sentTo == nil ? "; \(s.signal.name) was never sent: the fixture did not use \(s.cpuMillis) ms of CPU"
                    : "; \(s.signal.name) was sent to \(sentTo!)"
            } ?? ""
            throw Fixtures.Setup(message: "\(name) did not finish within \(String(format: "%g", timeout)) s "
                + "(is the marker line reached?\(signalNote))\n--- \(name) output ---\n"
                + "\((out.stdout + out.stderr).suffix(2000))")
        }
        return out
    }

    static func compare(_ c: Case, context: Context, options o: Options, sweep: Bool) throws -> Int32 {
        let repo = context.repo
        let (file, line) = try Fixtures.markerSource(c.fixture, marker: c.marker, repo: repo)
        let built = try Fixtures.fixtureBinary(c.fixture, targetDir: context.targetDir)
        let staged = try Fixtures.stage(built, targetDir: context.targetDir, tag: "oracle")
        defer {
            for leaked in Fixtures.cleanUp(staged.dir) { warn("ferros-dev oracle: killed leftover fixture \(leaked)") }
        }
        let program = staged.binary
        let expected = c.expectedStops

        let ferrosDir = try caseDirectory(c, staged: staged.dir, side: "ferros")
        let ferrosRun = try runDebugger(
            "ferros", context.ferros,
            ferrosArgs(file: file, line: line, program: program, programArgs: c.args(dir: ferrosDir ?? ""),
                       stopsBefore: expected.count, locals: o.locals),
            send: c.send, staged: staged.dir, timeout: o.timeout)
        // A fixture ferros left running must not take lldb's outside signal (or its CPU).
        for leaked in Fixtures.killProcesses(in: staged.dir) {
            warn("ferros-dev oracle: killed fixture ferros left running \(leaked)")
        }
        let lldbDir = try caseDirectory(c, staged: staged.dir, side: "lldb")
        let lldbRun = try runDebugger(
            "lldb", "xcrun",
            lldbArgs(file: file, line: line, program: program, programArgs: c.args(dir: lldbDir ?? ""),
                     pass: c.pass, exceptions: c.exceptions, locals: o.locals),
            send: c.send, staged: staged.dir, timeout: o.timeout)
        if let root = context.save {
            let save = sweep ? "\(root)/\(c.fixture)-\(c.marker)\(c.line > 0 ? "-\(c.line)" : "")" : root
            let fm = FileManager.default
            do {
                try fm.createDirectory(atPath: save, withIntermediateDirectories: true)
                try ferrosRun.stdout.write(toFile: "\(save)/ferros.jsonl", atomically: true, encoding: .utf8)
                try (lldbRun.stdout + lldbRun.stderr).write(toFile: "\(save)/lldb.txt", atomically: true, encoding: .utf8)
            } catch {
                throw Fixtures.Setup(message: "--save \(save): \(error.localizedDescription)")
            }
        }
        let ferrosCapture: Capture
        let lldbCapture: LLDBCapture
        // ferros exits 1 when a command failed; the parse names the command and its error.
        do {
            ferrosCapture = try parseFerros(ferrosRun.stdout, expected: expected, requireLocals: o.locals)
        } catch let e as ParseError {
            throw Fixtures.Setup(message: "\(e) (ferros exited \(ferrosRun.status))\n--- ferros stdout ---\n"
                + "\(ferrosRun.stdout.suffix(2000))\n--- ferros stderr ---\n\(ferrosRun.stderr.suffix(500))")
        }
        guard ferrosRun.ok else {
            throw Fixtures.Setup(message: "ferros exited \(ferrosRun.status): \(ferrosRun.stderr.suffix(500))")
        }
        do {
            lldbCapture = try parseLLDB(lldbRun.stdout, exceptions: c.exceptions, requireLocals: o.locals)
        } catch let e as ParseError {
            throw Fixtures.Setup(message: "\(e)\n--- lldb output ---\n\((lldbRun.stdout + lldbRun.stderr).suffix(2000))")
        }

        var fired = Set<String>()
        if !c.pass.isEmpty { fired.insert("signal-pass") }
        if c.send != nil { fired.insert("signal-send") }
        if !c.exceptions.isEmpty { fired.insert("exception-continue") }
        if c.needsDir { fired.insert("case-dir") }
        let f = normalize(ferrosCapture, canonical: canonicalPath, fired: &fired)
        let threads = lldbCapture.threads.map {
            normalize(Capture(frames: $0, images: []), canonical: canonicalPath, fired: &fired).frames
        }
        let chosen = chooseThread(threads, like: f.frames)
        if threads.count > 1 { fired.insert("thread-choice") }
        let images = normalize(Capture(frames: [], images: lldbCapture.images), canonical: canonicalPath,
                               dedupeImages: true, fired: &fired)
        let lldbLocals = lldbCapture.locals.map { normalizeLocals($0[chosen], fired: &fired) }
        let l = Capture(frames: threads[chosen], images: images.images, locals: lldbLocals)
        let short: (String) -> String = { $0.hasPrefix(repo + "/") ? String($0.dropFirst(repo.count + 1)) : $0 }
        var allowed = Set<String>()
        let lines = diff(ferros: f, lldb: l, short: short, fixture: c.fixture, marker: c.marker,
                         fired: &fired, allowed: &allowed)
        let options = c.summary.isEmpty ? "" : " [\(c.summary)]"
        let what = "\(c.fixture) \(c.marker)\(options) (\((file as NSString).lastPathComponent):\(line))"
        let rulesFired = rules.map(\.id).filter { fired.contains($0) && !alwaysOn.contains($0) }
        let rulesNote = rulesFired.isEmpty ? "" : "; rules applied: \(rulesFired.joined(separator: ", "))"
        let allowNote = allowed.isEmpty ? "" : "; allowlist: \(localAllowlist.map(\.id).filter { allowed.contains($0) }.joined(separator: ", "))"
        let localsCount = f.locals.map { ", \($0.count) locals" } ?? ""
        if lines.isEmpty {
            print("\(Term.green("match")) \(what): \(f.frames.count) frames, \(f.images.count) images\(localsCount)\(rulesNote)\(allowNote)")
            if o.verbose {
                frameTable(ferros: f.frames, lldb: l.frames, short: short).forEach { print($0) }
                if let fl = f.locals, let ll = l.locals {
                    localTable(ferros: fl, lldb: ll, fixture: c.fixture, marker: c.marker).forEach { print($0) }
                }
            }
            return 0
        }
        print("\(Term.red("diff")) \(what)\(rulesNote)\(allowNote)")
        lines.forEach { print($0) }
        return 1
    }
}
