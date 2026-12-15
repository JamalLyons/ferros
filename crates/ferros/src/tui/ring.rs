//! Bounded ring buffer of captured program output, logpoint messages and dropped markers.
//!
//! Design: `docs/design/tui.md`, section 4 ("Program output"). Holds at most [`DEFAULT_MAX_LINES`]
//! lines and [`DEFAULT_MAX_BYTES`] bytes of text. Partial lines from consecutive chunks of the
//! same stream are joined; ANSI escape sequences and other control characters are stripped so
//! program output can never inject terminal escapes into the TUI. Only SGR (color and style)
//! sequences of program output survive, in a line's [`OutputLine::styled`] copy, for the Output
//! pane to render as styles when program-output colors are on (issue #859). A carriage return
//! (`\r`) restarts that stream's open partial line: the next text on it replaces the line, so
//! progress output such as `50%\r60%\r` shows `60%`, while `\r\n` keeps the line. A backspace
//! (`\u{8}`) moves back one Unicode scalar on that open line, as a terminal does, and the next
//! scalar overwrites it, so `abx\u{8} \u{8}c` shows `abc`.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Types ----`: `DEFAULT_MAX_LINES`, `DEFAULT_MAX_BYTES`, `OutputKind`, `OutputLine`.
//! - `---- Ring ----`: `OutputRing`.
//! - `---- Carriage return ----`: `resolve_carriage_returns`, `format_bytes`.
//! - `---- ANSI ----`: `strip_ansi`, `AnsiStripper`, `strip_sgr`.
//! - `---- Backspace ----`: `Rendition`, `apply_backspaces`, `render_glyphs`.
//! - `---- Truncation ----`: `truncate_styled`, `truncate_utf8`.
//! - `---- Tests ----`: `tests`.

use std::collections::VecDeque;

use ferros_controller::{LogpointMessage, Output, OutputStream};

// ---- Types ----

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

// ---- Ring ----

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
    /// Visible index when a backspace left the cursor before the end of that stream's open
    /// line. `None` appends the next character.
    cursor_stdout: Option<usize>,
    cursor_stderr: Option<usize>,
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
            cursor_stdout: None,
            cursor_stderr: None,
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
    /// makes the next text on that line replace it. A backspace (`\u{8}`) moves back one
    /// character on the open line; the next character overwrites.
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
                    self.reset_cursor(stream);
                }
                self.append_to(stream, seq, body);
            } else if has_glyph(body) || ended_with_newline {
                let sgr = std::mem::take(self.sgr_mut(stream));
                self.push_stream_line(stream, kind, &sgr, body);
            } else {
                // No glyph and no newline: a backspace has no line to edit. SGR in that
                // same chunk still colors the text that follows (`\x1b[31m\b` then `hi`).
                let kept = retain_sgr(body);
                if !kept.is_empty() {
                    let sgr = self.sgr_mut(stream);
                    if sgr.len() + kept.len() <= MAX_PENDING_SGR {
                        sgr.push_str(&kept);
                    }
                }
                continue;
            }
            if ended_with_newline {
                self.reset_cursor(stream);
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

    const fn cursor_mut(&mut self, stream: OutputStream) -> &mut Option<usize>
    {
        match stream {
            OutputStream::Stdout => &mut self.cursor_stdout,
            OutputStream::Stderr => &mut self.cursor_stderr,
        }
    }

    fn cursor(&self, stream: OutputStream) -> Option<usize>
    {
        match stream {
            OutputStream::Stdout => self.cursor_stdout,
            OutputStream::Stderr => self.cursor_stderr,
        }
    }

    fn reset_cursor(&mut self, stream: OutputStream)
    {
        *self.cursor_mut(stream) = None;
    }

    /// `cursor` is before the end of a line of `visible` characters, or at the end.
    fn note_cursor(&mut self, stream: OutputStream, cursor: usize, visible: usize)
    {
        let cursor = cursor.min(visible);
        *self.cursor_mut(stream) = (cursor < visible).then_some(cursor);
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

    /// Start a stream line from `body`, interpreting backspaces from column 0.
    fn push_stream_line(&mut self, stream: OutputStream, kind: OutputKind, sgr: &str, body: &str)
    {
        let text = if sgr.is_empty() {
            body.to_owned()
        } else {
            format!("{sgr}{body}")
        };
        let (stored, cursor) = if text.contains('\u{8}') {
            apply_backspaces("", 0, &text)
        } else {
            (text, usize::MAX)
        };
        self.push_line(kind, &stored);
        let visible = self.lines.back().map_or(0, |line| line.text.chars().count());
        self.note_cursor(stream, cursor, visible);
    }

    /// Append `part` to the line numbered `seq`, capping that line's length at `max_bytes`.
    ///
    /// A backspace, or a cursor left before the end by an earlier one, overwrites from that
    /// cursor. Otherwise `part` is appended.
    fn append_to(&mut self, stream: OutputStream, seq: u64, part: &str)
    {
        if part.is_empty() {
            return;
        }
        let Some(index) = usize::try_from(seq - self.first_seq).ok() else {
            return;
        };
        let rewind = self.cursor(stream);
        let edit = rewind.is_some() || part.contains('\u{8}');
        let Some(last) = self.lines.get_mut(index) else {
            return;
        };
        let old = last.cost();
        let cursor_state = if edit {
            let existing = last.styled.take().unwrap_or_else(|| std::mem::take(&mut last.text));
            let cursor = rewind.unwrap_or_else(|| strip_sgr(&existing).chars().count());
            let (edited, new_cursor) = apply_backspaces(&existing, cursor, part);
            let stored = truncate_styled(&edited, self.max_bytes).to_owned();
            last.set(&stored);
            let visible = last.text.chars().count();
            self.bytes = self.bytes.saturating_sub(old) + last.cost();
            (new_cursor < visible).then_some(new_cursor.min(visible))
        } else {
            let mut body = last.styled.take().unwrap_or_else(|| std::mem::take(&mut last.text));
            let room = self.max_bytes.saturating_sub(body.len());
            body.push_str(truncate_styled(part, room));
            last.set(&body);
            self.bytes = self.bytes.saturating_sub(old) + last.cost();
            None
        };
        self.enforce_bounds();
        *self.cursor_mut(stream) = cursor_state;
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

// ---- Carriage return ----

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
        // Backspaces alone after a carriage return are not the replacement text. On the
        // open line they stay in `body` and move the cursor.
        if is_blank(piece) || (pending && backspaces_only(piece)) {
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

// ---- ANSI ----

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
    /// Program-stream mode: pass `\r`, SGR, and backspace (`\u{8}`) through for the ring to
    /// interpret. [`strip_ansi`] leaves this off and drops all three.
    stream: bool,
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
            stream: true,
            sgr: String::new(),
            sgr_ok: false,
        }
    }

    /// Start a CSI sequence.
    fn csi(&mut self)
    {
        self.state = AnsiState::Csi;
        self.sgr.clear();
        self.sgr_ok = self.stream;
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
                '\r' if self.stream => out.push('\r'),
                '\u{8}' if self.stream => out.push('\u{8}'),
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
    while let Some((plain, escape)) = rest.split_once('\x1b') {
        out.push_str(plain);
        rest = escape.split_once('m').map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    out
}

// ---- Backspace ----

/// Whether `text` has no character outside its SGR sequences.
fn is_blank(text: &str) -> bool
{
    text.is_empty() || (text.starts_with('\x1b') && strip_sgr(text).is_empty())
}

/// Whether `text` has a visible character. SGR and backspace do not count.
fn has_glyph(text: &str) -> bool
{
    strip_sgr(text).chars().any(|ch| ch != '\u{8}')
}

/// Whether `text` is one or more backspaces and no other visible character.
fn backspaces_only(text: &str) -> bool
{
    let plain = strip_sgr(text);
    !plain.is_empty() && plain.chars().all(|ch| ch == '\u{8}')
}

/// One visible character and the rendition in effect when it was written.
struct Glyph
{
    ch: char,
    style: Rendition,
}

/// Bold, dim, italic, and underline. Named foreground lives in [`Rendition::fg`].
const BOLD: u8 = 1;
const DIM: u8 = 2;
const ITALIC: u8 = 4;
const UNDERLINE: u8 = 8;

/// Graphic rendition built by applying SGR sequences in order.
///
/// A later sequence does not erase an earlier one unless it says so (`0` resets, `31` replaces
/// the foreground, `1` sets bold). Each character keeps the rendition it was written with, so
/// moving back and writing in a new color does not repaint the characters left in place.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Rendition
{
    flags: u8,
    fg: Option<u8>,
}

impl Rendition
{
    fn is_default(self) -> bool
    {
        self.flags == 0 && self.fg.is_none()
    }

    /// Apply one CSI SGR sequence (`ESC [ ... m`). An empty parameter list resets.
    fn apply_sequence(mut self, seq: &str) -> Self
    {
        let params = seq.trim_start_matches("\x1b[").trim_end_matches('m');
        let parts: Vec<&str> = if params.is_empty() {
            vec![""]
        } else {
            params.split(';').collect()
        };
        let mut i = 0;
        while i < parts.len() {
            if parts[i].is_empty() {
                self = Self::default();
                i += 1;
                continue;
            }
            let Ok(code) = parts[i].parse::<u16>() else {
                i += 1;
                continue;
            };
            match code {
                0 => self = Self::default(),
                1 => self.flags |= BOLD,
                2 => self.flags |= DIM,
                3 => self.flags |= ITALIC,
                4 => self.flags |= UNDERLINE,
                22 => self.flags &= !(BOLD | DIM),
                23 => self.flags &= !ITALIC,
                24 => self.flags &= !UNDERLINE,
                39 => self.fg = None,
                30..=37 | 90..=97 => self.fg = u8::try_from(code).ok(),
                // `38` / `48` introduce a 256-color or RGB color the pane drops. Skip those
                // parameters so a later `1` or `32` in the same sequence is not lost.
                38 | 48 => {
                    i += 1;
                    if parts.get(i).is_some_and(|part| *part == "5") {
                        i += 2;
                    } else if parts.get(i).is_some_and(|part| *part == "2") {
                        i += 4;
                    }
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        self
    }

    /// One SGR sequence that sets exactly this rendition, from a reset state.
    fn emit(self) -> String
    {
        let mut codes = Vec::new();
        if self.flags & BOLD != 0 {
            codes.push(1);
        }
        if self.flags & DIM != 0 {
            codes.push(2);
        }
        if self.flags & ITALIC != 0 {
            codes.push(3);
        }
        if self.flags & UNDERLINE != 0 {
            codes.push(4);
        }
        if let Some(fg) = self.fg {
            codes.push(u16::from(fg));
        }
        let mut params = String::new();
        for (i, code) in codes.iter().enumerate() {
            if i > 0 {
                params.push(';');
            }
            params.push_str(&code.to_string());
        }
        format!("\x1b[{params}m")
    }
}

/// SGR that changes the active rendition from `from` to `to` without leaving `from`'s attributes on.
fn switch_rendition(from: Rendition, to: Rendition) -> String
{
    let mut out = String::new();
    if !from.is_default() {
        out.push_str("\x1b[0m");
    }
    if !to.is_default() {
        out.push_str(&to.emit());
    }
    out
}

/// Write `incoming` onto `existing` at visible-character `cursor`.
///
/// `\u{8}` moves the cursor back one scalar and leaves that character in place until a later
/// scalar overwrites it. Each character keeps the rendition it was written with.
fn apply_backspaces(existing: &str, cursor: usize, incoming: &str) -> (String, usize)
{
    if !existing.contains('\x1b') && !incoming.contains('\x1b') {
        return apply_backspaces_plain(existing, cursor, incoming);
    }
    let (mut glyphs, mut style) = glyphs_from(existing);
    let mut cursor = cursor.min(glyphs.len());
    let mut rest = incoming;
    while !rest.is_empty() {
        if let Some(seq) = sgr_at(rest) {
            let len = seq.len();
            style = style.apply_sequence(seq);
            // `seq` is a prefix of `rest`, so `len` is a char boundary.
            rest = rest.get(len..).unwrap_or_default();
            continue;
        }
        let mut chars = rest.chars();
        let Some(ch) = chars.next() else {
            break;
        };
        rest = chars.as_str();
        if ch == '\u{8}' {
            cursor = cursor.saturating_sub(1);
            continue;
        }
        let glyph = Glyph { ch, style };
        if cursor < glyphs.len() {
            glyphs[cursor] = glyph;
        } else {
            glyphs.push(glyph);
        }
        cursor += 1;
    }
    (render_glyphs(&glyphs, style), cursor)
}

/// [`apply_backspaces`] for text that has no SGR sequences.
fn apply_backspaces_plain(existing: &str, mut cursor: usize, incoming: &str) -> (String, usize)
{
    let mut chars: Vec<char> = existing.chars().collect();
    if cursor > chars.len() {
        cursor = chars.len();
    }
    for ch in incoming.chars() {
        if ch == '\u{8}' {
            cursor = cursor.saturating_sub(1);
            continue;
        }
        if cursor < chars.len() {
            chars[cursor] = ch;
        } else {
            chars.push(ch);
        }
        cursor += 1;
    }
    (chars.into_iter().collect(), cursor)
}

/// Visible characters of `text`, which may hold SGR, and the rendition still in effect.
fn glyphs_from(text: &str) -> (Vec<Glyph>, Rendition)
{
    let mut glyphs = Vec::new();
    let mut style = Rendition::default();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(seq) = sgr_at(rest) {
            let len = seq.len();
            style = style.apply_sequence(seq);
            // `seq` is a prefix of `rest`, so `len` is a char boundary.
            rest = rest.get(len..).unwrap_or_default();
            continue;
        }
        let mut chars = rest.chars();
        let Some(ch) = chars.next() else {
            break;
        };
        rest = chars.as_str();
        if ch != '\u{8}' {
            glyphs.push(Glyph { ch, style });
        }
    }
    (glyphs, style)
}

/// SGR sequences in `text`, with backspaces and other characters removed.
fn retain_sgr(text: &str) -> String
{
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(seq) = sgr_at(rest) {
            let len = seq.len();
            out.push_str(seq);
            // `seq` is a prefix of `rest`, so `len` is a char boundary.
            rest = rest.get(len..).unwrap_or_default();
            continue;
        }
        let mut chars = rest.chars();
        if chars.next().is_none() {
            break;
        }
        rest = chars.as_str();
    }
    out
}

/// The SGR sequence at the start of `text` (`ESC [ ... m`).
fn sgr_at(text: &str) -> Option<&str>
{
    let rest = text.strip_prefix('\x1b')?;
    if !rest.starts_with('[') {
        return None;
    }
    let end = rest.find('m')?;
    // One byte of ESC, then through the `m`: ASCII, so a char boundary.
    text.get(..=end + 1)
}

/// `glyphs` in the rendition each was written with, then `trailing` when it still differs.
///
/// A change of rendition resets first, so a red character does not leave the next unstyled
/// character red, and a bold sequence does not stay bold across a later plain color.
fn render_glyphs(glyphs: &[Glyph], trailing: Rendition) -> String
{
    let mut out = String::new();
    let mut current = Rendition::default();
    for glyph in glyphs {
        if glyph.style != current {
            out.push_str(&switch_rendition(current, glyph.style));
            current = glyph.style;
        }
        out.push(glyph.ch);
    }
    if trailing != current {
        out.push_str(&switch_rendition(current, trailing));
    }
    out
}

// ---- Truncation ----

/// The longest prefix of `text` of at most `max_bytes` bytes that does not end inside an SGR
/// sequence.
fn truncate_styled(text: &str, max_bytes: usize) -> &str
{
    let cut = truncate_utf8(text, max_bytes);
    if cut.len() == text.len() {
        return cut;
    }
    match cut.rsplit_once('\x1b') {
        Some((before, sequence)) if !sequence.contains('m') => before,
        _ => cut,
    }
}

/// The longest prefix of `text` whose UTF-8 byte length is at most `max_bytes`.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str
{
    if text.len() <= max_bytes {
        return text;
    }
    text.split_at(text.floor_char_boundary(max_bytes)).0
}

// ---- Tests ----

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
    fn sgr_helpers_keep_multibyte_text_whole()
    {
        assert_eq!(strip_sgr("\x1b[31mé日\x1b[0m本"), "é日本");
        assert_eq!(strip_sgr("ü\x1b[3"), "ü", "an unterminated sequence drops the rest");
        assert_eq!(retain_sgr("é\x1b[1m日\u{8}本\x1b[0m"), "\x1b[1m\x1b[0m");
        assert_eq!(sgr_at("\x1b[1mé"), Some("\x1b[1m"));
        assert_eq!(sgr_at("é\x1b[1m"), None);
        let (glyphs, _) = glyphs_from("\x1b[31mé\u{8}日");
        assert_eq!(glyphs.iter().map(|glyph| glyph.ch).collect::<String>(), "é日");
    }

    #[test]
    fn backspaces_overwrite_multibyte_chars_with_and_without_sgr()
    {
        let (plain, cursor) = apply_backspaces("é日", 2, "\u{8}本");
        assert_eq!((plain.as_str(), cursor), ("é本", 2));
        let (styled, cursor) = apply_backspaces("é日", 2, "\u{8}\x1b[1m本");
        assert_eq!((strip_sgr(&styled).as_str(), cursor), ("é本", 2));
        let (styled, cursor) = apply_backspaces("\x1b[32mé日\x1b[0m", 2, "\u{8}\u{8}ü");
        assert_eq!((strip_sgr(&styled).as_str(), cursor), ("ü日", 1));
    }

    #[test]
    fn truncation_never_cuts_a_char_or_a_sequence()
    {
        assert_eq!(truncate_utf8("é日", 1), "");
        assert_eq!(truncate_utf8("é日", 3), "é");
        assert_eq!(truncate_utf8("é日", 99), "é日");
        assert_eq!(truncate_styled("é\x1b[31m日", 4), "é", "a cut inside a sequence drops it");
        assert_eq!(truncate_styled("é\x1b[31m日", 7), "é\x1b[31m");
        assert_eq!(truncate_styled("é\x1b[31m日", 99), "é\x1b[31m日");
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
    fn backspace_moves_back_one_character_on_the_open_line()
    {
        let texts = |ring: &OutputRing| -> Vec<String> {
            (0..ring.len()).map(|i| ring.get(i).expect("line").text.clone()).collect()
        };

        // Terminal echo of Backspace is `\b \b`: move back, overwrite with a space, move back.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "abx\u{8} \u{8}c\n");
        assert_eq!(texts(&ring), vec!["abc"]);

        // The same echo split across reads, including a chunk that is only backspaces.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "abx");
        ring.push_chunk(OutputStream::Stdout, "\u{8} \u{8}");
        ring.push_chunk(OutputStream::Stdout, "c");
        assert_eq!(texts(&ring), vec!["abc"]);

        // Backspace moves the cursor; characters past it stay until overwritten.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "abcd\u{8}\u{8}X\n");
        assert_eq!(texts(&ring), vec!["abXd"]);

        // Ctrl-D is echoed as `^D` and two backspaces. The next output overwrites them.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "^D");
        ring.push_chunk(OutputStream::Stdout, "\u{8}\u{8}");
        ring.push_chunk(OutputStream::Stdout, "[dx-demo] echo done\n");
        assert_eq!(texts(&ring), vec!["[dx-demo] echo done"]);

        // It does not cross a newline, and stderr keeps its own cursor.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "abx");
        ring.push_chunk(OutputStream::Stderr, "err\n");
        ring.push_chunk(OutputStream::Stdout, "\u{8} \u{8}c\n");
        ring.push_chunk(OutputStream::Stderr, "ab\n\u{8}c\n");
        assert_eq!(texts(&ring), vec!["abc", "err", "ab", "c"]);

        // Color stays with the characters that had it; the overwritten tail takes the SGR
        // still in effect (`\x1b[0m` here).
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[31mabx\x1b[0m\u{8} \u{8}c\n");
        assert_eq!(ring.get(0).expect("line").text, "abc");
        assert_eq!(ring.get(0).expect("line").styled.as_deref(), Some("\x1b[31mab\x1b[0mc"));

        // A new color does not bleed into a character the cursor moved back over and left.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "ab\u{8}\u{8}\x1b[31mX\n");
        assert_eq!(ring.get(0).expect("line").text, "Xb");
        assert_eq!(
            ring.get(0).expect("line").styled.as_deref(),
            Some("\x1b[31mX\x1b[0mb\x1b[31m")
        );

        // A reset is not dropped when another SGR follows it, and a second sequence does not
        // replace the first (`\x1b[1m` then `\x1b[32m` stays bold and green).
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[31mA\x1b[0m\x1b[1mBx\u{8} \u{8}C\n");
        assert_eq!(ring.get(0).expect("line").text, "ABC");
        assert_eq!(
            ring.get(0).expect("line").styled.as_deref(),
            Some("\x1b[31mA\x1b[0m\x1b[1mBC")
        );
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[1m\x1b[32mabx");
        ring.push_chunk(OutputStream::Stdout, "\u{8} \u{8}c\n");
        assert_eq!(ring.get(0).expect("line").text, "abc");
        assert_eq!(ring.get(0).expect("line").styled.as_deref(), Some("\x1b[1;32mabc"));

        // Overwriting an earlier character in a new rendition does not repaint the one left behind.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[32mAB\u{8}\u{8}\x1b[1;31mX\n");
        assert_eq!(ring.get(0).expect("line").text, "XB");
        assert_eq!(
            ring.get(0).expect("line").styled.as_deref(),
            Some("\x1b[1;31mX\x1b[0m\x1b[32mB\x1b[0m\x1b[1;31m")
        );

        // SGR and a backspace in one chunk, before any text, still color the next chunk.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "\x1b[31m\u{8}");
        ring.push_chunk(OutputStream::Stdout, "hi\n");
        assert_eq!(ring.get(0).expect("line").text, "hi");
        assert_eq!(ring.get(0).expect("line").styled.as_deref(), Some("\x1b[31mhi"));

        // A backspace after a carriage return is not new text, so the line is not cleared.
        let mut ring = OutputRing::new();
        ring.push_chunk(OutputStream::Stdout, "50%\r\u{8}");
        assert_eq!(texts(&ring), vec!["50%"]);
        ring.push_chunk(OutputStream::Stdout, "60%\n");
        assert_eq!(texts(&ring), vec!["60%"]);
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
