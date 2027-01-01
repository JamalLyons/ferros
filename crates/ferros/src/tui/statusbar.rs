//! The status bar: the TUI's top line (`docs/design/tui.md`, sections 2 and 3).
//!
//! ```text
//!  ferros  dx-demo · pid 4242 · launched   ■ STOPPED  breakpoint 1   thread 1   #0 main
//! ```
//!
//! Left to right: the program's name, its pid, `launched` or `attached`, the state word with
//! its glyph (`■ STOPPED`, `▶ RUNNING 0:04`, `□ EXITED code 0`), the stop reason in words
//! (`breakpoint 3`, `step`, `signal SIGSEGV`, `panic`, `interrupted`, `attached`), the
//! selected thread and frame (or, while an async task is inspected, the task and its
//! selected await frame; an inlined function is marked `[inlined]`, as the REPL's frame
//! lines are), and `catch panic: on`. The stop a launch starts in is `at entry`; the stop an
//! attach starts in is `attached`, never `at entry` (#781).
//!
//! The last two cells are kept for the spinner, which appears once a request has been in
//! flight for [`SPINNER_AFTER`] and never sooner ([`Activity`]; the driver counts its
//! requests in flight, [`super::driver::Driver::busy`]). When the line is wider than
//! the terminal, `launched` or `attached` goes first, then whole parts are dropped from the
//! right; the first part that does not fit is cut with `…` when a few cells of it would show.

use std::time::{Duration, Instant};

use ferros_controller::{FaultCause, FaultKind, ImageRole, ProcessOwnership, StopEvent, Target};
use ferros_protocol::HexAddress;
pub use ferros_protocol::stop::SignalNames;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr as _;

use super::glyphs::Glyphs;
use super::state::{Model, RunState};
use super::theme::{Role, Theme};

/// How long a request is in flight before the spinner shows (`docs/design/tui.md`, "States,
/// pending work and errors"): a fast request never shows one.
pub const SPINNER_AFTER: Duration = Duration::from_millis(150);

/// How long each spinner frame shows.
pub const SPINNER_FRAME: Duration = Duration::from_millis(100);

/// The cells kept at the right end of the line for the spinner: a space and its glyph.
const SPINNER_CELLS: usize = 2;

/// The fewest cells of a cut part worth showing after its leading spaces, its `…` included;
/// a part with less room is dropped whole.
const MIN_CUT: usize = 6;

/// No names: every signal shows as its number.
#[must_use]
pub const fn no_signal_names(_signal: i32) -> Option<&'static str>
{
    None
}

/// The clock the status bar reads: how long the program has been running and how long the
/// driver has been busy with a request.
///
/// Times are taken at [`tick`](Self::tick), which the UI loop calls with the real clock on
/// every pass and tests call with a fake one, so drawing never reads the clock itself.
#[derive(Debug, Default)]
pub struct Activity
{
    /// When a tick first saw the driver busy; cleared when it is not.
    busy_since: Option<Instant>,
    /// When a tick first saw the program running; cleared when it is not.
    running_since: Option<Instant>,
    /// The last tick's time.
    now: Option<Instant>,
    /// What the last tick showed: whole seconds running and the spinner frame.
    shown: (Option<u64>, Option<usize>),
}

impl Activity
{
    /// The clock reads `now`, the program is in `run`, and the driver is `busy` with a
    /// request (or not). Returns whether what the status bar shows changed, and when to tick
    /// again for its next change, if one is coming.
    pub fn tick(&mut self, now: Instant, run: RunState, busy: bool) -> (bool, Option<Instant>)
    {
        self.now = Some(now);
        if run == RunState::Running {
            self.running_since.get_or_insert(now);
        } else {
            self.running_since = None;
        }
        if busy {
            self.busy_since.get_or_insert(now);
        } else {
            self.busy_since = None;
        }
        let shown = (self.elapsed().map(|elapsed| elapsed.as_secs()), self.spinner());
        let changed = shown != self.shown;
        self.shown = shown;
        let next_second = self
            .running_since
            .zip(self.elapsed())
            .map(|(since, elapsed)| since + Duration::from_secs(elapsed.as_secs() + 1));
        let next_frame = self.busy_since.map(|since| {
            if now.saturating_duration_since(since) < SPINNER_AFTER {
                since + SPINNER_AFTER
            } else {
                now + SPINNER_FRAME
            }
        });
        let due = match (next_second, next_frame) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        (changed, due)
    }

    /// How long the program has been running, while it runs.
    #[must_use]
    pub fn elapsed(&self) -> Option<Duration>
    {
        let since = self.running_since?;
        Some(self.now.map_or(Duration::ZERO, |now| now.saturating_duration_since(since)))
    }

    /// The spinner frame to show: `None` until the driver has been busy for [`SPINNER_AFTER`].
    #[must_use]
    pub fn spinner(&self) -> Option<usize>
    {
        let waited = self.now?.saturating_duration_since(self.busy_since?);
        let past = waited.checked_sub(SPINNER_AFTER)?;
        let frame = past.as_millis() / SPINNER_FRAME.as_millis();
        Some(usize::try_from(frame).unwrap_or(0))
    }
}

/// One piece of the line, with the spaces that lead it.
struct Part
{
    text: String,
    style: Style,
    /// Dropped first when the whole line does not fit.
    optional: bool,
}

impl Part
{
    fn new(text: impl Into<String>, style: Style) -> Self
    {
        Self {
            text: text.into(),
            style,
            optional: false,
        }
    }
}

/// One status bar, ready to draw at a width.
#[derive(Debug)]
pub struct StatusBar<'a>
{
    /// The engine data it describes.
    pub model: &'a Model,
    /// Role to style.
    pub theme: Theme,
    /// The glyph set.
    pub glyphs: &'static Glyphs,
    /// Signal numbers to names.
    pub signals: SignalNames,
    /// How long the program has been running, while it runs.
    pub elapsed: Option<Duration>,
    /// The spinner frame, once a request has waited long enough.
    pub spinner: Option<usize>,
}

impl StatusBar<'_>
{
    /// The line, cut to `width` cells.
    #[must_use]
    pub fn line(&self, width: usize) -> Line<'static>
    {
        let room = width.saturating_sub(SPINNER_CELLS);
        let mut parts = self.parts();
        if parts.iter().map(|part| part.text.width()).sum::<usize>() > room {
            // The stop reason matters more than `launched` or `attached`.
            parts.retain(|part| !part.optional);
        }
        let mut used = 0;
        let mut spans = Vec::new();
        for Part { text, style, .. } in parts {
            let cells = text.width();
            if used + cells <= room {
                used += cells;
                spans.push(Span::styled(text, style));
                continue;
            }
            // The first part that does not fit is cut, if enough of it shows; nothing after
            // it is drawn, so the line never skips a part.
            let left = room - used;
            let lead = text.len() - text.trim_start().len();
            if left >= lead + MIN_CUT {
                used += left;
                spans.push(Span::styled(cut(&text, left, self.glyphs.ellipsis), style));
            }
            break;
        }
        if let Some(frame) = self.spinner {
            let frames = self.glyphs.spinner;
            let glyph = frames[frame % frames.len()];
            let gap = width.saturating_sub(used + SPINNER_CELLS) + 1;
            if used + SPINNER_CELLS <= width {
                spans.push(Span::raw(" ".repeat(gap)));
                spans.push(Span::styled(glyph, self.theme.style(Role::Focus)));
            }
        }
        Line::from(spans)
    }

    /// Every part of the line, in order.
    fn parts(&self) -> Vec<Part>
    {
        let model = self.model;
        let normal = self.theme.style(Role::Normal);
        let separator = self.glyphs.separator;
        let mut parts = vec![Part::new(" ferros ", self.theme.style(Role::Focus))];
        let mut head = Vec::new();
        if let Some(program) = program(model) {
            head.push((program, false));
        }
        if let Some(pid) = model.status.as_ref().and_then(|status| status.pid) {
            head.push((format!("pid {pid}"), false));
        }
        match model.status.as_ref().and_then(|status| status.ownership) {
            Some(ProcessOwnership::Launched) => head.push(("launched".to_owned(), true)),
            Some(ProcessOwnership::Attached) => head.push(("attached".to_owned(), true)),
            _ => {}
        }
        for (index, (text, optional)) in head.into_iter().enumerate() {
            let lead = if index == 0 {
                " ".to_owned()
            } else {
                format!(" {separator} ")
            };
            parts.push(Part {
                optional,
                ..Part::new(lead + &text, normal)
            });
        }
        let (state, role) = self.state();
        parts.push(Part::new(format!("   {state}"), self.theme.style(role)));
        if let Some(reason) = self.reason() {
            parts.push(Part::new(format!("  {reason}"), normal));
        }
        if model.run == RunState::Stopped {
            if let Some(task) = &model.task {
                parts.push(Part::new(format!("   task {}", task.id), normal));
                if let Some(frame) = task.selected() {
                    parts.push(Part::new(format!("   #{} {}", task.frame, frame.function), normal));
                }
            } else {
                if let Some(thread) = model.selected_thread {
                    parts.push(Part::new(format!("   thread {}", model.thread_number(thread)), normal));
                }
                if let Some(frame) = model.frame() {
                    let name = frame.symbol.as_ref().map_or("??", |symbol| symbol.display_name());
                    let inlined = if frame.is_inlined() { " [inlined]" } else { "" };
                    parts.push(Part::new(format!("   #{} {name}{inlined}", frame.index), normal));
                }
            }
        }
        if model.break_on_panic && model.run != RunState::Starting {
            parts.push(Part::new("   catch panic: on", normal));
        }
        parts
    }

    /// The state glyph and word, and its role.
    fn state(&self) -> (String, Role)
    {
        let glyphs = self.glyphs;
        match self.model.run {
            RunState::Starting => (format!("{} STARTING", glyphs.stopped), Role::Dim),
            RunState::Running => {
                let elapsed = elapsed_text(self.elapsed.unwrap_or_default());
                (format!("{} RUNNING {elapsed}", glyphs.running), Role::Normal)
            }
            RunState::Stopped => (format!("{} STOPPED", glyphs.stopped), Role::CurrentLine),
            RunState::Exited => (format!("{} EXITED", glyphs.exited), Role::Dim),
        }
    }

    /// The stop reason, or how the program ended, in words.
    fn reason(&self) -> Option<String>
    {
        reason(self.model, self.signals)
    }
}

/// The model's stop reason, or how the program ended, in words (`breakpoint 3`, `step`,
/// `signal SIGSEGV`, `at entry`); `None` while it starts or runs. The stop history keeps it.
#[must_use]
pub fn reason(model: &Model, signals: SignalNames) -> Option<String>
{
    match (&model.event, model.run) {
        (Some(event), RunState::Stopped | RunState::Exited) => Some(event_reason(model, signals, event)),
        // The stop a launch or attach starts in publishes no event (#781).
        (None, RunState::Stopped) if model.attached() => Some("attached".to_owned()),
        (None, RunState::Stopped) => Some("at entry".to_owned()),
        _ => None,
    }
}

/// Whether the model is at the stop a launch starts in: stopped with no event (#781) and not
/// attached. The program has not reached `main` yet, so the frame is the loader's entry
/// point, without source; the Source pane shows an onboarding banner there.
#[must_use]
pub fn at_entry(model: &Model) -> bool
{
    model.run == RunState::Stopped && model.event.is_none() && !model.attached()
}

fn event_reason(model: &Model, signals: SignalNames, event: &StopEvent) -> String
{
    match event {
        StopEvent::Breakpoint { .. } => match &model.details.breakpoint {
            Some(hit) => format!("breakpoint {}", hit.id),
            None => "trap".to_owned(),
        },
        StopEvent::Panic { .. } => "panic".to_owned(),
        StopEvent::ErrorPropagated { .. } => "error passed up".to_owned(),
        StopEvent::SingleStep { .. } => "step".to_owned(),
        StopEvent::Watchpoint { .. } => match &model.details.watchpoint {
            Some(hit) => format!(
                "watchpoint {}: {} {} -> {}",
                hit.watchpoint.id, hit.watchpoint.expression, hit.old.text, hit.new.text
            ),
            None => "watchpoint".to_owned(),
        },
        StopEvent::Signal { signal, .. } => match signals(*signal) {
            Some(name) => format!("signal {name}"),
            None => format!("signal {signal}"),
        },
        StopEvent::Fault {
            stack_overflow: true, ..
        } => "stack overflow".to_owned(),
        StopEvent::Fault {
            address: Some(address),
            cause,
            ..
        } => {
            let address = HexAddress::from(*address);
            match cause {
                Some(FaultCause::Unmapped) => format!("fault: no memory at {address}"),
                Some(FaultCause::NotPermitted) => format!("fault: access to {address} not allowed"),
                Some(FaultCause::Misaligned) => format!("fault: misaligned access to {address}"),
                _ => format!("fault: access to {address} failed"),
            }
        }
        StopEvent::Fault {
            kind: kind @ (FaultKind::IllegalInstruction | FaultKind::Arithmetic),
            ..
        } => kind.to_string(),
        StopEvent::Fault { detail, .. } => format!("fault: {detail}"),
        StopEvent::Interrupted { .. } => "interrupted".to_owned(),
        StopEvent::Exec { program, .. } => match program.as_deref().and_then(std::path::Path::file_name) {
            Some(name) => format!("exec: new program {}", name.display()),
            None => "exec: new program".to_owned(),
        },
        StopEvent::Exited { code } => format!("code {code}"),
        StopEvent::Killed { signal, detail } => {
            let head = match signals(*signal) {
                Some(name) => format!("killed by {name}"),
                None => format!("killed by signal {signal}"),
            };
            match detail {
                Some(why) => format!("{head}: {why}"),
                None => head,
            }
        }
        StopEvent::Other { reason, .. } => reason.clone(),
        _ => "stopped".to_owned(),
    }
}

/// The program's file name: the launched path's, else the main executable's, else none.
fn program(model: &Model) -> Option<String>
{
    if let Some(Target::Launch(spec)) = model.status.as_ref().and_then(|status| status.target.as_ref())
        && let Some(name) = spec.program.file_name()
    {
        return Some(name.to_string_lossy().into_owned());
    }
    model
        .images
        .iter()
        .find(|image| image.role == ImageRole::MainExecutable)
        .and_then(|image| image.path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
}

/// `0:04`, `12:30`, or `1:02:03` past an hour.
pub(super) fn elapsed_text(elapsed: Duration) -> String
{
    let secs = elapsed.as_secs();
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `text` cut to `width` cells, its end replaced by `ellipsis`.
pub(super) fn cut(text: &str, width: usize, ellipsis: &str) -> String
{
    let room = width.saturating_sub(ellipsis.width());
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cells = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cells > room {
            break;
        }
        used += cells;
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests;
