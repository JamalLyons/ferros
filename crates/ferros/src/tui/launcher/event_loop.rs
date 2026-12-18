//! The launcher's event loop: terminal setup, input and signals, and starting the chosen
//! target.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;

use super::super::Settings;
use super::super::glyphs::Glyphs;
use super::super::input::InputThread;
use super::super::msg::Msg;
use super::super::signals::Signal;
use super::super::terminal::Tui;
use super::super::theme::Theme;
use super::recent::RecentStore;
use super::{Choice, LauncherAction, LauncherState, StartError};
use crate::platform::{self, ProcessEntry};
use crate::repl::Debugger;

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
    S: FnMut(Choice) -> Result<(Debugger, String), StartError>,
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
                        state.set_start_error(error);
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
