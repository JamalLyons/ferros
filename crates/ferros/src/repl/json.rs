//! The JSON-lines renderer for contract v1 (`--json`).
//!
//! Writes one compact JSON envelope per line (`response`, `event`, or `error`) using the
//! types from [`ferros_protocol`].

use std::io::{self, Write};

use ferros_core::ProcessId;
use ferros_core::controller::ControllerEvent;
use ferros_protocol::payloads::Started;
use ferros_protocol::{ErrorEnvelope, ErrorObject, Event, EventData, Message, Response, ResponseData};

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
    write_message(out, &Message::from(Event::new(data)))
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

/// The initial `launched` or `attached` event payload for `pid`.
#[must_use]
pub fn started_event(launched: bool, pid: ProcessId) -> EventData
{
    let started = Started::new(pid, &[]);
    if launched {
        EventData::Launched(started)
    } else {
        EventData::Attached(started)
    }
}
