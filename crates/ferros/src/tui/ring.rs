//! Bounded ring buffer of captured program output, logpoint messages and dropped markers.
//!
//! Design: `docs/design/tui.md`, section 4 ("Program output"). Holds at most [`DEFAULT_MAX_LINES`]
//! lines and [`DEFAULT_MAX_BYTES`] bytes of text. Partial lines from consecutive chunks of the
//! same stream are joined; ANSI escape sequences and control characters are stripped so program
//! output can never inject terminal escapes into the TUI. Only SGR (color and style) sequences
//! of program output survive, in a line's [`OutputLine::styled`] copy, for the Output pane to
//! render as styles when program-output colors are on (issue #859). A carriage return (`\r`) restarts that
//! stream's open partial line: the next text on it replaces the line, so progress output such as
//! `50%\r60%\r` shows `60%`, while `\r\n` keeps the line.

use std::collections::VecDeque;

use ferros_controller::{LogpointMessage, Output, OutputStream};

/// Default line bound for the output ring buffer.
pub const DEFAULT_MAX_LINES: usize = 10_000;

/// Default byte bound for the output ring buffer (4 MiB).
pub const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Tab expansion width in spaces.
const TAB_WIDTH: usize = 4;

/// What produced a line in the Output pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind
{
    /// Captured program stdout.
    Stdout,
    /// Captured program stderr (marked `!`).
    Stderr,
    /// A logpoint message (marked `◆` / `@`).
    Log,
    /// A dropped-output or dropped-log marker (`… 12.4 KB dropped`).
    Dropped,
}

impl From<OutputStream> for OutputKind
{
    fn from(stream: OutputStream) -> Self
    {
        match stream {
            OutputStream::Stdout => Self::Stdout,
            OutputStream::Stderr => Self::Stderr,
        }
    }
}

/// One line stored in [`OutputRing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine
{
    /// Which stream or event produced this line.
    pub kind: OutputKind,
    /// Sanitized plain text (no trailing newline, no ANSI escapes or control characters).
    pub text: String,
    /// `text` with the program's SGR (color and style) sequences kept, when it had any: no
    /// other escape and no control character. `None` for a line without SGR.
    pub styled: Option<String>,
}

impl OutputLine
{
    /// Bytes this line stores: its text and its styled copy.
    fn cost(&self) -> usize
    {
        self.text.len() + self.styled.as_ref().map_or(0, String::len)
    }

    /// Set the line to `body`, which may hold SGR sequences.
    fn set(&mut self, body: &str)
    {
        if body.contains('\x1b') {
            self.text = strip_sgr(body);
            self.styled = Some(body.to_owned());
        } else {
            body.clone_into(&mut self.text);
            self.styled = None;
        }
    }
}

/// Bounded ring buffer of [`OutputLine`]s with partial-line joining and streaming ANSI stripping.
#[derive(Debug)]
pub struct OutputRing
{
    lines: VecDeque<OutputLine>,
    bytes: usize,
    max_lines: usize,
    max_bytes: usize,
    /// Sequence number of `lines[0]` (monotonically increases as older lines are evicted).
    first_seq: u64,
    /// Sequence numbers of the unterminated partial line of stdout and of stderr. Each
    /// stream keeps appending to its own line even after other lines were pushed after it.
    open_stdout: Option<u64>,
    open_stderr: Option<u64>,
    /// Whether the stream's last text ended in a carriage return: its next text replaces the
    /// open partial line instead of extending it.
    cr_stdout: bool,
    cr_stderr: bool,
    /// SGR sequences written before the stream's next line had any text, for that line.
    sgr_stdout: String,
    sgr_stderr: String,
    /// Per-stream streaming ANSI strippers so escapes split across chunks are stripped cleanly.
    stdout_ansi: AnsiStripper,
    stderr_ansi: AnsiStripper,
}

impl Default for OutputRing
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl OutputRing
{
    /// An empty ring buffer with [`DEFAULT_MAX_LINES`] and [`DEFAULT_MAX_BYTES`] bounds.
    #[must_use]
    pub fn new() -> Self
    {
        Self::with_limits(DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES)
    }

    /// An empty ring buffer bounded by `max_lines` and `max_bytes` (each at least 1).
    #[must_use]
    pub fn with_limits(max_lines: usize, max_bytes: usize) -> Self
    {
        Self {
            lines: VecDeque::new(),
            bytes: 0,
            max_lines: max_lines.max(1),
            max_bytes: max_bytes.max(1),
            first_seq: 0,
            open_stdout: None,
            open_stderr: None,
            cr_stdout: false,
            cr_stderr: false,
            sgr_stdout: String::new(),
            sgr_stderr: String::new(),
            stdout_ansi: AnsiStripper::for_stream(),
            stderr_ansi: AnsiStripper::for_stream(),
        }
    }

    /// Number of lines currently stored.
    #[must_use]
    pub fn len(&self) -> usize
    {
        self.lines.len()
    }

    /// Whether no lines are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.lines.is_empty()
    }

    /// Total UTF-8 text bytes currently stored across all lines.
    #[cfg(test)]
    #[must_use]
    pub const fn bytes(&self) -> usize
    {
        self.bytes
    }

    /// Sequence number of the oldest line currently in the ring.
    #[must_use]
    pub const fn first_seq(&self) -> u64
    {
        self.first_seq
    }

    /// Sequence number one past the newest line in the ring.
    #[cfg(test)]
    #[must_use]
    pub fn next_seq(&self) -> u64
    {
        self.next_seq_inner()
    }

    /// The line at index `index` (0 is the oldest stored line).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&OutputLine>
    {
        self.lines.get(index)
    }

    /// Append a batch of captured output chunks.
    pub fn push_output(&mut self, chunks: &[Output])
    {
        for chunk in chunks {
            self.push_chunk(chunk.stream, &chunk.text);
        }
    }

    /// Append one captured output chunk from `stream`, stripping ANSI escapes (all but SGR,
    /// which go to [`OutputLine::styled`]) and joining
    /// partial lines when the previous line is an open partial from the same stream. A `\r`
    /// makes the next text on that line replace it.
    pub fn push_chunk(&mut self, stream: OutputStream, text: &str)
    {
        if text.is_empty() {
            return;
        }
        let cleaned = match stream {
            OutputStream::Stdout => self.stdout_ansi.strip(text),
            OutputStream::Stderr => self.stderr_ansi.strip(text),
        };
        if cleaned.is_empty() {
            return;
        }
        let kind = OutputKind::from(stream);
        let mut parts = cleaned.split('\n').peekable();
        while let Some(part) = parts.next() {
            let ended_with_newline = parts.peek().is_some();
            let (replace, body, pending) = resolve_carriage_returns(part, *self.cr_mut(stream));
            *self.cr_mut(stream) = pending && !ended_with_newline;
            let open = self.open(stream).filter(|&seq| seq >= self.first_seq);
            if open.is_none() && !ended_with_newline && is_blank(part) {
                // Only SGR before the line's text (a separate `set_color` write): keep it for
                // the text that follows.
                let sgr = self.sgr_mut(stream);
                if sgr.len() + part.len() <= MAX_PENDING_SGR {
                    sgr.push_str(part);
                }
                continue;
            }
            if let Some(seq) = open {
                if replace {
                    self.clear_line(seq);
                }
                self.append_to(seq, body);
            } else if !is_blank(body) || ended_with_newline {
                let sgr = std::mem::take(self.sgr_mut(stream));
                if sgr.is_empty() {
                    self.push_line(kind, body);
                } else {
                    self.push_line(kind, &format!("{sgr}{body}"));
                }
            } else {
                continue;
            }
            let next = (!ended_with_newline).then(|| open.unwrap_or_else(|| self.next_seq_inner() - 1));
            *self.open_mut(stream) = next;
        }
    }

    const fn open(&self, stream: OutputStream) -> Option<u64>
    {
        match stream {
            OutputStream::Stdout => self.open_stdout,
            OutputStream::Stderr => self.open_stderr,
        }
    }

    const fn open_mut(&mut self, stream: OutputStream) -> &mut Option<u64>
    {
        match stream {
            OutputStream::Stdout => &mut self.open_stdout,
            OutputStream::Stderr => &mut self.open_stderr,
        }
    }

    const fn sgr_mut(&mut self, stream: OutputStream) -> &mut String
    {
        match stream {
            OutputStream::Stdout => &mut self.sgr_stdout,
            OutputStream::Stderr => &mut self.sgr_stderr,
        }
    }

    const fn cr_mut(&mut self, stream: OutputStream) -> &mut bool
    {
        match stream {
            OutputStream::Stdout => &mut self.cr_stdout,
            OutputStream::Stderr => &mut self.cr_stderr,
        }
    }

    fn next_seq_inner(&self) -> u64
    {
        self.first_seq + self.lines.len() as u64
    }

    /// Record a `Log` event (a logpoint hit). An open partial stdout/stderr line stays open.
    pub fn push_log(&mut self, message: &LogpointMessage)
    {
        if message.dropped_before > 0 {
            let noun = if message.dropped_before == 1 {
                "log message"
            } else {
                "log messages"
            };
            self.push_line(OutputKind::Dropped, &format!("{} {noun} dropped", message.dropped_before));
        }
        let cleaned = strip_ansi(&message.text);
        let prefix = format!("log {}: ", message.id.raw());
        let mut any = false;
        for line in cleaned.split('\n') {
            any = true;
            self.push_line(OutputKind::Log, &format!("{prefix}{line}"));
        }
        if !any {
            self.push_line(OutputKind::Log, &prefix);
        }
    }

    /// Record an `OutputDropped` marker. An open partial stdout/stderr line stays open.
    pub fn push_dropped(&mut self, bytes: u64)
    {
        self.push_line(OutputKind::Dropped, &format!("{} dropped", format_bytes(bytes)));
    }

    /// Append `part` to the line numbered `seq`, capping that line's length at `max_bytes`.
    fn append_to(&mut self, seq: u64, part: &str)
    {
        if part.is_empty() {
            return;
        }
        let Some(last) = usize::try_from(seq - self.first_seq).ok().and_then(|i| self.lines.get_mut(i)) else {
            return;
        };
        let old = last.cost();
        let mut body = last.styled.take().unwrap_or_else(|| std::mem::take(&mut last.text));
        let room = self.max_bytes.saturating_sub(body.len());
        body.push_str(truncate_styled(part, room));
        last.set(&body);
        self.bytes = self.bytes.saturating_sub(old) + last.cost();
        self.enforce_bounds();
    }

    /// Empty the line numbered `seq` (a carriage return followed by new text).
    fn clear_line(&mut self, seq: u64)
    {
        if let Some(line) = usize::try_from(seq - self.first_seq).ok().and_then(|i| self.lines.get_mut(i)) {
            self.bytes = self.bytes.saturating_sub(line.cost());
            line.text.clear();
            line.styled = None;
        }
    }

    /// Push a new line, capping its length at `max_bytes`, and evict older lines past the bounds.
    fn push_line(&mut self, kind: OutputKind, text: &str)
    {
        let mut line = OutputLine {
            kind,
            text: String::new(),
            styled: None,
        };
        line.set(truncate_styled(text, self.max_bytes));
        self.bytes += line.cost();
        self.lines.push_back(line);
        self.enforce_bounds();
    }

    /// Evict oldest lines until both line-count and byte-count bounds hold.
    fn enforce_bounds(&mut self)
    {
        while self.lines.len() > self.max_lines || (self.bytes > self.max_bytes && self.lines.len() > 1) {
            if let Some(evicted) = self.lines.pop_front() {
                self.bytes = self.bytes.saturating_sub(evicted.cost());
                self.first_seq += 1;
            }
        }
    }
}

/// Apply carriage returns within one line segment `part` (no `\n`), given whether the stream's
/// previous text ended in `\r` (`pending`).
///
/// Returns whether the open line must be emptied first, the text to append, and whether a `\r`
/// is still waiting for text after `part`. The last non-empty `\r`-separated piece wins; text
/// after a `\r` replaces the line, and a trailing `\r` (as in `\r\n`) keeps it.
fn resolve_carriage_returns(part: &str, pending: bool) -> (bool, &str, bool)
{
    let mut replace = false;
    let mut body = "";
    let mut pending = pending;
    for (i, piece) in part.split('\r').enumerate() {
        if i > 0 {
            pending = true;
        }
        if is_blank(piece) {
            continue;
        }
        if pending {
            replace = true;
            pending = false;
        }
        body = piece;
    }
    (replace, body, pending)
}

/// Format a byte count for dropped-output markers (`512 B`, `12.4 KB`, `1.5 MB`, `2.0 GB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String
{
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if bytes < KB {
        return format!("{bytes} B");
    }
    let (unit, suffix) = if bytes < MB {
        (KB, "KB")
    } else if bytes < GB {
        (MB, "MB")
    } else {
        (GB, "GB")
    };
    let tenths = (u128::from(bytes) * 10 + u128::from(unit / 2)) / u128::from(unit);
    let whole = tenths / 10;
    let frac = tenths % 10;
    format!("{whole}.{frac} {suffix}")
}

/// Strip ANSI escape sequences and control characters (including `\r`) from a standalone string.
#[must_use]
pub fn strip_ansi(input: &str) -> String
{
    AnsiStripper::default().strip(input)
}

/// Most SGR bytes held for a stream's next line before it has text; more are dropped.
const MAX_PENDING_SGR: usize = 256;

/// Longest SGR parameter list kept; a longer one is dropped like any other escape.
const MAX_SGR_PARAMS: usize = 64;

/// Streaming ANSI escape sequence and control-character stripper (bounded state).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct AnsiStripper
{
    state: AnsiState,
    /// Pass `\r` through (for [`OutputRing`]'s line restart) instead of dropping it.
    keep_cr: bool,
    /// Pass SGR sequences (`ESC [ <digits ; :> m`) through as `ESC [ ... m`; every other
    /// escape is still dropped.
    keep_sgr: bool,
    /// The current CSI sequence's parameters while they could still be an SGR's.
    sgr: String,
    /// Whether the current CSI sequence can still be a kept SGR.
    sgr_ok: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum AnsiState
{
    /// Plain text.
    #[default]
    Normal,
    /// Saw `ESC` (`\x1b`).
    Esc,
    /// Inside an `ESC` sequence with intermediate bytes (e.g. `ESC ( B`).
    EscIntermediate,
    /// Inside a CSI sequence (`ESC [` or 8-bit `\u{9b}`).
    Csi,
    /// Inside an OSC sequence (`ESC ]` or 8-bit `\u{9d}`).
    Osc,
    /// Saw `ESC` inside an OSC sequence (waiting for `\` to form ST).
    OscEsc,
    /// Inside a DCS / SOS / PM / APC string sequence (`ESC P`/`X`/`^`/`_`).
    StringTerm,
    /// Saw `ESC` inside a string sequence (waiting for `\` to form ST).
    StringTermEsc,
}

impl AnsiStripper
{
    /// A program stream's stripper: passes `\r` and SGR sequences through.
    const fn for_stream() -> Self
    {
        Self {
            state: AnsiState::Normal,
            keep_cr: true,
            keep_sgr: true,
            sgr: String::new(),
            sgr_ok: false,
        }
    }

    /// Start a CSI sequence.
    fn csi(&mut self)
    {
        self.state = AnsiState::Csi;
        self.sgr.clear();
        self.sgr_ok = self.keep_sgr;
    }

    /// Strip ANSI escapes and control characters from `input`, carrying parser state across chunks.
    fn strip(&mut self, input: &str) -> String
    {
        let mut out = String::with_capacity(input.len());
        for ch in input.chars() {
            self.feed(ch, &mut out);
        }
        out
    }

    fn feed(&mut self, ch: char, out: &mut String)
    {
        match self.state {
            AnsiState::Normal => match ch {
                '\x1b' => self.state = AnsiState::Esc,
                '\u{9b}' => self.csi(),
                '\u{9d}' => self.state = AnsiState::Osc,
                '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => self.state = AnsiState::StringTerm,
                '\n' => out.push('\n'),
                '\t' => {
                    for _ in 0..TAB_WIDTH {
                        out.push(' ');
                    }
                }
                '\r' if self.keep_cr => out.push('\r'),
                c if c.is_control() => {}
                c => out.push(c),
            },
            AnsiState::Esc => match ch {
                '[' => self.csi(),
                ']' => self.state = AnsiState::Osc,
                'P' | 'X' | '^' | '_' => self.state = AnsiState::StringTerm,
                ' '..='/' => self.state = AnsiState::EscIntermediate,
                '\x1b' => {}
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                // Final byte (`0`..=`~`) or malformed escape: return to normal text.
                _ => self.state = AnsiState::Normal,
            },
            AnsiState::EscIntermediate => match ch {
                ' '..='/' => {}
                '\x1b' => self.state = AnsiState::Esc,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                // Final byte (`0`..=`~`) or malformed escape: return to normal text.
                _ => self.state = AnsiState::Normal,
            },
            AnsiState::Csi => match ch {
                '0'..='9' | ';' | ':' if self.sgr_ok && self.sgr.len() < MAX_SGR_PARAMS => self.sgr.push(ch),
                ' '..='?' => self.sgr_ok = false,
                'm' if self.sgr_ok => {
                    self.state = AnsiState::Normal;
                    out.push_str("\x1b[");
                    out.push_str(&self.sgr);
                    out.push('m');
                }
                '\x1b' => self.state = AnsiState::Esc,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                // Final byte (`@`..=`~`) or malformed CSI: return to normal text.
                _ => self.state = AnsiState::Normal,
            },
            AnsiState::Osc => match ch {
                '\x07' | '\u{9c}' => self.state = AnsiState::Normal,
                '\x1b' => self.state = AnsiState::OscEsc,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                _ => {}
            },
            AnsiState::OscEsc => match ch {
                '\\' => self.state = AnsiState::Normal,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                _ => {
                    self.state = AnsiState::Esc;
                    self.feed(ch, out);
                }
            },
            AnsiState::StringTerm => match ch {
                '\u{9c}' => self.state = AnsiState::Normal,
                '\x1b' => self.state = AnsiState::StringTermEsc,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                _ => {}
            },
            AnsiState::StringTermEsc => match ch {
                '\\' => self.state = AnsiState::Normal,
                '\n' => {
                    self.state = AnsiState::Normal;
                    out.push('\n');
                }
                _ => self.state = AnsiState::StringTerm,
            },
        }
    }
}

/// `text` without its SGR sequences (`ESC [ ... m`, the only escape a stored line has).
fn strip_sgr(text: &str) -> String
{
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        rest = rest.find('m').map_or("", |end| &rest[end + 1..]);
    }
    out.push_str(rest);
    out
}

/// Whether `text` has no character outside its SGR sequences.
fn is_blank(text: &str) -> bool
{
    text.is_empty() || (text.starts_with('\x1b') && strip_sgr(text).is_empty())
}

/// The longest prefix of `text` of at most `max_bytes` bytes that does not end inside an SGR
/// sequence.
fn truncate_styled(text: &str, max_bytes: usize) -> &str
{
    let cut = truncate_utf8(text, max_bytes);
    if cut.len() == text.len() {
        return cut;
    }
    match cut.rfind('\x1b') {
        Some(at) if !cut[at..].contains('m') => &cut[..at],
        _ => cut,
    }
}

/// The longest prefix of `text` whose UTF-8 byte length is at most `max_bytes`.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str
{
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests
{
    use ferros_controller::{LogicalBreakpointId, ThreadId};

    use super::*;

    fn chunk(stream: OutputStream, text: &str) -> Output
    {
        Output {
            stream,
            text: text.to_owned(),
        }
    }

    #[test]
    fn partial_lines_are_joined_within_the_same_stream()
    {
        let mut ring = OutputRing::new();
        ring.push_output(&[
            chunk(OutputStream::Stdout, "hel"),
            chunk(OutputStream::Stdout, "lo "),
            chunk(OutputStream::Stdout, "world\nsecond"),
        ]);
        assert_eq!(ring.len(), 2);
        assert_eq!(
            ring.get(0),
            Some(&OutputLine {
                kind: OutputKind::Stdout,
                text: "hello world".to_owned(),
                styled: None
            })
        );
        assert_eq!(
            ring.get(1),
            Some(&OutputLine {
                kind: OutputKind::Stdout,
                text: "second".to_owned(),
                styled: None
            })
        );

        ring.push_chunk(OutputStream::Stdout, " line\n");
        assert_eq!(ring.len(), 2);
        assert_eq!(
            ring.get(1),
            Some(&OutputLine {
                kind: OutputKind::Stdout,
                text: "second line".to_owned(),
                styled: None
            })
        );
    }

    #[test]
    fn a_partial_line_is_joined_across_other_streams_and_markers()
    {
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "part1");
        ring.push_chunk(OutputStream::Stderr, "err\n");
        ring.push_dropped(12_698);
        ring.push_chunk(OutputStream::Stdout, "part2\n");
        ring.push_chunk(OutputStream::Stdout, "after\n");

        let lines: Vec<_> = (0..ring.len())
            .map(|i| ring.get(i).expect("line"))
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            vec![
                (OutputKind::Stdout, "part1part2"),
                (OutputKind::Stderr, "err"),
                (OutputKind::Dropped, "12.4 KB dropped"),
                (OutputKind::Stdout, "after"),
            ]
        );
    }

    #[test]
    fn an_evicted_partial_line_starts_a_new_one()
    {
        let mut ring = OutputRing::with_limits(2, 1024);
        ring.push_chunk(OutputStream::Stdout, "old");
        ring.push_chunk(OutputStream::Stderr, "a\nb\n");
        ring.push_chunk(OutputStream::Stdout, "new\n");
        let lines: Vec<_> = (0..ring.len()).map(|i| ring.get(i).expect("line").text.as_str()).collect();
        assert_eq!(lines, vec!["b", "new"]);
    }

    #[test]
    fn ansi_escapes_and_control_chars_are_stripped_including_across_chunk_boundaries()
    {
        assert_eq!(strip_ansi("\x1b[31;1mred\x1b[0m"), "red");
        assert_eq!(strip_ansi("\x1b]0;evil title\x07hello"), "hello");
        assert_eq!(strip_ansi("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\"), "link");
        assert_eq!(strip_ansi("\x1b[2J\x1b[Hcleared"), "cleared");
        assert_eq!(strip_ansi("\x1b(Bplain\x00\x07\x7f"), "plain");
        assert_eq!(strip_ansi("a\tb\r\nc"), "a    b\nc");

        // Escape sequence split across two stdout chunks.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "before \x1b[3");
        ring.push_chunk(OutputStream::Stdout, "1mred\x1b[0m after\n");
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.get(0).expect("line").text, "before red after");
    }

    #[test]
    fn program_sgr_is_kept_in_the_styled_copy_and_every_other_escape_is_dropped()
    {
        let mut ring = OutputRing::new();
        ring.push_chunk(
            OutputStream::Stdout,
            "\x1b[1;32mok\x1b[0m \x1b]0;title\x07\x1b[2J\x1b[?25l\x1b[3;4H\u{9b}31mx\x1b[m\n",
        );
        ring.push_chunk(OutputStream::Stdout, "plain\n");
        // An SGR split across chunks, and a non-SGR CSI ending in `m` with a private marker.
        ring.push_chunk(OutputStream::Stderr, "a\x1b[3");
        ring.push_chunk(OutputStream::Stderr, "3mb\x1b[>4;2mc\n");
        let line = |i| ring.get(i).expect("line");
        assert_eq!(line(0).text, "ok x");
        assert_eq!(line(0).styled.as_deref(), Some("\x1b[1;32mok\x1b[0m \x1b[31mx\x1b[m"));
        assert_eq!(line(1).styled, None);
        assert_eq!(line(2).text, "abc");
        assert_eq!(line(2).styled.as_deref(), Some("a\x1b[33mbc"));
        assert_eq!(
            ring.bytes(),
            "ok x".len() + line(0).styled.as_ref().map_or(0, String::len) + 5 + 3 + 8
        );

        // SGR written alone (a separate `set_color` write) colors the text that follows.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stderr, "\x1b[1m");
        ring.push_chunk(OutputStream::Stderr, "\x1b[32m");
        ring.push_chunk(OutputStream::Stderr, "   Compiling\x1b[0m demo\n");
        assert_eq!(ring.len(), 1);
        let line = ring.get(0).expect("line");
        assert_eq!(line.text, "   Compiling demo");
        assert_eq!(line.styled.as_deref(), Some("\x1b[1m\x1b[32m   Compiling\x1b[0m demo"));

        // A line holding only SGR before a `\r` does not replace the progress text.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[32m50%\r\x1b[0m\n");
        assert_eq!(ring.get(0).expect("line").text, "50%");
        // Truncation never ends inside an SGR sequence.
        let mut ring = OutputRing::with_limits(10, 8);
        ring.push_chunk(OutputStream::Stdout, "abcd\x1b[31mef\n");
        let line = ring.get(0).expect("line");
        assert_eq!(line.styled, None);
        assert_eq!(line.text, "abcd");
    }

    #[test]
    fn carriage_return_restarts_the_open_partial_line()
    {
        let texts = |ring: &OutputRing| -> Vec<String> {
            (0..ring.len()).map(|i| ring.get(i).expect("line").text.clone()).collect()
        };

        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "a\rb\n");
        assert_eq!(texts(&ring), vec!["b"]);

        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "50%\r60%\r");
        assert_eq!(texts(&ring), vec!["60%"]);
        // Progress split across chunks, interleaved with stderr: the stdout line restarts.
        ring.push_chunk(OutputStream::Stderr, "warn\n");
        ring.push_chunk(OutputStream::Stdout, "70");
        ring.push_chunk(OutputStream::Stdout, "%\r\x1b[2K100%\ndone\n");
        assert_eq!(texts(&ring), vec!["100%", "warn", "done"]);

        // CRLF keeps the line; a bare trailing `\r` before a newline keeps it too.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "one\r\ntwo\r");
        ring.push_chunk(OutputStream::Stdout, "\nthree\n");
        assert_eq!(texts(&ring), vec!["one", "two", "three"]);

        // Byte accounting follows the replaced text.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "long progress text\rok\n");
        assert_eq!(ring.bytes(), 2);
    }

    #[test]
    fn log_messages_format_with_id_and_dropped_before()
    {
        let mut ring = OutputRing::new();
        ring.push_log(&LogpointMessage {
            id: LogicalBreakpointId::new(3),
            thread: ThreadId::new(1),
            text: "\x1b[32mstep=0 running=0\x1b[0m".to_owned(),
            dropped_before: 5,
        });
        assert_eq!(ring.len(), 2);
        assert_eq!(
            ring.get(0),
            Some(&OutputLine {
                kind: OutputKind::Dropped,
                text: "5 log messages dropped".to_owned(),
                styled: None
            })
        );
        assert_eq!(
            ring.get(1),
            Some(&OutputLine {
                kind: OutputKind::Log,
                text: "log 3: step=0 running=0".to_owned(),
                styled: None
            })
        );
    }

    #[test]
    fn format_bytes_covers_all_units()
    {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(12_698), "12.4 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn byte_bound_evicts_old_lines_and_caps_oversized_single_lines()
    {
        let mut ring = OutputRing::with_limits(100, 20);
        ring.push_chunk(OutputStream::Stdout, "1234567890\n");
        ring.push_chunk(OutputStream::Stdout, "abcdefghij\n");
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.bytes(), 20);

        ring.push_chunk(OutputStream::Stdout, "klmno\n");
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.bytes(), 15);
        assert_eq!(ring.first_seq(), 1);
        assert_eq!(ring.get(0).expect("line").text, "abcdefghij");
        assert_eq!(ring.get(1).expect("line").text, "klmno");

        // A single line larger than max_bytes is capped to max_bytes.
        ring.push_chunk(OutputStream::Stdout, "0123456789abcdefghijklmnopqrstuvwxyz\n");
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.bytes(), 20);
        assert_eq!(ring.get(0).expect("line").text, "0123456789abcdefghij");
    }

    #[test]
    fn memory_stays_bounded_after_one_million_lines()
    {
        let mut ring = OutputRing::new();
        let batch = "program output line for memory bound test\n".repeat(1_000);
        for _ in 0..1_000 {
            ring.push_chunk(OutputStream::Stdout, &batch);
        }
        assert_eq!(ring.len(), DEFAULT_MAX_LINES);
        assert!(ring.bytes() <= DEFAULT_MAX_BYTES);
        assert_eq!(ring.first_seq(), 1_000_000 - DEFAULT_MAX_LINES as u64);
        assert_eq!(ring.next_seq(), 1_000_000);
    }
}
