//! A small Debug Adapter Protocol client that drives the real `ferros dap` (macOS only).
//!
//! [`DapClient::start`] runs the signed binary from [`transcript::ferros_bin`] with piped
//! stdio. A reader thread decodes its `Content-Length` frames, independently of the
//! server's own framing code, so a framing bug on either side shows up as a test failure.
//! Messages are JSON [`Value`]s: the tests check the wire form, not Rust types.
//!
//! Pass the test's [`Tag`] as the launched program's last argument, so the harness kills
//! the debuggee if the test fails. Dropping the client closes its stdin (the server then
//! releases the debuggee and exits), and kills `ferros` if it does not exit in time.
//!
//! The harness deadline does not reach `ferros dap` itself: when [`harness::run`] times
//! out it abandons the test thread without unwinding it, so this client is not dropped
//! and `ferros dap` keeps running until its stdin closes with the test process (nextest
//! runs each test in its own process). The tagged debuggee is still killed. The harness
//! tracks only fixtures, so the server is not registered with it.
//!
//! [`harness::run`]: crate::harness::run
//! [`Tag`]: crate::harness::Tag
//!
//! ```ignore
//! let _ = transcript::ferros_bin(); // build outside the deadline
//! harness::run(|t| {
//!     let tag = t.tag();
//!     let mut dap = DapClient::start();
//!     let caps = dap.request("initialize", json!({"adapterID": "ferros"}));
//!     assert_eq!(caps["success"], true);
//!     dap.wait_event("initialized");
//! });
//! ```

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::transcript;

/// How long one response or event may take to arrive.
pub const MESSAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long dropping the client waits for `ferros` to exit.
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

/// `ferros dap` over pipes.
pub struct DapClient
{
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    /// Every message received so far, in arrival order.
    received: Vec<Value>,
    /// How many of `received` the event cursor has passed.
    event_cursor: usize,
    seq: i64,
}

impl DapClient
{
    /// Start `ferros dap`.
    ///
    /// # Panics
    ///
    /// Panics when `ferros` cannot be started.
    #[must_use]
    pub fn start() -> Self
    {
        let mut child = Command::new(transcript::ferros_bin())
            .arg("dap")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|err| panic!("ferros-tests: cannot start ferros dap: {err}"));
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let (send, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(payload) = read_frame(&mut reader) {
                let message = serde_json::from_slice(&payload)
                    .unwrap_or_else(|err| panic!("ferros dap wrote invalid JSON ({err}): {payload:?}"));
                if send.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            messages,
            received: Vec::new(),
            event_cursor: 0,
            seq: 0,
        }
    }

    /// Send request `command` with `arguments` (`Value::Null` for none) and return its
    /// sequence number.
    ///
    /// # Panics
    ///
    /// Panics when the request cannot be written.
    pub fn send(&mut self, command: &str, arguments: Value) -> i64
    {
        self.seq += 1;
        let mut request = json!({"seq": self.seq, "type": "request", "command": command});
        if !arguments.is_null() {
            request["arguments"] = arguments;
        }
        let payload = serde_json::to_vec(&request).expect("a request serializes");
        let stdin = self.stdin.as_mut().expect("stdin is open");
        write!(stdin, "Content-Length: {}\r\n\r\n", payload.len())
            .and_then(|()| stdin.write_all(&payload))
            .and_then(|()| stdin.flush())
            .unwrap_or_else(|err| panic!("ferros-tests: write {command} request: {err}"));
        self.seq
    }

    /// Send request `command` and wait for its response.
    ///
    /// # Panics
    ///
    /// As for [`send`](Self::send) and [`wait_response`](Self::wait_response).
    pub fn request(&mut self, command: &str, arguments: Value) -> Value
    {
        let seq = self.send(command, arguments);
        self.wait_response(seq)
    }

    /// Wait for the response to request `seq`.
    ///
    /// # Panics
    ///
    /// Panics when it does not arrive within [`MESSAGE_TIMEOUT`].
    pub fn wait_response(&mut self, seq: i64) -> Value
    {
        self.wait_for(&format!("the response to request {seq}"), 0, |message| {
            message["type"] == "response" && message["request_seq"] == seq
        })
        .1
    }

    /// Wait for the next event `name` after the last one this method returned.
    ///
    /// # Panics
    ///
    /// Panics when it does not arrive within [`MESSAGE_TIMEOUT`].
    pub fn wait_event(&mut self, name: &str) -> Value
    {
        let (index, event) = self.wait_for(&format!("a {name} event"), self.event_cursor, |message| {
            message["type"] == "event" && message["event"] == name
        });
        self.event_cursor = index + 1;
        event
    }

    /// Every message received so far, in arrival order.
    #[must_use]
    pub fn received(&self) -> &[Value]
    {
        &self.received
    }

    /// The first message at or after `from` that matches, waiting for more as needed.
    fn wait_for(&mut self, what: &str, from: usize, matches: impl Fn(&Value) -> bool) -> (usize, Value)
    {
        let deadline = Instant::now() + MESSAGE_TIMEOUT;
        let mut checked = from;
        loop {
            if let Some(offset) = self.received.get(checked..).and_then(|rest| rest.iter().position(&matches)) {
                let index = checked + offset;
                return (index, self.received[index].clone());
            }
            checked = checked.max(self.received.len());
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.messages.recv_timeout(remaining) {
                Ok(message) => self.received.push(message),
                Err(RecvTimeoutError::Timeout) => {
                    panic!(
                        "ferros-tests: no {what} within {MESSAGE_TIMEOUT:?}; received {:#?}",
                        self.received
                    )
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!(
                        "ferros-tests: ferros dap closed its output before {what}; received {:#?}",
                        self.received
                    )
                }
            }
        }
    }
}

impl Drop for DapClient
{
    fn drop(&mut self)
    {
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Read one `Content-Length` frame's payload; `None` at end of stream.
fn read_frame(reader: &mut impl BufRead) -> Option<Vec<u8>>
{
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let mut payload = vec![0; length.expect("ferros dap wrote a frame without Content-Length")];
    reader.read_exact(&mut payload).ok()?;
    Some(payload)
}
