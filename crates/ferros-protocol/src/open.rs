//! Reading responses and events from a newer ferros.
//!
//! Contract v1 grows without a new version ("How v1 Grows" in
//! `docs/design/interface-layer.md`): a response or an event can gain a field or a string
//! value. The types here ignore a field they do not know and keep a value they do not know
//! in a variant named `Unrecognized`, so one new value does not fail the whole message.
//!
//! - A plain list of names ([`StopReason`](crate::StopReason),
//!   [`ErrorCode`](crate::ErrorCode), [`NoticeCode`](crate::NoticeCode), ...) keeps the text: `Unrecognized(String)`.
//! - An object or envelope told apart by a tag ([`BreakpointLocation`](crate::BreakpointLocation),
//!   [`EventData`](crate::EventData), ...) keeps the tag and the rest of the object.
//!
//! Writing such a value out again gives the text that was read. `Unrecognized` never holds
//! a name this build knows when it was read from JSON: a known name with a malformed
//! payload is an error.
//!
//! Two lists are closed and have no `Unrecognized`: the envelope `kind`, and the reasons
//! that end the program ([`ExitReason`](crate::payloads::ExitReason)). Requests
//! ([`params`](crate::params)) stay strict.
//!
//! ```
//! use ferros_protocol::{EventData, Message, StopReason};
//!
//! let line = r#"{"version":1,"kind":"event","event":"stopped","data":{"reason":"forked","terminal":false}}"#;
//! let Ok(Message::Event(event)) = Message::from_line(line) else { panic!() };
//! let EventData::Stopped(stop) = event.data else { panic!() };
//! assert_eq!(stop.reason, StopReason::Unrecognized("forked".into()));
//! assert!(!stop.terminal);
//! ```

use serde::de::{Deserialize, Deserializer, Error};

/// Read a tag that is not one of `known`. A known one fails: it is here only because its
/// payload did not decode, and that must not pass for an unrecognized value.
pub(crate) fn unlisted<'de, D: Deserializer<'de>>(deserializer: D, known: &[&str]) -> Result<String, D::Error>
{
    let name = String::deserialize(deserializer)?;
    if known.contains(&name.as_str()) {
        return Err(D::Error::custom(format_args!("malformed `{name}`")));
    }
    Ok(name)
}
