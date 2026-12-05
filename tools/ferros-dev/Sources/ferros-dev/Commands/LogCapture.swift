// `ferros-dev log-capture`: collect the evidence an integration run leaves outside its own
// output, for exactly the run's time window: unified-log entries of the processes that
// decide task_for_pid and code-signing questions (taskgated, taskgated-helper, authd,
// SecurityAgent, amfid), and crash reports (.ips) of ferros and its fixtures.
//
// `log show --last 3m` cut the window off on a long run and mixed in entries from before
// it; this reads [--since, --until] only. `just test-integration` records its start time
// in target/test-integration.start and `just log-capture` collects from then until now.
//
// Log source: OSLogStore at system scope (the OSLog system framework; no package
// dependency). logd grants that only to an administrator or a process with the
// com.apple.logging.local-store entitlement; when it is refused the tool says why and
// falls back to the `log show` command (which logd treats the same way, but which may
// work where the store does not, for example under another user's session). If neither
// works it still copies crash reports and exits 1. Current-process scope is no fallback:
// it holds only this tool's own entries, never the daemons'.
import Darwin
import FerrosDevKit
import Foundation
import OSLog

extension Commands {
    static let logCapture = Command(
        name: "log-capture", summary: "unified log and crash reports for a test run's time window",
        run: LogCapture.main)
}

/// Namespace for `ferros-dev log-capture`.
enum LogCapture {
    static let usage = """
        usage: ferros-dev log-capture --since <time> --out <dir> [--until <time>] [--source <src>]

        Writes into <dir> (created if missing):
          log.txt          every entry, one line each, oldest first
          <process>.json   one JSON array per process (empty array when it logged nothing)
          crash-reports/   copied .ips reports of `ferros` and `ferros-*` processes
                           (fixtures are ferros-fixture-*) modified in the window
          capture.txt      the window, the log source used, counts, and any errors

        Processes: \(processes.joined(separator: ", ")).
        Only entries with since <= time <= until are written.

        options:
          --since <time>   start of the window (required)
          --until <time>   end of the window (default: now)
          --out <dir>      output directory (required); files above are overwritten
          --source <src>   auto (default): OSLogStore at system scope, falling back to
                           `log show` when logd refuses it; store or log-show: only that one

        <time> is Unix epoch seconds (`date +%s`, fractions allowed) or ISO-8601 with a
        zone (2026-12-05T20:40:00Z, 2026-12-05T15:40:00.250-05:00).

        Reading other processes' entries needs an administrator account (CI runners and
        most developer Macs are) or root; sudo is not needed for an admin. When logd
        refuses both sources the tool prints why, still copies crash reports, and exits 1.
        Exit status: 0 all written, 1 log or a copy failed (everything else still written),
        2 usage.
        """

    /// The processes whose entries are captured, in output order.
    static let processes = ["taskgated", "taskgated-helper", "authd", "SecurityAgent", "amfid"]

    /// Crash report directories, the user's first. The system one is readable by members
    /// of _analyticsusers (administrators); unreadable directories are skipped.
    static var reportDirectories: [String] {
        // Retired/ too: macOS may move a report there before the capture runs; the
        // modification-time window still keeps older retired reports out.
        ["\(NSHomeDirectory())/Library/Logs/DiagnosticReports", "/Library/Logs/DiagnosticReports"]
            .flatMap { [$0, $0 + "/Retired"] }
    }

    enum Source: String, Equatable {
        case auto
        case store
        case logShow = "log-show"
    }

    struct Options: Equatable {
        var since: Date
        var until: Date?
        var out: String
        var source = Source.auto
    }

    enum Stop: Error, Equatable {
        case help
        case usage(String)
    }

    // MARK: - Arguments and time (pure)

    static func parse(_ args: [String]) throws -> Options {
        var since: Date?
        var until: Date?
        var out: String?
        var source = Source.auto
        var rest = args[...]
        func value(_ flag: String) throws -> String {
            guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("\(flag) needs a value") }
            return v
        }
        while let arg = rest.popFirst() {
            switch arg {
            case "--since":
                let v = try value(arg)
                guard let d = parseTime(v) else { throw Stop.usage("--since: not epoch seconds or ISO-8601 with a zone: \(v)") }
                since = d
            case "--until":
                let v = try value(arg)
                guard let d = parseTime(v) else { throw Stop.usage("--until: not epoch seconds or ISO-8601 with a zone: \(v)") }
                until = d
            case "--out":
                out = try value(arg)
            case "--source":
                let v = try value(arg)
                guard let s = Source(rawValue: v) else { throw Stop.usage("--source is auto, store or log-show, not \(v)") }
                source = s
            case "-h", "--help", "help": throw Stop.help
            default: throw Stop.usage("unknown argument \(arg)")
            }
        }
        guard let since else { throw Stop.usage("--since is required") }
        guard let out else { throw Stop.usage("--out is required") }
        if let until, until < since { throw Stop.usage("--until is before --since") }
        return Options(since: since, until: until, out: out, source: source)
    }

    /// Unix epoch seconds (`1764967200`, `1764967200.5`) or ISO-8601 with a zone
    /// (`2026-12-05T20:40:00Z`, fractional seconds allowed). A time without a zone is
    /// rejected: it would depend on this machine's time zone.
    static func parseTime(_ text: String) -> Date? {
        let s = text.trimmingCharacters(in: .whitespaces)
        if !s.isEmpty, s.allSatisfy({ $0.isASCII && ($0.isNumber || $0 == ".") }), s.filter({ $0 == "." }).count <= 1,
           let seconds = Double(s) {
            return Date(timeIntervalSince1970: seconds)
        }
        for options: ISO8601DateFormatter.Options in [[.withInternetDateTime, .withFractionalSeconds], [.withInternetDateTime]] {
            let f = ISO8601DateFormatter()
            f.formatOptions = options
            if let d = f.date(from: s) { return d }
        }
        return nil
    }

    /// ISO-8601 in UTC with milliseconds, the form every output file uses.
    static func iso(_ date: Date) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.string(from: date)
    }

    // MARK: - Entries (pure)

    /// One unified-log entry, whichever source it came from.
    struct Entry: Codable, Equatable {
        var date: Date
        var process: String
        var pid: Int
        /// `log`, `activity`, `signpost`, or the source's own event type.
        var kind: String
        /// `default`, `info`, `debug`, `error`, `fault`; empty for non-log kinds.
        var level: String
        var subsystem: String
        var category: String
        var message: String
    }

    static func inWindow(_ date: Date, since: Date, until: Date) -> Bool {
        date >= since && date <= until
    }

    /// The entries of `processes` inside the window, oldest first (stable for equal times).
    static func select(_ entries: [Entry], processes: [String], since: Date, until: Date) -> [Entry] {
        let wanted = Set(processes)
        return entries.enumerated()
            .filter { wanted.contains($0.element.process) && inWindow($0.element.date, since: since, until: until) }
            .sorted { ($0.element.date, $0.offset) < ($1.element.date, $1.offset) }
            .map(\.element)
    }

    /// One line of log.txt: `<time> <process>[<pid>] <level or kind> (<subsystem>:<category>) <message>`,
    /// with newlines in the message escaped so every entry stays one line.
    static func textLine(_ e: Entry) -> String {
        var line = "\(iso(e.date)) \(e.process)[\(e.pid)] \(e.kind == "log" ? e.level : e.kind)"
        if !e.subsystem.isEmpty || !e.category.isEmpty { line += " (\(e.subsystem):\(e.category))" }
        let message = e.message.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\n", with: "\\n")
        return line + " " + message
    }

    static let logShowTimestamp: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd HH:mm:ss.SSSSSSZ"
        return f
    }()

    /// `log show --start/--end` take `%Y-%m-%d %H:%M:%S%z`, whole seconds.
    static func logShowArgument(_ date: Date) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd HH:mm:ssZ"
        return f.string(from: date)
    }

    /// One line of `log show --style ndjson`; nil for the trailing `{"count":..,"finished":1}`
    /// record and anything else that is not an event.
    static func parseLogShowLine(_ line: String) -> Entry? {
        guard let data = line.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let stamp = obj["timestamp"] as? String,
              let date = logShowTimestamp.date(from: stamp) else { return nil }
        let path = obj["processImagePath"] as? String ?? ""
        let kind: String
        switch obj["eventType"] as? String ?? "" {
        case "logEvent": kind = "log"
        case "activityCreateEvent": kind = "activity"
        case "signpostEvent": kind = "signpost"
        case let other: kind = other
        }
        return Entry(date: date, process: (path as NSString).lastPathComponent, pid: obj["processID"] as? Int ?? 0,
                     kind: kind, level: kind == "log" ? (obj["messageType"] as? String ?? "").lowercased() : "",
                     subsystem: obj["subsystem"] as? String ?? "", category: obj["category"] as? String ?? "",
                     message: obj["eventMessage"] as? String ?? "")
    }

    // MARK: - Crash reports (pure)

    /// The process name in a crash report's file name, `<name>-YYYY-MM-DD-HHMMSS[.NNNN].ips`;
    /// nil for anything else.
    static func reportProcessName(fileName: String) -> String? {
        guard fileName.hasSuffix(".ips") else { return nil }
        var stem = Substring(fileName.dropLast(4))
        // Optional `.NNNN` counter ReportCrash adds when the name is taken.
        if let dot = stem.lastIndex(of: "."), stem[stem.index(after: dot)...].allSatisfy(\.isNumber) {
            stem = stem[..<dot]
        }
        // `-YYYY-MM-DD-HHMMSS`: 18 characters.
        let suffix = stem.suffix(18)
        let shape = "-0000-00-00-000000"
        guard suffix.count == 18, stem.count > 18,
              zip(suffix, shape).allSatisfy({ $1 == "0" ? $0.isNumber : $0 == $1 }) else { return nil }
        return String(stem.dropLast(18))
    }

    /// ferros itself (also the `ferros-integration-signed` copy tests run) and its fixtures.
    static func isFerrosProcess(_ name: String) -> Bool {
        name == "ferros" || name.hasPrefix("ferros-")
    }

    /// The process name in an .ips file's first line (a JSON header): `name`, else
    /// `app_name`, else `procName`. Nothing else of the report is read.
    static func headerProcessName(_ firstLine: String) -> String? {
        guard let data = firstLine.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        for key in ["name", "app_name", "procName"] {
            if let v = obj[key] as? String, !v.isEmpty { return v }
        }
        return nil
    }

    /// Whether to copy a report: an .ips modified in the window whose file name or header
    /// names a ferros process. `header` is read lazily, only for an in-window .ips whose
    /// file name does not already decide it.
    static func selectReport(fileName: String, modified: Date, since: Date, until: Date,
                             header: () -> String?) -> Bool {
        guard fileName.hasSuffix(".ips"), inWindow(modified, since: since, until: until) else { return false }
        if let name = reportProcessName(fileName: fileName), isFerrosProcess(name) { return true }
        return header().flatMap(headerProcessName).map(isFerrosProcess) ?? false
    }

    /// What `collect` produced: entries (nil when every source failed), the source used,
    /// error notes for capture.txt, and lines for stderr.
    struct Collected {
        var entries: [Entry]?
        var used = "none"
        var notes: [String] = []
        var warnings: [String] = []
    }

    /// Tries the sources `source` allows in order (the store, then `log show`) and stops at
    /// the first that works. A refused store is reported, never fatal.
    static func collect(source: Source, store: () throws -> [Entry], logShow: () throws -> [Entry]) -> Collected {
        var c = Collected()
        if source != .logShow {
            do {
                c.entries = try store()
                c.used = "OSLogStore(scope: .system)"
                return c
            } catch {
                let note = "OSLogStore(scope: .system) refused: \(error.localizedDescription) (\(error))"
                c.notes.append(note)
                c.warnings.append(note + (source == .auto ? "; falling back to `log show`" : ""))
            }
        }
        if source != .store {
            do {
                c.entries = try logShow()
                c.used = "log show"
                return c
            } catch {
                c.notes.append("\(error)")
                c.warnings.append("\(error)")
            }
        }
        return c
    }

    // MARK: - System

    /// OSLogStore at system scope. Throws when logd refuses it.
    static func readStore(since: Date, until: Date) throws -> [Entry] {
        let store = try OSLogStore(scope: .system)
        let predicate = NSPredicate(format: "process IN %@", processes)
        var result: [Entry] = []
        for e in try store.getEntries(at: store.position(date: since), matching: predicate) {
            if e.date > until { break } // entries come in time order
            guard let p = e as? OSLogEntryFromProcess, inWindow(e.date, since: since, until: until) else { continue }
            var kind = "log", level = "", subsystem = "", category = ""
            switch e {
            case let log as OSLogEntryLog:
                level = levelName(log.level)
                subsystem = log.subsystem
                category = log.category
            case is OSLogEntryActivity: kind = "activity"
            case let s as OSLogEntrySignpost:
                kind = "signpost"
                subsystem = s.subsystem
                category = s.category
            default: kind = String(describing: type(of: e))
            }
            result.append(Entry(date: e.date, process: p.process, pid: Int(p.processIdentifier), kind: kind,
                                level: level, subsystem: subsystem, category: category, message: e.composedMessage))
        }
        return result
    }

    static func levelName(_ level: OSLogEntryLog.Level) -> String {
        switch level {
        case .debug: return "debug"
        case .info: return "info"
        case .notice: return "default"
        case .error: return "error"
        case .fault: return "fault"
        default: return "undefined"
        }
    }

    struct SourceError: Error, CustomStringConvertible {
        let description: String
    }

    /// `log show` over the window (rounded out to whole seconds; `select` trims it back).
    static func readLogShow(since: Date, until: Date) throws -> [Entry] {
        let quoted = processes.map { "\"\($0)\"" }.joined(separator: ",")
        let end = Date(timeIntervalSince1970: (until.timeIntervalSince1970).rounded(.up))
        let out = run("/usr/bin/log", ["show", "--style", "ndjson", "--info", "--debug",
                                       "--start", logShowArgument(since), "--end", logShowArgument(end),
                                       "--predicate", "process IN {\(quoted)}"])
        guard out.ok else {
            let why = (out.stderr + out.stdout).trimmingCharacters(in: .whitespacesAndNewlines)
            throw SourceError(description: "`log show` exited \(out.status): \(why.isEmpty ? "no output" : why)")
        }
        return out.stdout.split(separator: "\n").compactMap { parseLogShowLine(String($0)) }
    }

    /// Copies selected reports into `dir`; returns the copied file names and any errors.
    static func copyReports(since: Date, until: Date, into dir: String) -> (copied: [String], errors: [String]) {
        let fm = FileManager.default
        var copied: [String] = []
        var errors: [String] = []
        for source in reportDirectories {
            guard let names = try? fm.contentsOfDirectory(atPath: source) else { continue } // missing or unreadable
            for name in names.sorted() {
                let path = source + "/" + name
                guard let modified = (try? fm.attributesOfItem(atPath: path))?[.modificationDate] as? Date else { continue }
                let chosen = selectReport(fileName: name, modified: modified, since: since, until: until) {
                    firstLine(of: path)
                }
                guard chosen else { continue }
                do {
                    try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
                    let destination = dir + "/" + name
                    if fm.fileExists(atPath: destination) { try fm.removeItem(atPath: destination) }
                    try fm.copyItem(atPath: path, toPath: destination)
                    copied.append(name)
                } catch {
                    errors.append("copy \(path): \(error.localizedDescription)")
                }
            }
        }
        return (copied, errors)
    }

    /// The first line of a file, reading at most 64 KB.
    static func firstLine(of path: String) -> String? {
        guard let handle = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? handle.close() }
        guard let data = try? handle.read(upToCount: 65536) else { return nil }
        let text = String(decoding: data, as: UTF8.self)
        return text.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init)
    }

    static func write(_ text: String, to path: String) throws {
        try Data(text.utf8).write(to: URL(fileURLWithPath: path), options: .atomic)
    }

    static func main(_ args: [String]) -> Int32 {
        let o: Options
        do {
            o = try parse(args)
        } catch Stop.help {
            print(usage)
            return 0
        } catch Stop.usage(let message) {
            warn("ferros-dev log-capture: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        let since = o.since
        let until = o.until ?? Date()
        let fm = FileManager.default
        do {
            try fm.createDirectory(atPath: o.out, withIntermediateDirectories: true)
        } catch {
            warn("ferros-dev log-capture: cannot create \(o.out): \(error.localizedDescription)")
            return 1
        }

        let collected = collect(source: o.source, store: { try readStore(since: since, until: until) },
                                logShow: { try readLogShow(since: since, until: until) })
        for line in collected.warnings { warn("ferros-dev log-capture: \(line)") }
        var notes = collected.notes
        let entries = collected.entries
        let sourceUsed = collected.used
        var failed = entries == nil
        if failed {
            warn("ferros-dev log-capture: no log source worked; writing crash reports only. "
                 + "Reading other processes' log entries needs an administrator account.")
        }
        let selected = select(entries ?? [], processes: processes, since: since, until: until)

        do {
            if entries != nil {
                try write(selected.map(textLine).joined(separator: "\n") + (selected.isEmpty ? "" : "\n"),
                          to: o.out + "/log.txt")
                let encoder = JSONEncoder()
                encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
                encoder.dateEncodingStrategy = .custom { date, enc in
                    var c = enc.singleValueContainer()
                    try c.encode(iso(date))
                }
                for process in processes {
                    let data = try encoder.encode(selected.filter { $0.process == process })
                    try data.write(to: URL(fileURLWithPath: o.out + "/\(process).json"), options: .atomic)
                }
            }
        } catch {
            notes.append("write: \(error.localizedDescription)")
            warn("ferros-dev log-capture: write: \(error.localizedDescription)")
            failed = true
        }

        let reports = copyReports(since: since, until: until, into: o.out + "/crash-reports")
        for e in reports.errors { warn("ferros-dev log-capture: \(e)") }
        notes += reports.errors
        failed = failed || !reports.errors.isEmpty

        let counts = processes.map { p in "\(p)=\(selected.filter { $0.process == p }.count)" }.joined(separator: " ")
        var summary = """
            window: \(iso(since)) .. \(iso(until))
            source: \(sourceUsed)
            entries: \(selected.count) (\(counts))
            first: \(selected.first.map { iso($0.date) } ?? "-")
            last: \(selected.last.map { iso($0.date) } ?? "-")
            crash reports: \(reports.copied.count)\(reports.copied.isEmpty ? "" : " (" + reports.copied.joined(separator: ", ") + ")")
            """
        if !notes.isEmpty { summary += "\nerrors:\n" + notes.map { "  " + $0 }.joined(separator: "\n") }
        try? write(summary + "\n", to: o.out + "/capture.txt")
        print("log-capture -> \(o.out)\n" + summary)
        return failed ? 1 : 0
    }
}
