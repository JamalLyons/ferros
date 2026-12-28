//! Pane 6 (Output): captured stdout/stderr, logpoint lines, dropped markers and follow mode.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes") and section 4 ("Program output").
//!
//! - Stdout lines render in [`Role::Normal`] with a two-space gutter (`  `).
//! - Stderr lines render in [`Role::Stderr`] with `glyphs.stderr` (`! `).
//! - Logpoint lines render in [`Role::Logpoint`] with `glyphs.logpoint` (`◆ ` / `@ `).
//! - Dropped markers render in [`Role::Dim`] with `glyphs.ellipsis` (`  … 12.4 KB dropped`).
//! - Program output's SGR color and style sequences render through `ansi-to-tui` over the
//!   line's role while program-output colors are on (`:output colors on|off`, config
//!   `output_colors`; on by default). Only the 16 named colors and bold, dim, italic and
//!   underline are used; the ring buffer has already dropped every other escape, so cursor
//!   movement, clearing and OSC titles or links are never interpreted.
//! - Follow mode tracks the tail and shows `follow` on the bottom-right border; scrolling up
//!   pauses follow, and scrolling back to the bottom (or pressing `G` / `End`) resumes it.
//! - Input mode (`Enter`, only when the program runs on a terminal ferros holds,
//!   `--stdin tty`): every key but `Ctrl-C`, `Ctrl-L` and `Ctrl-Z` goes to the program as
//!   a terminal would send it ([`Cmd::WriteInput`]), `Enter` as a carriage return. The
//!   terminal echoes what is typed, so it shows up as output. The bottom border says
//!   `INPUT (Esc leaves)`, and `Esc` leaves; so does the program's exit.

use std::borrow::Cow;
use std::cell::Cell;

use ansi_to_tui::IntoText as _;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::ring::{OutputKind, OutputLine, OutputRing};
use super::super::search::Searchable;
use super::super::state::Model;
use super::super::theme::Role;

/// The Output pane's own keys, for the help overlay and the hints line.
const HELP: &[Help] = &[
    Help {
        keys: "↑↓/jk",
        action: "scroll",
    },
    Help {
        keys: "g/G",
        action: "top / follow",
    },
    Help {
        keys: "Enter",
        action: "type to the program (--stdin tty); Esc leaves",
    },
];

/// The bottom border's label in input mode.
pub const INPUT_LABEL: &str = "INPUT (Esc leaves)";

/// Pane 6: captured program output, logpoint lines and dropped markers.
#[derive(Debug)]
pub struct OutputPane
{
    /// When `true`, the viewport tracks the newest lines and `follow` is shown in the border.
    follow: bool,
    /// Sequence number of the top visible line when `follow` is `false`.
    top_seq: u64,
    /// Last rendered inner height, used to size page scrolls and anchor scroll-up from follow.
    last_height: Cell<usize>,
    /// Input mode: keys are typed to the program's terminal until `Esc`.
    input: bool,
}

impl Default for OutputPane
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl OutputPane
{
    /// A new Output pane with follow mode on.
    #[must_use]
    pub const fn new() -> Self
    {
        Self {
            follow: true,
            top_seq: 0,
            last_height: Cell::new(1),
            input: false,
        }
    }

    /// Whether input mode is on.
    #[cfg(test)]
    #[must_use]
    pub const fn is_typing(&self) -> bool
    {
        self.input
    }

    /// A key in input mode: `Esc` leaves, any other key is sent as a terminal sends it.
    fn input_key(&mut self, key: KeyEvent) -> KeyOutcome
    {
        if key.code == KeyCode::Esc {
            self.input = false;
            return KeyOutcome::Handled(Vec::new());
        }
        let cmds = terminal_bytes(key).map(Cmd::WriteInput).into_iter().collect();
        // Typing follows the output, so the echo and the answer are on screen.
        self.follow = true;
        KeyOutcome::Handled(cmds)
    }

    /// Whether follow mode is currently active.
    #[cfg(test)]
    #[must_use]
    pub const fn is_following(&self) -> bool
    {
        self.follow
    }

    /// Move the view up from `top` to `to`. Follow stops only when the view moves: on a pane
    /// whose lines all fit, scrolling up keeps following new output.
    fn scroll_up_to(&mut self, top: u64, to: u64)
    {
        if to < top {
            self.top_seq = to;
            self.follow = false;
        }
    }

    /// The top visible line's sequence number for `ring` at viewport height `height`.
    fn current_top(&self, ring: &OutputRing, height: usize) -> u64
    {
        let max_top = ring.first_seq() + ring.len().saturating_sub(height) as u64;
        if self.follow {
            max_top
        } else {
            self.top_seq.clamp(ring.first_seq(), max_top)
        }
    }
}

impl Pane for OutputPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Output
    }

    fn footer(&self, _view: &View<'_>) -> Option<String>
    {
        if self.input {
            return Some(INPUT_LABEL.to_owned());
        }
        self.follow.then(|| "follow".to_owned())
    }

    fn captures_text(&self) -> bool
    {
        self.input
    }

    /// The program's end closes its terminal: leave input mode, so the next key is the
    /// TUI's again (`q` quits, `r` relaunches) instead of a write that fails.
    fn engine(&mut self, update: &Update) -> bool
    {
        if matches!(update, Update::Exited(_)) && self.input {
            self.input = false;
            return true;
        }
        false
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let height = usize::from(area.height);
        self.last_height.set(height);
        let ring = &view.model.output;
        if ring.is_empty() {
            Paragraph::new(Line::styled("(no output yet)", view.style(Role::Dim))).render(area, buf);
            return;
        }
        let top = self.current_top(ring, height);
        let start = usize::try_from(top.saturating_sub(ring.first_seq())).unwrap_or(0);
        let width = usize::from(area.width);

        for row in 0..height {
            let Some(entry) = ring.get(start + row) else {
                break;
            };
            let (prefix, prefix_width, role) = match entry.kind {
                OutputKind::Stdout => (Cow::Borrowed("  "), 2, Role::Normal),
                OutputKind::Stderr => (Cow::Owned(format!("{} ", view.glyphs.stderr)), 2, Role::Stderr),
                OutputKind::Log => (Cow::Owned(format!("{} ", view.glyphs.logpoint)), 2, Role::Logpoint),
                OutputKind::Dropped => (Cow::Owned(format!("  {} ", view.glyphs.ellipsis)), 4, Role::Dim),
            };
            let style = view.style(role);
            let avail = width.saturating_sub(prefix_width);
            let mut spans = vec![Span::styled(prefix, style)];
            spans.extend(body_spans(entry, style, view, avail));
            let line = Line::from(spans);
            let y = area.y + u16::try_from(row).unwrap_or(0);
            line.render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if self.input {
            return self.input_key(key);
        }
        if model.program_input && key.modifiers.difference(KeyModifiers::SHIFT).is_empty() && key.code == KeyCode::Enter {
            self.input = true;
            self.follow = true;
            return KeyOutcome::Handled(Vec::new());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        let ring = &model.output;
        let height = self.last_height.get().max(1);
        let max_top = ring.first_seq() + ring.len().saturating_sub(height) as u64;
        let page = height.saturating_sub(1).max(1) as u64;

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let top = self.current_top(ring, height);
                self.scroll_up_to(top, top.saturating_sub(1).max(ring.first_seq()));
                KeyOutcome::Handled(Vec::new())
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let next = self.current_top(ring, height).saturating_add(1);
                if next >= max_top {
                    self.follow = true;
                    self.top_seq = max_top;
                } else {
                    self.top_seq = next;
                    self.follow = false;
                }
                KeyOutcome::Handled(Vec::new())
            }
            KeyCode::PageUp => {
                let top = self.current_top(ring, height);
                self.scroll_up_to(top, top.saturating_sub(page).max(ring.first_seq()));
                KeyOutcome::Handled(Vec::new())
            }
            KeyCode::PageDown => {
                let next = self.current_top(ring, height).saturating_add(page);
                if next >= max_top {
                    self.follow = true;
                    self.top_seq = max_top;
                } else {
                    self.top_seq = next;
                    self.follow = false;
                }
                KeyOutcome::Handled(Vec::new())
            }
            KeyCode::Home | KeyCode::Char('g') => {
                let top = self.current_top(ring, height);
                self.scroll_up_to(top, ring.first_seq());
                KeyOutcome::Handled(Vec::new())
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.follow = true;
                self.top_seq = max_top;
                KeyOutcome::Handled(Vec::new())
            }
            _ => KeyOutcome::Ignored,
        }
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn searchable(&self) -> Option<&dyn Searchable>
    {
        Some(self)
    }

    fn searchable_mut(&mut self) -> Option<&mut dyn Searchable>
    {
        Some(self)
    }
}

/// The spans of `entry`'s text in at most `width` columns, over the role style `base`: its
/// program colors when it has any and colors are on, otherwise plain.
fn body_spans<'a>(entry: &'a OutputLine, base: Style, view: &View<'_>, width: usize) -> Vec<Span<'a>>
{
    let ellipsis = view.glyphs.ellipsis;
    let body = truncate_cells(&entry.text, width, ellipsis);
    let styled = entry.styled.as_deref().filter(|_| !view.model.plain_output);
    let spans = styled
        .and_then(|styled| program_spans(styled, base, view.theme.has_color()))
        .filter(|spans| spans.iter().flat_map(|span| span.content.chars()).eq(entry.text.chars()));
    let Some(spans) = spans else {
        return vec![Span::styled(body, base)];
    };
    // A parse that does not give back the stored plain text was refused above.
    let Cow::Owned(cut) = body else {
        return spans;
    };
    // Keep the spans' first `kept` bytes (their text is `entry.text`), then the ellipsis.
    let mut kept = cut.len() - ellipsis.len();
    let mut out = Vec::with_capacity(spans.len() + 1);
    for span in spans {
        if kept == 0 {
            break;
        }
        let take = kept.min(span.content.len());
        kept -= take;
        // The spans split `entry.text` at char boundaries, so `take` is one; flooring it
        // keeps a stray offset from panicking.
        let (head, _) = span.content.split_at(span.content.floor_char_boundary(take));
        out.push(Span::styled(head.to_owned(), span.style));
    }
    out.push(Span::styled(ellipsis, base));
    out
}

/// The SGR sequences of `styled` (no other escape) as spans over `base`, through
/// `ansi-to-tui`. Colors outside the 16 named ones, backgrounds and modifiers other than bold,
/// dim, italic and underline are dropped; with `color` off only those modifiers stay. `None`
/// when the text does not parse.
fn program_spans(styled: &str, base: Style, color: bool) -> Option<Vec<Span<'static>>>
{
    let text = styled.as_bytes().into_text().ok()?;
    let line = text.lines.into_iter().next()?;
    Some(
        line.spans
            .into_iter()
            .map(|span| {
                let mut style = base.add_modifier(span.style.add_modifier & PROGRAM_MODIFIERS);
                if let Some(fg) = span.style.fg.and_then(named).filter(|_| color) {
                    style = style.fg(fg);
                }
                Span::styled(span.content, style)
            })
            .collect(),
    )
}

/// The modifiers program output may set.
const PROGRAM_MODIFIERS: Modifier = Modifier::BOLD
    .union(Modifier::DIM)
    .union(Modifier::ITALIC)
    .union(Modifier::UNDERLINED);

/// `color` as one of the 16 named colors (an indexed color below 16 becomes its name);
/// `None` for the terminal default, an RGB color or a 256-color index.
const fn named(color: Color) -> Option<Color>
{
    use Color::{
        Black, Blue, Cyan, DarkGray, Gray, Green, Indexed, LightBlue, LightCyan, LightGreen, LightMagenta, LightRed,
        LightYellow, Magenta, Red, White, Yellow,
    };
    Some(match color {
        Indexed(0) => Black,
        Indexed(1) => Red,
        Indexed(2) => Green,
        Indexed(3) => Yellow,
        Indexed(4) => Blue,
        Indexed(5) => Magenta,
        Indexed(6) => Cyan,
        Indexed(7) => Gray,
        Indexed(8) => DarkGray,
        Indexed(9) => LightRed,
        Indexed(10) => LightGreen,
        Indexed(11) => LightYellow,
        Indexed(12) => LightBlue,
        Indexed(13) => LightMagenta,
        Indexed(14) => LightCyan,
        Indexed(15) => White,
        Black | Red | Green | Yellow | Blue | Magenta | Cyan | Gray | DarkGray | LightRed | LightGreen | LightYellow
        | LightBlue | LightMagenta | LightCyan | White => color,
        _ => return None,
    })
}

/// The bytes a terminal sends for `key`: its text, `Enter` as a carriage return, `Ctrl`
/// with a letter as that control character. `None` for a key with no bytes.
fn terminal_bytes(key: KeyEvent) -> Option<Vec<u8>>
{
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let bytes = match key.code {
        KeyCode::Char(ch) if control => {
            let ch = ch.to_ascii_lowercase();
            if !ch.is_ascii_lowercase() {
                return None;
            }
            vec![ch as u8 - b'a' + 1]
        }
        KeyCode::Char(ch) => {
            let mut buf = [0; 4];
            let text = ch.encode_utf8(&mut buf).as_bytes();
            if key.modifiers.contains(KeyModifiers::ALT) {
                [b"\x1b".as_slice(), text].concat()
            } else {
                text.to_vec()
            }
        }
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        _ => return None,
    };
    Some(bytes)
}

/// Truncate `text` to at most `width` display columns, ending with `ellipsis` when it is longer.
/// Reads at most `width + 1` characters past the cut, so a huge line costs O(`width`).
fn truncate_cells<'a>(text: &'a str, width: usize, ellipsis: &str) -> Cow<'a, str>
{
    if width == 0 {
        return Cow::Borrowed("");
    }
    let room = width.saturating_sub(ellipsis.width());
    // Byte length of the prefix that fits in `room` columns: where a long line is cut.
    let mut kept = 0;
    let mut column = 0;
    for (byte, ch) in text.char_indices() {
        let cells = ch.width().unwrap_or(0);
        if column + cells > width {
            let mut out = String::with_capacity(kept + ellipsis.len());
            // `kept` comes from `char_indices`, so it is a char boundary.
            out.push_str(text.get(..kept).unwrap_or_default());

            out.push_str(ellipsis);
            return Cow::Owned(out);
        }
        column += cells;
        if column <= room {
            kept = byte + ch.len_utf8();
        }
    }
    Cow::Borrowed(text)
}

impl Searchable for OutputPane
{
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        let ring = &model.output;
        (0..ring.len())
            .filter_map(|at| ring.get(at))
            .map(|line| line.text.clone())
            .collect()
    }

    fn search_origin(&self, model: &Model) -> Option<usize>
    {
        let ring = &model.output;
        let top = self.current_top(ring, self.last_height.get().max(1));
        usize::try_from(top.saturating_sub(ring.first_seq())).ok()?.checked_sub(1)
    }

    /// Scroll so `row` is on screen, a third of the way down when it was off it; at the
    /// bottom, follow again.
    fn reveal(&mut self, row: usize, model: &Model)
    {
        let ring = &model.output;
        let height = self.last_height.get().max(1);
        let max_top = ring.first_seq() + ring.len().saturating_sub(height) as u64;
        let row = ring.first_seq() + row as u64;
        let top = self.current_top(ring, height);
        if (top..top + height as u64).contains(&row) {
            return;
        }
        let to = row.saturating_sub(height as u64 / 3).max(ring.first_seq());
        self.follow = to >= max_top;
        self.top_seq = to.min(max_top);
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::{KeyCode, KeyEvent};
    use ferros_controller::{LogicalBreakpointId, LogpointMessage, Output, OutputStream, ThreadId};
    use ratatui::buffer::Buffer;
    use ratatui::layout::{Position, Rect};

    use super::*;
    use crate::tui::glyphs::{ASCII, UNICODE};
    use crate::tui::pane;
    use crate::tui::test_util::{assert_named_colors, assert_no_color, assert_style, find, text};
    use crate::tui::theme::Theme;

    fn render_pane(
        pane: &OutputPane,
        model: &Model,
        theme: Theme,
        glyphs: &'static crate::tui::glyphs::Glyphs,
        width: u16,
        height: u16,
    ) -> Buffer
    {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        let view = View {
            model,
            theme,
            glyphs,
            focused: true,
            signals: crate::tui::statusbar::no_signal_names,
        };
        let block = pane::frame(PaneId::Output, None, true, theme, glyphs);
        pane::draw(pane, &view, block, area, &mut buf);
        buf
    }

    #[test]
    fn renders_stdout_stderr_logpoint_and_dropped_with_marks_and_roles()
    {
        let mut model = Model::default();
        model.output.push_output(&[
            Output {
                stream: OutputStream::Stdout,
                text: "hello stdout\n".to_owned(),
            },
            Output {
                stream: OutputStream::Stderr,
                text: "warn stderr\n".to_owned(),
            },
        ]);
        model.output.push_log(&LogpointMessage {
            id: LogicalBreakpointId::new(3),
            thread: ThreadId::new(1),
            text: "step=1".to_owned(),
            dropped_before: 0,
        });
        model.output.push_dropped(12_698);

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 40, 8);
        let screen = text(&buf);
        assert!(screen.contains("  hello stdout"), "{screen}");
        assert!(screen.contains("! warn stderr"), "{screen}");
        assert!(screen.contains("◆ log 3: step=1"), "{screen}");
        assert!(screen.contains("  … 12.4 KB dropped"), "{screen}");
        assert!(screen.contains("follow"), "follow shown in border:\n{screen}");

        assert_named_colors(&buf);
        let stderr_pos = find(&buf, "! warn stderr").expect("stderr");
        assert_style(&buf, stderr_pos, 13, Theme::color().style(Role::Stderr));
        let log_pos = find(&buf, "◆ log 3: step=1").expect("log");
        assert_style(&buf, log_pos, 15, Theme::color().style(Role::Logpoint));

        // Monochrome + ASCII fallback carries every mark without color.
        let mono = render_pane(&pane, &model, Theme::monochrome(), &ASCII, 40, 8);
        assert_no_color(&mono);
        let mono_text = text(&mono);
        assert!(mono_text.is_ascii(), "{mono_text}");
        assert!(mono_text.contains("! warn stderr"), "{mono_text}");
        assert!(mono_text.contains("@ log 3: step=1"), "{mono_text}");
        assert!(mono_text.contains("  ~ 12.4 KB dropped"), "{mono_text}");
    }

    #[test]
    fn escape_sequence_in_program_output_is_shown_as_text_never_interpreted()
    {
        let mut model = Model::default();
        model.output.push_output(&[Output {
            stream: OutputStream::Stdout,
            text: "\x1b[31;1mplain text\x1b[0m\n\x1b]0;injected title\x07safe\n\x1b[2J\x1b[Hstill here\n\x1b[5;1Hmoved\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\n".to_owned(),
        }]);

        for plain in [false, true] {
            model.plain_output = plain;
            let pane = OutputPane::new();
            let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 40, 7);
            let screen = text(&buf);
            assert!(screen.contains("  plain text"), "{screen}");
            assert!(screen.contains("  safe"), "{screen}");
            assert!(screen.contains("  still here"), "{screen}");
            assert!(screen.contains("  movedlink"), "{screen}");
            assert!(!screen.contains("injected"), "{screen}");
            assert!(!screen.contains('\x1b'), "no raw escape in buffer:\n{screen}");
            assert_named_colors(&buf);

            // Cursor movement and OSC sequences change no cell's style.
            for word in ["safe", "still here", "movedlink"] {
                let at = find(&buf, word).expect(word);
                for x in at.x..at.x + u16::try_from(word.len()).expect("short") {
                    assert_eq!(buf[(x, at.y)].fg, Color::Reset, "{word} styled at ({x}, {})", at.y);
                    assert!(buf[(x, at.y)].modifier.is_empty(), "{word} styled at ({x}, {})", at.y);
                }
            }

            // With output colors off the SGR is not interpreted either.
            let at = find(&buf, "plain text").expect("plain text");
            let (fg, bold) = if plain {
                (Color::Reset, Modifier::empty())
            } else {
                (Color::Red, Modifier::BOLD)
            };
            for x in at.x..at.x + 10 {
                assert_eq!(buf[(x, at.y)].fg, fg, "plain={plain} at ({x}, {})", at.y);
                assert_eq!(buf[(x, at.y)].modifier, bold, "plain={plain} at ({x}, {})", at.y);
            }
        }
    }

    #[test]
    fn cargo_style_colored_output_renders_its_colors()
    {
        let mut model = Model::default();
        model.output.push_output(&[
            Output {
                stream: OutputStream::Stderr,
                text: "\x1b[1m\x1b[32m   Compiling\x1b[0m demo v0.1.0\n".to_owned(),
            },
            Output {
                stream: OutputStream::Stderr,
                text: "\x1b[0m\x1b[1m\x1b[33mwarning\x1b[0m\x1b[0m\x1b[1m: unused\x1b[0m\n".to_owned(),
            },
            Output {
                stream: OutputStream::Stdout,
                text: "\x1b[38;2;255;0;0mtrue\x1b[0m \x1b[38;5;9mindexed\x1b[0m \x1b[41;5;8mbg\x1b[0m\n".to_owned(),
            },
        ]);

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 40, 7);
        let screen = text(&buf);
        assert!(screen.contains("!    Compiling demo v0.1.0"), "{screen}");
        assert!(screen.contains("! warning: unused"), "{screen}");
        assert!(screen.contains("  true indexed bg"), "{screen}");
        assert_named_colors(&buf);

        let stderr = Theme::color().style(Role::Stderr);
        let at = find(&buf, "Compiling").expect("Compiling");
        assert_style(&buf, at, 9, Style::new().fg(Color::Green).add_modifier(Modifier::BOLD));
        let at = find(&buf, "demo").expect("demo");
        assert_style(&buf, at, 4, stderr);
        let at = find(&buf, "warning").expect("warning");
        assert_style(&buf, at, 7, Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD));
        let at = find(&buf, ": unused").expect(": unused");
        assert_style(&buf, at, 8, stderr.add_modifier(Modifier::BOLD));

        // RGB colors, backgrounds and blink are dropped; a 16-color index is its name.
        let at = find(&buf, "true indexed bg").expect("styled row");
        assert_style(&buf, at, 4, Style::new().fg(Color::Reset));
        assert_style(&buf, Position::new(at.x + 5, at.y), 7, Style::new().fg(Color::LightRed));
        assert_style(&buf, Position::new(at.x + 13, at.y), 2, Style::new().fg(Color::Reset));
        for x in at.x..at.x + 15 {
            assert_eq!(buf[(x, at.y)].bg, Color::Reset, "background at ({x}, {})", at.y);
            assert!(buf[(x, at.y)].modifier.is_empty(), "modifier at ({x}, {})", at.y);
        }

        // Monochrome keeps the modifiers and drops every color.
        let mono = render_pane(&pane, &model, Theme::monochrome(), &ASCII, 40, 7);
        assert_no_color(&mono);
        let at = find(&mono, "Compiling").expect("Compiling");
        assert_style(&mono, at, 9, Style::new().add_modifier(Modifier::BOLD));
    }

    #[test]
    fn a_long_colored_line_is_truncated_with_its_colors()
    {
        let mut model = Model::default();
        let long = format!("\x1b[32m{}\x1b[0m{}\n", "g".repeat(10), "n".repeat(200));
        model.output.push_chunk(OutputStream::Stdout, &long);

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 20, 4);
        let screen = text(&buf);
        // Inner width 18, prefix 2: 10 green, 5 plain, then the ellipsis.
        assert!(
            screen.contains(&format!("  {}{}…", "g".repeat(10), "n".repeat(5))),
            "{screen}"
        );
        let at = find(&buf, "gggggggggg").expect("green");
        assert_style(&buf, at, 10, Style::new().fg(Color::Green));
        let at = find(&buf, "nnnnn…").expect("plain");
        assert_style(&buf, at, 6, Style::new().fg(Color::Reset));
    }

    #[test]
    fn a_long_colored_wide_line_is_cut_between_chars_with_its_colors()
    {
        let mut model = Model::default();
        let long = format!("\x1b[32m{}\x1b[0m{}\n", "漢".repeat(5), "字".repeat(50));
        model.output.push_chunk(OutputStream::Stdout, &long);

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 20, 4);
        let screen = text(&buf);
        // Inner width 18, prefix 2: 16 columns hold 5 green and 2 plain wide chars, then `…`.
        // `text` shows each wide character's second cell as a space.
        assert!(
            screen.contains(&format!("  {}{}…", "漢 ".repeat(5), "字 ".repeat(2))),
            "{screen}"
        );
        // The first cell of each wide char carries its color.
        let at = find(&buf, "漢").expect("green");
        for cell in 0..5 {
            assert_style(&buf, Position::new(at.x + 2 * cell, at.y), 1, Style::new().fg(Color::Green));
        }
        let at = find(&buf, "字").expect("plain");
        assert_style(&buf, at, 1, Style::new().fg(Color::Reset));
    }

    #[test]
    fn truncate_cells_cuts_after_whole_chars()
    {
        assert_eq!(truncate_cells("é日本", 4, "…"), "é日…");
        assert_eq!(truncate_cells("é日本", 5, "…"), "é日本");
        assert_eq!(truncate_cells("ü", 1, "…"), "ü");
        assert_eq!(truncate_cells("üü", 1, "…"), "…");
    }

    #[test]
    fn follow_mode_tracks_tail_and_scrolling_up_pauses_it()
    {
        let mut model = Model::default();
        for i in 0..20 {
            model.output.push_chunk(OutputStream::Stdout, &format!("line {i}\n"));
        }
        let mut pane = OutputPane::new();
        assert!(pane.is_following());

        // Inner height is 4 (6 total minus 2 border rows).
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        let screen = text(&buf);
        assert!(screen.contains("line 19"), "follows tail:\n{screen}");
        assert!(screen.contains("follow"), "border shows follow:\n{screen}");

        // Scroll up pauses follow mode.
        assert_eq!(
            pane.handle_key(KeyEvent::from(KeyCode::Char('k')), &model),
            KeyOutcome::Handled(Vec::new())
        );
        assert!(!pane.is_following());
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        let screen = text(&buf);
        assert!(screen.contains("line 18"), "scrolled up one line:\n{screen}");
        assert!(!screen.contains("line 19"), "tail no longer shown:\n{screen}");
        assert!(!screen.contains("follow"), "follow indicator gone:\n{screen}");

        // New output does not move the viewport while paused.
        model.output.push_chunk(OutputStream::Stdout, "line 20\n");
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        assert!(!text(&buf).contains("line 20"));

        // `g` jumps to top; `G` jumps to tail and re-enables follow.
        pane.handle_key(KeyEvent::from(KeyCode::Char('g')), &model);
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        assert!(text(&buf).contains("line 0"));
        assert!(!pane.is_following());

        pane.handle_key(KeyEvent::from(KeyCode::Char('G')), &model);
        assert!(pane.is_following());
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        let screen = text(&buf);
        assert!(screen.contains("line 20"), "{screen}");
        assert!(screen.contains("follow"), "{screen}");

        // Scrolling up then back down to the bottom re-engages follow mode.
        pane.handle_key(KeyEvent::from(KeyCode::Up), &model);
        assert!(!pane.is_following());
        pane.handle_key(KeyEvent::from(KeyCode::Down), &model);
        assert!(pane.is_following());
    }

    #[test]
    fn scrolling_up_a_pane_whose_lines_all_fit_keeps_following()
    {
        let mut model = Model::default();
        let mut pane = OutputPane::new();
        render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        for code in [KeyCode::Char('k'), KeyCode::PageUp, KeyCode::Char('g')] {
            pane.handle_key(KeyEvent::from(code), &model);
            assert!(pane.is_following(), "{code:?} on an empty pane");
        }
        for i in 0..10 {
            model.output.push_chunk(OutputStream::Stdout, &format!("line {i}\n"));
        }
        let screen = text(&render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6));
        assert!(screen.contains("line 9"), "later output is followed:\n{screen}");
    }

    #[test]
    fn long_lines_are_truncated_with_ellipsis()
    {
        let mut model = Model::default();
        let long = "y".repeat(200_000);
        model.output.push_chunk(OutputStream::Stdout, &format!("{long}\n"));

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 20, 4);
        let screen = text(&buf);
        // Inner width is 18; prefix is 2 spaces -> 15 'y's + '…'.
        assert!(screen.contains(&format!("  {}…", "y".repeat(15))), "{screen}");
    }

    #[test]
    fn wide_lines_are_truncated_by_display_width_with_a_visible_ellipsis()
    {
        let mut model = Model::default();
        model
            .output
            .push_chunk(OutputStream::Stdout, &format!("{}\n", "漢".repeat(50)));

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 20, 4);
        let screen = text(&buf);
        // Inner width is 18; prefix is 2 columns -> 16 columns: 7 wide chars (14) + '…' (1).
        // `text` shows each wide character's second cell as a space.
        assert!(screen.contains(&format!("  {}…", "漢 ".repeat(7))), "{screen}");

        assert_eq!(truncate_cells("漢字", 4, "…"), "漢字");
        assert_eq!(truncate_cells("漢字x", 4, "…"), "漢…");
        assert_eq!(truncate_cells("abc", 1, "…"), "…");
        assert_eq!(truncate_cells("漢", 1, "…"), "…");
    }

    #[test]
    fn paused_viewport_stays_pinned_when_old_lines_evict()
    {
        let mut model = Model {
            output: OutputRing::with_limits(10, 1024),
            ..Model::default()
        };
        for i in 0..10 {
            model.output.push_chunk(OutputStream::Stdout, &format!("line {i}\n"));
        }
        let mut pane = OutputPane::new();
        // Inner height 4; render once to record viewport height.
        let _ = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        // Scroll up to show lines 4..8 (top_seq = 4).
        pane.handle_key(KeyEvent::from(KeyCode::Char('k')), &model);
        pane.handle_key(KeyEvent::from(KeyCode::Char('k')), &model);
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        assert!(text(&buf).contains("line 4"), "{}", text(&buf));

        // Evict lines 0 and 1 by adding 2 new lines; viewport must still show line 4.
        model.output.push_chunk(OutputStream::Stdout, "line 10\nline 11\n");
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 30, 6);
        assert!(text(&buf).contains("line 4"), "{}", text(&buf));
        assert!(!text(&buf).contains("line 11"), "{}", text(&buf));
    }

    #[test]
    fn app_state_routes_output_log_and_dropped_updates_and_marks_hidden_tab()
    {
        use crate::tui::msg::{Msg, Update};
        use crate::tui::state::AppState;
        use crate::tui::test_util::{key, render};

        let mut state = AppState::new("launched process 4242");
        state.update(Msg::Input(crossterm::event::Event::Resize(80, 24)));
        state.take_flow();

        // Output is hidden behind Stack in 80x24 compact layout.
        state.update(Msg::Engine(Update::Output(vec![
            Output {
                stream: OutputStream::Stdout,
                text: "out line\n".to_owned(),
            },
            Output {
                stream: OutputStream::Stderr,
                text: "err line\n".to_owned(),
            },
        ])));
        assert!(state.take_flow().redraw);
        assert!(state.layout.is_marked(PaneId::Output));

        state.update(Msg::Engine(Update::Log(LogpointMessage {
            id: LogicalBreakpointId::new(2),
            thread: ThreadId::new(1),
            text: "x=7".to_owned(),
            dropped_before: 0,
        })));
        state.update(Msg::Engine(Update::OutputDropped { bytes: 2048 }));
        assert_eq!(state.model.output.len(), 4);

        // Focusing pane 6 clears the changed mark and renders all four lines.
        state.update(key(KeyCode::Char('6')));
        assert!(!state.layout.is_marked(PaneId::Output));
        let screen = text(&render(&state, 80, 24));
        assert!(screen.contains("  out line"), "{screen}");
        assert!(screen.contains("! err line"), "{screen}");
        assert!(screen.contains("◆ log 2: x=7"), "{screen}");
        assert!(screen.contains("  … 2.0 KB dropped"), "{screen}");
        assert!(screen.contains("follow"), "{screen}");
    }

    #[test]
    fn enter_starts_input_mode_only_when_the_program_has_a_terminal()
    {
        let mut pane = OutputPane::new();
        let mut model = Model::default();
        assert_eq!(pane.handle_key(KeyEvent::from(KeyCode::Enter), &model), KeyOutcome::Ignored);
        assert!(!pane.is_typing() && !pane.captures_text());

        model.program_input = true;
        assert_eq!(
            pane.handle_key(KeyEvent::from(KeyCode::Enter), &model),
            KeyOutcome::Handled(Vec::new())
        );
        assert!(pane.is_typing() && pane.captures_text());
        let view = View {
            model: &model,
            theme: Theme::color(),
            glyphs: &UNICODE,
            focused: true,
            signals: crate::tui::statusbar::no_signal_names,
        };
        assert_eq!(pane.footer(&view).as_deref(), Some(INPUT_LABEL));

        assert_eq!(
            pane.handle_key(KeyEvent::from(KeyCode::Esc), &model),
            KeyOutcome::Handled(Vec::new())
        );
        assert!(!pane.is_typing());
        assert_eq!(pane.footer(&view).as_deref(), Some("follow"));
    }

    #[test]
    fn input_mode_sends_keys_as_a_terminal_sends_them()
    {
        let mut pane = OutputPane::new();
        let model = Model {
            program_input: true,
            ..Model::default()
        };
        pane.handle_key(KeyEvent::from(KeyCode::Enter), &model);
        let sent = |pane: &mut OutputPane, key: KeyEvent| match pane.handle_key(key, &model) {
            KeyOutcome::Handled(cmds) => cmds,
            other => panic!("{other:?}"),
        };
        let write = |bytes: &[u8]| vec![Cmd::WriteInput(bytes.to_vec())];
        assert_eq!(sent(&mut pane, KeyEvent::from(KeyCode::Char('q'))), write(b"q"));
        assert_eq!(sent(&mut pane, KeyEvent::from(KeyCode::Char('é'))), write("é".as_bytes()));
        assert_eq!(sent(&mut pane, KeyEvent::from(KeyCode::Enter)), write(b"\r"));
        assert_eq!(sent(&mut pane, KeyEvent::from(KeyCode::Backspace)), write(&[0x7f]));
        assert_eq!(
            sent(&mut pane, KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            write(&[4])
        );
        assert_eq!(sent(&mut pane, KeyEvent::from(KeyCode::F(5))), Vec::new());
        assert!(pane.is_typing(), "only Esc leaves");
    }

    #[test]
    fn the_programs_exit_leaves_input_mode()
    {
        let mut pane = OutputPane::new();
        let model = Model {
            program_input: true,
            ..Model::default()
        };
        pane.handle_key(KeyEvent::from(KeyCode::Enter), &model);
        assert!(pane.is_typing());
        assert!(!pane.engine(&Update::Running { thread: None }));
        assert!(pane.is_typing(), "a resume keeps it");
        assert!(pane.engine(&Update::Exited(ferros_controller::StopEvent::Exited { code: 0 })));
        assert!(!pane.is_typing() && !pane.captures_text());
        assert_eq!(
            pane.handle_key(KeyEvent::from(KeyCode::Char('q')), &model),
            KeyOutcome::Ignored
        );
    }
}
