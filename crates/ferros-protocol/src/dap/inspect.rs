//! Inspection types: the arguments and response bodies of `stackTrace`, `scopes`,
//! `variables` and `evaluate`.
//!
//! Frame ids and `variablesReference`s are the adapter's stop-scoped handles; a
//! `variablesReference` of `0` means the value has no children.

use serde::{Deserialize, Serialize};

use super::breakpoints::Source;

/// `stackTrace` arguments: which thread, and which slice of its frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTraceArguments
{
    /// The thread (a DAP thread id).
    pub thread_id: i64,
    /// Index of the first frame returned; `0` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_frame: Option<i64>,
    /// Most frames returned; absent or `0` returns every frame from `start_frame`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<i64>,
}

/// How a client should show a stack frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StackFramePresentationHint
{
    /// An ordinary frame.
    Normal,
    /// A frame the client may de-emphasize (no symbol, or standard-library code).
    Subtle,
}

/// One frame of a `stackTrace` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackFrame
{
    /// The adapter's id for the frame, valid until the program resumes.
    pub id: i64,
    /// The function's name (`??` when unknown); an inlined frame's ends in ` [inlined]`.
    pub name: String,
    /// The source file, when the frame has a source location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// The 1-based line, or `0` without a source location.
    pub line: i64,
    /// The 1-based column, or `0` when unknown.
    pub column: i64,
    /// The frame's pc, as `0x`-prefixed hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_pointer_reference: Option<String>,
    /// How to show the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_hint: Option<StackFramePresentationHint>,
}

/// Body of the `stackTrace` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTraceResponseBody
{
    /// The frames asked for, innermost first.
    pub stack_frames: Vec<StackFrame>,
    /// How many frames the thread has, when the unwind finished short of the
    /// adapter's frame cap. Omitted when the unwind filled that cap, so a client
    /// keeps requesting frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_frames: Option<i64>,
}

/// `scopes` arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopesArguments
{
    /// A frame id from the current stop's `stackTrace`.
    pub frame_id: i64,
}

/// One scope of a frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope
{
    /// Its name in the client's UI (`Locals`, `Statics`, `Registers`).
    pub name: String,
    /// `locals` or `registers`, when it is one of those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_hint: Option<String>,
    /// The handle to pass to `variables`.
    pub variables_reference: i64,
    /// How many named variables it has, when known, so a client can page through them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_variables: Option<i64>,
    /// Reading it may be slow, so the client should ask only when it is opened.
    pub expensive: bool,
}

/// Body of the `scopes` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopesResponseBody
{
    /// The frame's scopes.
    pub scopes: Vec<Scope>,
}

/// Which children `variables` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VariablesFilter
{
    /// Only elements (`[n]`) and entries.
    Indexed,
    /// Only named children (fields, a pointee, a scope's variables).
    Named,
}

/// `variables` arguments: the children of one handle, a page at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariablesArguments
{
    /// A scope's or a variable's `variablesReference`.
    pub variables_reference: i64,
    /// Only indexed or only named children; both when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<VariablesFilter>,
    /// Index of the first child returned; `0` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    /// Most children returned; absent or `0` returns every child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
}

/// One value in a `variables` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Variable
{
    /// Its name: a variable's, a field's, `[n]` for an element, a map key, or `*`.
    pub name: String,
    /// Its text, as `print` renders it.
    pub value: String,
    /// Its type name, when known.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// The handle of its children, or `0` for a leaf.
    pub variables_reference: i64,
    /// How many named children it has, when they are named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_variables: Option<i64>,
    /// How many indexed children it has, when they are indexed (elements and entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_variables: Option<i64>,
}

/// Body of the `variables` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariablesResponseBody
{
    /// The page of children asked for.
    pub variables: Vec<Variable>,
}

/// `evaluate` arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateArguments
{
    /// A value path (`name`, `name.field`, `name[2]`, `*name`), as `print` takes it.
    pub expression: String,
    /// The frame to evaluate in; the selected frame when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<i64>,
    /// Where the client asks from (`hover`, `watch`, `repl`, ...); every context
    /// evaluates the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// Body of the `evaluate` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResponseBody
{
    /// The value's text.
    pub result: String,
    /// Its type name, when known.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// The handle of its children, or `0` for a leaf.
    pub variables_reference: i64,
    /// How many named children it has, when they are named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_variables: Option<i64>,
    /// How many indexed children it has, when they are indexed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_variables: Option<i64>,
}
