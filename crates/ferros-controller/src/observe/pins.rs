//! Pinned path expressions (`pin <path>`): stored per controller and evaluated at every
//! stop regardless of whether their value changed.

use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::Session;
use ferros_core::values::{FormatOptions, Path, ValueChildren};

use crate::inspect::{self, Evaluation};

/// Unique identifier of a pinned expression (`pin <path>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PinId(u64);

impl PinId
{
    /// Wrap a raw `u64` pin id.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// The underlying 1-based numeric id.
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

/// One pinned path expression (`pin <path>`) reported at every stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin
{
    /// The pin's id (1-based).
    pub id: PinId,
    /// The canonical path expression.
    pub path: Path,
}

/// One pinned expression evaluated at the current stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedValue
{
    /// The pin's id.
    pub id: PinId,
    /// The canonical path string.
    pub path: String,
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// The rendered value, or `<unavailable: reason>` when not in scope or unreadable.
    pub text: String,
    /// Why the expression could not be evaluated or read, if any.
    pub unavailable: Option<String>,
    /// Lazy child-expansion handle and count, or `None` for a leaf.
    pub children: Option<ValueChildren>,
}

/// Ordered list of active pins for a controller session.
pub(super) struct PinTable
{
    next_id: u64,
    pins: Vec<Pin>,
}

impl PinTable
{
    pub(super) fn new() -> Self
    {
        Self {
            next_id: 1,
            pins: Vec::new(),
        }
    }

    /// Pin `path`; idempotent by canonical path string.
    pub(super) fn add(&mut self, path: Path) -> Pin
    {
        let canonical = path.to_string();
        if let Some(existing) = self.pins.iter().find(|pin| pin.path.to_string() == canonical) {
            return existing.clone();
        }
        let id = PinId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let pin = Pin { id, path };
        self.pins.push(pin.clone());
        pin
    }

    /// Remove a pin by id.
    pub(super) fn remove_by_id(&mut self, id: PinId) -> Result<Pin>
    {
        let pos = self
            .pins
            .iter()
            .position(|pin| pin.id == id)
            .ok_or_else(|| DebuggerError::InvalidArgument(format!("no pin with id {}", id.raw())))?;
        Ok(self.pins.remove(pos))
    }

    /// Remove a pin by canonical path string.
    pub(super) fn remove_by_path(&mut self, path: &str) -> Result<Pin>
    {
        let canonical = Path::parse(path).map_or_else(|_| path.trim().to_owned(), |parsed| parsed.to_string());
        let pos = self
            .pins
            .iter()
            .position(|pin| pin.path.to_string() == canonical)
            .ok_or_else(|| DebuggerError::InvalidArgument(format!("no pin for path '{canonical}'")))?;
        Ok(self.pins.remove(pos))
    }

    /// Every active pin, in id order.
    pub(super) fn list(&self) -> Vec<Pin>
    {
        self.pins.clone()
    }

    /// Evaluate every active pin against the selected frame. Returns an empty list
    /// immediately when no pins are configured.
    pub(super) fn evaluate(&self, session: &mut Session, format: FormatOptions) -> Vec<PinnedValue>
    {
        if self.pins.is_empty() {
            return Vec::new();
        }
        let mut results = Vec::with_capacity(self.pins.len());
        for pin in &self.pins {
            let path = pin.path.to_string();
            let value = match inspect::evaluate(session, &pin.path, format) {
                Ok(Evaluation::Value(rendered)) => PinnedValue {
                    id: pin.id,
                    path,
                    type_name: rendered.type_name,
                    text: rendered.text,
                    unavailable: rendered.unavailable,
                    children: rendered.children,
                },
                Ok(Evaluation::NotFound) => {
                    let reason = inspect::selected_no_variable_info(session)
                        .map_or_else(|| "not in scope".to_owned(), |missing| missing.to_string());
                    unavailable_pin(pin.id, path, reason)
                }
                Ok(Evaluation::Invalid(error)) => unavailable_pin(pin.id, path, error.to_string()),
                Err(error) => unavailable_pin(pin.id, path, error.to_string()),
            };
            results.push(value);
        }
        results
    }
}

fn unavailable_pin(id: PinId, path: String, reason: String) -> PinnedValue
{
    PinnedValue {
        id,
        path,
        type_name: None,
        text: format!("<unavailable: {reason}>"),
        unavailable: Some(reason),
        children: None,
    }
}
