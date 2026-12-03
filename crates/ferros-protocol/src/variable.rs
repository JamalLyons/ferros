//! The `variable` object: a named value rendered as text.
//!
//! [`Variable::from`] builds one from the controller's
//! [`RenderedValue`]. Fields the controller does not report yet (the lazy
//! `children_handle`, `older_release_note`) stay `null` until the value-tree work fills
//! them; they are in the contract already so adding them later does not change `version`.

use ferros_core::controller::{RenderedValue, ValueOrigin};
use serde::{Deserialize, Serialize};

use crate::hex::HexAddress;

/// Where a variable is declared (`scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableScope
{
    /// A formal parameter of the frame's function.
    Argument,
    /// A local of the frame.
    Local,
    /// A static of the program.
    Static,
}

/// A named value (`variable`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable
{
    /// Variable name, field or index label, or qualified static name.
    pub name: String,
    /// Type name, when known.
    pub type_name: Option<String>,
    /// The rendered value (or `<unavailable: reason>`).
    pub value: String,
    /// `false` when the value could not be read.
    pub available: bool,
    /// Why the value could not be read.
    pub unavailable_reason: Option<String>,
    /// The value's runtime address, when it lives in memory.
    pub address: Option<HexAddress>,
    /// Where it is declared; `null` for child nodes.
    pub scope: Option<VariableScope>,
    /// Stop-scoped handle that expands its children; `null` for leaves.
    pub children_handle: Option<u64>,
    /// `true` when expanding `children_handle` yields children.
    pub has_children: bool,
    /// Set when a standard-library type came from an unsupported older compiler release.
    ///
    /// Always `null` for now: the controller renders the note only inside `value` (as
    /// `<Rust X std layout: ...>` after the raw fields, possibly on a nested field) and
    /// does not report it separately. The value-tree work fills it per node.
    pub older_release_note: Option<String>,
}

/// The reason inside a `<unavailable: reason>` rendering, when `text` is one.
fn unavailable_reason(text: &str) -> Option<&str>
{
    text.strip_prefix("<unavailable: ")?.strip_suffix('>')
}

impl From<&RenderedValue> for Variable
{
    fn from(value: &RenderedValue) -> Self
    {
        let reason = unavailable_reason(&value.text).map(str::to_owned);
        let (scope, address) = match &value.origin {
            ValueOrigin::Argument { address } => (VariableScope::Argument, address.map(HexAddress::from)),
            ValueOrigin::Local { address } => (VariableScope::Local, address.map(HexAddress::from)),
            ValueOrigin::Static { address, .. } => (VariableScope::Static, address.map(HexAddress::from)),
        };
        Self {
            name: value.name.clone(),
            type_name: value.type_name.clone(),
            value: value.text.clone(),
            available: reason.is_none(),
            unavailable_reason: reason,
            address,
            scope: Some(scope),
            children_handle: None,
            has_children: false,
            older_release_note: None,
        }
    }
}

impl From<RenderedValue> for Variable
{
    fn from(value: RenderedValue) -> Self
    {
        Self::from(&value)
    }
}
