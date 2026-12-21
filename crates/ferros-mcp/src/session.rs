//! One `ferros rpc` child process and the JSON-RPC 2.0 lines it speaks.
//!
//! A reader thread parses each stdout line and sends it on a channel; another collects
//! stderr for error messages. [`RpcSession::request`] writes one request and reads until
//! its response, keeping the events it passes: program output is buffered for
//! [`RpcSession::take_output`], and `stopped` / `exited` events queue for
//! [`RpcSession::wait_stop`]. Dropping the session closes the child's stdin, which ends
//! `ferros rpc` the way `quit` does (a launched program is killed, an attached one
//! released), and kills the child only if it has not exited shortly after.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long [`Drop`] waits for `ferros` to end after its stdin closes.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// The most program output kept between two tool calls; older text is dropped.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// One stdout line from `ferros`, or the end of its stdout.
enum Line
{
    Json(String, Value),
    Text(String),
    End,
}

/// A `ferros rpc` response: a payload or a Ferros error.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply
{
    /// `result`: the payload `type`, its parsed `data`, and its compact raw JSON text.
    Ok
    {
        kind: String, data: Value, raw_data: String
    },
    /// `error`: Ferros's string `code`, the message, `detail`, and `detail`'s compact raw JSON.
    Err
    {
        code: String,
        message: String,
        detail: Value,
        raw_detail: String,
    },
}

impl Reply
{
    /// The reply as the JSON object a tool returns.
    #[must_use]
    pub fn to_json(&self) -> Value
    {
        match self {
            Self::Ok { kind, data, .. } => json!({"type": kind, "data": data}),
            Self::Err {
                code, message, detail, ..
            } => json!({"error": {"code": code, "message": message, "detail": detail}}),
        }
    }

    /// The reply as compact JSON preserving the child's key order.
    #[must_use]
    pub fn to_text(&self) -> String
    {
        match self {
            Self::Ok { kind, raw_data, .. } => format!(r#"{{"type":{},"data":{raw_data}}}"#, json_string(kind)),
            Self::Err {
                code,
                message,
                raw_detail,
                ..
            } => format!(
                r#"{{"error":{{"code":{},"message":{},"detail":{raw_detail}}}}}"#,
                json_string(code),
                json_string(message),
            ),
        }
    }
}

/// A stop or lifecycle event from the child: name, parsed payload, and compact raw JSON payload.
pub struct StopEvent
{
    pub name: String,
    pub data: Value,
    pub raw_data: String,
}

/// A running `ferros rpc` child.
pub struct RpcSession
{
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Line>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    output: String,
    stops: VecDeque<StopEvent>,
    log_reports: Vec<StopEvent>,
    ended: bool,
}

impl RpcSession
{
    /// Start `<ferros> <args>...` with piped stdio.
    ///
    /// # Errors
    ///
    /// The message when the process cannot be started.
    pub fn spawn(ferros: &Path, args: &[String]) -> Result<Self, String>
    {
        let mut child = Command::new(ferros)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", ferros.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("ferros stdout is not piped")?;
        let stderr_pipe = child.stderr.take().ok_or("ferros stderr is not piped")?;
        let (sender, lines) = mpsc::channel();
        thread::Builder::new()
            .name("ferros-mcp-stdout".to_owned())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let parsed = match serde_json::from_str::<Value>(&line) {
                        Ok(value) => Line::Json(line, value),
                        Err(_) => Line::Text(line),
                    };
                    if sender.send(parsed).is_err() {
                        return;
                    }
                }
                let _ = sender.send(Line::End);
            })
            .map_err(|error| error.to_string())?;
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        thread::Builder::new()
            .name("ferros-mcp-stderr".to_owned())
            .spawn(move || {
                let mut pipe = stderr_pipe;
                let mut buffer = vec![0_u8; 4096];
                while let Ok(read @ 1..) = pipe.read(&mut buffer) {
                    let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
                    sink.lock().unwrap_or_else(PoisonError::into_inner).push_str(&text);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            child,
            stdin,
            lines,
            stderr,
            next_id: 1,
            output: String::new(),
            stops: VecDeque::new(),
            log_reports: Vec::new(),
            ended: false,
        })
    }

    /// Whether `ferros` has closed its stdout (the session is over).
    #[must_use]
    pub fn ended(&self) -> bool
    {
        self.ended
    }

    /// Everything `ferros` wrote to stderr so far.
    #[must_use]
    pub fn stderr(&self) -> String
    {
        self.stderr.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The program output received since the last call.
    pub fn take_output(&mut self) -> String
    {
        std::mem::take(&mut self.output)
    }

    /// Aggregated `log_report` events received since the last call.
    pub fn take_log_reports(&mut self) -> Vec<StopEvent>
    {
        std::mem::take(&mut self.log_reports)
    }

    /// Drop queued `stopped` / `exited` events (before a resume, so a stale stop is not
    /// mistaken for the new one).
    pub fn clear_stops(&mut self)
    {
        self.stops.clear();
    }

    /// Wait for the first event named one of `names` (`launched`, `attached`), keeping the
    /// others as usual.
    ///
    /// # Errors
    ///
    /// A message when `ferros` ends first (with its stderr) or `timeout` passes.
    pub fn wait_event(&mut self, names: &[&str], timeout: Duration) -> Result<StopEvent, String>
    {
        let deadline = Instant::now() + timeout;
        loop {
            let (raw, value) = self.next_value(deadline)?;
            if let Some(event) = self.event(&raw, &value)
                && names.contains(&event.name.as_str())
            {
                return Ok(event);
            }
        }
    }

    /// Send `method` with `params` and read until its response.
    ///
    /// # Errors
    ///
    /// A message when the request cannot be written, `ferros` ends, or no response comes
    /// within `timeout`.
    pub fn request(&mut self, method: &str, params: &Value, timeout: Duration) -> Result<Reply, String>
    {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let stdin = self.stdin.as_mut().ok_or("the ferros session is closed")?;
        writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("cannot write to ferros: {error}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let (raw, value) = self.next_value(deadline)?;
            if self.event(&raw, &value).is_some() {
                continue;
            }
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let detail = error["data"]["detail"].clone();
                let raw_detail = raw_field(&raw, "error")
                    .and_then(|err| raw_field(err, "data"))
                    .and_then(|data| raw_field(data, "detail"))
                    .map_or_else(|| detail.to_string(), compact_json);
                return Ok(Reply::Err {
                    code: error["data"]["code"].as_str().unwrap_or("internal").to_owned(),
                    message: error["message"].as_str().unwrap_or_default().to_owned(),
                    detail,
                    raw_detail,
                });
            }
            let result = &value["result"];
            let data = result["data"].clone();
            let raw_data = raw_field(&raw, "result")
                .and_then(|res| raw_field(res, "data"))
                .map_or_else(|| data.to_string(), compact_json);
            return Ok(Reply::Ok {
                kind: result["type"].as_str().unwrap_or_default().to_owned(),
                data,
                raw_data,
            });
        }
    }

    /// The next `stopped` or `exited` event, waiting up to `timeout`; `None` when the
    /// program is still running then.
    ///
    /// # Errors
    ///
    /// A message when `ferros` ends while waiting.
    pub fn wait_stop(&mut self, timeout: Duration) -> Result<Option<StopEvent>, String>
    {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(stop) = self.stops.pop_front() {
                return Ok(Some(stop));
            }
            match self.next_value(deadline) {
                Ok((raw, value)) => {
                    let _ = self.event(&raw, &value);
                }
                Err(_) if !self.ended => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }

    /// Record `value` when it is an event notification; returns its name and payload.
    fn event(&mut self, raw: &str, value: &Value) -> Option<StopEvent>
    {
        let name = value.get("method")?.as_str()?.strip_prefix("event/")?.to_owned();
        let mut data = value.get("params").cloned().unwrap_or(Value::Null);
        if let Some(object) = data.as_object_mut() {
            object.remove("version");
        }
        let raw_data = raw_field(raw, "params").map_or_else(
            || data.to_string(),
            |params| raw_without_field(params, "version").unwrap_or_else(|| compact_json(params)),
        );
        match name.as_str() {
            "output" => {
                if let Some(text) = data["text"].as_str() {
                    self.push_output(text);
                }
            }
            "log_report" => self.log_reports.push(StopEvent {
                name: name.clone(),
                data: data.clone(),
                raw_data: raw_data.clone(),
            }),
            "stopped" | "exited" => self.stops.push_back(StopEvent {
                name: name.clone(),
                data: data.clone(),
                raw_data: raw_data.clone(),
            }),
            _ => {}
        }
        Some(StopEvent { name, data, raw_data })
    }

    fn push_output(&mut self, text: &str)
    {
        self.output.push_str(text);
        if self.output.len() > OUTPUT_LIMIT {
            let mut cut = self.output.len() - OUTPUT_LIMIT;
            while !self.output.is_char_boundary(cut) {
                cut += 1;
            }
            self.output.replace_range(..cut, "");
        }
    }

    /// The next JSON line before `deadline`.
    fn next_value(&mut self, deadline: Instant) -> Result<(String, Value), String>
    {
        loop {
            if self.ended {
                return Err(self.ended_message());
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(wait) {
                Ok(Line::Json(raw, value)) => return Ok((raw, value)),
                Ok(Line::Text(text)) => self.push_output(&format!("{text}\n")),
                Ok(Line::End) | Err(RecvTimeoutError::Disconnected) => self.ended = true,
                Err(RecvTimeoutError::Timeout) => return Err("timed out waiting for ferros".to_owned()),
            }
        }
    }

    fn ended_message(&mut self) -> String
    {
        // Give the stderr reader a moment to collect the final message.
        let _ = self.child.wait();
        thread::sleep(Duration::from_millis(50));
        let stderr = self.stderr();
        let stderr = stderr.trim();
        if stderr.is_empty() {
            "the ferros session ended".to_owned()
        } else {
            format!("the ferros session ended: {stderr}")
        }
    }
}

impl Drop for RpcSession
{
    fn drop(&mut self)
    {
        // End of stdin releases the program as `quit` does.
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_GRACE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Encode `value` as a JSON string literal.
pub(crate) fn json_string(value: &str) -> String
{
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

/// Append `"key":<value_json>` to a compact JSON object string.
pub(crate) fn append_json_field(object: &mut String, key: &str, value_json: &str)
{
    if object.ends_with('}') {
        object.pop();
        if object.len() > 1 {
            object.push(',');
        }
        object.push_str(&json_string(key));
        object.push(':');
        object.push_str(value_json);
        object.push('}');
    }
}

/// Strip JSON whitespace outside string literals while preserving key order.
pub(crate) fn compact_json(raw: &str) -> String
{
    let mut out = Vec::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    for byte in raw.bytes() {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
            out.push(byte);
        } else if !matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            out.push(byte);
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

/// The raw JSON slice of top-level field `key` in a JSON object.
fn raw_field<'a>(json: &'a str, key: &str) -> Option<&'a str>
{
    object_fields(json)?
        .into_iter()
        .find(|(raw_key, _)| key_matches(raw_key, key))
        .map(|(_, raw_val)| raw_val)
}

/// A compact JSON object string with top-level field `omit` removed, preserving key order.
fn raw_without_field(json: &str, omit: &str) -> Option<String>
{
    let fields = object_fields(json)?;
    let mut out = String::with_capacity(json.len());
    out.push('{');
    let mut first = true;
    for (raw_key, raw_val) in fields {
        if key_matches(raw_key, omit) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(raw_key);
        out.push(':');
        out.push_str(&compact_json(raw_val));
    }
    out.push('}');
    Some(out)
}

/// Whether raw JSON string literal `raw_key` (including quotes) decodes to `target`.
fn key_matches(raw_key: &str, target: &str) -> bool
{
    if let Some(inner) = raw_key.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && !inner.contains('\\')
    {
        return inner == target;
    }
    serde_json::from_str::<String>(raw_key).ok().as_deref() == Some(target)
}

/// Top-level `(raw_key, raw_value)` slices of a JSON object in source order.
fn object_fields(json: &str) -> Option<Vec<(&str, &str)>>
{
    let bytes = json.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i = skip_ws(bytes, i + 1);
    let mut fields = Vec::new();
    if bytes.get(i) == Some(&b'}') {
        return Some(fields);
    }
    loop {
        let key_start = i;
        let key_end = scan_string(bytes, key_start)?;
        let raw_key = json.get(key_start..key_end)?;
        i = skip_ws(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(bytes, i + 1);
        let val_start = i;
        let val_end = scan_value(bytes, val_start)?;
        let raw_val = json.get(val_start..val_end)?;
        fields.push((raw_key, raw_val));
        i = skip_ws(bytes, val_end);
        match bytes.get(i) {
            Some(&b',') => i = skip_ws(bytes, i + 1),
            Some(&b'}') => return Some(fields),
            _ => return None,
        }
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize
{
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        i += 1;
    }
    i
}

fn scan_string(bytes: &[u8], start: usize) -> Option<usize>
{
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    None
}

fn scan_value(bytes: &[u8], start: usize) -> Option<usize>
{
    match *bytes.get(start)? {
        b'"' => scan_string(bytes, start),
        b'{' | b'[' => {
            let mut i = start;
            let mut depth = 0_usize;
            while let Some(&byte) = bytes.get(i) {
                match byte {
                    b'"' => i = scan_string(bytes, i)?,
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth = depth.checked_sub(1)?;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            let mut i = start;
            while let Some(&byte) = bytes.get(i) {
                if matches!(byte, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    break;
                }
                i += 1;
            }
            (i > start).then_some(i)
        }
    }
}
