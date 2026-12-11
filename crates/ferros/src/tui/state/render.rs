//! Drawing an [`AppState`]: status bar, body, message line, hints line and the help overlay.
//!
//! The status bar and message line are plain components here; the status bar task replaces
//! their contents. The hints line and the overlay come from [`super::super::help`]. The body is split by [`super::super::layout`] for
//! the frame's size; under the minimum the whole screen is the too-small notice.

use std::fmt::Write as _;

use ferros_controller::{StopEvent, ThreadId};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};

use super::super::help::{Content, Hints};
use super::super::layout::{SizeClass, screen, too_small_lines};
use super::super::pane::{self, View};
use super::super::search;
use super::super::theme::Role;
use super::{AppState, RunState};

impl AppState
{
    /// Draw the whole screen.
    pub fn draw(&self, frame: &mut Frame<'_>)
    {
        self.render(frame.area(), frame.buffer_mut());
    }

    /// Draw the whole screen into `buf` over `area`.
    pub fn render(&self, area: Rect, buf: &mut Buffer)
    {
        let class = self.layout.class_at(area.as_size());
        if class == SizeClass::TooSmall {
            let mut lines = too_small_lines(area.as_size(), self.glyphs).to_vec();
            // A message (Ctrl-C's quit hint) still shows, under the notice.
            if let Some(message) = &self.message {
                lines.push(Line::styled(message.text.clone(), self.theme.style(message.role)));
            }
            let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
            let [_, middle, _] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(height), Constraint::Fill(1)]).areas(area);
            Paragraph::new(lines)
                .alignment(Alignment::Center)
                .style(self.theme.style(Role::Warning))
                .render(middle, buf);
            return;
        }
        let [status, body, message, hints] = screen(area);
        Paragraph::new(self.status_line()).render(status, buf);
        self.render_body(class, body, buf);
        if let Some(overlay) = &self.help {
            overlay.render(&self.help_content(), body, buf);
        }
        Paragraph::new(self.message_line()).render(message, buf);
        Paragraph::new(self.hints_line(usize::from(hints.width))).render(hints, buf);
    }

    /// Every slot of `class` in `area`: each draws the pane it shows in its frame.
    fn render_body(&self, class: SizeClass, area: Rect, buf: &mut Buffer)
    {
        for slot in self.layout.slots(class, area, self.focus) {
            let view = View {
                model: &self.model,
                theme: self.theme,
                glyphs: self.glyphs,
                focused: slot.shown == self.focus,
            };
            let detail = self.panes.get(slot.shown).detail(&view);
            let block = slot.frame(self.focus, &self.layout, self.theme, self.glyphs, detail.as_deref());
            let inner = pane::draw(self.panes.get(slot.shown), &view, block, slot.area, buf);
            if let Some(search) = self.search.as_ref().filter(|search| search.pane == slot.shown) {
                search::highlight(buf, inner, &search.query, self.theme.style(Role::Match));
            }
        }
    }

    /// ` ferros  <program> · pid <pid>  <glyph> <STATE>  <reason>  thread <t>  #<n> <fn>`.
    fn status_line(&self) -> Line<'static>
    {
        let model = &self.model;
        let mut spans = vec![Span::styled(" ferros ", self.theme.style(Role::Focus))];
        let mut head = String::new();
        if let Some(program) = model.program() {
            let _ = write!(head, " {program}");
        }
        if let Some(pid) = model.status.as_ref().and_then(|status| status.pid) {
            let _ = write!(head, " {} pid {pid}", self.glyphs.separator);
        }
        if model.attached() {
            let _ = write!(head, " {} attached", self.glyphs.separator);
        }
        spans.push(Span::raw(head));
        spans.push(Span::raw("   "));
        let glyphs = self.glyphs;
        let (state, role) = match model.run {
            RunState::Starting => (format!("{} STARTING", glyphs.stopped), Role::Dim),
            RunState::Running => (format!("{} RUNNING", glyphs.running), Role::Normal),
            RunState::Stopped => (format!("{} STOPPED", glyphs.stopped), Role::CurrentLine),
            RunState::Exited => (format!("{} EXITED", glyphs.exited), Role::Dim),
        };
        spans.push(Span::styled(state, self.theme.style(role)));
        let reason = match (&model.event, model.run) {
            (Some(event), _) => Some(reason(event, model)),
            // The stop a launch or attach starts in publishes no event.
            (None, RunState::Stopped) if model.attached() => Some("attached".to_owned()),
            (None, RunState::Stopped) => Some("at entry".to_owned()),
            (None, _) => None,
        };
        if let Some(reason) = reason {
            spans.push(Span::raw(format!("  {reason}")));
        }
        if model.run == RunState::Stopped {
            if let Some(thread) = model.selected_thread {
                spans.push(Span::raw(format!("   thread {}", thread_index(&model.threads, thread))));
            }
            if let Some(frame) = model.frame() {
                let name = frame.symbol.as_ref().map_or("??", |symbol| symbol.display_name());
                spans.push(Span::raw(format!("   #{} {name}", frame.index)));
            }
        }
        Line::from(spans)
    }

    /// The open `:` or `/` line, the message, or the start line before the first stop.
    fn message_line(&self) -> Line<'static>
    {
        if let Some(line) = &self.search_line {
            return Line::from(vec![
                Span::styled("/", self.theme.style(Role::Focus)),
                Span::raw(line.clone()),
                Span::styled(" ", self.theme.style(Role::Selection)),
            ]);
        }
        if let Some(line) = &self.command_line {
            // The cursor is the reversed cell: the character under it, or a space at the end.
            let (before, after) = line.text().split_at(line.cursor());
            let mut rest = after.chars();
            let under = rest.next().map_or_else(|| " ".to_owned(), String::from);
            return Line::from(vec![
                Span::styled(":", self.theme.style(Role::Focus)),
                Span::raw(before.to_owned()),
                Span::styled(under, self.theme.style(Role::Selection)),
                Span::raw(rest.as_str().to_owned()),
            ]);
        }
        match &self.message {
            Some(message) => Line::styled(format!(" {}", message.text), self.theme.style(message.role)),
            None if self.model.run == RunState::Starting => Line::raw(format!(" {}", self.started)),
            None => Line::default(),
        }
    }

    /// What the help overlay lists for the pane it was opened in.
    pub(in super::super) fn help_content(&self) -> Content<'_>
    {
        let pane = self.help.as_ref().map_or(self.focus, |help| help.pane);
        Content {
            pane,
            pane_help: self.panes.get(pane).help(),
            mouse: self.mouse,
            commands: self.help.as_ref().is_some_and(|help| help.commands),
            theme: self.theme,
            glyphs: self.glyphs,
        }
    }

    /// The keys that act now, cut to `width` ([`Hints`]).
    fn hints_line(&self, width: usize) -> Line<'static>
    {
        Hints {
            run: self.model.run,
            overlay: self.help.is_some(),
            pane_help: self.panes.get(self.focus).help(),
            theme: self.theme,
        }
        .line(width)
    }
}

/// The stop reason in words.
fn reason(event: &StopEvent, model: &super::Model) -> String
{
    match event {
        StopEvent::Breakpoint { .. } => match &model.details.breakpoint {
            Some(hit) => format!("breakpoint {}", hit.id),
            None => "trap".to_owned(),
        },
        StopEvent::Panic { .. } => "panic".to_owned(),
        StopEvent::SingleStep { .. } => "step".to_owned(),
        StopEvent::Signal { signal, .. } => format!("signal {signal}"),
        StopEvent::Fault { detail, .. } => format!("fault: {detail}"),
        StopEvent::Interrupted { .. } => "interrupted".to_owned(),
        StopEvent::Exited { code } => format!("code {code}"),
        StopEvent::Killed { signal } => format!("killed by signal {signal}"),
        StopEvent::Other { reason, .. } => reason.clone(),
        _ => "stopped".to_owned(),
    }
}

/// The thread's 1-based position in `threads` (the REPL's thread number), or its id when it
/// is not listed. Ids change from run to run; positions do not.
fn thread_index(threads: &[ThreadId], thread: ThreadId) -> String
{
    threads
        .iter()
        .position(|known| *known == thread)
        .map_or_else(|| thread.to_string(), |index| (index + 1).to_string())
}
