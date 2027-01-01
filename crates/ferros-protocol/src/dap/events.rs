//! Event bodies `ferros dap` sends, and the `threads` response body.
//!
//! DAP thread ids are JSON numbers; [`thread_id`] and [`core_thread`] convert between
//! them and [`ThreadId`] without loss (the raw `u64` is reinterpreted, never truncated).

use ferros_controller::{Output, OutputStream};
use ferros_core::{Address, StopEvent, ThreadId};
use serde::{Deserialize, Serialize};

use crate::hex::HexAddress;
use crate::stop::{SignalNames, Stop, describe_fault, describe_signal};

/// The DAP id of `thread`: its raw value reinterpreted as `i64`.
#[must_use]
pub const fn thread_id(thread: ThreadId) -> i64
{
    thread.raw().cast_signed()
}

/// The thread a DAP thread id names (the inverse of [`thread_id`]).
#[must_use]
pub const fn core_thread(id: i64) -> ThreadId
{
    ThreadId::new(id.cast_unsigned())
}

/// Why the debuggee stopped (`stopped.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoppedReason
{
    /// A step finished.
    Step,
    /// A breakpoint trapped.
    Breakpoint,
    /// A panic, signal or fault, or an error passed up with `?`.
    Exception,
    /// The debuggee was paused (or stopped for a reason DAP has no name for).
    Pause,
    /// The debuggee is at its entry (`stopOnEntry`, or an attach stop).
    Entry,
    /// A hardware watchpoint caught an access.
    #[serde(rename = "data breakpoint")]
    DataBreakpoint,
    /// The debuggee replaced its program (`exec`). Not a value DAP names; clients show an
    /// unknown reason as it is.
    Exec,
}

/// Body of the `stopped` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedEventBody
{
    /// Why it stopped.
    pub reason: StoppedReason,
    /// The thread that stopped, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    /// Where it stopped, for the client's UI: the function and `file:line`, as the
    /// REPL's stop report names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Every thread stopped. Always `true`: a stop suspends the whole process.
    pub all_threads_stopped: bool,
    /// More detail (the signal, the fault, the raw reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Ids of the breakpoints that were hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_breakpoint_ids: Option<Vec<i64>>,
}

impl StoppedEventBody
{
    /// A stop at the entry of `thread` (`stopOnEntry`, or an attach that stopped the
    /// process wherever it was).
    #[must_use]
    pub fn entry(thread: Option<ThreadId>) -> Self
    {
        Self {
            reason: StoppedReason::Entry,
            thread_id: thread.map(thread_id),
            description: None,
            all_threads_stopped: true,
            text: None,
            hit_breakpoint_ids: None,
        }
    }

    /// The `stopped` body for a non-terminal `event`, or `None` for `Exited` and `Killed`
    /// (those end the session: `exited` and `terminated`). The mapping is the one in
    /// `docs/design/interface-layer.md`: a signal, a fault or an error passed up is an
    /// `exception` whose `text` names it, an interrupt is a `pause`, a replaced program is `exec`, and any other stop is a `pause` carrying the
    /// raw reason. `signals` names the signal, and
    /// `pc` is the thread's.
    #[must_use]
    pub fn from_stop(event: &StopEvent, signals: SignalNames, pc: Option<Address>) -> Option<Self>
    {
        let (reason, text) = match event {
            StopEvent::Breakpoint { .. } => (StoppedReason::Breakpoint, None),
            StopEvent::Panic { message, .. } => (
                StoppedReason::Exception,
                Some(match message.as_deref().filter(|msg| !msg.is_empty()) {
                    Some(msg) => format!("panic: {msg}"),
                    None => "panic".to_owned(),
                }),
            ),
            StopEvent::ErrorPropagated { error, .. } => (
                StoppedReason::Exception,
                Some(match error {
                    Some(error) => format!("error passed up with ?: {error}"),
                    None => "error passed up with ?".to_owned(),
                }),
            ),
            StopEvent::SingleStep { .. } => (StoppedReason::Step, None),
            StopEvent::Watchpoint { .. } => (StoppedReason::DataBreakpoint, None),
            StopEvent::Signal { signal, .. } => (StoppedReason::Exception, Some(describe_signal(*signal, signals(*signal)))),
            StopEvent::Fault { kind, detail, .. } => {
                let stop = Stop {
                    pc: pc.map(HexAddress::from),
                    ..Stop::from(event)
                };
                let mut text = describe_fault(&stop);
                // The operating system's own words, for a fault the text says nothing more about.
                let plain = matches!(
                    kind,
                    ferros_core::FaultKind::IllegalInstruction | ferros_core::FaultKind::Arithmetic
                );
                if stop.fault_address.is_none() && !plain && !detail.is_empty() {
                    text = format!("{text}: {detail}");
                }
                (StoppedReason::Exception, Some(text))
            }
            StopEvent::Exec { program, .. } => (
                StoppedReason::Exec,
                program.as_ref().map(|program| format!("new program {}", program.display())),
            ),
            StopEvent::Other { reason, .. } => (StoppedReason::Pause, Some(reason.clone())),
            StopEvent::Exited { .. } | StopEvent::Killed { .. } => return None,
            // `Interrupted`, and any stop kind added later: still a stop the client must see.
            _ => (StoppedReason::Pause, None),
        };
        Some(Self {
            reason,
            thread_id: event.thread().map(thread_id),
            description: None,
            all_threads_stopped: true,
            text,
            hit_breakpoint_ids: None,
        })
    }
}

/// Body of the `continued` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuedEventBody
{
    /// The thread that continued (for a whole-process continue, the thread the client
    /// last saw stopped).
    pub thread_id: i64,
    /// Every thread continued (`continue`), or only `thread_id` (a step).
    pub all_threads_continued: bool,
}

/// Body of the `exited` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitedEventBody
{
    /// The debuggee's exit code.
    pub exit_code: i64,
}

/// Where an `output` event's text belongs (`category`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputCategory
{
    /// A message from the adapter, for the debug console.
    Console,
    /// A message the client should show prominently.
    Important,
    /// The debuggee's standard output.
    Stdout,
    /// The debuggee's standard error.
    Stderr,
}

/// Body of the `output` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputEventBody
{
    /// Where the text belongs.
    pub category: OutputCategory,
    /// The text, sent as written (it carries its own newlines).
    pub output: String,
}

impl From<&Output> for OutputEventBody
{
    fn from(output: &Output) -> Self
    {
        Self {
            category: match output.stream {
                OutputStream::Stdout => OutputCategory::Stdout,
                OutputStream::Stderr => OutputCategory::Stderr,
            },
            output: output.text.clone(),
        }
    }
}

/// One thread in the `threads` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread
{
    /// The DAP id ([`thread_id`]).
    pub id: i64,
    /// Its name in the client's UI.
    pub name: String,
}

impl Thread
{
    /// `thread` shown by the name the program gave it, or as `thread <tid>` when unnamed.
    #[must_use]
    pub fn named(thread: ThreadId, name: Option<&str>) -> Self
    {
        Self {
            id: thread_id(thread),
            name: name.map_or_else(|| format!("thread {}", thread.raw()), str::to_owned),
        }
    }
}

impl From<ThreadId> for Thread
{
    fn from(thread: ThreadId) -> Self
    {
        Self::named(thread, None)
    }
}

/// Body of the `threads` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadsResponseBody
{
    /// Every thread of the process.
    pub threads: Vec<Thread>,
}
