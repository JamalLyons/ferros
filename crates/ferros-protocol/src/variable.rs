//! The `variable` object: a named value rendered as text.
//!
//! [`Variable::from`] builds one from the controller's [`RenderedValue`] without a
//! wire handle; front ends attach a stop-scoped handle with
//! [`Variable::with_children_handle`] or build child nodes with [`Variable::from_node`].

use ferros_controller::{RenderedValue, ValueNode, ValueOrigin};
use serde::{Deserialize, Serialize};

use crate::hex::HexAddress;

/// Where a variable is declared (`scope`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableScope
{
    /// A formal parameter of the frame's function.
    Argument,
    /// A local of the frame.
    Local,
    /// A static of the program.
    Static,
    /// A value this build does not know, as received ([`open`](crate::open)).
    #[serde(untagged)]
    Unrecognized(String),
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
    /// Where it is declared; `null` for child nodes and projected paths.
    pub scope: Option<VariableScope>,
    /// Stop-scoped handle that expands its children; `null` for leaves.
    pub children_handle: Option<u64>,
    /// `true` when expanding `children_handle` yields children.
    pub has_children: bool,
}

impl Variable
{
    /// Attach a stop-scoped `children_handle` (and set `has_children` accordingly).
    #[must_use]
    pub fn with_children_handle(mut self, handle: Option<u64>) -> Self
    {
        self.children_handle = handle;
        self.has_children = handle.is_some();
        self
    }

    /// Build a child variable from a value-tree [`ValueNode`] and its wire handle, if any.
    /// `available` and `unavailable_reason` come from [`ValueNode::unavailable`].
    #[must_use]
    pub fn from_node(node: &ValueNode, children_handle: Option<u64>) -> Self
    {
        Self {
            name: node.name.clone(),
            type_name: node.type_name.clone(),
            value: node.summary.clone(),
            available: node.unavailable.is_none(),
            unavailable_reason: node.unavailable.clone(),
            address: node.address.map(HexAddress::from),
            scope: None,
            children_handle,
            has_children: children_handle.is_some(),
        }
    }
}

impl From<&RenderedValue> for Variable
{
    fn from(value: &RenderedValue) -> Self
    {
        let reason = value.unavailable.clone();
        let (scope, address) = match &value.origin {
            ValueOrigin::Argument { address } => (Some(VariableScope::Argument), address.map(HexAddress::from)),
            ValueOrigin::Local { address } => (Some(VariableScope::Local), address.map(HexAddress::from)),
            ValueOrigin::Static { address, .. } => (Some(VariableScope::Static), address.map(HexAddress::from)),
            ValueOrigin::Projected { address, .. } => (None, address.map(HexAddress::from)),
        };
        Self {
            name: value.name.clone(),
            type_name: value.type_name.clone(),
            value: value.text.clone(),
            available: reason.is_none(),
            unavailable_reason: reason,
            address,
            scope,
            children_handle: None,
            has_children: false,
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
