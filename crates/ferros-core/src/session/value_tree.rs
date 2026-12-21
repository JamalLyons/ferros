//! Value trees through a stopped session: nodes for variables, statics and paths,
//! handles that expand a node's children a page at a time, and read-only queries over a
//! value (`values/query`), whose result nodes carry handles too.
//!
//! The session keeps what each [`ValueHandle`] names (the image, the value's place and the
//! format options) in a table for the current stop, which a stop the backend reports
//! (`stop_generation`) ends. A handle from an earlier stop, from before a memory or
//! register write, or used while the target runs, is an error. The table is emptied when
//! the backend reports a stop, when target memory or registers are written, and when the
//! process ends (`clear_process`).
//! A variable's handle keeps the bytes its node was made from; values behind it are read
//! when expanded.

use std::cell::OnceCell;
use std::sync::Arc;

use super::Session;
use super::variables::{memory_address, variable_storage};
use crate::error::{DebuggerError, Result};
use crate::symbols::BinaryImage;
use crate::values::format::{FormatOptions, format_raw};
use crate::values::location::Unavailable;
use crate::values::path::{Path, PathError, Place, evaluate};
use crate::values::query::{self, Output, Query, QueryError, QueryOptions, QueryOutput, QueryValue, VariantCount};
use crate::values::scope::Variable;
use crate::values::tree::{self, Described, ValueChildren, ValueHandle, ValueNode};
use crate::values::types::DieOffset;

/// The values the current stop's handles name.
#[derive(Default)]
pub(super) struct Handles
{
    stop_generation: u64,
    generation: u64,
    entries: Vec<HandleEntry>,
}

impl Handles
{
    /// Drop every entry, releasing the images and bytes they hold, and advance the handle
    /// generation so previously issued handles remain stale even after new handles are
    /// created within the same stop.
    pub(super) fn clear(&mut self)
    {
        self.generation = self.generation.wrapping_add(1);
        self.entries = Vec::new();
    }

    /// The generation of handles issued in the stop numbered `stop_generation`, first
    /// emptying the table when it still holds an earlier stop's handles.
    pub(super) fn current(&mut self, stop_generation: u64) -> u64
    {
        if self.stop_generation != stop_generation {
            self.stop_generation = stop_generation;
            self.generation = self.generation.wrapping_add(1);
            self.entries.clear();
        }
        self.generation
    }

    /// Whether `generation`, from [`Self::current`], still names the stop numbered
    /// `stop_generation`, with no memory or register write since.
    pub(super) fn is_current(&self, generation: u64, stop_generation: u64) -> bool
    {
        self.stop_generation == stop_generation && self.generation == generation
    }
}

struct HandleEntry
{
    image: Arc<BinaryImage>,
    place: Place,
    options: FormatOptions,
}

impl Session
{
    /// A tree node for a variable from the current stop: its name, type name and summary,
    /// which is the text [`Self::format_variable`] renders with the same options, and its
    /// children's handle when it has any (see `values/tree.rs`).
    ///
    /// # Errors
    ///
    /// A state error unless stopped.
    pub fn variable_node(&mut self, variable: &Variable, options: FormatOptions) -> Result<ValueNode>
    {
        self.require_stopped()?;
        let images_current = OnceCell::new();
        let leaf = |session: &mut Self| {
            let formatted = session.format_variable_with_images(variable, options, &images_current);
            Ok(ValueNode {
                name: variable.name.clone(),
                type_name: formatted.type_name,
                summary: formatted.text,
                unavailable: formatted.unavailable,
                address: memory_address(variable),
                data_address: None,
                children: None,
            })
        };
        let Some((image, ty)) = self.variable_type(variable) else {
            return leaf(self);
        };
        let Ok(storage) = variable_storage(variable) else {
            return leaf(self);
        };
        let place = Place { ty, storage };
        let Some(mut described) = self.with_formatter(&image, options, &images_current, |formatter| {
            tree::describe(variable.name.clone(), place, formatter)
        }) else {
            return leaf(self);
        };
        if described.type_name.is_none() {
            described.type_name.clone_from(&variable.type_name);
        }
        Ok(self.node(&image, options, described))
    }

    /// A tree node for the main executable's static named `name`, as
    /// [`Self::static_variable`] finds it. `Ok(None)` when no static has that name.
    ///
    /// # Errors
    ///
    /// As for [`Self::static_variable`].
    pub fn static_node(&mut self, name: &str, options: FormatOptions) -> Result<Option<ValueNode>>
    {
        let Some(found) = self.static_variable(name)? else {
            return Ok(None);
        };
        self.variable_node(&found.variable, options).map(Some)
    }

    /// A tree node for the value `path` selects from `root`, the variable named by
    /// [`Path::root`]. The node is named by the path and its summary is the text
    /// [`Self::format_path`] renders.
    ///
    /// # Errors
    ///
    /// As for [`Self::format_path`], and a [`PathError`] for the whole path unless stopped.
    pub fn path_node(
        &mut self,
        root: &Variable,
        path: &Path,
        options: FormatOptions,
    ) -> std::result::Result<ValueNode, PathError>
    {
        self.require_stopped()
            .map_err(|error| PathError::root(path, error.to_string()))?;
        if path.is_variable() {
            return self
                .variable_node(root, options)
                .map_err(|error| PathError::root(path, error.to_string()));
        }
        let (image, place) = self.evaluate_path(root, path)?;
        let place_address = tree::address(&place);
        let name = path.to_string();
        let described = self
            .with_formatter(&image, options, &OnceCell::new(), |formatter| {
                tree::describe(name.clone(), place, formatter)
            })
            .unwrap_or_else(|| Described {
                name,
                type_name: None,
                summary: format_raw(Err(&Unavailable::SizeUnknown)),
                unavailable: Some(Unavailable::SizeUnknown.to_string()),
                address: place_address,
                data_address: None,
                children: None,
            });
        Ok(self.node(&image, options, described))
    }

    /// Children `start..start + count` of the value `handle` names, fewer past the end and
    /// at most [`tree::MAX_PAGE`]. Each child is a node with its own handle when it has
    /// children; summaries use the options the parent node was made with.
    ///
    /// # Errors
    ///
    /// A state error unless stopped; [`DebuggerError::StaleHandle`] for a handle from
    /// an earlier stop or invalidated by a memory or register write;
    /// [`DebuggerError::InvalidArgument`] when the children cannot be listed, such as a
    /// map whose table or a list whose links cannot be read.
    pub fn expand_value(&mut self, handle: ValueHandle, start: u64, count: usize) -> Result<Vec<ValueNode>>
    {
        self.require_stopped()?;
        if !self.value_handles.is_current(handle.generation, self.stop_generation) {
            return Err(DebuggerError::StaleHandle);
        }
        let entry = usize::try_from(handle.index)
            .ok()
            .and_then(|index| self.value_handles.entries.get(index))
            .ok_or(DebuggerError::StaleHandle)?;
        let (image, place, options) = (Arc::clone(&entry.image), entry.place.clone(), entry.options);
        let described = self
            .with_formatter(&image, options, &OnceCell::new(), |formatter| {
                let Some(children) = tree::children(&place, formatter) else {
                    return Ok(Vec::new());
                };
                let page = tree::page(children, start, count, formatter)?;
                Ok(page
                    .into_iter()
                    .map(|child| tree::describe(child.name, child.place, formatter))
                    .collect::<Vec<_>>())
            })
            .unwrap_or_else(|| Ok(Vec::new()))
            .map_err(|reason: String| DebuggerError::InvalidArgument(format!("cannot expand value: {reason}")))?;
        Ok(described
            .into_iter()
            .map(|described| self.node(&image, options, described))
            .collect())
    }

    /// Run `query` over the value its path selects from `root`, the variable named by
    /// [`Path::root`] of [`Query::path`]. The walk only reads target memory, never calls a
    /// target function, and stops at [`QueryOptions::budget`] with the result so far and a
    /// cursor (see `values/query`). Result nodes carry handles for
    /// [`Self::expand_value`], and summaries use [`QueryOptions::format`].
    ///
    /// # Errors
    ///
    /// A [`QueryError`] unless stopped, when the path cannot be evaluated, or when the
    /// value has no elements for a stage to walk.
    pub fn query(
        &mut self,
        root: &Variable,
        query: &Query,
        options: QueryOptions,
    ) -> std::result::Result<QueryOutput, QueryError>
    {
        self.require_stopped().map_err(|error| QueryError::new(error.to_string()))?;
        let path = query.path();
        let path_error = |error: PathError| QueryError::new(error.to_string());
        let (image, place) = if path.is_variable() {
            let unknown = || QueryError::new(format!("`{path}`: type unknown"));
            let (image, ty) = self.variable_type(root).ok_or_else(unknown)?;
            let storage = variable_storage(root).map_err(|reason| QueryError::new(format!("`{path}`: {reason}")))?;
            (image, Place { ty, storage })
        } else {
            self.evaluate_path(root, path).map_err(path_error)?
        };
        let types = Arc::clone(
            image
                .type_table()
                .map_err(|_| QueryError::new(format!("`{path}`: type unknown")))?,
        );
        let outcome = self
            .with_formatter(&image, options.format, &OnceCell::new(), |formatter| {
                query::run(query, place, &types, &options, formatter)
            })
            .unwrap_or_else(|| Err(QueryError::new(format!("`{path}`: type unknown"))))?;
        let mut node = |described| self.node(&image, options.format, described);
        let value = match outcome.value {
            Output::Root(described) => QueryValue::Node(node(described)),
            Output::Count(count) => QueryValue::Count(count),
            Output::Keys(keys) => QueryValue::Keys(keys),
            Output::Items(items) => QueryValue::Nodes(items.into_iter().map(&mut node).collect()),
            Output::Extreme(best) => QueryValue::Extreme(best.map(node)),
            Output::Variants(counts, other) => QueryValue::Variants {
                counts: counts.into_iter().map(|(name, count)| VariantCount { name, count }).collect(),
                other,
            },
        };
        Ok(QueryOutput {
            value,
            visited: outcome.visited,
            total: outcome.total,
            budget_exceeded: outcome.exceeded,
            skipped: outcome.skipped,
            first_error: outcome.first_error,
            incomplete: outcome.incomplete,
        })
    }

    /// The image and type of `variable`, when its debug information describes one.
    pub(super) fn variable_type(&self, variable: &Variable) -> Option<(Arc<BinaryImage>, crate::values::types::TypeId)>
    {
        let image = self.symbols.image_by_id(variable.image_id)?;
        let ty = variable
            .type_offset
            .and_then(|offset| image.types().ok()?.type_at(DieOffset(offset.0 as u64)))?;
        Some((image, ty))
    }

    /// Evaluate `path` from `root` to the place it selects, in `root`'s image.
    pub(super) fn evaluate_path(
        &mut self,
        root: &Variable,
        path: &Path,
    ) -> std::result::Result<(Arc<BinaryImage>, Place), PathError>
    {
        let unknown = || PathError::root(path, "type unknown");
        let (image, ty) = self.variable_type(root).ok_or_else(unknown)?;
        let types = image.types().map_err(|_| unknown())?;
        let storage = variable_storage(root).map_err(|reason| PathError::root(path, reason.to_string()))?;
        let root_place = Place { ty, storage };
        let place = {
            let mut read = |address, len| self.read_memory(address, len);
            evaluate(path, root_place, types, image.endian(), &mut read)?
        };
        Ok((image, place))
    }

    /// Name `described`'s children with a handle in the current stop.
    pub(super) fn node(&mut self, image: &Arc<BinaryImage>, options: FormatOptions, described: Described) -> ValueNode
    {
        let children = described.children.and_then(|(place, kind, count)| {
            let generation = self.value_handles.current(self.stop_generation);
            let handles = &mut self.value_handles;
            let index = u32::try_from(handles.entries.len()).ok()?;
            handles.entries.push(HandleEntry {
                image: Arc::clone(image),
                place,
                options,
            });
            Some(ValueChildren {
                handle: ValueHandle { generation, index },
                kind,
                count,
            })
        });
        ValueNode {
            name: described.name,
            type_name: described.type_name,
            summary: described.summary,
            unavailable: described.unavailable,
            address: described.address,
            data_address: described.data_address,
            children,
        }
    }
}
