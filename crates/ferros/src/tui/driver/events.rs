//! What the driver sends for the events it drains from the controller.

use ferros_controller::{ControllerEvent, Output, StopEvent};

use super::super::msg::Update;

/// What one drained event, or run of events, becomes.
#[derive(Debug)]
pub enum Next
{
    /// This update, as is.
    Send(Update),
    /// A stop: send its snapshot.
    Stop(StopEvent),
    /// Waiting failed after an internal stop, leaving the program stopped (not lost):
    /// send a fresh stop snapshot, then show this error.
    WaitStopped(String),
}

/// Turn drained controller events into what the driver sends, in order: consecutive
/// `Output` events become one [`Update::Output`], a stop becomes [`Next::Stop`].
pub fn coalesce(events: Vec<ControllerEvent>) -> Vec<Next>
{
    let mut next = Vec::new();
    let mut output: Vec<Output> = Vec::new();
    for event in events {
        let update = match event {
            ControllerEvent::Output(chunk) => {
                output.push(chunk);
                continue;
            }
            ControllerEvent::Continued { thread } => Next::Send(Update::Running { thread }),
            ControllerEvent::Stopped(stop) => Next::Stop(stop),
            ControllerEvent::Exited(stop) => Next::Send(Update::Exited(stop)),
            ControllerEvent::WaitFailed(error) => Next::Send(Update::Lost(format!(
                "waiting for the program failed; the program can no longer be followed: {error}"
            ))),
            ControllerEvent::WaitStopped(error) => Next::WaitStopped(format!("waiting for the program failed: {error}")),
            ControllerEvent::Log(message) => Next::Send(Update::Log(message)),
            ControllerEvent::BreakpointChanged(breakpoint) => Next::Send(Update::BreakpointChanged(breakpoint)),
            ControllerEvent::OutputDropped { bytes } => Next::Send(Update::OutputDropped { bytes }),
            // A later event kind: nothing to show yet.
            _ => continue,
        };
        if !output.is_empty() {
            next.push(Next::Send(Update::Output(std::mem::take(&mut output))));
        }
        next.push(update);
    }
    if !output.is_empty() {
        next.push(Next::Send(Update::Output(output)));
    }
    next
}
