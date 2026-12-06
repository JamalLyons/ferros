// `ferros-dev oracle <fixture> <marker>`: cross-check ferros against lldb at one breakpoint.
//
// Integration tests compare ferros's output with expectations written by hand. This runs
// both debuggers as subprocesses on the same ferros-tests fixture, stops each at the same
// `// BREAK: <marker>` line, and compares the stopped thread's backtrace (function name,
// source file:line, inlined or not, per frame) and the loaded images (path and UUID).
//
//   ferros: `ferros launch --json -c "break <file>:<line>" -c continue -c bt -c images -c kill`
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
// crates/ferros-tests/src/fixture.rs does, in fixtures/<name>.rs and then fixtures/c/<name>.c.
// ferros needs the debugger entitlement: without --ferros or FERROS_BIN, this builds it and
// signs a copy (`<exe>-oracle-signed`) as `just test-integration` does.
//
// Parsing, normalization and comparison are pure functions (OracleTests covers them with
// captured output). Every difference the comparison forgives is a named rule in
// `Oracle.rules`, listed by --help, and each rule that changed something is printed
// (`Oracle.alwaysOn` rules describe every run and are not).
//
// Exit status: 0 match, 1 difference, 2 usage or setup error (fixture not built, marker
// missing, a debugger failed or did not stop at the breakpoint).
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
        ("uuid-format", "UUIDs are compared as 32 uppercase hex digits: lldb prints them dashed and uppercase, "
            + "ferros as lowercase hex; ferros's unknown/absent build id and lldb's blank UUID both count as none"),
        ("image-order", "images are compared as a set keyed by path: the two debuggers list them in different orders"),
        ("image-duplicates", "an image lldb lists twice with the same path and UUID counts once (lldb lists "
            + "libRosetta.dylib twice); a duplicate in ferros's list is a difference"),
    ]

    /// Rules that describe how every comparison is made: never reported as fired.
    static let alwaysOn: Set<String> = ["lldb-sb-api", "pc-not-compared", "image-order"]

    static var usage: String {
        let rulesText = rules.map { rule in
            "  " + rule.id + "\n" + wrap(rule.text, width: 84, indent: "      ")
        }.joined(separator: "\n")
        return """
            usage: ferros-dev oracle [--ferros <bin>] [--timeout <s>] [--save <dir>] [-v] <fixture> <marker>
                             [-- <program args>...]

            Runs ferros (JSON lines) and `xcrun lldb --batch` on the ferros-tests fixture
            <fixture> (`nested_calls` or `ferros-fixture-nested_calls`), stops both at the line
            holding `// BREAK: <marker>` in fixtures/<fixture>.rs (or fixtures/c/<fixture>.c),
            and compares the stopped thread's backtrace (function, file:line, inlined) and the
            loaded images (path, UUID). Prints `match` or a diff. Build fixtures first with
            `cargo nextest run -p ferros-tests --no-run`. Each debugger launches, stops, and
            kills its own copy of the fixture.

            options:
              --ferros <bin>  ferros binary signed with the debugger entitlement (default:
                              $FERROS_BIN, relative to the current directory, else `cargo build -p ferros` and a signed copy
                              <exe>-oracle-signed, as `just test-integration` makes)
              --timeout <s>   seconds each debugger may run before it and its fixture are
                              killed (default \(Int(defaultTimeout)))
              --save <dir>    also write each debugger's raw output to <dir>/ferros.jsonl and
                              <dir>/lldb.txt (for a bug report or a parser test sample)
              -v, --verbose   print both normalized backtraces even when they match

            Normalization rules (applied before comparing; each one that changed something
            is printed under "rules applied", except lldb-sb-api, pc-not-compared and
            image-order, which describe how every run is compared and are never printed):
            \(rulesText)

            Exit status: 0 match, 1 difference, 2 usage or setup error.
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
        var fixture = ""
        var marker = ""
        var ferros: String?
        var verbose = false
        var timeout = Oracle.defaultTimeout
        var save: String?
        var programArgs: [String] = []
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
            case "-v", "--verbose": o.verbose = true
            case "-h", "--help", "help": throw Stop.help
            case "--":
                o.programArgs = Array(rest)
                rest = []
            default:
                if arg.hasPrefix("-") { throw Stop.usage("unknown option \(arg)") }
                positional.append(arg)
            }
        }
        guard positional.count == 2 else { throw Stop.usage("expected <fixture> <marker>") }
        o.fixture = positional[0].hasPrefix("ferros-fixture-")
            ? String(positional[0].dropFirst("ferros-fixture-".count)) : positional[0]
        o.marker = positional[1]
        return o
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

    /// What one debugger reported at the breakpoint.
    struct Capture: Equatable {
        var frames: [Frame]
        var images: [Image]
    }

    enum ParseError: Error, Equatable, CustomStringConvertible {
        case failed(String)
        var description: String {
            switch self { case .failed(let m): return m }
        }
    }

    // MARK: - Markers (pure)

    /// The 1-based line holding `// BREAK: <marker>` (first word after the colon), as
    /// `find_marker` in crates/ferros-tests/src/fixture.rs: nil when missing or duplicated.
    static func markerLine(source: String, marker: String) -> Int? {
        let target = marker.trimmingCharacters(in: .whitespaces)
        guard !target.isEmpty else { return nil }
        var found: Int?
        for (i, line) in Self.lines(source).enumerated() {
            guard let r = line.range(of: "// BREAK:") else { continue }
            let word = line[r.upperBound...].split(whereSeparator: { $0.isWhitespace }).first
            if word.map(String.init) == target {
                if found != nil { return nil }
                found = i + 1
            }
        }
        return found
    }

    /// `text` split at "\n" or "\r\n", as Rust's str::lines splits it. Swift reads "\r\n" as
    /// one Character, so it is a separator of its own.
    static func lines(_ text: String) -> [Substring] {
        text.split(omittingEmptySubsequences: false, whereSeparator: { $0 == "\n" || $0 == "\r\n" })
    }

    // MARK: - ferros (pure)

    /// The ferros commands; `kill` ends the session so no fixture outlives it.
    static func ferrosArgs(file: String, line: Int, program: String, programArgs: [String]) -> [String] {
        ["launch", "--json", "-c", "break \(file):\(line)", "-c", "continue", "-c", "backtrace", "-c", "images",
         "-c", "kill", program] + (programArgs.isEmpty ? [] : ["--"] + programArgs)
    }

    /// Parses `ferros launch --json` output: the `continue` stop must be a breakpoint, then
    /// the `backtrace` and `images` responses.
    static func parseFerros(_ output: String) throws -> Capture {
        var frames: [Frame]?
        var images: [Image]?
        var stopped = false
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
                guard reason == "breakpoint" else {
                    throw ParseError.failed("ferros did not stop at the breakpoint (stop reason: \(reason))")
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
            default: continue
            }
        }
        guard stopped else { throw ParseError.failed("ferros never reported the breakpoint stop") }
        guard let frames else { throw ParseError.failed("ferros printed no backtrace") }
        guard let images else { throw ParseError.failed("ferros printed no image list") }
        return Capture(frames: frames, images: images)
    }

    // MARK: - lldb (pure)

    /// Python run inside lldb (`script`) after the stop: the process state, then for every
    /// thread stopped at a breakpoint its frames from the SB API (SBFrame.IsInlined,
    /// GetFunctionName, GetLineEntry), one JSON object per frame so no character in a
    /// function name or path can shift a field. Not lldb's `bt` text: its
    /// `${function.is-inlined}` format variable marks the wrong frame of an inlined chain
    /// (see OracleTests). lldb's invalid line (0xffffffff) is written as no location.
    static let lldbScript = [
        "import json",
        "p = lldb.process",
        "print('ORACLE-STATE|%s' % lldb.SBDebugger.StateAsCString(p.GetState()))",
        "for t in p:",
        "  if t.GetStopReason() != lldb.eStopReasonBreakpoint: continue",
        "  print('ORACLE-THREAD|%d|%s' % (t.GetIndexID(), t.GetName() or ''))",
        "  for f in t:",
        "    e = f.GetLineEntry()",
        "    v = e.IsValid() and e.GetFileSpec().IsValid() and e.GetLine() != 0xffffffff",
        "    print('ORACLE-FRAME ' + json.dumps({'frame': f.GetFrameID(), 'inlined': bool(f.IsInlined()),"
            + " 'function': f.GetFunctionName() or None, 'line': e.GetLine() if v else None,"
            + " 'file': e.GetFileSpec().fullpath if v else None}))",
    ].joined(separator: "\n")

    /// lldb's line number for "no line" (LLDB_INVALID_LINE_NUMBER).
    static let lldbInvalidLine = 0xffff_ffff

    static func lldbArgs(file: String, line: Int, program: String, programArgs: [String]) -> [String] {
        let script = "script exec(\"" + lldbScript.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\n", with: "\\n").replacingOccurrences(of: "\"", with: "\\\"") + "\")"
        return ["lldb", "-x", "--batch",
                "-o", "breakpoint set -f \"\(file)\" -l \(line)",
                "-o", "run", "-o", script, "-o", "image list -u -f", "-o", "process kill",
                "-k", "process kill", "--", program] + programArgs
    }

    /// Lines lldb printed for the command echoed as `(lldb) <command>`, up to the next echo.
    static func section(_ lines: [Substring], prefix: String) -> [Substring]? {
        guard let start = lines.firstIndex(where: { $0.hasPrefix("(lldb) " + prefix) }) else { return nil }
        let rest = lines[(start + 1)...]
        let end = rest.firstIndex(where: { $0.hasPrefix("(lldb) ") }) ?? lines.endIndex
        return Array(lines[(start + 1)..<end])
    }

    /// What lldb reported: one backtrace per thread stopped at the breakpoint (lldb may
    /// stop several threads at once; ferros reports one), and the image list.
    struct LLDBCapture: Equatable {
        var threads: [[Frame]]
        var images: [Image]
    }

    /// Parses lldb's batch output: the `script` section's ORACLE lines and `image list -u -f`.
    static func parseLLDB(_ output: String) throws -> LLDBCapture {
        let lines = Self.lines(output)
        guard let script = section(lines, prefix: "script ") else {
            throw ParseError.failed("lldb printed no oracle script output")
        }
        var threads: [[Frame]] = []
        var state: String?
        for line in script {
            if line.hasPrefix("ORACLE-STATE|") {
                state = String(line.dropFirst("ORACLE-STATE|".count))
            } else if line.hasPrefix("ORACLE-THREAD|") {
                threads.append([])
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
            }
        }
        guard let state else { throw ParseError.failed("lldb's oracle script did not run (no ORACLE-STATE line)") }
        guard state == "stopped" else { throw ParseError.failed("lldb did not stop at the breakpoint (process \(state))") }
        guard !threads.isEmpty, threads.allSatisfy({ !$0.isEmpty }) else {
            throw ParseError.failed("lldb stopped, but no thread is at the breakpoint")
        }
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
        return LLDBCapture(threads: threads, images: images)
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
        return Capture(frames: frames, images: images)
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
    /// for display only.
    static func diff(ferros: Capture, lldb: Capture, short: (String) -> String = { $0 }) -> [String] {
        var out: [String] = []
        if ferros.frames != lldb.frames {
            out.append("backtrace differs (ferros \(ferros.frames.count) frames, lldb \(lldb.frames.count)):")
            out.append(contentsOf: frameTable(ferros: ferros.frames, lldb: lldb.frames, short: short))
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
        return out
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

    struct Setup: Error { let message: String }

    static func targetDirectory() throws -> String {
        let out = run("cargo", ["metadata", "--format-version", "1", "--no-deps"])
        guard out.ok, let obj = try? JSONSerialization.jsonObject(with: out.data) as? [String: Any],
              let dir = obj["target_directory"] as? String
        else { throw Setup(message: "cannot resolve the Cargo target directory: \(out.stderr.suffix(300))") }
        return dir
    }

    /// `<target>/debug/ferros-fixture-<name>`, else the newest build-script copy, as
    /// scripts/dwarfdump.sh resolves it.
    static func fixtureBinary(_ name: String, targetDir: String) throws -> String {
        let fm = FileManager.default
        let exe = "ferros-fixture-\(name)"
        let direct = "\(targetDir)/debug/\(exe)"
        if fm.isExecutableFile(atPath: direct) { return direct }
        let build = "\(targetDir)/debug/build"
        var best: (path: String, date: Date)?
        for dir in (try? fm.contentsOfDirectory(atPath: build)) ?? [] where dir.hasPrefix("ferros-tests") {
            for candidate in ["\(build)/\(dir)/out/\(exe)"] + ((try? fm.contentsOfDirectory(atPath: "\(build)/\(dir)"))
                ?? []).map({ "\(build)/\(dir)/\($0)/out/\(exe)" }) where fm.isExecutableFile(atPath: candidate) {
                let date = (try? fm.attributesOfItem(atPath: candidate)[.modificationDate] as? Date) ?? .distantPast
                if best == nil || date > best!.date { best = (candidate, date) }
            }
        }
        guard let best else {
            throw Setup(message: "fixture '\(name)' is not built (\(exe) not found under \(targetDir)/debug); "
                + "build it with: cargo nextest run -p ferros-tests --no-run")
        }
        return best.path
    }

    /// The fixture source holding the marker and its line.
    static func markerSource(_ name: String, marker: String, repo: String) throws -> (file: String, line: Int) {
        let dir = "\(repo)/crates/ferros-tests/fixtures"
        var tried: [String] = []
        for file in ["\(dir)/\(name).rs", "\(dir)/c/\(name).c"] {
            guard let source = try? String(contentsOfFile: file, encoding: .utf8) else { continue }
            tried.append(file)
            if let line = markerLine(source: source, marker: marker) { return (file, line) }
        }
        guard !tried.isEmpty else { throw Setup(message: "no fixture source \(dir)/\(name).rs") }
        throw Setup(message: "marker '\(marker)' not found exactly once in \(tried.joined(separator: " or "))")
    }

    /// A copy of `cargo build -p ferros`'s binary signed with the debugger entitlement
    /// (re-signed only when the build is newer than the copy).
    static func signedFerros(repo: String) throws -> String {
        let build = run("cargo", ["build", "--quiet", "--package=ferros", "--bin=ferros", "--message-format=json"])
        guard build.ok else { throw Setup(message: "cargo build -p ferros failed:\n\(build.stderr)") }
        var exe: String?
        for line in build.stdout.split(separator: "\n") {
            guard let obj = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let target = obj["target"] as? [String: Any], (target["kind"] as? [String]) == ["bin"],
                  let path = obj["executable"] as? String else { continue }
            exe = path
        }
        guard let exe else { throw Setup(message: "cargo reported no ferros executable") }
        let signed = exe + "-oracle-signed"
        let fm = FileManager.default
        func mtime(_ p: String) -> Date? { try? fm.attributesOfItem(atPath: p)[.modificationDate] as? Date }
        if let s = mtime(signed), let e = mtime(exe), s >= e { return signed }
        let staging = "\(signed).\(getpid()).tmp"
        defer { try? fm.removeItem(atPath: staging) }
        try? fm.removeItem(atPath: staging)
        do { try fm.copyItem(atPath: exe, toPath: staging) } catch {
            throw Setup(message: "copy \(exe): \(error.localizedDescription)")
        }
        let sign = run("codesign", ["--entitlements", "\(repo)/crates/ferros-macos/ferros.entitlements",
                                    "--force", "--sign", "-", staging])
        guard sign.ok else { throw Setup(message: "codesign failed:\n\(sign.stderr)") }
        guard rename(staging, signed) == 0 else {
            throw Setup(message: "rename \(staging): \(String(cString: strerror(errno)))")
        }
        return signed
    }

    /// Copies `binary` and its `.dSYM` into a fresh directory under `<target>/tmp/ferros-oracle/`,
    /// as the test harness stages fixtures: a cargo command running meanwhile cannot replace
    /// them, and every fixture either debugger launched is found by path afterwards.
    static func stage(_ binary: String, targetDir: String) throws -> (dir: String, binary: String) {
        let fm = FileManager.default
        let root = "\(targetDir)/tmp/ferros-oracle"
        let dir = "\(root)/\(getpid())-\(UInt32.random(in: 0...UInt32.max))"
        let name = (binary as NSString).lastPathComponent
        do {
            try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try fm.copyItem(atPath: binary, toPath: "\(dir)/\(name)")
            // The uplifted .dSYM is a symlink: copy what it points to.
            let dsym = binary + ".dSYM"
            if fm.fileExists(atPath: dsym) {
                try fm.copyItem(atPath: (dsym as NSString).resolvingSymlinksInPath, toPath: "\(dir)/\(name).dSYM")
            }
        } catch {
            try? fm.removeItem(atPath: dir)
            throw Setup(message: "stage \(binary) in \(dir): \(error.localizedDescription)")
        }
        return (Reap.canonical(dir), Reap.canonical("\(dir)/\(name)"))
    }

    /// Kills every process running from `dir` (a fixture a debugger left behind, for example
    /// after a timeout), then removes it. Returns the processes killed.
    @discardableResult
    static func cleanUp(_ dir: String) -> [String] {
        var killed: [String] = []
        for (pid, path) in Reap.processes() where Reap.matches(path: path, prefix: dir) {
            if kill(pid, SIGKILL) == 0 { killed.append("\(pid) \(path)") }
        }
        // Give the kernel a moment to release the executable before deleting it.
        if !killed.isEmpty { usleep(200_000) }
        try? FileManager.default.removeItem(atPath: dir)
        return killed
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
        do {
            return try compare(o)
        } catch let e as Setup {
            warn("ferros-dev oracle: \(e.message)")
            return 2
        } catch let e as ParseError {
            warn("ferros-dev oracle: \(e)")
            return 2
        } catch {
            warn("ferros-dev oracle: \(error)")
            return 2
        }
    }

    static func compare(_ o: Options) throws -> Int32 {
        let top = git(FileManager.default.currentDirectoryPath, "rev-parse", "--show-toplevel")
        guard top.ok, !top.text.isEmpty else { throw Setup(message: "not inside a ferros worktree") }
        let repo = top.text
        // A relative --ferros or FERROS_BIN is relative to where the tool was started.
        let env = ProcessInfo.processInfo.environment["FERROS_BIN"].flatMap { $0.isEmpty ? nil : $0 }
        let given = (o.ferros ?? env).map { Reap.canonical($0) }
        let save = o.save.map { Reap.canonical($0) }
        // cargo resolves the workspace from the current directory.
        FileManager.default.changeCurrentDirectoryPath(repo)
        let (file, line) = try markerSource(o.fixture, marker: o.marker, repo: repo)
        let targetDir = try targetDirectory()
        let built = try fixtureBinary(o.fixture, targetDir: targetDir)
        let ferros = try given ?? signedFerros(repo: repo)
        let staged = try stage(built, targetDir: targetDir)
        defer {
            for leaked in cleanUp(staged.dir) { warn("ferros-dev oracle: killed leftover fixture \(leaked)") }
        }
        let program = staged.binary

        let ferrosRun = run(ferros, ferrosArgs(file: file, line: line, program: program, programArgs: o.programArgs),
                            timeout: o.timeout)
        guard !ferrosRun.timedOut else {
            throw Setup(message: "ferros did not finish within \(String(format: "%g", o.timeout)) s (is the marker line reached?)\n"
                + "--- ferros stdout ---\n\(ferrosRun.stdout.suffix(2000))")
        }
        let lldbRun = run("xcrun", lldbArgs(file: file, line: line, program: program, programArgs: o.programArgs),
                          timeout: o.timeout)
        guard !lldbRun.timedOut else {
            throw Setup(message: "lldb did not finish within \(String(format: "%g", o.timeout)) s (is the marker line reached?)\n"
                + "--- lldb output ---\n\(lldbRun.stdout.suffix(2000))")
        }
        if let save {
            let fm = FileManager.default
            do {
                try fm.createDirectory(atPath: save, withIntermediateDirectories: true)
                try ferrosRun.stdout.write(toFile: "\(save)/ferros.jsonl", atomically: true, encoding: .utf8)
                try (lldbRun.stdout + lldbRun.stderr).write(toFile: "\(save)/lldb.txt", atomically: true, encoding: .utf8)
            } catch {
                throw Setup(message: "--save \(save): \(error.localizedDescription)")
            }
        }
        let ferrosCapture: Capture
        let lldbCapture: LLDBCapture
        // ferros exits 1 when a command failed; the parse names the command and its error.
        do { ferrosCapture = try parseFerros(ferrosRun.stdout) } catch let e as ParseError {
            throw Setup(message: "\(e) (ferros exited \(ferrosRun.status))\n--- ferros stdout ---\n"
                + "\(ferrosRun.stdout.suffix(2000))\n--- ferros stderr ---\n\(ferrosRun.stderr.suffix(500))")
        }
        guard ferrosRun.ok else {
            throw Setup(message: "ferros exited \(ferrosRun.status): \(ferrosRun.stderr.suffix(500))")
        }
        do { lldbCapture = try parseLLDB(lldbRun.stdout) } catch let e as ParseError {
            throw Setup(message: "\(e)\n--- lldb output ---\n\((lldbRun.stdout + lldbRun.stderr).suffix(2000))")
        }

        var fired = Set<String>()
        let f = normalize(ferrosCapture, canonical: canonicalPath, fired: &fired)
        let threads = lldbCapture.threads.map {
            normalize(Capture(frames: $0, images: []), canonical: canonicalPath, fired: &fired).frames
        }
        let chosen = chooseThread(threads, like: f.frames)
        if threads.count > 1 { fired.insert("thread-choice") }
        let images = normalize(Capture(frames: [], images: lldbCapture.images), canonical: canonicalPath,
                               dedupeImages: true, fired: &fired)
        let l = Capture(frames: threads[chosen], images: images.images)
        let short: (String) -> String = { $0.hasPrefix(repo + "/") ? String($0.dropFirst(repo.count + 1)) : $0 }
        let lines = diff(ferros: f, lldb: l, short: short)
        let what = "\(o.fixture) \(o.marker) (\((file as NSString).lastPathComponent):\(line))"
        let rulesFired = rules.map(\.id).filter { fired.contains($0) && !alwaysOn.contains($0) }
        let rulesNote = rulesFired.isEmpty ? "" : "; rules applied: \(rulesFired.joined(separator: ", "))"
        if lines.isEmpty {
            print("\(Term.green("match")) \(what): \(f.frames.count) frames, \(f.images.count) images\(rulesNote)")
            if o.verbose { frameTable(ferros: f.frames, lldb: l.frames, short: short).forEach { print($0) } }
            return 0
        }
        print("\(Term.red("diff")) \(what)\(rulesNote)")
        lines.forEach { print($0) }
        return 1
    }
}
