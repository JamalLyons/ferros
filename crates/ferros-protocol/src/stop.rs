//! The `stop` object: one stop of the target, built from a `StopEvent`.
//!
//! [`Stop::from`] maps the event alone; [`Stop::with_details`] adds what the session
//! knows about the stop (the hit breakpoint, the pc, the source position), and
//! [`Stop::with_suppressed`] and [`Stop::with_source_line`] add front-end policy and
//! the source text.

use ferros_controller::StopDetails;
use ferros_core::{FormattedValue, StopEvent};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::agent::AgentStop;
use crate::frame::Frame;
use crate::hex::HexAddress;
use crate::notice::Notice;
use crate::payloads::{DeltaFallback, HiddenFrames, PinnedValue, StopDelta};
use crate::variable::Variable;
use crate::watchpoint::WatchpointHit;

/// Why the target stopped (`reason`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StopReason
{
    /// A software breakpoint trapped.
    Breakpoint,
    /// The target entered a Rust panic while break-on-panic was enabled.
    Panic,
    /// One instruction executed.
    SingleStep,
    /// A hardware watchpoint caught an access (added after v1 shipped).
    Watchpoint,
    /// A signal is held for delivery.
    Signal,
    /// A hardware fault (bad access, illegal instruction, arithmetic).
    Fault,
    /// The target was interrupted on request.
    Interrupted,
    /// The process replaced its program and is stopped before the new one runs (added after
    /// v1 shipped).
    Exec,
    /// The program passed an error up with `?` while `catch err` was set to stop there (added
    /// after v1 shipped).
    ErrorPropagated,
    /// The process exited.
    Exited,
    /// The process was killed by a signal.
    Killed,
    /// Any other stop.
    Other,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl StopReason
{
    /// Every reason this build knows, in contract order.
    pub const ALL: [Self; 12] = [
        Self::Breakpoint,
        Self::Panic,
        Self::SingleStep,
        Self::Watchpoint,
        Self::Signal,
        Self::Fault,
        Self::Interrupted,
        Self::Exec,
        Self::ErrorPropagated,
        Self::Exited,
        Self::Killed,
        Self::Other,
    ];

    /// `true` for [`Exited`](Self::Exited) and [`Killed`](Self::Killed): the contract adds
    /// no other terminal reason, so an unrecognized one is not terminal.
    #[must_use]
    pub fn is_terminal(&self) -> bool
    {
        matches!(self, Self::Exited | Self::Killed)
    }
}

/// The host's name for a signal number (`SIGSEGV` for 11); `None` for one it does not know.
///
/// Numbers differ between operating systems, so the front end supplies the table.
pub type SignalNames = fn(i32) -> Option<&'static str>;

/// A signal in words: `signal 11 (SIGSEGV)`, or `signal 11` without a name.
#[must_use]
pub fn describe_signal(signal: i32, name: Option<&str>) -> String
{
    match name {
        Some(name) => format!("signal {signal} ({name})"),
        None => format!("signal {signal}"),
    }
}

/// The fault of `stop` in words, without the address of the code unless that is what the
/// program could not access: `stack overflow: ...`, `memory access fault: cannot access address
/// 0x8, where there is no memory`, or the name of its kind when no address is known.
#[must_use]
pub fn describe_fault(stop: &Stop) -> String
{
    let cause = stop.fault_cause.as_ref();
    if stop.stack_overflow {
        return match stop.fault_address {
            Some(address) => {
                format!("stack overflow: the thread used all of its stack and cannot access address {address} past its end")
            }
            None => "stack overflow: the thread used all of its stack".to_owned(),
        };
    }
    let name = match stop.fault_kind {
        Some(FaultKind::MemoryAccess) => "memory access fault",
        Some(FaultKind::IllegalInstruction) => "illegal instruction",
        Some(FaultKind::Arithmetic) => "arithmetic fault",
        Some(FaultKind::Other | FaultKind::Unrecognized(_)) | None => "fault",
    };
    let Some(address) = stop.fault_address else {
        return name.to_owned();
    };
    if stop.ran_outside_code() {
        let why = match cause {
            Some(FaultCause::Unmapped) => ", where there is no memory",
            Some(FaultCause::NotPermitted) => ", in memory that does not allow it",
            _ => "",
        };
        return format!("{name}: the program tried to run code at address {address}{why}");
    }
    match cause {
        Some(FaultCause::Unmapped) => format!("{name}: cannot access address {address}, where there is no memory"),
        Some(FaultCause::NotPermitted) => {
            format!("{name}: the memory at address {address} does not allow this access")
        }
        Some(FaultCause::Misaligned) => {
            format!("{name}: address {address} is not aligned as this instruction needs")
        }
        Some(FaultCause::Unrecognized(_)) | None => format!("{name}: the access to address {address} failed"),
    }
}

/// The kind of a fault stop (`fault_kind`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind
{
    /// A bad memory access.
    MemoryAccess,
    /// An undefined or illegal instruction.
    IllegalInstruction,
    /// An arithmetic fault (for example division by zero).
    Arithmetic,
    /// Any other fault.
    Other,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::FaultKind> for FaultKind
{
    fn from(kind: ferros_core::FaultKind) -> Self
    {
        match kind {
            ferros_core::FaultKind::MemoryAccess => Self::MemoryAccess,
            ferros_core::FaultKind::IllegalInstruction => Self::IllegalInstruction,
            ferros_core::FaultKind::Arithmetic => Self::Arithmetic,
            _ => Self::Other,
        }
    }
}

/// Why a bad memory access failed (`fault_cause`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultCause
{
    /// There is no memory at the address.
    Unmapped,
    /// The memory does not allow this kind of access.
    NotPermitted,
    /// The address is not aligned as the instruction needs.
    Misaligned,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl FaultCause
{
    /// The contract's name for `cause`; `None` for one the contract does not name yet.
    #[must_use]
    pub fn from_core(cause: ferros_core::FaultCause) -> Option<Self>
    {
        match cause {
            ferros_core::FaultCause::Unmapped => Some(Self::Unmapped),
            ferros_core::FaultCause::NotPermitted => Some(Self::NotPermitted),
            ferros_core::FaultCause::Misaligned => Some(Self::Misaligned),
            _ => None,
        }
    }
}

/// A function and source line, each when known (`location` of a `stop`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePosition
{
    /// Function name.
    pub function: Option<String>,
    /// Source file path.
    pub file: Option<String>,
    /// 1-based line.
    pub line: Option<u32>,
}

impl SourcePosition
{
    /// `true` when nothing is known.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.function.is_none() && self.file.is_none() && self.line.is_none()
    }
}

impl From<ferros_core::SourcePosition> for SourcePosition
{
    fn from(position: ferros_core::SourcePosition) -> Self
    {
        Self {
            function: position.function,
            file: position.file,
            line: position.line,
        }
    }
}

impl From<&ferros_core::SourcePosition> for SourcePosition
{
    fn from(position: &ferros_core::SourcePosition) -> Self
    {
        Self::from(position.clone())
    }
}

/// The error of an `error_propagated` stop (`error` of a `stop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropagatedError
{
    /// The error as text (or `<unavailable: reason>`).
    pub value: String,
    /// Its type, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Why the error could not be read; absent when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

impl From<&FormattedValue> for PropagatedError
{
    fn from(error: &FormattedValue) -> Self
    {
        Self {
            value: error.text.clone(),
            type_name: error.type_name.clone(),
            unavailable_reason: error.unavailable.clone(),
        }
    }
}

/// One stop of the target (`stop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop
{
    /// Why it stopped.
    pub reason: StopReason,
    /// The process ended (`exited` or `killed`).
    pub terminal: bool,
    /// The stopping thread, if any.
    pub thread_id: Option<u64>,
    /// The pc at the stop: the trap address for a breakpoint, the thread's pc for a step or
    /// fault when known.
    pub pc: Option<HexAddress>,
    /// The logical breakpoint hit, for a breakpoint stop that matched one.
    pub breakpoint_id: Option<u64>,
    /// The signal number, for `signal` and `killed`.
    pub signal: Option<i32>,
    /// For `signal`: whether continuing suppresses its delivery.
    pub suppressed: Option<bool>,
    /// For `fault`: its kind.
    pub fault_kind: Option<FaultKind>,
    /// For `exited`: the exit status.
    pub exit_code: Option<i32>,
    /// For `fault`, `other`, and `panic`: the description or decoded panic message. For
    /// `error_propagated`: the error, as in `error`. For
    /// `breakpoint`: why the breakpoint's value condition could not be evaluated, when
    /// that is why it stopped. For `exec`: the new program's path, when known. For
    /// `killed`: why, when ferros knows more than the signal.
    pub detail: Option<String>,
    /// The function and source line of the pc, when known. For `panic`, `interrupted`, `fault`
    /// and `error_propagated`: of the innermost frame in the program's own code, when the pc is not in it.
    pub location: Option<SourcePosition>,
    /// The source line's text, trailing whitespace trimmed, when readable.
    pub source_line: Option<String>,
    /// For `watchpoint`: the watchpoint and the value before and after the access; absent
    /// otherwise (added after v1 shipped; readers of v1 ignore it).
    pub watchpoint: Option<WatchpointHit>,
    /// The session's stop generation for this stop; absent when unknown (added after v1
    /// shipped; readers of v1 ignore it).
    pub stop: Option<u64>,
    /// Warnings about this stop and the variables it brings along; empty when there is
    /// nothing to say (added after v1 shipped; readers of v1 ignore it).
    pub notices: Vec<Notice>,
    /// The name of `signal` on the debugged machine (`SIGSEGV`); absent when unknown (added
    /// after v1 shipped; readers of v1 ignore it).
    pub signal_name: Option<String>,
    /// For `fault`: the address the program tried to use, when the hardware reported one.
    /// `pc` is the address of the code that did it (added after v1 shipped; readers of v1
    /// ignore it).
    pub fault_address: Option<HexAddress>,
    /// For `fault`: what was wrong with the access to `fault_address`, when the operating
    /// system said (added after v1 shipped; readers of v1 ignore it).
    pub fault_cause: Option<FaultCause>,
    /// For `fault`: the thread ran out of stack. Absent, meaning no or not known, unless
    /// `true` (added after v1 shipped; readers of v1 ignore it).
    pub stack_overflow: bool,
    /// For `error_propagated`: the error that was passed up (added after v1 shipped; readers
    /// of v1 ignore it).
    pub error: Option<Box<PropagatedError>>,
    /// What a resume's `show` added: its fields sit at the top level of the `stop`
    /// object, each absent when not asked for (added after v1 shipped; readers of v1
    /// ignore them).
    pub bundle: Option<Box<StopBundle>>,
    /// The agent view of this stop ([`Stop::into_agent_view`]): when set, the stop
    /// serializes as this record instead of its v1 shape.
    pub agent: Option<Box<AgentStop>>,
}

/// What a resume's `show` adds to a [`Stop`] in the v1 view
/// ([`ResumeParams`](crate::params::ResumeParams)).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopBundle
{
    /// The source line's operands, evaluated as `print` would, each named by its path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operands: Option<Vec<Variable>>,
    /// The program's own frames, innermost first, each at its full-stack index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<Frame>>,
    /// The frames left out of `frames`, by origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt_hidden: Option<HiddenFrames>,
    /// The selected frame's arguments and locals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locals: Option<Vec<Variable>>,
    /// Delta of the selected frame's locals against a cached base stop (`--delta`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<StopDelta>,
    /// Why `--delta` returned full `locals` instead of a `delta`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_fallback: Option<DeltaFallback>,
    /// Evaluated pinned expressions (`pin <path>`), always reported when pins are active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<PinnedValue>>,
    /// Internal hint: whether the delta stop's source file matches the `base` stop's file.
    #[serde(skip)]
    pub delta_same_file: bool,
}

impl StopBundle
{
    /// Whether nothing was added.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.operands.is_none()
            && self.frames.is_none()
            && self.bt_hidden.is_none()
            && self.locals.is_none()
            && self.delta.is_none()
            && self.delta_fallback.is_none()
            && self.pins.is_none()
    }
}

/// The v1 serde shape of [`Stop`].
#[derive(Serialize, Deserialize)]
#[serde(remote = "Stop")]
struct StopV1
{
    pub reason: StopReason,
    pub terminal: bool,
    pub thread_id: Option<u64>,
    pub pc: Option<HexAddress>,
    pub breakpoint_id: Option<u64>,
    pub signal: Option<i32>,
    pub suppressed: Option<bool>,
    pub fault_kind: Option<FaultKind>,
    pub exit_code: Option<i32>,
    pub detail: Option<String>,
    pub location: Option<SourcePosition>,
    pub source_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchpoint: Option<WatchpointHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_address: Option<HexAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_cause: Option<FaultCause>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stack_overflow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Box<PropagatedError>>,
    #[serde(flatten, deserialize_with = "read_bundle", skip_serializing_if = "Option::is_none")]
    pub bundle: Option<Box<StopBundle>>,
    #[serde(skip)]
    pub agent: Option<Box<AgentStop>>,
}

/// Read the bundle fields among a v1 stop's own; `None` without any. serde reads a flattened
/// `Option` with a malformed field as `None`, which would drop the whole bundle silently.
fn read_bundle<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Box<StopBundle>>, D::Error>
{
    let bundle = StopBundle::deserialize(deserializer)?;
    Ok((!bundle.is_empty()).then(|| Box::new(bundle)))
}

impl Serialize for Stop
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        match &self.agent {
            Some(agent) => agent.serialize(serializer),
            None => StopV1::serialize(self, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Stop
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        /// A v1 stop always has `terminal`; an agent record never does.
        #[derive(Deserialize)]
        #[allow(clippy::large_enum_variant, reason = "lives only while one stop is read")]
        #[serde(untagged)]
        enum Wire
        {
            V1(#[serde(with = "StopV1")] Stop),
            Agent
            {
                #[serde(default, rename = "terminal", deserialize_with = "refuse_terminal")]
                _terminal: (),
                #[serde(flatten)]
                record: Box<AgentStop>,
            },
        }

        /// Runs only when the field is there, so a malformed v1 stop is an error and not
        /// an agent record without its v1 fields.
        fn refuse_terminal<'de, D: Deserializer<'de>>(_: D) -> Result<(), D::Error>
        {
            Err(D::Error::custom("an agent record has no `terminal`"))
        }

        Ok(match Wire::deserialize(deserializer)? {
            Wire::Agent { record, .. } => Stop::from(&*record),
            Wire::V1(stop) => stop,
        })
    }
}

impl Stop
{
    /// An empty stop with `reason`; every optional field is `null`.
    #[must_use]
    pub fn new(reason: StopReason) -> Self
    {
        Self {
            terminal: reason.is_terminal(),
            reason,
            thread_id: None,
            pc: None,
            breakpoint_id: None,
            signal: None,
            suppressed: None,
            fault_kind: None,
            exit_code: None,
            detail: None,
            location: None,
            source_line: None,
            watchpoint: None,
            stop: None,
            notices: Vec::new(),
            signal_name: None,
            fault_address: None,
            fault_cause: None,
            stack_overflow: false,
            error: None,
            bundle: None,
            agent: None,
        }
    }

    /// Add what the session knows about the stop: the hit breakpoint's id, the thread's
    /// pc (when the event carried none), the source position (when anything is known) and
    /// its notices.
    #[must_use]
    pub fn with_details(mut self, details: &StopDetails) -> Self
    {
        if let Some(hit) = &details.breakpoint {
            self.breakpoint_id = Some(hit.id.raw());
            if let Some(error) = &hit.condition_error {
                self.detail = Some(error.clone());
            }
        }
        if self.pc.is_none() {
            self.pc = details.pc.map(HexAddress::from);
        }
        if let Some(hit) = &details.watchpoint {
            self.watchpoint = Some(WatchpointHit::from(hit));
        }
        if let Some(found) = &details.error {
            self.set_error(PropagatedError::from(&found.error));
        }
        if details.position != ferros_core::SourcePosition::default() {
            self.location = Some(SourcePosition::from(&details.position));
        }
        if let Some(stop) = details.stop_generation {
            self.stop = Some(stop);
        }
        self.add_notices(&details.notices);
        self
    }

    /// The error that was passed up, also as the text of `detail`: the agent view and a client
    /// that does not know the reason have it there.
    fn set_error(&mut self, error: PropagatedError)
    {
        self.detail = Some(error.value.clone());
        self.error = Some(Box::new(error));
    }

    /// Add `notices` after the ones the stop has, skipping any it has already.
    pub fn add_notices(&mut self, notices: &[Notice])
    {
        for notice in notices {
            if !self.notices.contains(notice) {
                self.notices.push(notice.clone());
            }
        }
    }

    /// Record the session's stop generation for this stop.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }

    /// For a `signal` stop, record whether continuing suppresses its delivery. Other
    /// reasons are left unchanged.
    #[must_use]
    pub fn with_suppressed(mut self, suppressed: bool) -> Self
    {
        if self.reason == StopReason::Signal {
            self.suppressed = Some(suppressed);
        }
        self
    }

    /// Whether the address a fault could not access is the thread's own pc: the program went to
    /// an address that holds no code it may run.
    #[must_use]
    pub fn ran_outside_code(&self) -> bool
    {
        self.fault_address.is_some() && self.fault_address == self.pc && !self.stack_overflow
    }

    /// Name `signal` with `names`.
    #[must_use]
    pub fn with_signal_name(mut self, names: SignalNames) -> Self
    {
        self.signal_name = self.signal.and_then(names).map(str::to_owned);
        self
    }

    /// Set the source line's text, trailing whitespace trimmed.
    #[must_use]
    pub fn with_source_line(mut self, text: Option<&str>) -> Self
    {
        self.source_line = text.map(|text| text.trim_end().to_owned());
        self
    }
}

impl From<&StopEvent> for Stop
{
    fn from(event: &StopEvent) -> Self
    {
        let mut stop = match event {
            StopEvent::Breakpoint { pc, .. } => Self {
                pc: Some(HexAddress::from(*pc)),
                ..Self::new(StopReason::Breakpoint)
            },
            StopEvent::Panic { pc, message, .. } => Self {
                pc: Some(HexAddress::from(*pc)),
                detail: message.clone().filter(|message| !message.is_empty()),
                ..Self::new(StopReason::Panic)
            },
            StopEvent::SingleStep { .. } => Self::new(StopReason::SingleStep),
            StopEvent::Watchpoint { .. } => Self::new(StopReason::Watchpoint),
            StopEvent::Signal { signal, .. } => Self {
                signal: Some(*signal),
                ..Self::new(StopReason::Signal)
            },
            StopEvent::Fault {
                kind,
                detail,
                address,
                cause,
                stack_overflow,
                ..
            } => Self {
                fault_kind: Some(FaultKind::from(*kind)),
                detail: Some(detail.clone()),
                fault_address: address.map(HexAddress::from),
                fault_cause: cause.and_then(FaultCause::from_core),
                stack_overflow: *stack_overflow,
                ..Self::new(StopReason::Fault)
            },
            StopEvent::Interrupted { .. } => Self::new(StopReason::Interrupted),
            StopEvent::Exec { program, .. } => Self {
                detail: program.as_ref().map(|program| program.display().to_string()),
                ..Self::new(StopReason::Exec)
            },
            StopEvent::ErrorPropagated { pc, error, .. } => {
                // The reason it cannot be read is in the stop's details.
                let error = match error {
                    Some(text) => FormattedValue::new(None, text.clone()),
                    None => FormattedValue::unavailable(None, "the error could not be read"),
                };
                let mut stop = Self {
                    pc: Some(HexAddress::from(*pc)),
                    ..Self::new(StopReason::ErrorPropagated)
                };
                stop.set_error(PropagatedError::from(&error));
                stop
            }
            StopEvent::Exited { code } => Self {
                exit_code: Some(*code),
                ..Self::new(StopReason::Exited)
            },
            StopEvent::Killed { signal, detail } => Self {
                signal: Some(*signal),
                detail: detail.clone(),
                ..Self::new(StopReason::Killed)
            },
            StopEvent::Other { reason, .. } => Self {
                detail: Some(reason.clone()),
                ..Self::new(StopReason::Other)
            },
            // A stop kind added to the engine after contract v1 is reported as `other`
            // until the contract names it.
            other => Self {
                detail: Some(format!("{other:?}")),
                ..Self::new(StopReason::Other)
            },
        };
        stop.thread_id = event.thread().map(ferros_core::ThreadId::raw);
        stop.terminal = event.is_terminal();
        stop
    }
}

impl From<StopEvent> for Stop
{
    fn from(event: StopEvent) -> Self
    {
        Self::from(&event)
    }
}
