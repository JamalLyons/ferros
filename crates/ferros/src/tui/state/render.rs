//! Drawing an [`AppState`]: status bar, body, message line and hints line.
//!
//! The status bar, message line and hints line are plain components here; the status bar
//! and hints tasks replace their contents. Until the layout task adds size classes, the body
//! is one tab strip naming the seven panes and the focused pane under it (the narrow class).

use std::fmt::Write as _;

use ferros_controller::{StopEvent, ThreadId};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};

use super::super::keymap;
use super::super::pane::{self, Help, PaneId, View};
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
        let [status, body, message, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        Paragraph::new(self.status_line()).render(status, buf);
        self.render_body(body, buf);
        Paragraph::new(self.message_line()).render(message, buf);
        Paragraph::new(self.hints_line()).render(hints, buf);
    }

    /// The tab strip and the focused pane.
    fn render_body(&self, area: Rect, buf: &mut Buffer)
    {
        let [tabs, pane_area] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let mut spans = Vec::new();
        for id in PaneId::ALL {
            spans.push(Span::raw(" "));
            if id == self.focus {
                spans.push(Span::styled(
                    format!("[{} {}]", id.number(), id.title()),
                    self.theme.style(Role::Focus),
                ));
            } else {
                spans.push(Span::styled(
                    format!("{} {}", id.number(), id.title()),
                    self.theme.style(Role::Dim),
                ));
            }
        }
        Paragraph::new(Line::from(spans)).render(tabs, buf);
        let view = View {
            model: &self.model,
            theme: self.theme,
            glyphs: self.glyphs,
            focused: true,
        };
        pane::draw(self.panes.get(self.focus), &view, pane_area, buf);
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

    /// The message, or the start line before the first stop.
    fn message_line(&self) -> Line<'static>
    {
        match &self.message {
            Some(message) => Line::styled(format!(" {}", message.text), self.theme.style(message.role)),
            None if self.model.run == RunState::Starting => Line::raw(format!(" {}", self.started)),
            None => Line::default(),
        }
    }

    /// The focused pane's keys, then the global ones.
    fn hints_line(&self) -> Line<'static>
    {
        let pane_help = self.panes.get(self.focus).help();
        let mut spans = Vec::new();
        for Help { keys, action } in pane_help.iter().chain(keymap::HELP) {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(*keys, self.theme.style(Role::Focus)));
            spans.push(Span::styled(format!(" {action} "), self.theme.style(Role::Dim)));
        }
        Line::from(spans)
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
