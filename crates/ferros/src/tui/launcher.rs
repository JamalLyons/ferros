//! Launch dialog and attach process picker for `ferros tui` (issue #872).
//!
//! When `ferros tui` is invoked with no program, this dialog opens in the terminal so the
//! user can either:
//!
//! - **Launch** a binary with optional arguments, working directory, and environment
//!   variables, assisted by filesystem path completion (`Tab`) and a persisted list of
//!   recent launches; or
//! - **Attach** to a running process by fuzzy-searching the host process list
//!   ([`platform::list_processes`]), with non-attachable processes explicitly marked and
//!   explained rather than hidden. A `[system protected]` process with a known path can
//!   instead be launched as a re-signed copy (`Ctrl-O`, as `ferros launch --resign`); the
//!   running original stays out of reach.
//!
//! Once a target is chosen and started, the dialog hands off its terminal directly to the
//! debugging TUI without leaving the alternate screen. If starting the target fails, the
//! error is shown inline and the dialog stays open so the user can fix the input or pick
//! another target.
//!
//! Submodules: `attach` (process scoring and the re-signed launch offer), `complete` (path
//! completion and shell-word parsing), `field` (single-line text editor and viewport
//! helpers), `recent` (persisted recent launches), `render` (ratatui drawing).

mod attach;
mod complete;
mod field;
mod recent;
mod render;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ferros_core::ProcessId;
use ratatui::layout::{Position, Rect};

use self::attach::{resignable, score_process};
use self::complete::{PathCompletion, complete_path, expand_tilde, split_shell_words};
use self::field::TextField;
use self::recent::{RecentEntry, RecentStore};
use super::Settings;
use super::glyphs::Glyphs;
use super::input::InputThread;
use super::msg::Msg;
use super::signals::Signal;
use super::terminal::Tui;
use super::theme::Theme;
use crate::platform::{self, Attachability, ProcessEntry};
use crate::repl::Debugger;

/// Active tab of the launcher dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab
{
    /// Launch a binary with args, cwd, and env.
    Launch,
    /// Attach to a running process by fuzzy-searching the process list.
    Attach,
}

/// Focused item within the [`Tab::Launch`] view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchField
{
    Program,
    Args,
    Cwd,
    Env,
    Recent,
}

impl LaunchField
{
    const fn next(self, has_recent: bool) -> Self
    {
        match self {
            Self::Program => Self::Args,
            Self::Args => Self::Cwd,
            Self::Cwd => Self::Env,
            Self::Env if has_recent => Self::Recent,
            Self::Env | Self::Recent => Self::Program,
        }
    }

    const fn prev(self, has_recent: bool) -> Self
    {
        match self {
            Self::Program if has_recent => Self::Recent,
            Self::Program | Self::Recent => Self::Env,
            Self::Args => Self::Program,
            Self::Cwd => Self::Args,
            Self::Env => Self::Cwd,
        }
    }
}

/// A validated target chosen in the launcher dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice
{
    Launch(LaunchRequest),
    Attach(ProcessId),
}

/// Parsed launch parameters ready to build a `LaunchSpec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest
{
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    /// Launch a re-signed copy of `program` (`ferros launch --resign`), chosen with `Ctrl-O`
    /// on a `[system protected]` Attach row. Such a launch is not recorded as recent.
    pub resign: bool,
}

/// What an input event asks the launcher loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherAction
{
    None,
    Redraw,
    Clear,
    Submit(Choice),
    RefreshProcesses,
    Suspend,
    Quit,
}

/// Inline status or error banner on the launcher's message line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Banner
{
    error: bool,
    text: String,
}

/// Clickable regions recorded during the last draw for mouse hit-testing.
#[derive(Debug, Clone, Copy, Default)]
struct HitAreas
{
    launch_tab: Rect,
    attach_tab: Rect,
    program: Rect,
    args: Rect,
    cwd: Rect,
    env: Rect,
    list: Rect,
}

/// Pure UI state for the `ferros tui` launcher dialog.
pub struct LauncherState
{
    tab: Tab,
    field: LaunchField,
    program: TextField,
    args: TextField,
    cwd: TextField,
    env: TextField,
    recent: RecentStore,
    recent_selected: usize,
    recent_top: Cell<usize>,
    /// Active path completion candidates for `Program` or `Cwd`.
    completions: Vec<String>,
    completion_selected: usize,
    completion_top: Cell<usize>,
    /// Attach process picker state.
    processes: Vec<ProcessEntry>,
    processes_loaded: bool,
    filter: TextField,
    filtered: Vec<usize>,
    process_selected: usize,
    process_top: Cell<usize>,
    list_page: Cell<usize>,
    /// Working directory and home directory for path completion and display.
    work_dir: PathBuf,
    home_dir: Option<PathBuf>,
    banner: Option<Banner>,
    theme: Theme,
    glyphs: &'static Glyphs,
    hits: Cell<HitAreas>,
}

impl LauncherState
{
    /// Create a launcher starting on the Launch tab with the given recent store and theme.
    #[must_use]
    pub fn new(
        recent: RecentStore,
        work_dir: PathBuf,
        home_dir: Option<PathBuf>,
        theme: Theme,
        glyphs: &'static Glyphs,
    ) -> Self
    {
        Self {
            tab: Tab::Launch,
            field: LaunchField::Program,
            program: TextField::default(),
            args: TextField::default(),
            cwd: TextField::default(),
            env: TextField::default(),
            recent,
            recent_selected: 0,
            recent_top: Cell::new(0),
            completions: Vec::new(),
            completion_selected: 0,
            completion_top: Cell::new(0),
            processes: Vec::new(),
            processes_loaded: false,
            filter: TextField::default(),
            filtered: Vec::new(),
            process_selected: 0,
            process_top: Cell::new(0),
            list_page: Cell::new(10),
            work_dir,
            home_dir,
            banner: None,
            theme,
            glyphs,
            hits: Cell::new(HitAreas::default()),
        }
    }

    /// Show an error on the message line.
    pub fn set_error(&mut self, message: impl Into<String>)
    {
        self.banner = Some(Banner {
            error: true,
            text: message.into(),
        });
    }

    /// Show an informational message on the message line.
    fn set_info(&mut self, message: impl Into<String>)
    {
        self.banner = Some(Banner {
            error: false,
            text: message.into(),
        });
    }

    /// Replace the process list and reapply the current attach filter.
    pub fn set_processes(&mut self, processes: Vec<ProcessEntry>)
    {
        self.processes = processes;
        self.processes_loaded = true;
        self.refilter_processes();
    }

    /// Record a successful launch in the recent list. A relative `Program` or `Cwd` is stored
    /// joined to ferros's working directory, so the entry still launches from another one.
    pub fn record_launch(&mut self)
    {
        let program = self.program.text.trim();
        if program.is_empty() {
            return;
        }
        let program = self.anchored(program);
        let cwd = self.anchored(self.cwd.text.trim());
        self.recent.record(RecentEntry {
            program,
            args: self.args.text.trim().to_owned(),
            cwd,
            env: self.env.text.trim().to_owned(),
        });
    }

    /// `raw` joined to the working directory when it is a relative path; empty, absolute and
    /// `~` paths unchanged.
    fn anchored(&self, raw: &str) -> String
    {
        if raw.is_empty() || raw.starts_with('~') || Path::new(raw).is_absolute() {
            return raw.to_owned();
        }
        let relative = raw.strip_prefix("./").unwrap_or(raw);
        self.work_dir.join(relative).to_string_lossy().into_owned()
    }

    /// Handle one crossterm event.
    pub fn handle_event(&mut self, event: Event) -> LauncherAction
    {
        match event {
            Event::Key(key) => self.handle_key(key),
            Event::Paste(text) => self.handle_paste(&text),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Resize(..) => LauncherAction::Redraw,
            Event::FocusGained | Event::FocusLost => LauncherAction::None,
        }
    }

    fn handle_paste(&mut self, text: &str) -> LauncherAction
    {
        self.banner = None;
        self.completions.clear();
        match self.tab {
            Tab::Launch => match self.field {
                LaunchField::Program => self.program.insert_str(text),
                LaunchField::Args => self.args.insert_str(text),
                LaunchField::Cwd => self.cwd.insert_str(text),
                LaunchField::Env => self.env.insert_str(text),
                LaunchField::Recent => return LauncherAction::None,
            },
            Tab::Attach => {
                self.filter.insert_str(text);
                self.refilter_processes();
            }
        }
        LauncherAction::Redraw
    }

    fn handle_key(&mut self, key: KeyEvent) -> LauncherAction
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        match key.code {
            KeyCode::Char('c') if ctrl => return LauncherAction::Quit,
            KeyCode::Char('l') if ctrl => return LauncherAction::Clear,
            KeyCode::Char('z') if ctrl => return LauncherAction::Suspend,
            KeyCode::F(1) => return self.switch_tab(Tab::Launch),
            KeyCode::F(2) => return self.switch_tab(Tab::Attach),
            KeyCode::Char('1') if alt => return self.switch_tab(Tab::Launch),
            KeyCode::Char('2') if alt => return self.switch_tab(Tab::Attach),
            KeyCode::BackTab => {
                let target = match self.tab {
                    Tab::Launch => Tab::Attach,
                    Tab::Attach => Tab::Launch,
                };
                return self.switch_tab(target);
            }
            _ => {}
        }

        self.banner = None;
        match self.tab {
            Tab::Launch => self.handle_launch_key(key),
            Tab::Attach => self.handle_attach_key(key),
        }
    }

    fn switch_tab(&mut self, tab: Tab) -> LauncherAction
    {
        self.banner = None;
        self.completions.clear();
        let changed = self.tab != tab;
        self.tab = tab;
        if tab == Tab::Attach && !self.processes_loaded {
            return LauncherAction::RefreshProcesses;
        }
        if changed {
            LauncherAction::Redraw
        } else {
            LauncherAction::None
        }
    }

    fn handle_completion_key(&mut self, key: KeyEvent) -> Option<LauncherAction>
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.completions.clear();
                Some(LauncherAction::Redraw)
            }
            KeyCode::Down | KeyCode::Tab => {
                self.completion_selected = (self.completion_selected + 1) % self.completions.len();
                Some(LauncherAction::Redraw)
            }
            KeyCode::Up => {
                self.completion_selected = if self.completion_selected == 0 {
                    self.completions.len() - 1
                } else {
                    self.completion_selected - 1
                };
                Some(LauncherAction::Redraw)
            }
            KeyCode::Char('n') if ctrl => {
                self.completion_selected = (self.completion_selected + 1) % self.completions.len();
                Some(LauncherAction::Redraw)
            }
            KeyCode::Char('p') if ctrl => {
                self.completion_selected = if self.completion_selected == 0 {
                    self.completions.len() - 1
                } else {
                    self.completion_selected - 1
                };
                Some(LauncherAction::Redraw)
            }
            KeyCode::Enter => {
                if let Some(chosen) = self.completions.get(self.completion_selected).cloned() {
                    match self.field {
                        LaunchField::Program => self.program.set(chosen),
                        LaunchField::Cwd => self.cwd.set(chosen),
                        _ => {}
                    }
                }
                self.completions.clear();
                Some(LauncherAction::Redraw)
            }
            _ => {
                self.completions.clear();
                None
            }
        }
    }

    fn handle_recent_key(&mut self, key: KeyEvent) -> LauncherAction
    {
        match key.code {
            KeyCode::Char('j') => {
                if self.recent_selected + 1 < self.recent.entries().len() {
                    self.recent_selected += 1;
                }
                LauncherAction::Redraw
            }
            KeyCode::Char('k') => {
                self.recent_selected = self.recent_selected.saturating_sub(1);
                LauncherAction::Redraw
            }
            KeyCode::Char(' ') => {
                self.populate_from_recent();
                self.field = LaunchField::Program;
                LauncherAction::Redraw
            }
            KeyCode::Char('q') => LauncherAction::Quit,
            _ => LauncherAction::None,
        }
    }

    fn handle_launch_key(&mut self, key: KeyEvent) -> LauncherAction
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_recent = !self.recent.entries().is_empty();

        if !self.completions.is_empty()
            && let Some(action) = self.handle_completion_key(key)
        {
            return action;
        }

        match key.code {
            KeyCode::Esc => return LauncherAction::Quit,
            KeyCode::Tab => match self.field {
                LaunchField::Program => {
                    self.complete_active_path(false);
                    return LauncherAction::Redraw;
                }
                LaunchField::Cwd => {
                    self.complete_active_path(true);
                    return LauncherAction::Redraw;
                }
                LaunchField::Args | LaunchField::Env => {
                    self.field = self.field.next(has_recent);
                    return LauncherAction::Redraw;
                }
                LaunchField::Recent => {
                    self.populate_from_recent();
                    self.field = LaunchField::Program;
                    return LauncherAction::Redraw;
                }
            },
            KeyCode::Down => {
                if self.field == LaunchField::Recent && has_recent {
                    if self.recent_selected + 1 < self.recent.entries().len() {
                        self.recent_selected += 1;
                    } else {
                        self.field = LaunchField::Program;
                    }
                } else {
                    self.field = self.field.next(has_recent);
                    if self.field == LaunchField::Recent {
                        self.recent_selected = 0;
                    }
                }
                return LauncherAction::Redraw;
            }
            KeyCode::Char('n') if ctrl => {
                if self.field == LaunchField::Recent && has_recent {
                    if self.recent_selected + 1 < self.recent.entries().len() {
                        self.recent_selected += 1;
                    }
                } else {
                    self.field = self.field.next(has_recent);
                    if self.field == LaunchField::Recent {
                        self.recent_selected = 0;
                    }
                }
                return LauncherAction::Redraw;
            }
            KeyCode::Up => {
                if self.field == LaunchField::Recent && self.recent_selected > 0 {
                    self.recent_selected -= 1;
                } else {
                    self.field = self.field.prev(has_recent);
                    if self.field == LaunchField::Recent && has_recent {
                        self.recent_selected = self.recent.entries().len().saturating_sub(1);
                    }
                }
                return LauncherAction::Redraw;
            }
            KeyCode::Char('p') if ctrl => {
                if self.field == LaunchField::Recent && self.recent_selected > 0 {
                    self.recent_selected -= 1;
                } else {
                    self.field = self.field.prev(has_recent);
                }
                return LauncherAction::Redraw;
            }
            KeyCode::Enter => {
                if self.field == LaunchField::Recent {
                    self.populate_from_recent();
                }
                return self.submit_launch();
            }
            _ => {}
        }

        if self.field == LaunchField::Recent {
            return self.handle_recent_key(key);
        }

        let edited = match self.field {
            LaunchField::Program => self.program.handle_key(key),
            LaunchField::Args => self.args.handle_key(key),
            LaunchField::Cwd => self.cwd.handle_key(key),
            LaunchField::Env => self.env.handle_key(key),
            LaunchField::Recent => false,
        };
        if edited {
            LauncherAction::Redraw
        } else {
            LauncherAction::None
        }
    }

    fn populate_from_recent(&mut self)
    {
        let Some(entry) = self.recent.entries().get(self.recent_selected).cloned() else {
            return;
        };
        self.program.set(entry.program);
        self.args.set(entry.args);
        self.cwd.set(entry.cwd);
        self.env.set(entry.env);
    }

    fn complete_active_path(&mut self, dirs_only: bool)
    {
        let input = match self.field {
            LaunchField::Program => self.program.text.clone(),
            LaunchField::Cwd => self.cwd.text.clone(),
            _ => return,
        };
        match complete_path(&input, &self.work_dir, self.home_dir.as_deref(), dirs_only) {
            PathCompletion::None => {
                self.completions.clear();
                self.set_info("no matching path");
            }
            PathCompletion::Single(completed) => {
                match self.field {
                    LaunchField::Program => self.program.set(completed),
                    LaunchField::Cwd => self.cwd.set(completed),
                    _ => {}
                }
                self.completions.clear();
            }
            PathCompletion::Multiple { common, candidates } => {
                if common.len() > input.len() {
                    match self.field {
                        LaunchField::Program => self.program.set(common),
                        LaunchField::Cwd => self.cwd.set(common),
                        _ => {}
                    }
                }
                self.completions = candidates;
                self.completion_selected = 0;
                self.completion_top.set(0);
            }
        }
    }

    fn submit_launch(&mut self) -> LauncherAction
    {
        let raw_program = self.program.text.trim();
        if raw_program.is_empty() {
            self.set_error("enter a program path to launch");
            self.field = LaunchField::Program;
            return LauncherAction::Redraw;
        }
        let program = expand_tilde(raw_program, self.home_dir.as_deref());
        let args = match split_shell_words(self.args.text.trim()) {
            Ok(args) => args,
            Err(error) => {
                self.set_error(format!("args: {error}"));
                self.field = LaunchField::Args;
                return LauncherAction::Redraw;
            }
        };
        let cwd_raw = self.cwd.text.trim();
        let cwd = if cwd_raw.is_empty() {
            None
        } else {
            Some(expand_tilde(cwd_raw, self.home_dir.as_deref()))
        };
        let env_words = match split_shell_words(self.env.text.trim()) {
            Ok(words) => words,
            Err(error) => {
                self.set_error(format!("env: {error}"));
                self.field = LaunchField::Env;
                return LauncherAction::Redraw;
            }
        };
        let mut env = Vec::with_capacity(env_words.len());
        for word in env_words {
            let Some((key, value)) = word.split_once('=') else {
                self.set_error(format!("env: expected KEY=VALUE, got '{word}'"));
                self.field = LaunchField::Env;
                return LauncherAction::Redraw;
            };
            if key.is_empty() {
                self.set_error("env: variable name cannot be empty");
                self.field = LaunchField::Env;
                return LauncherAction::Redraw;
            }
            env.push((key.to_owned(), value.to_owned()));
        }
        LauncherAction::Submit(Choice::Launch(LaunchRequest {
            program,
            args,
            cwd,
            env,
            resign: false,
        }))
    }

    fn handle_attach_key(&mut self, key: KeyEvent) -> LauncherAction
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.list_page.get().max(1);
        match key.code {
            KeyCode::Esc => return LauncherAction::Quit,
            KeyCode::Tab => return self.switch_tab(Tab::Launch),
            KeyCode::F(5) => return LauncherAction::RefreshProcesses,
            KeyCode::Char('r') if ctrl => return LauncherAction::RefreshProcesses,
            KeyCode::Down => {
                self.move_process(1);
                return LauncherAction::Redraw;
            }
            KeyCode::Up => {
                self.move_process(-1);
                return LauncherAction::Redraw;
            }
            KeyCode::Char('n') if ctrl => {
                self.move_process(1);
                return LauncherAction::Redraw;
            }
            KeyCode::Char('p') if ctrl => {
                self.move_process(-1);
                return LauncherAction::Redraw;
            }
            KeyCode::PageDown => {
                self.move_process(isize::try_from(page).unwrap_or(10));
                return LauncherAction::Redraw;
            }
            KeyCode::PageUp => {
                self.move_process(-isize::try_from(page).unwrap_or(10));
                return LauncherAction::Redraw;
            }
            KeyCode::Enter => return self.submit_attach(),
            KeyCode::Char('o') if ctrl => return self.submit_resigned_launch(),
            _ => {}
        }

        if self.filter.handle_key(key) {
            self.refilter_processes();
            LauncherAction::Redraw
        } else {
            LauncherAction::None
        }
    }

    fn move_process(&mut self, delta: isize)
    {
        if self.filtered.is_empty() {
            self.process_selected = 0;
            return;
        }
        let max = self.filtered.len() - 1;
        self.process_selected = if delta >= 0 {
            self.process_selected.saturating_add(delta.unsigned_abs()).min(max)
        } else {
            self.process_selected.saturating_sub(delta.unsigned_abs())
        };
    }

    fn submit_attach(&mut self) -> LauncherAction
    {
        let Some(&index) = self.filtered.get(self.process_selected) else {
            self.set_error("no matching process selected");
            return LauncherAction::Redraw;
        };
        let entry = &self.processes[index];
        match entry.attachability {
            Attachability::Attachable => LauncherAction::Submit(Choice::Attach(entry.pid)),
            Attachability::NotAttachable(reason) => {
                let mut message = format!("cannot attach to {} (pid {}): {reason}", entry.name, entry.pid.raw());
                if resignable(entry).is_some() {
                    message.push_str("; Ctrl-O launches a re-signed copy of its program instead");
                }
                self.set_error(message);
                LauncherAction::Redraw
            }
        }
    }

    /// `Ctrl-O` on the Attach tab: launch a re-signed copy of the selected
    /// `[system protected]` process's program, with no arguments.
    fn submit_resigned_launch(&mut self) -> LauncherAction
    {
        let Some(&index) = self.filtered.get(self.process_selected) else {
            self.set_error("no matching process selected");
            return LauncherAction::Redraw;
        };
        let entry = &self.processes[index];
        let Some(program) = resignable(entry) else {
            self.set_error(format!(
                "Ctrl-O launches a re-signed copy only of a [system protected] process with a known path, not {} (pid {})",
                entry.name,
                entry.pid.raw()
            ));
            return LauncherAction::Redraw;
        };
        LauncherAction::Submit(Choice::Launch(LaunchRequest {
            program: program.to_path_buf(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            resign: true,
        }))
    }

    fn refilter_processes(&mut self)
    {
        let query_text = self.filter.text.trim();
        let query = query_text.as_bytes().to_ascii_lowercase();
        let mut scored: Vec<(bool, i32, usize)> = Vec::with_capacity(self.processes.len());
        for (idx, entry) in self.processes.iter().enumerate() {
            let score = if query.is_empty() {
                Some(0)
            } else {
                score_process(entry, &query)
            };
            if let Some(points) = score {
                scored.push((entry.attachability.is_attachable(), points, idx));
            }
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| self.processes[b.2].start_time.cmp(&self.processes[a.2].start_time))
                .then_with(|| self.processes[b.2].pid.raw().cmp(&self.processes[a.2].pid.raw()))
        });
        self.filtered = scored.into_iter().map(|(_, _, idx)| idx).collect();
        self.process_selected = 0;
        self.process_top.set(0);
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) -> LauncherAction
    {
        let hits = self.hits.get();
        let point = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if hits.launch_tab.contains(point) {
                    return self.switch_tab(Tab::Launch);
                }
                if hits.attach_tab.contains(point) {
                    return self.switch_tab(Tab::Attach);
                }
                match self.tab {
                    Tab::Launch => {
                        if hits.program.contains(point) {
                            self.field = LaunchField::Program;
                            self.completions.clear();
                            return LauncherAction::Redraw;
                        }
                        if hits.args.contains(point) {
                            self.field = LaunchField::Args;
                            self.completions.clear();
                            return LauncherAction::Redraw;
                        }
                        if hits.cwd.contains(point) {
                            self.field = LaunchField::Cwd;
                            self.completions.clear();
                            return LauncherAction::Redraw;
                        }
                        if hits.env.contains(point) {
                            self.field = LaunchField::Env;
                            self.completions.clear();
                            return LauncherAction::Redraw;
                        }
                        if hits.list.contains(point) {
                            let row = usize::from(mouse.row - hits.list.y);
                            if self.completions.is_empty() {
                                let idx = self.recent_top.get() + row;
                                if idx < self.recent.entries().len() {
                                    self.field = LaunchField::Recent;
                                    self.recent_selected = idx;
                                    return LauncherAction::Redraw;
                                }
                            } else {
                                let idx = self.completion_top.get() + row;
                                if idx < self.completions.len() {
                                    self.completion_selected = idx;
                                    return LauncherAction::Redraw;
                                }
                            }
                        }
                    }
                    Tab::Attach => {
                        if hits.list.contains(point) {
                            let row = usize::from(mouse.row - hits.list.y);
                            let idx = self.process_top.get() + row;
                            if idx < self.filtered.len() {
                                self.process_selected = idx;
                                return LauncherAction::Redraw;
                            }
                        }
                    }
                }
            }
            MouseEventKind::ScrollDown => match self.tab {
                Tab::Launch if !self.completions.is_empty() => {
                    self.completion_selected = (self.completion_selected + 1).min(self.completions.len() - 1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch if !self.recent.entries().is_empty() => {
                    self.recent_selected = (self.recent_selected + 1).min(self.recent.entries().len() - 1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch => {}
                Tab::Attach => {
                    self.move_process(1);
                    return LauncherAction::Redraw;
                }
            },
            MouseEventKind::ScrollUp => match self.tab {
                Tab::Launch if !self.completions.is_empty() => {
                    self.completion_selected = self.completion_selected.saturating_sub(1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch if !self.recent.entries().is_empty() => {
                    self.recent_selected = self.recent_selected.saturating_sub(1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch => {}
                Tab::Attach => {
                    self.move_process(-1);
                    return LauncherAction::Redraw;
                }
            },
            _ => {}
        }
        LauncherAction::None
    }
}

/// Run the launcher dialog until the user starts a target or cancels.
///
/// Returns `Ok(Some((debugger, started_message, tui)))` when a target is started, leaving
/// the terminal entered so the debugging TUI can take it over without flickering. Returns
/// `Ok(None)` when the user quits or cancels, with the terminal already restored.
///
/// # Errors
///
/// Terminal setup, drawing, or restoration failed.
pub fn run<S, P>(
    settings: &Settings,
    recent_path: Option<PathBuf>,
    mut start_target: S,
    mut list_processes: P,
) -> io::Result<Option<(Debugger, String, Tui)>>
where
    S: FnMut(Choice) -> Result<(Debugger, String), String>,
    P: FnMut() -> io::Result<Vec<ProcessEntry>>,
{
    let mut theme = Theme::choose(settings.color, None);
    if settings.errors.is_empty() && !settings.section.colors.is_empty() {
        theme = theme.with_colors(&settings.section.colors);
    }
    let glyphs = Glyphs::choose(settings.ascii, None);
    crossterm::style::force_color_output(theme.has_color());
    let mouse = !settings.config.no_mouse && settings.section.mouse.unwrap_or(true);

    let work_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home_dir = settings.config.home.clone();
    let recent = RecentStore::load(recent_path);
    let mut state = LauncherState::new(recent, work_dir, home_dir, theme, glyphs);

    let (tx, rx) = mpsc::channel();
    let signal_tx = tx.clone();
    let _signals = platform::watch_tui_signals(move |signal| {
        let _ = signal_tx.send(Msg::Signal(signal));
    })?;
    let mut tui = Tui::enter(mouse)?;
    let mut input = InputThread::spawn(tx.clone())?;

    let mut dirty = true;
    let outcome = loop {
        if dirty {
            tui.terminal().draw(|frame| state.draw(frame))?;
            dirty = false;
        }
        let Ok(msg) = rx.recv() else {
            break Ok(None);
        };
        let action = match msg {
            Msg::Input(event) => state.handle_event(event),
            Msg::Signal(Signal::Terminate | Signal::Hangup) => LauncherAction::Quit,
            Msg::Signal(Signal::Suspend) => LauncherAction::Suspend,
            Msg::Signal(Signal::Continue) => LauncherAction::Clear,
            Msg::InputFailed(error) => break Err(io::Error::other(error)),
            Msg::Engine(_) => LauncherAction::None,
        };
        match action {
            LauncherAction::None => {}
            LauncherAction::Redraw => dirty = true,
            LauncherAction::Clear => {
                tui.clear()?;
                dirty = true;
            }
            LauncherAction::Suspend => {
                input.stop();
                let suspended = tui.suspend(platform::suspend_self);
                input = InputThread::spawn(tx.clone())?;
                if let Err(error) = suspended {
                    state.set_error(format!("cannot suspend: {error}"));
                }
                dirty = true;
            }
            LauncherAction::RefreshProcesses => {
                match list_processes() {
                    Ok(processes) => state.set_processes(processes),
                    Err(error) => state.set_error(format!("cannot list processes: {error}")),
                }
                dirty = true;
            }
            LauncherAction::Submit(choice) => {
                // A re-signed launch comes from the Attach tab, not the Launch fields.
                let is_launch = matches!(&choice, Choice::Launch(request) if !request.resign);
                match start_target(choice) {
                    Ok((debugger, started)) => {
                        if is_launch {
                            state.record_launch();
                        }
                        break Ok(Some((debugger, started)));
                    }
                    Err(error) => {
                        state.set_error(error);
                        dirty = true;
                    }
                }
            }
            LauncherAction::Quit => break Ok(None),
        }
    };

    input.stop();
    match outcome {
        Ok(Some((debugger, started))) => {
            tui.clear()?;
            Ok(Some((debugger, started, tui)))
        }
        Ok(None) => {
            tui.restore()?;
            Ok(None)
        }
        Err(error) => {
            let _ = tui.restore();
            Err(error)
        }
    }
}
