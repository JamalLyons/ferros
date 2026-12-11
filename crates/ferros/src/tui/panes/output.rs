//! Pane 6 (Output): captured stdout/stderr, logpoint lines, dropped markers and follow mode.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes") and section 4 ("Program output").
//!
//! - Stdout lines render in [`Role::Normal`] with a two-space gutter (`  `).
//! - Stderr lines render in [`Role::Stderr`] with `glyphs.stderr` (`! `).
//! - Logpoint lines render in [`Role::Logpoint`] with `glyphs.logpoint` (`◆ ` / `@ `).
//! - Dropped markers render in [`Role::Dim`] with `glyphs.ellipsis` (`  … 12.4 KB dropped`).
//! - Follow mode tracks the tail and shows `follow` on the bottom-right border; scrolling up
//!   pauses follow, and scrolling back to the bottom (or pressing `G` / `End`) resumes it.

use std::borrow::Cow;
use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::ring::{OutputKind, OutputRing};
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
];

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
        }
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
        self.follow.then(|| "follow".to_owned())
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
            let body = truncate_cells(&entry.text, avail, view.glyphs.ellipsis);
            let line = Line::from(vec![Span::styled(prefix, style), Span::styled(body, style)]);
            let y = area.y + u16::try_from(row).unwrap_or(0);
            line.render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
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
            out.push_str(&text[..kept]);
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
    use ratatui::layout::Rect;
    use ratatui::style::Color;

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
            text: "\x1b[31;1mplain text\x1b[0m\n\x1b]0;injected title\x07safe\n\x1b[2J\x1b[Hstill here\n".to_owned(),
        }]);

        let pane = OutputPane::new();
        let buf = render_pane(&pane, &model, Theme::color(), &UNICODE, 40, 7);
        let screen = text(&buf);
        assert!(screen.contains("  plain text"), "{screen}");
        assert!(screen.contains("  safe"), "{screen}");
        assert!(screen.contains("  still here"), "{screen}");
        assert!(!screen.contains('\x1b'), "no raw escape in buffer:\n{screen}");

        // Must have Role::Normal (no red fg, no bold modifier from `\x1b[31;1m`).
        let at = find(&buf, "plain text").expect("plain text");
        for x in at.x..at.x + 10 {
            let cell = &buf[(x, at.y)];
            assert_eq!(cell.fg, Color::Reset, "ANSI color was interpreted at ({x}, {})", at.y);
            assert!(cell.modifier.is_empty(), "ANSI modifier was interpreted at ({x}, {})", at.y);
        }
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
}
