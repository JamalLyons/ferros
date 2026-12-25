//! The launcher's event loop: terminal setup, input and signals, and starting the chosen
//! target on a worker thread while a spinner shows it is starting.

use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{io, thread};

use super::super::glyphs::Glyphs;
use super::super::input::InputThread;
use super::super::msg::Msg;
use super::super::signals::Signal;
use super::super::terminal::Tui;
use super::super::theme::Theme;
use super::super::{FrameClock, Inbox, Settings, keep_signals};
use super::recent::RecentStore;
use super::{Choice, LauncherAction, LauncherState, StartError};
use crate::platform::{self, ProcessEntry};
use crate::repl::Debugger;

/// How often the starting spinner advances while a target starts.
const SPINNER_TICK: Duration = Duration::from_millis(120);

/// A target the launcher started, with the terminal still entered for the debugging TUI.
pub struct Started
{
    pub debugger: Debugger,
    /// The start line (`launched process <pid>`).
    pub message: String,
    /// Per-start notices to log in the TUI Console (such as a `--resign` copy path).
    pub notices: Vec<String>,
    pub tui: Tui,
    /// The message queue and signal watch, for the debugging TUI to go on with.
    pub inbox: Inbox,
    /// The program runs on a terminal of its own (`Interactive stdin`, `--stdin tty`).
    pub program_input: bool,
}

/// What [`run`]'s `start_target` produces when a chosen target starts.
pub struct StartOutput
{
    pub debugger: Debugger,
    /// The start line (`launched process <pid>`).
    pub message: String,
    /// Per-start notices to log in the TUI Console (such as a `--resign` copy path).
    pub notices: Vec<String>,
}

/// What [`run`]'s `start_target` returns for one choice.
pub type StartResult = Result<StartOutput, StartError>;

/// Run the launcher dialog until the user starts a target or cancels.
///
/// `start_target` runs on a worker thread, so the dialog keeps drawing a `Starting ...` or
/// `Re-signing ...` spinner while it copies, signs or waits on a system dialog.
///
/// Returns `Ok(Some(started))` when a target is started, leaving the terminal entered so
/// the debugging TUI can take it over without flickering. Returns `Ok(None)` when the user
/// quits or cancels, with the terminal already restored.
///
/// # Errors
///
/// Terminal setup, drawing, or restoration failed.
pub fn run<S, P>(
    settings: &Settings,
    recent_path: Option<PathBuf>,
    start_target: S,
    list_processes: P,
) -> io::Result<Option<Started>>
where
    S: FnMut(Choice) -> StartResult + Send,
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

    let inbox = Inbox::open()?;
    let mut tui = Tui::enter(mouse)?;
    let mut input = InputThread::spawn(inbox.tx.clone())?;

    let outcome = thread::scope(|scope| {
        let (job_tx, job_rx) = mpsc::channel::<Choice>();
        let (done_tx, done_rx) = mpsc::channel::<StartResult>();
        let mut start_target = start_target;
        scope.spawn(move || {
            for choice in job_rx {
                if done_tx.send(start_target(choice)).is_err() {
                    break;
                }
            }
        });
        let mut looped = Loop {
            state: &mut state,
            tui: &mut tui,
            input: &mut input,
            tx: &inbox.tx,
            jobs: &job_tx,
            program_input: false,
        };
        looped.run(&inbox.rx, &done_rx, list_processes)
    });

    input.stop();
    match outcome {
        Ok(Some((output, program_input))) => {
            keep_signals(&inbox.tx, &inbox.rx);
            tui.clear()?;
            Ok(Some(Started {
                debugger: output.debugger,
                message: output.message,
                notices: output.notices,
                tui,
                inbox,
                program_input,
            }))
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

/// The launcher loop's borrowed parts while the start worker runs.
struct Loop<'a>
{
    state: &'a mut LauncherState,
    tui: &'a mut Tui,
    input: &'a mut InputThread,
    tx: &'a mpsc::Sender<Msg>,
    jobs: &'a mpsc::Sender<Choice>,
    /// The submitted launch asked for `--stdin tty`.
    program_input: bool,
}

impl Loop<'_>
{
    /// Handle input and start results until a target starts (with its start line,
    /// per-start notices, and whether it has program input) or the user quits.
    ///
    /// Redraws are at most one per [`FRAME`](super::super::FRAME): a key after a pause is
    /// drawn at once, and a burst (a paste, fast typing) becomes a few frames instead of one
    /// per key.
    fn run<P>(
        &mut self,
        rx: &mpsc::Receiver<Msg>,
        done: &mpsc::Receiver<StartResult>,
        mut list_processes: P,
    ) -> io::Result<Option<(StartOutput, bool)>>
    where
        P: FnMut() -> io::Result<Vec<ProcessEntry>>,
    {
        let state = &mut *self.state;
        let tui = &mut *self.tui;
        let mut clock = FrameClock::default();
        // Whether the running start's launch came from the Launch tab's fields.
        let mut record = false;
        loop {
            if clock.wait(Instant::now()).is_some_and(|wait| wait.is_zero()) {
                tui.terminal().draw(|frame| state.draw(frame))?;
                clock.drawn(Instant::now());
            }
            if state.is_starting() {
                match done.try_recv() {
                    Ok(result) => {
                        let quit = state.finish_starting();
                        match result {
                            Ok(output) if quit => {
                                drop(output);
                                return Ok(None);
                            }
                            Ok(output) => {
                                if record {
                                    state.record_launch();
                                }
                                return Ok(Some((output, self.program_input)));
                            }
                            Err(_) if quit => return Ok(None),
                            Err(error) => state.set_start_error(error),
                        }
                        clock.dirty();
                        continue;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(io::Error::other("the launcher's start worker stopped"));
                    }
                }
            }
            let msg = match next_msg(rx, &mut clock, state, tui) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            };
            if let Msg::Input(event) = &msg {
                tui.marks().handled(event);
            }
            let action = match msg {
                Msg::Input(event) => state.handle_event(event),
                Msg::Signal(Signal::Terminate | Signal::Hangup) => LauncherAction::Quit,
                Msg::Signal(Signal::Suspend) => LauncherAction::Suspend,
                Msg::Signal(Signal::Continue) => LauncherAction::Clear,
                Msg::InputFailed(error) => return Err(io::Error::other(error)),
                Msg::Engine(_) => LauncherAction::None,
            };
            match action {
                LauncherAction::None => {}
                LauncherAction::Redraw => clock.dirty(),
                LauncherAction::Clear => {
                    tui.clear()?;
                    clock.urgent();
                }
                LauncherAction::Suspend => {
                    self.input.stop();
                    let suspended = tui.suspend(platform::suspend_self);
                    *self.input = InputThread::spawn(self.tx.clone())?;
                    if let Err(error) = suspended {
                        state.set_error(format!("cannot suspend: {error}"));
                    }
                    clock.dirty();
                }
                LauncherAction::RefreshProcesses => {
                    match list_processes() {
                        Ok(processes) => state.set_processes(processes),
                        Err(error) => state.set_error(format!("cannot list processes: {error}")),
                    }
                    clock.dirty();
                }
                LauncherAction::Submit(choice) => {
                    // A re-signed launch from the Attach tab (`Ctrl-O`) is not a recent launch.
                    record = matches!(choice, Choice::Launch(_)) && state.on_launch_tab();
                    self.program_input = matches!(&choice, Choice::Launch(request) if request.stdin_tty);
                    state.begin_starting(choice.progress_label());
                    if self.jobs.send(choice).is_err() {
                        return Err(io::Error::other("the launcher's start worker stopped"));
                    }
                    clock.dirty();
                }
                LauncherAction::Quit if state.is_starting() => {
                    state.defer_quit();
                    clock.dirty();
                }
                LauncherAction::Quit => return Ok(None),
            }
        }
    }
}

/// The next message. Times out when a frame is owed, or when the starting spinner takes its
/// next step; the loop then draws.
fn next_msg(
    rx: &mpsc::Receiver<Msg>,
    clock: &mut FrameClock,
    state: &mut LauncherState,
    tui: &mut Tui,
) -> Result<Msg, RecvTimeoutError>
{
    if let Some(wait) = clock.wait(Instant::now()) {
        return rx.recv_timeout(wait);
    }
    if let Ok(msg) = rx.try_recv() {
        return Ok(msg);
    }
    // A terminal that is gone fails the next draw, which reports it.
    let _ = tui.sleeping(!state.is_starting());
    if !state.is_starting() {
        return rx.recv().map_err(RecvTimeoutError::from);
    }
    let msg = rx.recv_timeout(SPINNER_TICK);
    if matches!(msg, Err(RecvTimeoutError::Timeout)) {
        state.tick_starting();
        clock.dirty();
    }
    msg
}
