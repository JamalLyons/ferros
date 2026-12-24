//! The `frame` object, built from a `StackFrame`.
//!
//! `StackFrame::parameters` is not carried: the `locals` response holds argument values.
//! `selected` is session state, so [`Frame::new`] takes it beside the frame.

use ferros_core::StackFrame;
use serde::{Deserialize, Serialize};

use crate::hex::{HexAddress, HexFrameId};

/// Whether a frame has its own stack storage (`kind`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind
{
    /// A frame with its own stack storage.
    Physical,
    /// A frame synthesized from inlining information.
    Inlined,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

/// Where a frame's function name came from (`symbol_source`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolSource
{
    /// Debug information.
    DebugInfo,
    /// The image's symbol table only.
    SymbolTable,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::SymbolSource> for SymbolSource
{
    fn from(source: ferros_core::SymbolSource) -> Self
    {
        match source {
            ferros_core::SymbolSource::DebugInfo => Self::DebugInfo,
            ferros_core::SymbolSource::SymbolTable => Self::SymbolTable,
        }
    }
}

/// The language of a frame's function (`language`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolLanguage
{
    /// Rust.
    #[serde(rename = "rust")]
    Rust,
    /// C++.
    #[serde(rename = "c++")]
    Cpp,
    /// C.
    #[serde(rename = "c")]
    C,
    /// Not known.
    #[serde(rename = "unknown")]
    Unknown,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::SymbolLanguage> for SymbolLanguage
{
    fn from(language: ferros_core::SymbolLanguage) -> Self
    {
        match language {
            ferros_core::SymbolLanguage::Rust => Self::Rust,
            ferros_core::SymbolLanguage::Cpp => Self::Cpp,
            ferros_core::SymbolLanguage::C => Self::C,
            ferros_core::SymbolLanguage::Unknown => Self::Unknown,
        }
    }
}

/// How the unwinder recovered a frame (`status`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStatus
{
    /// Recovered from complete unwind information.
    Complete,
    /// Recovered with a fallback after call-frame information was missing.
    CfiFallback,
    /// Recovered by analysing instructions.
    InstructionAnalysis,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::FrameStatus> for FrameStatus
{
    fn from(status: ferros_core::FrameStatus) -> Self
    {
        match status {
            ferros_core::FrameStatus::Complete => Self::Complete,
            ferros_core::FrameStatus::CfiFallback => Self::CfiFallback,
            ferros_core::FrameStatus::InstructionAnalysis => Self::InstructionAnalysis,
        }
    }
}

/// Whose code a frame runs (`origin`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameOrigin
{
    /// The program's own code.
    User,
    /// Rust's standard library.
    Std,
    /// A dependency's code (a Cargo registry or git source).
    Dependency,
    /// Not known (no source file and a name outside the standard library).
    Unknown,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::FrameOrigin> for FrameOrigin
{
    fn from(origin: ferros_core::FrameOrigin) -> Self
    {
        match origin {
            ferros_core::FrameOrigin::User => Self::User,
            ferros_core::FrameOrigin::Std => Self::Std,
            ferros_core::FrameOrigin::Dependency => Self::Dependency,
            ferros_core::FrameOrigin::Unknown => Self::Unknown,
        }
    }
}

/// A frame's source location (`location`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameLocation
{
    /// Source file path.
    pub file: String,
    /// 1-based line, when known.
    pub line: Option<u32>,
    /// 1-based column, when known.
    pub column: Option<u32>,
}

impl From<&ferros_core::SourceLocation> for FrameLocation
{
    fn from(location: &ferros_core::SourceLocation) -> Self
    {
        Self {
            file: location.file.clone(),
            line: location.line,
            column: location.column,
        }
    }
}

/// One logical stack frame (`frame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame
{
    /// Its stable id.
    pub id: HexFrameId,
    /// 0-based index, innermost first (inline frames included).
    pub index: usize,
    /// The thread it belongs to.
    pub thread_id: u64,
    /// Physical or inlined.
    pub kind: FrameKind,
    /// For an inlined frame, the physical frame holding it.
    pub physical_frame_id: Option<HexFrameId>,
    /// For an inlined frame, its 0-based inline depth.
    pub inline_depth: Option<u8>,
    /// Program counter.
    pub pc: HexAddress,
    /// Stack pointer.
    pub sp: HexAddress,
    /// Frame pointer.
    pub fp: HexAddress,
    /// The caller's pc; `null` for the outermost frame.
    pub return_address: Option<HexAddress>,
    /// Function name, when symbolicated.
    pub function: Option<String>,
    /// Where the name came from.
    pub symbol_source: Option<SymbolSource>,
    /// The function's language.
    pub language: Option<SymbolLanguage>,
    /// Source location, when known.
    pub location: Option<FrameLocation>,
    /// How the frame was recovered.
    pub status: FrameStatus,
    /// Whose code the frame runs.
    pub origin: FrameOrigin,
    /// Whether this frame is selected.
    pub selected: bool,
}

impl Frame
{
    /// Build a frame from `frame`, marked `selected` or not.
    #[must_use]
    pub fn new(frame: &StackFrame, selected: bool) -> Self
    {
        let (kind, physical_frame_id, inline_depth) = match frame.kind {
            ferros_core::FrameKind::Physical => (FrameKind::Physical, None, None),
            ferros_core::FrameKind::Inlined { physical, depth } => {
                (FrameKind::Inlined, Some(HexFrameId::from(physical)), Some(depth))
            }
        };
        Self {
            id: HexFrameId::from(frame.id),
            index: frame.index,
            thread_id: frame.thread.raw(),
            kind,
            physical_frame_id,
            inline_depth,
            pc: HexAddress::from(frame.pc),
            sp: HexAddress::from(frame.sp),
            fp: HexAddress::from(frame.fp),
            return_address: frame.return_address.map(HexAddress::from),
            function: frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
            symbol_source: frame.symbol.as_ref().map(|symbol| SymbolSource::from(symbol.source())),
            language: frame.symbol.as_ref().map(|symbol| SymbolLanguage::from(symbol.language())),
            location: frame.location.as_ref().map(FrameLocation::from),
            status: FrameStatus::from(frame.status),
            origin: FrameOrigin::from(frame.origin()),
            selected,
        }
    }
}
