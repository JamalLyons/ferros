//! Watch expressions (`docs/design/tui.md`, Tier 2 "Watch expressions"): paths the user
//! keeps on screen at every stop, in a Watch section at the top of Variables.
//!
//! - **The list is the UI's.** [`Watches`] lives in the [`Model`](super::state::Model) and is
//!   kept by expression across stops and relaunches. `:display <path>` and `w` on a Variables
//!   row add one, `:undisplay <n>` removes the `n`th. Every change sends the whole list to the
//!   driver ([`Cmd::SetWatches`](super::msg::Cmd::SetWatches)).
//! - **The driver evaluates.** It keeps its copy of the list and evaluates every watch with
//!   `EvaluateNode` in the selected frame: in each stop snapshot (stamped with the stop), after
//!   another frame is selected, and when the list changes at a stop
//!   ([`Update::Watches`](super::msg::Update::Watches)).
//! - **A failed watch is a row, not a failure.** A path that does not parse, names nothing, or
//!   cannot be read becomes a [`WatchValue`] with its error, shown in the dim role; the snapshot
//!   and the other watches are read as usual.
//!
//! Each watch's row is a [`ValueNode`] named by the expression as typed, so the value tree
//! opens it (and its children, by path) like a local.

use std::fmt::Write as _;

use ferros_controller::ValueNode;

/// What a watch's row shows before its first evaluation.
pub const PENDING: &str = "(evaluated at the next stop)";

/// One watch evaluated by the driver: its expression and its value, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchValue
{
    /// The expression, as the list holds it.
    pub expr: String,
    /// Its value's node, or the error to show.
    pub value: Result<ValueNode, String>,
}

/// The watch list and the last values read for it.
#[derive(Debug, Default)]
pub struct Watches
{
    /// One root per watch, in the order added, named by the expression.
    nodes: Vec<ValueNode>,
}

/// A row for `expr` that has no value: `message` in the dim role.
fn unavailable(expr: &str, message: &str) -> ValueNode
{
    ValueNode {
        name: expr.to_owned(),
        type_name: None,
        summary: message.to_owned(),
        unavailable: Some(message.to_owned()),
        address: None,
        data_address: None,
        children: None,
    }
}

impl Watches
{
    /// The rows: one per watch, in order.
    #[must_use]
    pub fn nodes(&self) -> &[ValueNode]
    {
        &self.nodes
    }

    /// The expressions, in order.
    #[must_use]
    pub fn exprs(&self) -> Vec<String>
    {
        self.nodes.iter().map(|node| node.name.clone()).collect()
    }

    /// Add `expr` (trimmed) at the end. Returns `false` when it is blank or already watched.
    pub fn add(&mut self, expr: &str) -> bool
    {
        let expr = expr.trim();
        if expr.is_empty() || self.nodes.iter().any(|node| node.name == expr) {
            return false;
        }
        self.nodes.push(unavailable(expr, PENDING));
        true
    }

    /// Remove the `n`th watch (1-based); returns its expression.
    pub fn remove(&mut self, n: usize) -> Option<String>
    {
        let index = n.checked_sub(1).filter(|&index| index < self.nodes.len())?;
        Some(self.nodes.remove(index).name)
    }

    /// Take values the driver read: each replaces the row of its expression. A value for an
    /// expression no longer watched is dropped. Returns whether a row changed.
    pub fn read(&mut self, values: Vec<WatchValue>) -> bool
    {
        let mut changed = false;
        for WatchValue { expr, value } in values {
            let Some(row) = self.nodes.iter_mut().find(|node| node.name == expr) else {
                continue;
            };
            let node = match value {
                Ok(mut node) => {
                    // The row keeps the expression as typed, so paths under it stay the user's.
                    node.name.clone_from(&expr);
                    node
                }
                Err(error) => unavailable(&expr, &error),
            };
            changed |= *row != node;
            *row = node;
        }
        changed
    }

    /// The Console text of `:display` with no argument: each watch, numbered as `:undisplay`
    /// takes it, with its value.
    #[must_use]
    pub fn listing(&self) -> String
    {
        if self.nodes.is_empty() {
            return "no watch expressions (add one with `display <path>`)\n".to_owned();
        }
        let mut text = String::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let _ = writeln!(text, "{}: {} = {}", index + 1, node.name, node.summary);
        }
        text
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn value(expr: &str, name: &str, summary: &str) -> WatchValue
    {
        WatchValue {
            expr: expr.to_owned(),
            value: Ok(ValueNode {
                name: name.to_owned(),
                type_name: Some("u64".to_owned()),
                summary: summary.to_owned(),
                unavailable: None,
                address: None,
                data_address: None,
                children: None,
            }),
        }
    }

    #[test]
    fn a_watch_is_added_once_and_waits_for_its_first_value()
    {
        let mut watches = Watches::default();
        assert!(watches.add(" counter "));
        assert!(!watches.add("counter"), "already watched");
        assert!(!watches.add("  "), "blank");
        assert_eq!(watches.exprs(), ["counter"]);
        assert_eq!(watches.nodes()[0].summary, PENDING);
        assert!(watches.nodes()[0].unavailable.is_some(), "a pending row is dim");
    }

    #[test]
    fn values_replace_rows_by_expression_and_keep_its_text()
    {
        let mut watches = Watches::default();
        watches.add("counter");
        watches.add("(*boxed).0");
        let changed = watches.read(vec![
            value("(*boxed).0", "(*boxed).0", "7"),
            value("counter", "counter", "3"),
            value("gone", "gone", "1"),
        ]);
        assert!(changed);
        assert_eq!(watches.nodes()[0].summary, "3");
        assert_eq!(watches.nodes()[1].summary, "7");
        assert_eq!(watches.exprs(), ["counter", "(*boxed).0"], "a value for no watch is dropped");
        assert!(!watches.read(vec![value("counter", "counter", "3")]), "same value");

        // The engine may name the value its own way; the row keeps the expression.
        watches.read(vec![value("counter", "main::counter", "4")]);
        assert_eq!(watches.nodes()[0].name, "counter");
    }

    #[test]
    fn an_error_is_a_dim_row_and_the_others_are_read()
    {
        let mut watches = Watches::default();
        watches.add("nothing");
        watches.add("counter");
        watches.read(vec![
            WatchValue {
                expr: "nothing".to_owned(),
                value: Err("no variable 'nothing' in this frame".to_owned()),
            },
            value("counter", "counter", "1"),
        ]);
        let failed = &watches.nodes()[0];
        assert_eq!(failed.summary, "no variable 'nothing' in this frame");
        assert!(failed.unavailable.is_some());
        assert_eq!(watches.nodes()[1].summary, "1");
    }

    #[test]
    fn unwatch_takes_a_one_based_number()
    {
        let mut watches = Watches::default();
        watches.add("a");
        watches.add("b");
        assert_eq!(watches.remove(0), None);
        assert_eq!(watches.remove(3), None);
        assert_eq!(watches.remove(1).as_deref(), Some("a"));
        assert_eq!(watches.exprs(), ["b"]);
        assert_eq!(watches.listing(), format!("1: b = {PENDING}\n"));
    }
}
