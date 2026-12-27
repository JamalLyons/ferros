//! Drawing an [`AppState`]: status bar, body, message line, hints line and the help overlay.
//!
//! A `catch panic` stop adds the panic strip to the body ([`panic_strip`]). The status bar
//! comes from [`super::super::statusbar`]. The hints line and the overlay come from
//! [`super::super::help`]. The body is split by [`super::super::layout`] for
//! the frame's size; under the minimum the whole screen is the too-small notice.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};

use super::super::help::{Content, Hints};
use super::super::layout::{SizeClass, screen, too_small_lines};
use super::super::pane::{self, View};
use super::super::statusbar::StatusBar;
use super::super::theme::Role;
use super::super::{panic_strip, search};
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
        let bar = StatusBar {
            model: &self.model,
            theme: self.theme,
            glyphs: self.glyphs,
            signals: self.signals,
            elapsed: self.activity.elapsed(),
            spinner: self.activity.spinner(),
        };
        Paragraph::new(bar.line(usize::from(status.width))).render(status, buf);
        self.render_body(class, body, buf);
        if let Some(overlay) = &self.help {
            overlay.render(&self.help_content(), body, buf);
        }
        if self.stops.is_open() {
            self.stops.render(self.theme, self.glyphs, body, buf);
        }
        if self.picker.is_open() {
            self.picker.render(self.theme, self.glyphs, body, buf);
        }
        if let Some(modal) = &self.lost {
            modal.render(self.theme, self.glyphs, body, buf);
        }
        Paragraph::new(self.message_line()).render(message, buf);
        Paragraph::new(self.hints_line(usize::from(hints.width))).render(hints, buf);
    }

    /// Every slot of `class` in `area`: each draws the pane it shows in its frame.
    fn render_body(&self, class: SizeClass, area: Rect, buf: &mut Buffer)
    {
        let (slots, strip) = self.layout.body(class, area, self.focus);
        if let Some(strip) = strip {
            panic_strip::render(&self.model, self.theme, self.glyphs, strip, buf);
        }
        for slot in slots {
            let view = View {
                model: &self.model,
                theme: self.theme,
                glyphs: self.glyphs,
                focused: slot.shown == self.focus,
                signals: self.signals,
            };
            let detail = self.panes.get(slot.shown).detail(&view);
            let block = slot.frame(self.focus, &self.layout, self.theme, self.glyphs, detail.as_deref());
            let inner = pane::draw(self.panes.get(slot.shown), &view, block, slot.area, buf);
            if let Some(search) = self.search.as_ref().filter(|search| search.pane == slot.shown) {
                search::highlight(buf, inner, &search.query, self.theme.style(Role::Match));
            }
        }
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
            keymap: &self.keymap,
        }
    }

    /// The keys that act now, cut to `width` ([`Hints`]).
    fn hints_line(&self, width: usize) -> Line<'static>
    {
        Hints {
            run: self.model.run,
            overlay: self.help.is_some(),
            history: self.stops.is_open(),
            picker: self.picker.is_open(),
            lost: self.lost.as_ref(),
            pane_help: self.panes.get(self.focus).help(),
            theme: self.theme,
            glyphs: self.glyphs,
            keymap: &self.keymap,
        }
        .line(width)
    }
}
