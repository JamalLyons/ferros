//! Drawing for [`LauncherState`].

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr as _;

use super::super::layout::MIN;
use super::super::panes::console::wrap;
use super::super::statusbar::cut;
use super::super::theme::Role;
use super::attach::resignable;
use super::field::{TextField, scroll_window, truncate, visible_window};
use super::{HitAreas, LaunchField, LauncherState, Tab};
use crate::platform::Attachability;

/// The most rows the message line grows to for a wrapped error and its hint.
const MAX_MESSAGE_ROWS: usize = 5;

/// The most of [`MAX_MESSAGE_ROWS`] an error's hint takes; the error keeps the rest.
const MAX_HINT_ROWS: usize = 2;

impl LauncherState
{
    /// Draw the launcher dialog into `frame`.
    pub fn draw(&self, frame: &mut Frame<'_>)
    {
        let area = frame.area();
        let too_small = area.width < MIN.width || area.height < MIN.height;
        self.too_small.set(too_small);
        if too_small {
            self.hits.set(HitAreas::default());
            self.draw_too_small(frame, area);
            return;
        }
        let message_rows = self.message_rows(usize::from(area.width));
        let [top, body, message, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(u16::try_from(message_rows.len()).unwrap_or(1).max(1)),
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
        Paragraph::new(message_rows).render(message, frame.buffer_mut());
        self.draw_hints(frame, hints);
    }

    fn draw_too_small(&self, frame: &mut Frame<'_>, area: Rect)
    {
        let style = self.theme.style(Role::Warning);
        let lines = vec![
            Line::styled(
                format!("terminal too small ({}{}{} needed)", MIN.width, self.glyphs.times, MIN.height),
                style,
            ),
            Line::styled("q or Esc quits", style),
        ];
        let y = area.y + area.height.saturating_sub(1) / 2;
        let rows = Rect::new(area.x, y, area.width, 2).intersection(area);
        Paragraph::new(lines).centered().render(rows, frame.buffer_mut());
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
        let [form_area, list_area] = Layout::vertical([Constraint::Length(7), Constraint::Min(0)]).areas(body);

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

        let [row_prog, row_args, row_cwd, row_env, row_opts] = Layout::vertical([
            Constraint::Length(1),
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
        self.draw_toggles(frame, row_opts, hits);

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

    /// The `Options` row: `[x] Resign copy` and `[ ] Interactive stdin`, each focusable and
    /// clickable.
    fn draw_toggles(&self, frame: &mut Frame<'_>, area: Rect, hits: &mut HitAreas)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let focused = self.field.is_toggle();
        let marker = if focused { self.glyphs.current } else { " " };
        let prefix = format!(" {marker} Options : ");
        let label_style = self.theme.style(if focused { Role::Focus } else { Role::Dim });
        let mut spans = vec![Span::styled(prefix.clone(), label_style)];
        let mut x = area.x + u16::try_from(prefix.width()).unwrap_or(0);
        let toggles = [
            (LaunchField::Resign, self.resign, "Resign copy"),
            (LaunchField::Stdin, self.stdin_tty, "Interactive stdin"),
        ];
        for (index, (field, on, label)) in toggles.into_iter().enumerate() {
            if index > 0 {
                spans.push(Span::raw("   "));
                x += 3;
            }
            let text = format!("[{}] {label}", if on { "x" } else { " " });
            let width = u16::try_from(text.width()).unwrap_or(0);
            let rect = Rect::new(x, area.y, width, 1).intersection(area);
            match field {
                LaunchField::Resign => hits.resign = rect,
                _ => hits.stdin = rect,
            }
            x += width;
            let role = if self.field == field {
                Role::Selection
            } else if on {
                Role::Normal
            } else {
                Role::Dim
            };
            spans.push(Span::styled(text, self.theme.style(role)));
        }
        let line = Line::from(spans);
        Paragraph::new(line).render(area, frame.buffer_mut());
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
                " (no recent launches: enter a binary path above and press Enter)",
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

    /// The message line's rows at `width`: the banner wrapped, then an error's remedy on its
    /// own `hint:` rows (at most [`MAX_HINT_ROWS`]), at most [`MAX_MESSAGE_ROWS`] in all. A
    /// part with more rows than its share has its last row cut with an ellipsis. One empty
    /// row without a banner.
    fn message_rows(&self, width: usize) -> Vec<Line<'static>>
    {
        let ellipsis = self.glyphs.ellipsis;
        if let Some(starting) = &self.starting {
            let spinner = self.glyphs.spinner[starting.frame % self.glyphs.spinner.len()];
            let mut rows = vec![Line::styled(
                truncate(&format!(" {spinner} {}", starting.label), width, ellipsis),
                self.theme.style(Role::Focus),
            )];
            let note = if starting.quit_pending {
                " quitting once the start returns"
            } else {
                " macOS may ask for Developer Tools access; Ctrl-C quits once the start returns"
            };
            rows.push(Line::styled(truncate(note, width, ellipsis), self.theme.style(Role::Dim)));
            return rows;
        }
        let Some(banner) = &self.banner else {
            return vec![Line::default()];
        };
        let (prefix, role) = if banner.error {
            (" error: ", Role::Error)
        } else {
            (" ", Role::Dim)
        };
        let capped = |mut rows: Vec<String>, cap: usize| {
            if rows.len() > cap {
                rows.truncate(cap);
                if let Some(last) = rows.last_mut() {
                    *last = cut(last, width, ellipsis);
                }
            }
            rows
        };
        let hint = banner
            .hint
            .as_ref()
            .map_or_else(Vec::new, |hint| capped(wrap(&format!(" hint: {hint}"), width), MAX_HINT_ROWS));
        let text: Vec<String> = banner
            .text
            .lines()
            .enumerate()
            .flat_map(|(index, line)| {
                let line = if index == 0 {
                    format!("{prefix}{line}")
                } else {
                    format!(" {line}")
                };
                wrap(&line, width)
            })
            .collect();
        let text = capped(text, MAX_MESSAGE_ROWS - hint.len());
        let styled = |rows: Vec<String>, role: Role| {
            rows.into_iter()
                .map(move |row| Line::styled(truncate(&row, width, ellipsis), self.theme.style(role)))
        };
        let mut lines: Vec<Line<'static>> = styled(text, role).chain(styled(hint, Role::Warning)).collect();
        if lines.is_empty() {
            lines.push(Line::default());
        }
        lines
    }

    fn draw_hints(&self, frame: &mut Frame<'_>, area: Rect)
    {
        let arrows = format!("{}{}", self.glyphs.up, self.glyphs.down);
        let hints = match self.tab {
            _ if self.starting.is_some() => " please wait  Ctrl-C quit".to_owned(),
            Tab::Launch if !self.completions.is_empty() => {
                format!(" {arrows}/Tab select completion  Enter insert  Esc close completions")
            }
            Tab::Launch if self.field == LaunchField::Recent => {
                format!(" {arrows}/jk select  Enter launch  Space/Tab edit  Shift-Tab attach  q/Esc quit")
            }
            Tab::Launch if self.field.is_toggle() => {
                format!(" Space toggle  {arrows}/Tab field  Enter launch  Shift-Tab attach  Esc quit")
            }
            Tab::Launch => format!(" Tab complete path  {arrows} field  Enter launch  Shift-Tab attach  Esc quit"),
            Tab::Attach
                if self
                    .filtered
                    .get(self.process_selected)
                    .is_some_and(|&index| resignable(&self.processes[index]).is_some()) =>
            {
                format!(
                    " type to filter  {arrows} select  Ctrl-O launch re-signed copy  Ctrl-R refresh  Shift-Tab launch  Esc \
                     quit"
                )
            }
            Tab::Attach => {
                format!(" type to filter  {arrows} select  Enter attach  Ctrl-R refresh  Shift-Tab launch  Esc quit")
            }
        };
        let truncated = truncate(&hints, usize::from(area.width), self.glyphs.ellipsis);
        Paragraph::new(Line::styled(truncated, self.theme.style(Role::Dim))).render(area, frame.buffer_mut());
    }
}
