//! The JSON-lines renderer for contract v1 (`--json`).
//!
//! Writes one compact JSON envelope per line (`response`, `event`, or `error`) using the
//! types from [`ferros_protocol`].

use std::io::{self, Write};

use ferros_controller::{Controller, ControllerEvent, Notice};
use ferros_core::{ProcessId, SessionState};
use ferros_protocol::payloads::Started;
use ferros_protocol::{
    ErrorCode, ErrorDetail, ErrorEnvelope, ErrorObject, Event, EventData, Message, Response, ResponseData, Stop, StopReason,
};

use crate::platform;

/// Write one protocol [`Message`] as a single compact JSON line and flush.
///
/// # Errors
///
/// Any I/O error from `out`.
pub fn write_message(out: &mut dyn Write, message: &Message) -> io::Result<()>
{
    writeln!(out, "{}", message.to_line())?;
    out.flush()
}

/// Write a `response` envelope for `command` and `data`.
///
/// # Errors
///
/// Any I/O error from `out`.
pub fn write_response(out: &mut dyn Write, command: &str, data: ResponseData) -> io::Result<()>
{
    write_message(out, &Message::from(Response::new(None, command, data)))
}

/// Write an `event` envelope for `data`.
///
/// # Errors
///
/// Any I/O error from `out`.
pub fn write_event(out: &mut dyn Write, data: EventData) -> io::Result<()>
{
    write_message(out, &Message::from(Event::new(data.with_signal_name(platform::signal_name))))
}

/// Write an `error` envelope for `error`, naming `command` when known.
///
/// # Errors
///
/// Any I/O error from `out`.
pub fn write_error(out: &mut dyn Write, command: Option<&str>, error: ErrorObject) -> io::Result<()>
{
    write_message(
        out,
        &Message::from(ErrorEnvelope::new(None, command.map(str::to_owned), error)),
    )
}

/// Write a [`ControllerEvent`] as a JSON `event` line if it has an event form.
///
/// # Errors
///
/// Any I/O error from `out`.
pub fn write_controller_event(out: &mut dyn Write, event: &ControllerEvent) -> io::Result<()>
{
    match EventData::from_controller(event) {
        Some(data) => write_event(out, data),
        None => Ok(()),
    }
}

/// The initial `launched` or `attached` event payload for `pid`, with the `notices` about it.
#[must_use]
pub fn started_event(launched: bool, pid: ProcessId, notices: Vec<Notice>) -> EventData
{
    let started = Started::new(pid, &[]).with_notices(notices);
    if launched {
        EventData::Launched(started)
    } else {
        EventData::Attached(started)
    }
}

/// Drain captured output already published and write it as JSON events to `out`.
pub fn emit_queued(controller: &Controller, out: &mut dyn Write)
{
    for event in controller.drain_events() {
        if matches!(
            event,
            ControllerEvent::Output(_)
                | ControllerEvent::OutputDropped { .. }
                | ControllerEvent::Log(_)
                | ControllerEvent::LogReport(_)
                | ControllerEvent::BreakpointChanged(_)
        ) {
            let _ = write_controller_event(out, &event);
        }
    }
}

/// Tracks a terminal stop (`exited` or `killed`) in JSON batch mode and coalesces
/// skipped non-lifecycle commands into a single `not_attached` error line.
pub struct BatchSkip
{
    enabled: bool,
    terminal_stop: Option<StopReason>,
    skipped: Vec<String>,
}

impl BatchSkip
{
    /// Start tracking for a loop; disabled outside JSON batch mode.
    #[must_use]
    pub fn new(enabled: bool, controller: &Controller) -> Self
    {
        let terminal_stop = if enabled { terminal_stop_reason(controller) } else { None };
        Self {
            enabled,
            terminal_stop,
            skipped: Vec::new(),
        }
    }

    /// Inspect `line` before it runs. Returns `true` if `line` was skipped (do not run
    /// it). When an allowed command follows skipped ones, flushes the accumulated skip
    /// error first and sets `*ok = false`.
    pub fn intercept(&mut self, line: &str, out: &mut dyn Write, ok: &mut bool) -> bool
    {
        let Some(reason) = self.terminal_stop.clone() else {
            return false;
        };
        let Some((name, _)) = super::split_line(line) else {
            return false;
        };
        if !super::commands::runs_without_process(name) {
            self.skipped.push(line.trim().to_owned());
            return true;
        }
        if flush_skipped(&mut self.skipped, reason, out) {
            *ok = false;
        }
        false
    }

    /// Update the terminal-stop state after a command finishes.
    pub fn update(&mut self, result: &Result<ResponseData, super::commands::CommandError>, controller: &Controller)
    {
        if !self.enabled {
            return;
        }
        self.terminal_stop = match result {
            Ok(ResponseData::Stop(stop)) => stop.terminal.then(|| stop.reason.clone()),
            Ok(ResponseData::Launched(_)) => None,
            _ => terminal_stop_reason(controller),
        };
    }

    /// Flush any remaining skipped commands at the end of input.
    pub fn finish(&mut self, out: &mut dyn Write, ok: &mut bool)
    {
        if let Some(reason) = self.terminal_stop.clone()
            && flush_skipped(&mut self.skipped, reason, out)
        {
            *ok = false;
        }
    }
}

/// The terminal stop reason (`exited` or `killed`) if the controller's session has ended.
fn terminal_stop_reason(controller: &Controller) -> Option<StopReason>
{
    let status = controller.status().ok()?;
    if status.state != SessionState::Exited {
        return None;
    }
    let reason = status
        .last_stop
        .as_ref()
        .map(|event| Stop::from(event).reason)
        .filter(StopReason::is_terminal)
        .unwrap_or(StopReason::Exited);
    Some(reason)
}

/// Emit one `not_attached` error envelope naming every batch command skipped after
/// `reason` and clear `skipped`. Returns `true` when an error was emitted.
fn flush_skipped(skipped: &mut Vec<String>, reason: StopReason, out: &mut dyn Write) -> bool
{
    if skipped.is_empty() {
        return false;
    }
    let commands = std::mem::take(skipped);
    let noun = if commands.len() == 1 { "command" } else { "commands" };
    let ended = match reason {
        StopReason::Exited => "exited",
        StopReason::Killed => "killed",
        _ => "ended",
    };
    let message = format!("skipped {} {noun} after process {ended}", commands.len());
    let error = ErrorObject::new(ErrorCode::NotAttached, message).with_detail(ErrorDetail {
        skipped: Some(commands),
        reason: Some(reason),
        ..ErrorDetail::default()
    });
    let _ = write_error(out, None, error);
    true
}
