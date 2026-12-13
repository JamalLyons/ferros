//! The Variables pane's value tree: expansion kept by path, children loaded a page at a
//! time, and only the rows on screen built.
//!
//! Design: `docs/design/tui.md`, section 3 ("Expansion state") and section 5 ("Large
//! locals"). The top-level nodes are the selected frame's arguments and locals
//! ([`Model::nodes`](super::state::Model::nodes)); the tree adds what is under them:
//!
//! - **Expansion by path.** A node is open when its path (`inventory`, `inventory.owner`,
//!   `numbers[3]`, `(*boxed).0`) is in the expanded set. The set outlives every stop, so a
//!   step re-opens the same values with the new stop's data. Handles never leave the driver.
//! - **Pages.** An open node's children arrive in pages of [`PAGE`] (`Cmd::Expand`), each
//!   stamped with the stop it was read in; a page of another stop is dropped. Only pages
//!   that hold a row on screen are asked for, never one `MAX_PAGE` read, and a node keeps at
//!   most [`MAX_PAGES`] pages, so memory follows what was looked at, not the value's size.
//! - **Two root lists.** The roots are [`Roots`]: the watches, then the frame's values, read
//!   as one list without copying either.
//! - **Virtual rows.** A child that has no page yet is a loading row. The row count comes
//!   from each open node's child count, so a `Vec` of a million elements is a million rows
//!   that cost nothing until they are on screen ([`Tree::rows`] builds only a window).
//! - **Listed children.** A node whose value has no children can be given some by path
//!   ([`Tree::set_children`]): the Statics section's header row lists the statics this way.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ferros_controller::{ChildKind, ValueChildren, ValueNode};

use super::msg::Cmd;

/// Children per `Cmd::Expand` (`docs/design/tui.md`, "Latency and scale targets").
pub const PAGE: usize = 200;

/// The most pages one node keeps; a new page past this drops the one farthest from it.
pub const MAX_PAGES: usize = 8;

/// The expansion state and loaded pages of the value tree.
#[derive(Debug, Default)]
pub struct Tree
{
    /// The stop the pages belong to.
    generation: u64,
    /// The paths of the open nodes. Kept across stops.
    expanded: BTreeSet<String>,
    /// The loaded pages of each node, by the node's path. Cleared at each stop.
    loaded: BTreeMap<String, Pages>,
    /// Pages asked for and not answered in this stop, by (path, start), with the kind of
    /// children they hold.
    requested: HashMap<(String, usize), ChildKind>,
    /// Pages whose read failed in this stop, by (path, start). Not asked for again until
    /// the next stop or until that node is closed and opened again.
    failed: HashSet<(String, usize)>,
    /// Children given by path to nodes whose value names none ([`Tree::set_children`]).
    listed: HashMap<String, Kids>,
}

/// What an openable node's children are and how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kids
{
    kind: ChildKind,
    count: u64,
}

/// The loaded pages of one node: each page's start and its children with their paths.
#[derive(Debug, Default)]
struct Pages
{
    pages: BTreeMap<usize, Vec<(String, ValueNode)>>,
}

impl Pages
{
    /// Child `index`, with its path, when its page is loaded.
    fn get(&self, index: usize) -> Option<&(String, ValueNode)>
    {
        let (start, page) = self.pages.range(..=index).next_back()?;
        page.get(index - start)
    }

    /// Whether the page from `start` was answered (it may be short or empty).
    fn has(&self, start: usize) -> bool
    {
        self.pages.contains_key(&start)
    }

    /// The first loaded child after `index`, or `None`.
    fn next_loaded_after(&self, index: usize) -> Option<usize>
    {
        self.pages
            .range(index + 1..)
            .find(|(_, page)| !page.is_empty())
            .map(|(start, _)| *start)
    }

    fn children(&self) -> impl Iterator<Item = &(String, ValueNode)>
    {
        self.pages.values().flatten()
    }
}

/// The top-level values: `first` (the watches), then `then` (the frame's arguments and
/// locals), as one list.
#[derive(Debug, Clone, Copy)]
pub struct Roots<'a>
{
    /// The roots shown first.
    pub first: &'a [ValueNode],
    /// The roots after them.
    pub then: &'a [ValueNode],
}

impl<'a> Roots<'a>
{
    /// `first`, then `then`.
    #[must_use]
    pub const fn new(first: &'a [ValueNode], then: &'a [ValueNode]) -> Self
    {
        Self { first, then }
    }

    fn iter(self) -> impl Iterator<Item = &'a ValueNode>
    {
        self.first.iter().chain(self.then)
    }
}

impl<'a> From<&'a [ValueNode]> for Roots<'a>
{
    fn from(roots: &'a [ValueNode]) -> Self
    {
        Self::new(&[], roots)
    }
}

impl<'a, const N: usize> From<&'a [ValueNode; N]> for Roots<'a>
{
    fn from(roots: &'a [ValueNode; N]) -> Self
    {
        Self::new(&[], roots)
    }
}

impl<'a> From<&'a Vec<ValueNode>> for Roots<'a>
{
    fn from(roots: &'a Vec<ValueNode>) -> Self
    {
        Self::new(&[], roots)
    }
}

/// What a row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry<'a>
{
    /// A value.
    Value
    {
        /// The value.
        node: &'a ValueNode,
        /// Whether it is open.
        expanded: bool,
        /// Whether it has children to open.
        openable: bool,
    },
    /// A child whose page has not arrived: the `index`th child of the node at the row's path.
    Loading
    {
        /// The child's index.
        index: usize,
        /// What the parent's children are.
        kind: ChildKind,
    },
}

/// One row of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row<'a>
{
    /// How deep the row is: 0 for a top-level value.
    pub depth: usize,
    /// The value's path, or for a loading row its parent's.
    pub path: &'a str,
    /// What the row shows.
    pub entry: Entry<'a>,
}

impl Row<'_>
{
    /// The row's value, unless it is still loading.
    #[must_use]
    pub fn node(&self) -> Option<&ValueNode>
    {
        match self.entry {
            Entry::Value { node, .. } => Some(node),
            Entry::Loading { .. } => None,
        }
    }
}

/// The path of `parent`'s child `name`, as `print` takes it.
///
/// Fields are `parent.name` (tuple fields `parent.0`), elements and set members
/// `parent[3]`, map entries `parent[key]` with the key's summary as the literal, and a
/// pointee `(*parent)`, in parentheses so a later field applies to the pointee.
#[must_use]
pub fn child_path(parent: &str, kind: ChildKind, name: &str) -> String
{
    match kind {
        ChildKind::Fields => format!("{parent}.{name}"),
        ChildKind::Elements => format!("{parent}{name}"),
        ChildKind::Entries if name.starts_with('[') => format!("{parent}{name}"),
        ChildKind::Entries => format!("{parent}[{name}]"),
        ChildKind::Pointee => format!("(*{parent})"),
    }
}

/// Whether the value at `ancestor` is the value at `path` or holds it: `inventory` holds
/// `inventory.owner`, `numbers[3]` and `(*inventory).0`, but not `inventory_count`.
#[must_use]
pub fn holds(ancestor: &str, path: &str) -> bool
{
    // A pointee wraps its pointer's path: `(*boxed).0` is under `boxed`.
    let mut rest = path;
    loop {
        if let Some(after) = rest.strip_prefix(ancestor)
            && (after.is_empty() || after.starts_with(['.', '[', ')']))
        {
            return true;
        }
        match rest.strip_prefix("(*") {
            Some(inner) => rest = inner,
            None => return false,
        }
    }
}

/// Whether a page of a node's children was answered, asked for, or failed in this stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageState
{
    /// Neither asked for nor answered.
    Unasked,
    /// Asked for and not answered yet.
    Asked,
    /// Answered (it may be short or empty).
    Loaded,
    /// Its read failed.
    Failed,
}

/// A child count as a row count.
fn rows_of(count: u64) -> usize
{
    usize::try_from(count).unwrap_or(usize::MAX)
}

impl Tree
{
    /// A new stop: drop every page. The expanded paths stay.
    pub fn stopped(&mut self, generation: u64)
    {
        self.generation = generation;
        self.loaded.clear();
        self.requested.clear();
        self.failed.clear();
    }

    /// Another frame's values of stop `generation` are shown: drop every page. Returns
    /// `false` (and changes nothing) for a read of another stop.
    pub fn frame(&mut self, generation: u64) -> bool
    {
        if generation != self.generation {
            return false;
        }
        self.loaded.clear();
        self.requested.clear();
        self.failed.clear();
        true
    }

    /// A page of `path`'s children read in stop `generation`, from child `start`. Returns
    /// `false` (and keeps nothing) for a page of another stop or one not asked for in this
    /// one.
    pub fn page(&mut self, generation: u64, path: &str, start: usize, nodes: Vec<ValueNode>) -> bool
    {
        if generation != self.generation {
            return false;
        }
        let Some(kind) = self.requested.remove(&(path.to_owned(), start)) else {
            return false;
        };
        let page = nodes
            .into_iter()
            .map(|node| (child_path(path, kind, &node.name), node))
            .collect();
        let pages = &mut self.loaded.entry(path.to_owned()).or_default().pages;
        pages.insert(start, page);
        while pages.len() > MAX_PAGES {
            let farthest = pages
                .keys()
                .copied()
                .max_by_key(|other| other.abs_diff(start))
                .unwrap_or(start);
            pages.remove(&farthest);
        }
        true
    }

    /// A page read that failed. It is not asked for again (each draw would retry it) until
    /// the next stop or until the node is closed and opened again.
    pub fn failed(&mut self, path: &str, start: usize) -> bool
    {
        let key = (path.to_owned(), start);
        let asked = self.requested.remove(&key).is_some();
        if asked {
            self.failed.insert(key);
        }
        asked
    }

    /// Whether the node at `path` is open.
    #[cfg(test)]
    #[must_use]
    pub fn is_expanded(&self, path: &str) -> bool
    {
        self.expanded.contains(path)
    }

    /// Open the node at `path`. Returns whether it was closed.
    pub fn expand(&mut self, path: &str) -> bool
    {
        self.expanded.insert(path.to_owned())
    }

    /// Close the node at `path`. Returns whether it was open.
    pub fn collapse(&mut self, path: &str) -> bool
    {
        self.failed.retain(|(failed, _)| failed != path);
        self.expanded.remove(path)
    }

    /// Give the node at `path` `count` children of `kind` although its value names none.
    /// Kept across stops.
    pub fn set_children(&mut self, path: &str, kind: ChildKind, count: u64)
    {
        self.listed.insert(path.to_owned(), Kids { kind, count });
    }

    /// The children of `node` at `path`, when it has any.
    fn openable(&self, node: &ValueNode, path: &str) -> Option<Kids>
    {
        node.children
            .map(|ValueChildren { kind, count, .. }| Kids { kind, count })
            .or_else(|| self.listed.get(path).copied())
            .filter(|kids| kids.count > 0)
    }

    /// The children of `node` at `path` when it is open and has any.
    fn open(&self, node: &ValueNode, path: &str) -> Option<Kids>
    {
        self.openable(node, path).filter(|_| self.expanded.contains(path))
    }

    /// The rows below `node` at `path`: its child count when open, plus the rows below
    /// each open child that is loaded.
    fn rows_below(&self, node: &ValueNode, path: &str) -> usize
    {
        let Some(children) = self.open(node, path) else {
            return 0;
        };
        let mut rows = rows_of(children.count);
        if let Some(pages) = self.loaded.get(path) {
            for (child_path, child) in pages.children() {
                rows = rows.saturating_add(self.rows_below(child, child_path));
            }
        }
        rows
    }

    /// Every row of the tree over `roots`, built or not.
    #[must_use]
    pub fn total_rows<'a>(&self, roots: impl Into<Roots<'a>>) -> usize
    {
        roots
            .into()
            .iter()
            .map(|root| 1 + self.rows_below(root, &root.name))
            .fold(0, usize::saturating_add)
    }

    /// The rows `first..first + len` over `roots`. Only these are built.
    #[must_use]
    pub fn rows<'a>(&'a self, roots: impl Into<Roots<'a>>, first: usize, len: usize) -> Vec<Row<'a>>
    {
        let mut walk = Walk {
            skip: first,
            want: len,
            rows: Vec::with_capacity(len.min(256)),
        };
        for root in roots.into().iter() {
            if walk.full() {
                break;
            }
            self.visit(root, &root.name, 0, &mut walk);
        }
        walk.rows
    }

    /// Add `node` at `path` and its open subtree to `walk`.
    fn visit<'a>(&'a self, node: &'a ValueNode, path: &'a str, depth: usize, walk: &mut Walk<'a>)
    {
        if walk.skip > 0 {
            let below = self.rows_below(node, path);
            if walk.skip > below {
                // The node and everything under it are above the window.
                walk.skip -= below + 1;
                return;
            }
            walk.skip -= 1;
        } else {
            walk.rows.push(Row {
                depth,
                path,
                entry: Entry::Value {
                    node,
                    expanded: self.open(node, path).is_some(),
                    openable: self.openable(node, path).is_some(),
                },
            });
        }
        if let Some(children) = self.open(node, path) {
            self.visit_children(path, children, depth + 1, walk);
        }
    }

    /// Add the children of the open node at `path` to `walk`: loaded ones as values, the
    /// rest as loading rows, skipped in runs.
    fn visit_children<'a>(&'a self, path: &'a str, children: Kids, depth: usize, walk: &mut Walk<'a>)
    {
        let count = rows_of(children.count);
        let pages = self.loaded.get(path);
        let mut index = 0;
        while index < count && !walk.full() {
            if let Some((child_path, child)) = pages.and_then(|pages| pages.get(index)) {
                self.visit(child, child_path, depth, walk);
                index += 1;
                continue;
            }
            let end = pages
                .and_then(|pages| pages.next_loaded_after(index))
                .unwrap_or(count)
                .min(count);
            let run = end - index;
            if walk.skip >= run {
                walk.skip -= run;
                index = end;
                continue;
            }
            index += walk.skip;
            walk.skip = 0;
            while index < end && !walk.full() {
                walk.rows.push(Row {
                    depth,
                    path,
                    entry: Entry::Loading {
                        index,
                        kind: children.kind,
                    },
                });
                index += 1;
            }
        }
    }

    /// The `Cmd::Expand`s for the pages that the loading rows among rows
    /// `first..first + len` wait for and that were neither asked for nor answered in this
    /// stop. Each asks for one page of [`PAGE`].
    pub fn requests<'a>(&mut self, roots: impl Into<Roots<'a>>, first: usize, len: usize) -> Vec<Cmd>
    {
        let roots = roots.into();
        let mut wanted: Vec<(String, usize, ChildKind)> = Vec::new();
        for row in self.rows(roots, first, len) {
            let (Entry::Loading { index, kind }, path) = (row.entry, row.path) else {
                continue;
            };
            let start = index / PAGE * PAGE;
            let answered = self.loaded.get(path).is_some_and(|pages| pages.has(start));
            let key = (path.to_owned(), start);
            let asked = self.requested.contains_key(&key) || self.failed.contains(&key);
            let listed = wanted.iter().any(|(p, s, _)| p == path && *s == start);
            if !answered && !asked && !listed {
                wanted.push((path.to_owned(), start, kind));
            }
        }
        wanted
            .into_iter()
            .map(|(path, start, kind)| {
                self.requested.insert((path.clone(), start), kind);
                Cmd::Expand {
                    path,
                    start,
                    count: PAGE,
                }
            })
            .collect()
    }

    /// The row indices of the values that hold row `target`, outermost first: the last is
    /// its parent. Empty for a top-level row or a row past the end.
    #[must_use]
    pub fn ancestors<'a>(&self, roots: impl Into<Roots<'a>>, target: usize) -> Vec<usize>
    {
        let mut chain = Vec::new();
        let mut at = 0;
        for root in roots.into().iter() {
            let size = 1 + self.rows_below(root, &root.name);
            if target < at + size {
                self.descend(root, &root.name, at, target, &mut chain);
                return chain;
            }
            at += size;
        }
        Vec::new()
    }

    /// `node` at `path` is row `at` and holds row `target`: push the rows above `target`.
    fn descend(&self, node: &ValueNode, path: &str, at: usize, target: usize, chain: &mut Vec<usize>)
    {
        if target == at {
            return;
        }
        let Some(children) = self.open(node, path) else {
            return;
        };
        chain.push(at);
        let pages = self.loaded.get(path);
        let count = rows_of(children.count);
        let mut row = at + 1;
        let mut index = 0;
        while index < count {
            if let Some((child_path, child)) = pages.and_then(|pages| pages.get(index)) {
                let size = 1 + self.rows_below(child, child_path);
                if target < row + size {
                    self.descend(child, child_path, row, target, chain);
                    return;
                }
                row += size;
                index += 1;
                continue;
            }
            let end = pages
                .and_then(|pages| pages.next_loaded_after(index))
                .unwrap_or(count)
                .min(count);
            if target < row + (end - index) {
                // A loading row: its parent is `node`.
                return;
            }
            row += end - index;
            index = end;
        }
    }

    /// The state of the page of `path`'s children from `start` in this stop.
    #[must_use]
    pub fn page_state(&self, path: &str, start: usize) -> PageState
    {
        let key = (path.to_owned(), start);
        if self.loaded.get(path).is_some_and(|pages| pages.has(start)) {
            PageState::Loaded
        } else if self.requested.contains_key(&key) {
            PageState::Asked
        } else if self.failed.contains(&key) {
            PageState::Failed
        } else {
            PageState::Unasked
        }
    }

    /// Ask for the page of `path`'s children (of `kind`) from `start`, whether or not a
    /// row of it is on screen.
    pub fn ask(&mut self, path: &str, start: usize, kind: ChildKind) -> Cmd
    {
        self.requested.insert((path.to_owned(), start), kind);
        Cmd::Expand {
            path: path.to_owned(),
            start,
            count: PAGE,
        }
    }

    /// The loaded child of the node at `path` that is the value at `target` or holds it,
    /// with its path. An exact match wins over a child that only holds it.
    #[must_use]
    pub fn child_holding(&self, path: &str, target: &str) -> Option<(String, ValueNode)>
    {
        let pages = self.loaded.get(path)?;
        let exact = pages.children().find(|(child, _)| child == target);
        exact
            .or_else(|| {
                pages
                    .children()
                    .filter(|(child, _)| holds(child, target))
                    .max_by_key(|(child, _)| child.len())
            })
            .cloned()
    }

    /// The row of the value at `target`, when it and every node above it are open and
    /// loaded.
    #[must_use]
    pub fn row_of<'a>(&self, roots: impl Into<Roots<'a>>, target: &str) -> Option<usize>
    {
        let mut at = 0;
        for root in roots.into().iter() {
            if let Some(row) = self.row_in(root, &root.name, at, target) {
                return Some(row);
            }
            at += 1 + self.rows_below(root, &root.name);
        }
        None
    }

    /// `node` at `path` is row `at`: the row of `target` inside it.
    fn row_in(&self, node: &ValueNode, path: &str, at: usize, target: &str) -> Option<usize>
    {
        if path == target {
            return Some(at);
        }
        if !holds(path, target) {
            return None;
        }
        let children = self.open(node, path)?;
        let pages = self.loaded.get(path)?;
        let count = rows_of(children.count);
        let mut row = at + 1;
        let mut index = 0;
        while index < count {
            if let Some((child_path, child)) = pages.get(index) {
                if let Some(found) = self.row_in(child, child_path, row, target) {
                    return Some(found);
                }
                row += 1 + self.rows_below(child, child_path);
                index += 1;
                continue;
            }
            let end = pages.next_loaded_after(index).unwrap_or(count).min(count);
            row += end - index;
            index = end;
        }
        None
    }

    /// Every entry the tree keeps: open paths, loaded children, asked and failed pages.
    #[cfg(test)]
    pub fn footprint(&self) -> usize
    {
        self.expanded.len() + self.loaded_children() + self.requested.len() + self.failed.len()
    }

    /// How many children are loaded, over every node.
    #[cfg(test)]
    pub fn loaded_children(&self) -> usize
    {
        self.loaded.values().map(|pages| pages.children().count()).sum()
    }
}

/// A window being filled: rows still to skip, rows wanted, rows built.
struct Walk<'a>
{
    skip: usize,
    want: usize,
    rows: Vec<Row<'a>>,
}

impl Walk<'_>
{
    fn full(&self) -> bool
    {
        self.rows.len() >= self.want
    }
}

#[cfg(test)]
mod tests;
