//! Variable snapshot capture, depth-1 field diffing, and shadowing disambiguation
//! (ADR 0004).

use std::collections::{HashMap, HashSet};

use ferros_core::session::{FrameKey, Session};
use ferros_core::symbols::ImageId;
use ferros_core::values::{ChildKind, FormatOptions, ValueChildren, Variable};

use super::{DeltaChange, MAX_DIFF_FIELDS, StopDelta};
use crate::inspect::{RenderedValue, ValueOrigin};

/// Identity of one variable declaration within a [`FrameKey`] (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct VariableKey
{
    pub(super) name: String,
    pub(super) image_id: ImageId,
    pub(super) die_offset: u64,
}

impl VariableKey
{
    fn from_variable(variable: &Variable) -> Self
    {
        Self {
            name: variable.name.clone(),
            image_id: variable.image_id,
            die_offset: variable.die_offset(),
        }
    }
}

/// Cached rendered summary (and optional depth-1 fields) for one variable at a stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VariableSnapshot
{
    pub(super) key: VariableKey,
    pub(super) summary: String,
    pub(super) variant_prefix: String,
    pub(super) fields: Option<Vec<(String, String)>>,
}

/// One depth-1 field captured for the current stop.
#[derive(Debug, Clone)]
pub(super) struct FieldCapture
{
    pub(super) name: String,
    pub(super) summary: String,
    pub(super) children: Option<ValueChildren>,
}

/// Full capture of one variable at the current stop, used both to compute the delta
/// against a previous snapshot and to record the new snapshot.
#[derive(Debug, Clone)]
pub(super) struct VariableCapture
{
    pub(super) key: VariableKey,
    pub(super) rendered: RenderedValue,
    pub(super) variant_prefix: String,
    pub(super) fields: Option<Vec<FieldCapture>>,
}

impl VariableCapture
{
    pub(super) fn to_snapshot(&self) -> VariableSnapshot
    {
        VariableSnapshot {
            key: self.key.clone(),
            summary: self.rendered.text.clone(),
            variant_prefix: self.variant_prefix.clone(),
            fields: self.fields.as_ref().map(|fields| {
                fields
                    .iter()
                    .map(|field| (field.name.clone(), field.summary.clone()))
                    .collect()
            }),
        }
    }
}

/// Cached snapshot of one logical frame at a stop.
#[derive(Debug, Clone)]
pub(super) struct FrameSnapshot
{
    pub(super) key: FrameKey,
    pub(super) stop_generation: u64,
    pub(super) source_file: Option<String>,
    pub(super) variables: Vec<VariableSnapshot>,
    pub(super) mutated: bool,
}

/// Render `variable` and, when it is a `ChildKind::Fields` composite with at most
/// [`MAX_DIFF_FIELDS`] fields, capture its depth-1 field summaries and fresh handles.
pub(super) fn capture_variable(session: &mut Session, variable: Variable, format: FormatOptions) -> VariableCapture
{
    let key = VariableKey::from_variable(&variable);
    let origin = ValueOrigin::frame(&variable);
    let rendered = RenderedValue::variable(session, variable, origin, format);
    let variant_prefix = summary_variant_prefix(&rendered.text);
    let fields = rendered
        .children
        .filter(|children| children.kind == ChildKind::Fields && children.count <= MAX_DIFF_FIELDS as u64)
        .and_then(|children| {
            let count = usize::try_from(children.count).ok()?;
            let nodes = session.expand_value(children.handle, 0, count).ok()?;
            Some(
                nodes
                    .into_iter()
                    .map(|node| FieldCapture {
                        name: node.name,
                        summary: node.summary,
                        children: node.children,
                    })
                    .collect(),
            )
        });
    VariableCapture {
        key,
        rendered,
        variant_prefix,
        fields,
    }
}

/// Leading struct/variant name before `{` or `(` in a formatted summary, used to detect
/// active enum variant changes (for example `Ok(...)` vs `Err(...)` or
/// `Msg::Move { ... }` vs `Msg::Resize { ... }`).
pub(super) fn summary_variant_prefix(summary: &str) -> String
{
    summary.split(['{', '(']).next().unwrap_or(summary).trim().to_owned()
}

/// Compute the [`StopDelta`] between `prev` and `curr`, disambiguating shadowed variable
/// names with `#<n>` in outer-to-inner scope order and performing depth-1 field diffing
/// where eligible (ADR 0004).
pub(super) fn diff_frame(prev: &FrameSnapshot, curr: &[VariableCapture], source_file: Option<&str>) -> StopDelta
{
    let display_names = assign_display_names(&prev.variables, curr);
    let prev_by_key: HashMap<&VariableKey, &VariableSnapshot> = prev.variables.iter().map(|var| (&var.key, var)).collect();
    let curr_keys: HashSet<&VariableKey> = curr.iter().map(|var| &var.key).collect();

    let mut changed = Vec::new();
    let mut new = Vec::new();
    let mut same = Vec::new();

    for var in curr {
        let display_name = display_names.get(&var.key).cloned().unwrap_or_else(|| var.key.name.clone());
        let Some(old) = prev_by_key.get(&var.key) else {
            let mut rendered = var.rendered.clone();
            rendered.name = display_name;
            new.push(rendered);
            continue;
        };
        if old.summary == var.rendered.text {
            same.push(display_name);
            continue;
        }
        if !push_depth1_field_changes(&display_name, old, var, &mut changed) {
            changed.push(DeltaChange {
                path: display_name,
                old: old.summary.clone(),
                new: var.rendered.text.clone(),
                children: var.rendered.children,
            });
        }
    }

    let mut gone = Vec::new();
    for old in &prev.variables {
        if !curr_keys.contains(&old.key) {
            let display_name = display_names.get(&old.key).cloned().unwrap_or_else(|| old.key.name.clone());
            gone.push(display_name);
        }
    }

    let same_file = prev.source_file.is_some() && prev.source_file.as_deref() == source_file;
    StopDelta {
        base: prev.stop_generation,
        same_file,
        changed,
        new,
        gone,
        same,
    }
}

/// Attempt depth-1 field diffing for `var` against `old`. Returns `true` when at least
/// one field change was emitted; `false` tells the caller to fall back to reporting the
/// changed parent with its handle.
fn push_depth1_field_changes(
    display_name: &str,
    old: &VariableSnapshot,
    curr: &VariableCapture,
    out: &mut Vec<DeltaChange>,
) -> bool
{
    let (Some(old_fields), Some(new_fields)) = (&old.fields, &curr.fields) else {
        return false;
    };
    if old.variant_prefix != curr.variant_prefix || old_fields.len() != new_fields.len() {
        return false;
    }
    if !old_fields
        .iter()
        .zip(new_fields)
        .all(|((old_name, _), new_field)| old_name == &new_field.name)
    {
        return false;
    }
    let before = out.len();
    for ((_, old_summary), new_field) in old_fields.iter().zip(new_fields) {
        if old_summary != &new_field.summary {
            out.push(DeltaChange {
                path: format!("{display_name}.{}", new_field.name),
                old: old_summary.clone(),
                new: new_field.summary.clone(),
                children: new_field.children,
            });
        }
    }
    out.len() > before
}

/// Assign deterministic display names across `prev` and `curr`: unshadowed names render
/// bare, while distinct `VariableKey`s sharing a source `name` get `#1`, `#2`, ... in
/// outer-to-inner scope order (ADR 0004).
fn assign_display_names(prev: &[VariableSnapshot], curr: &[VariableCapture]) -> HashMap<VariableKey, String>
{
    let mut by_name: HashMap<&str, Vec<&VariableKey>> = HashMap::new();
    for key in prev.iter().map(|var| &var.key).chain(curr.iter().map(|var| &var.key)) {
        let keys = by_name.entry(key.name.as_str()).or_default();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut names = HashMap::new();
    for (name, keys) in by_name {
        if keys.len() == 1 {
            names.insert(keys[0].clone(), name.to_owned());
        } else {
            for (index, key) in keys.into_iter().enumerate() {
                names.insert(key.clone(), format!("{name}#{}", index + 1));
            }
        }
    }
    names
}
