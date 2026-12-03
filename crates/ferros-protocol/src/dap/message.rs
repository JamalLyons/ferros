//! The DAP base protocol: every message is a request, a response or an event, told apart
//! by `type`, and numbered by its sender's `seq`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One DAP message, as it appears inside a `Content-Length` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ProtocolMessage
{
    /// A client request (`"type": "request"`).
    Request(Request),
    /// The answer to a request (`"type": "response"`).
    Response(Response),
    /// Something the adapter reports on its own (`"type": "event"`).
    Event(Event),
}

impl ProtocolMessage
{
    /// The message as compact JSON bytes, the payload of one frame.
    ///
    /// # Panics
    /// Never: every field serializes to JSON.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8>
    {
        serde_json::to_vec(self).expect("DAP messages always serialize")
    }

    /// Parse the payload of one frame.
    ///
    /// # Errors
    /// The JSON error when `bytes` is not a DAP message.
    pub fn from_bytes(bytes: &[u8]) -> serde_json::Result<Self>
    {
        serde_json::from_slice(bytes)
    }
}

/// A request from the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request
{
    /// The client's sequence number; echoed as the response's `request_seq`.
    pub seq: i64,
    /// The request name (`initialize`, `launch`, ...).
    pub command: String,
    /// The request's arguments, decoded by its handler.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
}

/// The adapter's answer to one [`Request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response
{
    /// The adapter's sequence number.
    pub seq: i64,
    /// The `seq` of the request answered.
    pub request_seq: i64,
    /// Whether the request succeeded.
    pub success: bool,
    /// The request's `command`.
    pub command: String,
    /// Why the request failed (with `success: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The request's result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

impl Response
{
    /// A successful answer to `request` carrying `body`, numbered `seq`.
    #[must_use]
    pub fn success(seq: i64, request: &Request, body: Option<Value>) -> Self
    {
        Self {
            seq,
            request_seq: request.seq,
            success: true,
            command: request.command.clone(),
            message: None,
            body,
        }
    }

    /// A failed answer to `request` explaining why in `message`, numbered `seq`.
    #[must_use]
    pub fn failure(seq: i64, request: &Request, message: impl Into<String>) -> Self
    {
        Self {
            seq,
            request_seq: request.seq,
            success: false,
            command: request.command.clone(),
            message: Some(message.into()),
            body: None,
        }
    }
}

/// An event from the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event
{
    /// The adapter's sequence number.
    pub seq: i64,
    /// The event name (`initialized`, `stopped`, `output`, ...).
    pub event: String,
    /// The event's details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}
