//! The startup command lines (`ferros launch --tui -c <line>`): run on the driver thread
//! before the first snapshot, as the REPL runs them (see the [driver](super) module docs).

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

use ferros_controller::{ControllerEvent, LoadedImage, Status, StopEvent};

use super::super::msg::{Msg, ProgramSnapshot, Update};
use super::{Next, Serve, coalesce, commands};
use crate::repl;
use crate::repl::jobs::NoJobControl;

impl Serve
{
    /// Run the startup command lines in order, stopping at the first that fails (it
    /// becomes an [`Update::Message`]). Returns the stop they left the program in, or
    /// `None` when no line ran (the launch or attach stop publishes no event).
    ///
    /// A line runs as a `:` line does ([`dispatch`](Self::dispatch)), so it leaves the
    /// controller's events queued; a line that lets the program run then waits for its
    /// stop here. The program output, logpoint messages and breakpoint changes published
    /// on the way are sent as they would be at any other time, in order, before the stop
    /// or exit the lines end in.
    pub(super) fn startup(&mut self, lines: &[String]) -> Option<StopEvent>
    {
        if lines.is_empty() {
            return None;
        }
        for line in lines {
            let Some((verb, args)) = repl::split_line(line) else {
                continue;
            };
            // These end the session or give the process up; reject them before they run.
            if matches!(verb, "quit" | "q" | "exit" | "detach") {
                self.send(Update::Message(format!(
                    "startup command `{line}` failed: `{verb}` is not a startup command"
                )));
                break;
            }
            let failed = match repl::commands::find(verb) {
                None => Some(format!("unknown command '{verb}' (try 'help')")),
                Some(command) => match self.dispatch(command, args) {
                    Ok(commands::Ran::Resumed) => self.wait_through_startup().err(),
                    Ok(commands::Ran::Answered(_)) => None,
                    Err(error) => Some(error.to_string()),
                },
            };
            // A startup line has no Console entry waiting for its stop.
            self.console_stop = false;
            self.forward_quiet_events();
            if let Some(error) = failed {
                self.send(Update::Message(format!("startup command `{line}` failed: {error}")));
                break;
            }
        }
        self.debugger.controller.status().ok().and_then(|status| status.last_stop)
    }

    /// Send [`Update::Program`] for a program the startup lines ran to its end: `status`
    /// and `images` as read before they ran, the breakpoints and `catch panic` as they
    /// left them.
    pub(super) fn send_program(&self, status: Status, images: Vec<LoadedImage>)
    {
        let controller = &self.debugger.controller;
        self.send(Update::Program(Box::new(ProgramSnapshot {
            status,
            breakpoints: controller.breakpoints().unwrap_or_default(),
            break_on_panic: controller.break_on_panic().unwrap_or_default(),
            images,
        })));
    }

    /// Wait for the stop or exit a startup line resumed into, sending the events published
    /// before it as they come. The stop itself is not sent: the first snapshot carries it.
    fn wait_through_startup(&mut self) -> Result<(), String>
    {
        let interrupt = AtomicBool::new(false);
        let ui = &self.ui;
        repl::interrupt::wait_for_stop_with_events(&self.debugger.controller, &interrupt, &NoJobControl, &mut |event| {
            send_quiet(ui, vec![event]);
        })
        .map(drop)
        .map_err(|error| error.to_string())
    }

    /// Send the queued events a startup line left behind, except a resume or stop: the
    /// first snapshot is the only stop the startup lines show.
    fn forward_quiet_events(&mut self)
    {
        send_quiet(&self.ui, self.debugger.controller.drain_events());
    }
}

/// Send `events` to the UI thread as updates, skipping resumes and stops (the startup
/// lines show only the stop they end in).
fn send_quiet(ui: &Sender<Msg>, events: Vec<ControllerEvent>)
{
    for next in coalesce(events) {
        if let Next::Send(
            update @ (Update::Output(_) | Update::OutputDropped { .. } | Update::Log(_) | Update::BreakpointChanged(_)),
        ) = next
        {
            // The UI thread may be gone (the terminal failed).
            let _ = ui.send(Msg::Engine(update));
        }
    }
}
