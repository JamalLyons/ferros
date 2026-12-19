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
    Json(Value),
    Text(String),
    End,
}

/// A `ferros rpc` response: a payload or a Ferros error.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply
{
    /// `result`: the payload `type` and its `data`.
    Ok
    {
        kind: String, data: Value
    },
    /// `error`: Ferros's string `code`, the message and `detail` (with `remedy` when known).
    Err
    {
        code: String, message: String, detail: Value
    },
}

impl Reply
{
    /// The reply as the JSON object a tool returns.
    #[must_use]
    pub fn to_json(&self) -> Value
    {
        match self {
            Self::Ok { kind, data } => json!({"type": kind, "data": data}),
            Self::Err { code, message, detail } => json!({"error": {"code": code, "message": message, "detail": detail}}),
        }
    }
}

/// A stop the program reached: the event name (`stopped` or `exited`) and its payload.
pub type StopEvent = (String, Value);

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
                    let parsed = serde_json::from_str(&line).map_or(Line::Text(line), Line::Json);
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
            let value = self.next_value(deadline)?;
            if let Some((name, data)) = self.event(&value)
                && names.contains(&name.as_str())
            {
                return Ok((name, data));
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
            let value = self.next_value(deadline)?;
            if self.event(&value).is_some() {
                continue;
            }
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Ok(Reply::Err {
                    code: error["data"]["code"].as_str().unwrap_or("internal").to_owned(),
                    message: error["message"].as_str().unwrap_or_default().to_owned(),
                    detail: error["data"]["detail"].clone(),
                });
            }
            let result = &value["result"];
            return Ok(Reply::Ok {
                kind: result["type"].as_str().unwrap_or_default().to_owned(),
                data: result["data"].clone(),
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
                Ok(value) => {
                    let _ = self.event(&value);
                }
                Err(_) if !self.ended => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }

    /// Record `value` when it is an event notification; returns its name and payload.
    fn event(&mut self, value: &Value) -> Option<StopEvent>
    {
        let name = value.get("method")?.as_str()?.strip_prefix("event/")?.to_owned();
        let mut data = value.get("params").cloned().unwrap_or(Value::Null);
        if let Some(object) = data.as_object_mut() {
            object.remove("version");
        }
        match name.as_str() {
            "output" => {
                if let Some(text) = data["text"].as_str() {
                    self.push_output(text);
                }
            }
            "stopped" | "exited" => self.stops.push_back((name.clone(), data.clone())),
            _ => {}
        }
        Some((name, data))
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
    fn next_value(&mut self, deadline: Instant) -> Result<Value, String>
    {
        loop {
            if self.ended {
                return Err(self.ended_message());
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(wait) {
                Ok(Line::Json(value)) => return Ok(value),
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
