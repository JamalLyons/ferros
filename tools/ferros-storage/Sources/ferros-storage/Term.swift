import Darwin
import Foundation

/// ANSI styling and the live progress line.
///
/// Colors go to a terminal only: off when stdout is not a TTY (an agent or a pipe) or
/// `NO_COLOR` is set, forced on by `FORCE_COLOR`. The progress line goes to stderr and
/// redraws in place on a TTY; elsewhere it prints a line every 10%.
enum Term {
    static let color: Bool = {
        let env = ProcessInfo.processInfo.environment
        if env["FORCE_COLOR"] != nil { return true }
        if env["NO_COLOR"] != nil || env["TERM"] == "dumb" { return false }
        return isatty(STDOUT_FILENO) == 1
    }()
    static let liveProgress = isatty(STDERR_FILENO) == 1

    static var columns: Int {
        var size = winsize()
        if ioctl(STDOUT_FILENO, TIOCGWINSZ, &size) == 0, size.ws_col > 0 { return Int(size.ws_col) }
        if let cols = ProcessInfo.processInfo.environment["COLUMNS"].flatMap(Int.init) { return cols }
        return 160
    }

    private static func wrap(_ s: String, _ code: String) -> String {
        color && !s.isEmpty ? "\u{1B}[\(code)m\(s)\u{1B}[0m" : s
    }
    static func bold(_ s: String) -> String { wrap(s, "1") }
    static func dim(_ s: String) -> String { wrap(s, "2") }
    static func red(_ s: String) -> String { wrap(s, "31") }
    static func green(_ s: String) -> String { wrap(s, "32") }
    static func yellow(_ s: String) -> String { wrap(s, "33") }
    static func blue(_ s: String) -> String { wrap(s, "34") }
    static func magenta(_ s: String) -> String { wrap(s, "35") }
    static func cyan(_ s: String) -> String { wrap(s, "36") }

    /// Size colored by magnitude: >= 4 GB red, >= 1 GB yellow, else plain.
    static func size(_ bytes: UInt64, _ text: String) -> String {
        if bytes >= 4 << 30 { return red(text) }
        if bytes >= 1 << 30 { return yellow(text) }
        return text
    }
}

/// Thread-safe "n/total" progress reporter on stderr.
final class Progress {
    private let lock = NSLock()
    private let total: Int
    private let label: String
    private var done = 0
    private var lastDecile = -1

    init(_ label: String, total: Int) {
        self.label = label
        self.total = max(total, 1)
        draw(current: "")
    }

    func step(_ current: String) {
        lock.lock()
        defer { lock.unlock() }
        done += 1
        draw(current: current)
    }

    func finish() {
        if Term.liveProgress { FileHandle.standardError.write(Data("\r\u{1B}[K".utf8)) }
    }

    private func draw(current: String) {
        if Term.liveProgress {
            let width = 30
            let filled = done * width / total
            let bar = String(repeating: "#", count: filled) + String(repeating: ".", count: width - filled)
            let room = max(0, Term.columns - width - label.count - 20)
            let line = "\r\u{1B}[K\(label) [\(bar)] \(done)/\(total) \(current.prefix(room))"
            FileHandle.standardError.write(Data(line.utf8))
        } else {
            let decile = done * 10 / total
            guard decile != lastDecile else { return }
            lastDecile = decile
            FileHandle.standardError.write(Data("\(label) \(done)/\(total)\n".utf8))
        }
    }
}

/// An ASCII table. Cells carry plain text for width and an optional styled rendering.
struct Table {
    struct Cell {
        let text: String
        let styled: String
        init(_ text: String, _ style: (String) -> String = { $0 }) {
            self.text = text
            styled = style(text)
        }
    }

    let header: [String]
    var rows: [[Cell]] = []
    /// Columns that may be truncated (in order of preference) when the terminal is narrow.
    var shrinkable: [Int] = []
    var rightAligned: Set<Int> = []

    func render() -> String {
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
