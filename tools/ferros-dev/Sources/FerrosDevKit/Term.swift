import Darwin
import Foundation

/// ANSI styling and the live progress line.
///
/// Colors go to a terminal only: off when stdout is not a TTY (an agent or a pipe) or
/// `NO_COLOR` is set, forced on by `FORCE_COLOR`. The progress line goes to stderr and
/// redraws in place on a TTY; elsewhere it prints a line every 10%.
public enum Term {
    public static let color: Bool = {
        let env = ProcessInfo.processInfo.environment
        if env["FORCE_COLOR"] != nil { return true }
        if env["NO_COLOR"] != nil || env["TERM"] == "dumb" { return false }
        return isatty(STDOUT_FILENO) == 1
    }()
    public static let liveProgress = isatty(STDERR_FILENO) == 1

    public static var columns: Int {
        var size = winsize()
        if ioctl(STDOUT_FILENO, TIOCGWINSZ, &size) == 0, size.ws_col > 0 { return Int(size.ws_col) }
        if let cols = ProcessInfo.processInfo.environment["COLUMNS"].flatMap(Int.init) { return cols }
        return 160
    }

    private static func wrap(_ s: String, _ code: String) -> String {
        color && !s.isEmpty ? "\u{1B}[\(code)m\(s)\u{1B}[0m" : s
    }
    public static func bold(_ s: String) -> String { wrap(s, "1") }
    public static func dim(_ s: String) -> String { wrap(s, "2") }
    public static func red(_ s: String) -> String { wrap(s, "31") }
    public static func green(_ s: String) -> String { wrap(s, "32") }
    public static func yellow(_ s: String) -> String { wrap(s, "33") }
    public static func blue(_ s: String) -> String { wrap(s, "34") }
    public static func magenta(_ s: String) -> String { wrap(s, "35") }
    public static func cyan(_ s: String) -> String { wrap(s, "36") }

    /// Size colored by magnitude: >= 4 GB red, >= 1 GB yellow, else plain.
    public static func size(_ bytes: UInt64, _ text: String) -> String {
        if bytes >= 4 << 30 { return red(text) }
        if bytes >= 1 << 30 { return yellow(text) }
        return text
    }
}

/// Thread-safe "n/total" progress reporter on stderr. Redraws at most every 33 ms on a
/// terminal (a scan has thousands of steps); elsewhere prints a line every 10%.
public final class ProgressLine: @unchecked Sendable {
    private let lock = NSLock()
    private var total: Int
    private let label: String
    private var done = 0
    private var lastDecile = -1
    private var lastDraw: UInt64 = 0

    public init(_ label: String, total: Int) {
        self.label = label
        self.total = max(total, 1)
        draw(current: "", force: true)
    }

    public func reset(total: Int) {
        lock.lock()
        defer { lock.unlock() }
        self.total = max(total, 1)
        done = 0
        lastDecile = -1
        draw(current: "", force: true)
    }

    public func step(_ current: String) {
        lock.lock()
        defer { lock.unlock() }
        done += 1
        draw(current: current, force: done == total)
    }

    public func finish() {
        if Term.liveProgress { FileHandle.standardError.write(Data("\r\u{1B}[K".utf8)) }
    }

    private func draw(current: String, force: Bool) {
        if Term.liveProgress {
            let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
            guard force || now - lastDraw > 33_000_000 else { return }
            lastDraw = now
            let width = 30
            let filled = min(width, done * width / total)
            let bar = String(repeating: "#", count: filled) + String(repeating: ".", count: width - filled)
            let room = max(0, Term.columns - width - label.count - 20)
            let line = "\r\u{1B}[K\(label) [\(bar)] \(done)/\(total) \(current.suffix(room))"
            FileHandle.standardError.write(Data(line.utf8))
        } else {
            let decile = done * 10 / total
            guard decile != lastDecile else { return }
            lastDecile = decile
            FileHandle.standardError.write(Data("\(label) \(done)/\(total)\n".utf8))
        }
    }
}

/// Human-readable size.
public func human(_ bytes: UInt64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = Double(bytes)
    var unit = 0
    while value >= 1024 && unit < units.count - 1 {
        value /= 1024
        unit += 1
    }
    return unit < 2 ? "\(Int(value)) \(units[unit])" : String(format: "%.1f %@", value, units[unit])
}

/// Bytes free on the volume holding `path`, as Finder reports it (purgeable included).
public func freeSpace(_ path: String) -> UInt64? {
    let values = try? URL(fileURLWithPath: path).resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
    return values?.volumeAvailableCapacityForImportantUsage.map { UInt64(max(0, $0)) }
}

/// An ASCII table. Cells carry plain text for width and an optional styled rendering.
public struct Table {
    public struct Cell {
        public let text: String
        public let styled: String
        public init(_ text: String, _ style: (String) -> String = { $0 }) {
            self.text = text
            styled = style(text)
        }
    }

    public let header: [String]
    public var rows: [[Cell]] = []
    /// Columns that may be truncated (in order of preference) when the terminal is narrow.
    public var shrinkable: [Int] = []
    public var rightAligned: Set<Int> = []

    public init(header: [String]) {
        self.header = header
    }

    public func render() -> String {
        var widths = header.indices.map { i in
            max(header[i].count, rows.map { $0[i].text.count }.max() ?? 0)
        }
        // 3 characters per column separator plus the two outer borders.
        let overhead = widths.count * 3 + 1
        for col in shrinkable {
            let excess = widths.reduce(0, +) + overhead - Term.columns
            guard excess > 0 else { break }
            widths[col] = max(header[col].count, 12, widths[col] - excess)
        }
        let rule = "+" + widths.map { String(repeating: "-", count: $0 + 2) }.joined(separator: "+") + "+"
        var lines = [rule]
        lines.append(line(header.map { Cell($0, Term.bold) }, widths))
        lines.append(rule)
        for row in rows { lines.append(line(row, widths)) }
        lines.append(rule)
        return lines.joined(separator: "\n")
    }

    private func line(_ cells: [Cell], _ widths: [Int]) -> String {
        let parts = cells.indices.map { i -> String in
            let cell = cells[i]
            let width = widths[i]
            if cell.text.count > width {
                return Term.dim(String(cell.text.prefix(width - 1)) + "~")
            }
            let pad = String(repeating: " ", count: width - cell.text.count)
            return rightAligned.contains(i) ? pad + cell.styled : cell.styled + pad
        }
        return "| " + parts.joined(separator: " | ") + " |"
    }
}
