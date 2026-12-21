//! The MCP stdio transport: one JSON-RPC 2.0 message per line on stdin and stdout.
//!
//! [`Server::handle`] answers `initialize`, `ping`, `tools/list` and `tools/call`, ignores
//! notifications, and answers any other request with `-32601`. A tool's result is one
//! `text` content item holding its JSON, also given as `structuredContent`; a Ferros error
//! sets `isError` with Ferros's own `code`, `message` and `detail.remedy`.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value, json};

use crate::tools::{self, Tools};

/// Protocol revisions this server speaks, newest first.
const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Ferros debugs Rust programs on macOS arm64. Build with debug info (`cargo build`), call \
                            `launch` with the binary path, set breakpoints with `break`, then `continue`. At a stop, read \
                            `backtrace`, `locals` and `print`; move with `step_over`, `step_into` and `step_out`. An \
                            error's `detail.remedy` says what to do next; for `permission_denied`, run `ferros report` in \
                            a terminal. Call `quit` when done.";

/// The server: the tools and their session.
pub struct Server
{
    tools: Tools,
}

impl Server
{
    #[must_use]
    pub fn new(tools: Tools) -> Self
    {
        Self { tools }
    }

    /// Serve `input` until it ends, writing replies to `output`.
    ///
    /// # Errors
    ///
    /// Reading `input` or writing `output` failed.
    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> io::Result<()>
    {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(message) => self.handle(&message),
                Err(error) => Some(error_reply(&Value::Null, -32700, &format!("parse error: {error}"))),
            };
            if let Some(reply) = reply {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// The reply to one message, or `None` for a notification.
    pub fn handle(&mut self, message: &Value) -> Option<Value>
    {
        let id = message.get("id")?.clone();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response to a request we never send, or garbage with an id.
            return message
                .get("result")
                .or_else(|| message.get("error"))
                .is_none()
                .then(|| error_reply(&id, -32600, "invalid request: no method"));
        };
        let empty = Map::new();
        let params = message.get("params").and_then(Value::as_object).unwrap_or(&empty);
        let result = match method {
            "initialize" => Ok(initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(tools::list()),
            "tools/call" => self.call(params),
            other => Err((-32601, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => error_reply(&id, code, &message),
        })
    }

    fn call(&mut self, params: &Map<String, Value>) -> Result<Value, (i64, String)>
    {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "tools/call needs a `name`".to_owned()))?;
        let empty = Map::new();
        let arguments = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
        let outcome = self
            .tools
            .call(name, arguments)
            .ok_or_else(|| (-32602, format!("unknown tool: {name}")))?;
        debug_assert_eq!(
            serde_json::from_str::<Value>(&outcome.text).ok().as_ref(),
            Some(&outcome.value),
            "compact text and structuredContent must match"
        );
        Ok(json!({
            "content": [{"type": "text", "text": outcome.text}],
            "structuredContent": outcome.value,
            "isError": outcome.is_error,
        }))
    }
}

fn initialize(params: &Map<String, Value>) -> Value
{
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested
        .filter(|version| PROTOCOL_VERSIONS.contains(version))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "ferros-mcp", "title": "Ferros", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

fn error_reply(id: &Value, code: i64, message: &str) -> Value
{
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
