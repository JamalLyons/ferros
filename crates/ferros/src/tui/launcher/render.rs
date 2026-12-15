//! Drawing for [`LauncherState`].

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr as _;

use super::super::layout::MIN;
use super::super::theme::Role;
use super::attach::resignable;
use super::field::{TextField, scroll_window, truncate, visible_window};
use super::{HitAreas, LaunchField, LauncherState, Tab};
use crate::platform::Attachability;

impl LauncherState
{
    /// Draw the launcher dialog into `frame`.
    pub fn draw(&self, frame: &mut Frame<'_>)
    {
        let area = frame.area();
        if area.width < MIN.width || area.height < MIN.height {
            self.draw_too_small(frame, area);
            return;
        }
        let [top, body, message, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let mut areas = HitAreas::default();
        self.draw_top_bar(frame, top, &mut areas);
        match self.tab {
            Tab::Launch => self.draw_launch(frame, body, &mut areas),
            Tab::Attach => self.draw_attach(frame, body, &mut areas),
        }
        self.hits.set(areas);
        self.draw_message(frame, message);
        self.draw_hints(frame, hints);
    }

    fn draw_too_small(&self, frame: &mut Frame<'_>, area: Rect)
    {
        let text = format!(
            "terminal too small ({}{}{} needed; Esc quits)",
            MIN.width, self.glyphs.times, MIN.height
        );
        let y = area.y + area.height / 2;
        let line = Rect::new(area.x, y, area.width, 1);
        Paragraph::new(Line::styled(text, self.theme.style(Role::Warning)))
            .centered()
            .render(line, frame.buffer_mut());
    }

    fn draw_top_bar(&self, frame: &mut Frame<'_>, area: Rect, hits: &mut HitAreas)
    {
        let launch_label = if self.tab == Tab::Launch { "[1 Launch]" } else { " 1 Launch " };
        let attach_label = if self.tab == Tab::Attach { "[2 Attach]" } else { " 2 Attach " };
        let launch_style = self
            .theme
            .style(if self.tab == Tab::Launch { Role::Focus } else { Role::Dim });
        let attach_style = self
            .theme
            .style(if self.tab == Tab::Attach { Role::Focus } else { Role::Dim });
        let prefix = " ferros  ";
        let gap = "  ";
        let launch_x = area.x + u16::try_from(prefix.width()).unwrap_or(0);
        let launch_w = u16::try_from(launch_label.width()).unwrap_or(0);
        let attach_x = launch_x + launch_w + u16::try_from(gap.width()).unwrap_or(0);
        let attach_w = u16::try_from(attach_label.width()).unwrap_or(0);
        hits.launch_tab = Rect::new(launch_x, area.y, launch_w, 1);
        hits.attach_tab = Rect::new(attach_x, area.y, attach_w, 1);

        let line = Line::from(vec![
            Span::styled(prefix, self.theme.style(Role::Focus)),
            Span::styled(launch_label, launch_style),
            Span::raw(gap),
            Span::styled(attach_label, attach_style),
        ]);
        Paragraph::new(line).render(area, frame.buffer_mut());
    }

    fn draw_launch(&self, frame: &mut Frame<'_>, body: Rect, hits: &mut HitAreas)
    {
        let [form_area, list_area] = Layout::vertical([Constraint::Length(6), Constraint::Min(0)]).areas(body);

        let form_focused = self.field != LaunchField::Recent && self.completions.is_empty();
        let form_block = Block::bordered()
            .border_set(if form_focused {
                self.glyphs.focused_border
            } else {
                self.glyphs.border
            })
            .border_style(self.theme.style(if form_focused { Role::Focus } else { Role::Dim }))
            .title(Line::styled(
                " Launch target ",
                self.theme.style(if form_focused { Role::Focus } else { Role::Normal }),
            ));
        let inner = form_block.inner(form_area);
        form_block.render(form_area, frame.buffer_mut());

        let [row_prog, row_args, row_cwd, row_env] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        hits.program = row_prog;
        hits.args = row_args;
        hits.cwd = row_cwd;
        hits.env = row_env;

        let cwd_placeholder = self.work_dir.display().to_string();
        self.draw_field(
            frame,
            row_prog,
            "Program",
            &self.program,
            "/path/to/binary (Tab completes)",
            self.field == LaunchField::Program,
        );
        self.draw_field(
            frame,
            row_args,
            "Args   ",
            &self.args,
            "optional arguments",
            self.field == LaunchField::Args,
        );
        self.draw_field(
            frame,
            row_cwd,
            "Cwd    ",
            &self.cwd,
            &cwd_placeholder,
            self.field == LaunchField::Cwd,
        );
        self.draw_field(
            frame,
            row_env,
            "Env    ",
            &self.env,
            "KEY=VALUE ...",
            self.field == LaunchField::Env,
        );

        if self.completions.is_empty() {
            self.draw_recent(frame, list_area, hits);
        } else {
            self.draw_completions(frame, list_area, hits);
        }
    }

    fn draw_field(&self, frame: &mut Frame<'_>, area: Rect, label: &str, field: &TextField, placeholder: &str, focused: bool)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let marker = if focused { self.glyphs.current } else { " " };
        let prefix = format!(" {marker} {label} : ");
        let prefix_w = prefix.width();
        let avail = usize::from(area.width).saturating_sub(prefix_w);

        let (shown, cursor_col) = if field.text.is_empty() {
            (
                Span::styled(
                    truncate(placeholder, avail, self.glyphs.ellipsis),
                    self.theme.style(Role::Dim),
                ),
                0,
            )
        } else {
            let (slice, col) = visible_window(&field.text, field.cursor, avail);
            (Span::styled(slice, self.theme.style(Role::Normal)), col)
        };

        let label_style = self.theme.style(if focused { Role::Focus } else { Role::Dim });
        let line = Line::from(vec![Span::styled(prefix, label_style), shown]);
        Paragraph::new(line).render(area, frame.buffer_mut());

        if focused && avail > 0 && self.completions.is_empty() {
            let cx = area.x + u16::try_from(prefix_w + cursor_col).unwrap_or(0);
            let max_x = area.x + area.width.saturating_sub(1);
            frame.set_cursor_position(Position::new(cx.min(max_x), area.y));
        }
    }

    fn draw_completions(&self, frame: &mut Frame<'_>, area: Rect, hits: &mut HitAreas)
    {
        let title = format!(" Completions ({}) ", self.completions.len());
        let block = Block::bordered()
            .border_set(self.glyphs.focused_border)
            .border_style(self.theme.style(Role::Focus))
            .title(Line::styled(title, self.theme.style(Role::Focus)));
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        hits.list = inner;

        let height = usize::from(inner.height).max(1);
        self.list_page.set(height);
        let top = scroll_window(self.completion_top.get(), self.completion_selected, height);
        self.completion_top.set(top);

        let width = usize::from(inner.width);
        let lines: Vec<Line<'_>> = self
            .completions
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(idx, candidate)| {
                let selected = idx == self.completion_selected;
                let marker = if selected { self.glyphs.current } else { " " };
                let text = truncate(&format!(" {marker} {candidate}"), width, self.glyphs.ellipsis);
                let style = self.theme.style(if selected { Role::Selection } else { Role::Normal });
                Line::styled(text, style)
            })
            .collect();
        Paragraph::new(lines).render(inner, frame.buffer_mut());
    }

    fn draw_recent(&self, frame: &mut Frame<'_>, area: Rect, hits: &mut HitAreas)
    {
        let focused = self.field == LaunchField::Recent;
        let entries = self.recent.entries();
        let title = if entries.is_empty() {
            " Recent ".to_owned()
        } else {
            format!(" Recent ({}) ", entries.len())
        };
        let block = Block::bordered()
            .border_set(if focused {
                self.glyphs.focused_border
            } else {
                self.glyphs.border
            })
            .border_style(self.theme.style(if focused { Role::Focus } else { Role::Dim }))
            .title(Line::styled(
                title,
                self.theme.style(if focused { Role::Focus } else { Role::Normal }),
            ));
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        hits.list = inner;

        if entries.is_empty() {
            let empty = Line::styled(
                " (no recent launches — enter a binary path above and press Enter)",
                self.theme.style(Role::Dim),
            );
            Paragraph::new(empty).render(inner, frame.buffer_mut());
            return;
        }

        let height = usize::from(inner.height).max(1);
        self.list_page.set(height);
        let top = scroll_window(self.recent_top.get(), self.recent_selected, height);
        self.recent_top.set(top);

        let width = usize::from(inner.width);
        let lines: Vec<Line<'_>> = entries
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(idx, entry)| {
                let selected = focused && idx == self.recent_selected;
                let marker = if selected { self.glyphs.current } else { " " };
                let text = truncate(&format!(" {marker} {}", entry.label()), width, self.glyphs.ellipsis);
                let style = self.theme.style(if selected { Role::Selection } else { Role::Normal });
                Line::styled(text, style)
            })
            .collect();
        Paragraph::new(lines).render(inner, frame.buffer_mut());
    }

    fn draw_attach(&self, frame: &mut Frame<'_>, body: Rect, hits: &mut HitAreas)
    {
        let [filter_area, list_area] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(body);
        self.draw_attach_filter(frame, filter_area);
        self.draw_attach_list(frame, list_area, hits);
    }

    fn draw_attach_filter(&self, frame: &mut Frame<'_>, filter_area: Rect)
    {
        let count = format!(" Filter ({}/{}) ", self.filtered.len(), self.processes.len());
        let filter_block = Block::bordered()
            .border_set(self.glyphs.focused_border)
            .border_style(self.theme.style(Role::Focus))
            .title(Line::styled(count, self.theme.style(Role::Focus)));
        let filter_inner = filter_block.inner(filter_area);
        filter_block.render(filter_area, frame.buffer_mut());

        let prompt = format!(" {} ", self.glyphs.current);
        let prompt_w = prompt.width();
        let avail = usize::from(filter_inner.width).saturating_sub(prompt_w);
        let (shown, cursor_col) = if self.filter.text.is_empty() {
            (
                Span::styled(
                    truncate("type process name, pid, path or user", avail, self.glyphs.ellipsis),
                    self.theme.style(Role::Dim),
                ),
                0,
            )
        } else {
            let (slice, col) = visible_window(&self.filter.text, self.filter.cursor, avail);
            (Span::styled(slice, self.theme.style(Role::Normal)), col)
        };
        Paragraph::new(Line::from(vec![Span::styled(prompt, self.theme.style(Role::Focus)), shown]))
            .render(filter_inner, frame.buffer_mut());
        if avail > 0 && filter_inner.height > 0 {
            let cx = filter_inner.x + u16::try_from(prompt_w + cursor_col).unwrap_or(0);
            let max_x = filter_inner.x + filter_inner.width.saturating_sub(1);
            frame.set_cursor_position(Position::new(cx.min(max_x), filter_inner.y));
        }
    }

    fn draw_attach_list(&self, frame: &mut Frame<'_>, list_area: Rect, hits: &mut HitAreas)
    {
        let attachable = self
            .filtered
            .iter()
            .filter(|&&idx| self.processes[idx].attachability.is_attachable())
            .count();
        let title = format!(" Processes ({attachable} attachable) ");
        let list_block = Block::bordered()
            .border_set(self.glyphs.border)
            .border_style(self.theme.style(Role::Dim))
            .title(Line::styled(title, self.theme.style(Role::Normal)));
        let inner = list_block.inner(list_area);
        list_block.render(list_area, frame.buffer_mut());

        if inner.height < 2 {
            hits.list = inner;
            return;
        }
        let [header_area, rows_area] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        hits.list = rows_area;

        let header = truncate(
            "    PID     USER         NAME                           PATH / STATUS",
            usize::from(header_area.width),
            self.glyphs.ellipsis,
        );
        Paragraph::new(Line::styled(header, self.theme.style(Role::Dim))).render(header_area, frame.buffer_mut());

        if self.filtered.is_empty() {
            let empty = if self.processes.is_empty() {
                " (no processes found)"
            } else {
                " (no process matches the filter)"
            };
            Paragraph::new(Line::styled(empty, self.theme.style(Role::Dim))).render(rows_area, frame.buffer_mut());
            return;
        }

        let height = usize::from(rows_area.height).max(1);
        self.list_page.set(height);
        let top = scroll_window(self.process_top.get(), self.process_selected, height);
        self.process_top.set(top);

        let width = usize::from(rows_area.width);
        let lines: Vec<Line<'_>> = self
            .filtered
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(row_idx, &proc_idx)| {
                let entry = &self.processes[proc_idx];
                let selected = row_idx == self.process_selected;
                let marker = if selected { self.glyphs.current } else { " " };
                let detail = match entry.attachability {
                    Attachability::Attachable => entry.path.as_ref().map_or_else(String::new, |p| p.display().to_string()),
                    Attachability::NotAttachable(reason) => match resignable(entry) {
                        Some(program) => format!("[{reason}] Ctrl-O: launch re-signed copy of {}", program.display()),
                        None => format!("[{reason}]"),
                    },
                };
                let user = truncate(&entry.user, 12, self.glyphs.ellipsis);
                let name = truncate(&entry.name, 30, self.glyphs.ellipsis);
                let row_text = format!(" {marker} {:>6}  {:<12} {:<30} {}", entry.pid.raw(), user, name, detail);
                let truncated = truncate(&row_text, width, self.glyphs.ellipsis);
                let role = if selected {
                    Role::Selection
                } else if entry.attachability.is_attachable() {
                    Role::Normal
                } else {
                    Role::Dim
                };
                Line::styled(truncated, self.theme.style(role))
            })
            .collect();
        Paragraph::new(lines).render(rows_area, frame.buffer_mut());
    }

    fn draw_message(&self, frame: &mut Frame<'_>, area: Rect)
    {
        let Some(banner) = &self.banner else {
            return;
        };
        let text = if banner.error {
            format!(" error: {}", banner.text)
        } else {
            format!(" {}", banner.text)
        };
        let role = if banner.error { Role::Error } else { Role::Dim };
        let truncated = truncate(&text, usize::from(area.width), self.glyphs.ellipsis);
        Paragraph::new(Line::styled(truncated, self.theme.style(role))).render(area, frame.buffer_mut());
    }

    fn draw_hints(&self, frame: &mut Frame<'_>, area: Rect)
    {
        let hints = match self.tab {
            Tab::Launch if !self.completions.is_empty() => " ↑↓/Tab select completion  Enter insert  Esc close completions",
            Tab::Launch if self.field == LaunchField::Recent => {
                " ↑↓/jk select  Enter launch  Space/Tab edit  Alt-2 attach  Esc quit"
            }
            Tab::Launch => " Tab complete path  ↑↓ field  Enter launch  Alt-2/F2 attach  Esc quit",
            Tab::Attach
                if self
                    .filtered
                    .get(self.process_selected)
                    .is_some_and(|&index| resignable(&self.processes[index]).is_some()) =>
            {
                " type to filter  ↑↓ select  Ctrl-O launch re-signed copy  Ctrl-R refresh  Alt-1/F1 launch  Esc quit"
            }
            Tab::Attach => " type to filter  ↑↓ select  Enter attach  Ctrl-R refresh  Alt-1/F1 launch  Esc quit",
        };
        let truncated = truncate(hints, usize::from(area.width), self.glyphs.ellipsis);
        Paragraph::new(Line::styled(truncated, self.theme.style(Role::Dim))).render(area, frame.buffer_mut());
    }
}
