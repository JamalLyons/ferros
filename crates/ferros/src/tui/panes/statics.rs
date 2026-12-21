//! The Variables pane's Statics section: one collapsible row after the frame's values that
//! lists the main executable's statics (`docs/design/tui.md`, section 2, "Statics/globals
//! section").
//!
//! The section is its own [`Tree`] over one header row, closed at first. The header's
//! children are the statics, given to the tree by count ([`Tree::set_children`]): opening
//! it asks for the first page with [`Cmd::ExpandStatic`] on [`HEADER`], and only the pages
//! of statics on screen are read, as for any open value. Each static is named
//! `Statics[<qualified name>]` and opens like a local, its pages read through the driver's
//! handles for this stop ([`Cmd::ExpandStatic`] on its path). The count stays from the
//! last read, so the header keeps its rows across a step while the next read arrives;
//! before the first read it is one loading row.
//!
//! Two statics with one qualified name (`blocks::S` in two blocks of one function) share a
//! path, so they open and close together.

use ferros_controller::{ChildKind, ValueNode};

use crate::tui::msg::Cmd;
use crate::tui::tree::{Row, Tree};

/// The header row's name and path.
pub const HEADER: &str = "Statics";

/// What the header's children are: entries named by qualified name.
pub const KIND: ChildKind = ChildKind::Entries;

/// The path `print` takes for the section's row at `path`: the static's qualified name in
/// place of `Statics[<qualified name>]` (`Statics[app::ORIGIN].x` is `app::ORIGIN.x`), which
/// the driver looks up as a static when no local has that name. `None` for the header.
#[must_use]
pub fn printable(path: &str) -> Option<String>
{
    let prefix = format!("{HEADER}[");
    let start = path.find(&prefix)?;
    let name_start = start + prefix.len();
    // The name's closing `]`: its own brackets (`<[u8; 4]>`) are balanced.
    let mut depth = 0usize;
    // `name_start` follows the ASCII prefix and `end` is at an ASCII `]`: both are char
    // boundaries, so the `get`s below never miss.
    let end = path.get(name_start..)?.char_indices().find_map(|(i, c)| match c {
        '[' => {
            depth += 1;
            None
        }
        ']' if depth == 0 => Some(name_start + i),
        ']' => {
            depth -= 1;
            None
        }
        _ => None,
    })?;
    let name = path.get(name_start..end)?;
    let (before, after) = (path.get(..start)?, path.get(end + 1..)?);
    (!name.is_empty()).then(|| format!("{before}{name}{after}"))
}

/// The Statics section.
#[derive(Debug)]
pub struct Statics
{
    tree: Tree,
    /// The header row: its summary is the statics' count once read.
    header: [ValueNode; 1],
}

impl Default for Statics
{
    fn default() -> Self
    {
        let mut tree = Tree::default();
        // Unknown until the first page: one loading row asks for it.
        tree.set_children(HEADER, KIND, 1);
        Self {
            tree,
            header: [ValueNode {
                name: HEADER.to_owned(),
                type_name: None,
                summary: String::new(),
                unavailable: None,
                address: None,
                data_address: None,
                children: None,
            }],
        }
    }
}

impl Statics
{
    /// The section's one top-level row.
    #[must_use]
    pub fn roots(&self) -> &[ValueNode]
    {
        &self.header
    }

    /// The section's tree.
    #[must_use]
    pub fn tree(&self) -> &Tree
    {
        &self.tree
    }

    /// The section's tree, to open and close nodes.
    pub fn tree_mut(&mut self) -> &mut Tree
    {
        &mut self.tree
    }

    /// Every row of the section, built or not.
    #[must_use]
    pub fn total_rows(&self) -> usize
    {
        self.tree.total_rows(&self.header)
    }

    /// The section's rows `first..first + len`.
    #[must_use]
    pub fn rows(&self, first: usize, len: usize) -> Vec<Row<'_>>
    {
        self.tree.rows(&self.header, first, len)
    }

    /// The pages the section's rows `first..first + len` wait for, as
    /// [`Cmd::ExpandStatic`]s.
    pub fn requests(&mut self, first: usize, len: usize) -> Vec<Cmd>
    {
        self.tree
            .requests(&self.header, first, len)
            .into_iter()
            .map(|cmd| match cmd {
                Cmd::Expand { path, start, count } => Cmd::ExpandStatic { path, start, count },
                other => other,
            })
            .collect()
    }

    /// A new stop: drop every page. Open nodes and the last count stay.
    pub fn stopped(&mut self, generation: u64)
    {
        self.tree.stopped(generation);
    }

    /// A page read in stop `generation`. A page of the header carries the statics' count.
    /// Returns whether it was kept.
    pub fn page(&mut self, generation: u64, path: &str, start: usize, total: Option<usize>, nodes: Vec<ValueNode>) -> bool
    {
        if !self.tree.page(generation, path, start, nodes) {
            return false;
        }
        if path == HEADER
            && let Some(total) = total
        {
            self.tree.set_children(HEADER, KIND, u64::try_from(total).unwrap_or(u64::MAX));
            self.header[0].summary = match total {
                1 => "1 static".to_owned(),
                n => format!("{n} statics"),
            };
        }
        true
    }

    /// A page read that failed. Returns whether the section asked for it.
    pub fn failed(&mut self, path: &str, start: usize) -> bool
    {
        self.tree.failed(path, start)
    }

    /// Every entry the section keeps.
    #[cfg(test)]
    pub fn footprint(&self) -> usize
    {
        self.tree.footprint()
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::tui::test_util::leaf;
    use crate::tui::tree::{Entry, PAGE};

    #[test]
    fn a_static_row_prints_by_its_qualified_name_and_the_header_by_none()
    {
        assert_eq!(printable("Statics"), None);
        assert_eq!(printable("Statics[]"), None);
        assert_eq!(printable("Statics[dx_demo::BANNER]").as_deref(), Some("dx_demo::BANNER"));
        assert_eq!(printable("Statics[app::ORIGIN].x").as_deref(), Some("app::ORIGIN.x"));
        assert_eq!(printable("(*Statics[app::P]).0").as_deref(), Some("(*app::P).0"));
        assert_eq!(
            printable("Statics[app::T<[u8; 4]>][2]").as_deref(),
            Some("app::T<[u8; 4]>[2]")
        );
    }

    #[test]
    fn a_non_ascii_static_name_prints_whole()
    {
        assert_eq!(printable("Statics[app::日本]").as_deref(), Some("app::日本"));
        assert_eq!(
            printable("é(*Statics[ü::Ñ<[é; 2]>]).0").as_deref(),
            Some("é(*ü::Ñ<[é; 2]>).0")
        );
        assert_eq!(printable("Statics[日本"), None, "an unclosed name prints nothing");
    }

    fn names(statics: &Statics) -> Vec<String>
    {
        statics
            .rows(0, statics.total_rows())
            .iter()
            .map(|row| match row.entry {
                Entry::Value { node, .. } => format!("{}{}", "  ".repeat(row.depth), node.name),
                Entry::Loading { index, .. } => format!("{}[{index}] loading", "  ".repeat(row.depth)),
            })
            .collect()
    }

    #[test]
    fn the_header_is_closed_and_asks_for_nothing_until_opened()
    {
        let mut statics = Statics::default();
        statics.stopped(1);
        assert_eq!(names(&statics), ["Statics"]);
        assert_eq!(statics.requests(0, 20), []);
        assert!(matches!(
            statics.rows(0, 1)[0].entry,
            Entry::Value {
                openable: true,
                expanded: false,
                ..
            }
        ));
    }

    #[test]
    fn opening_the_header_asks_for_the_first_page_and_its_count_sizes_the_section()
    {
        let mut statics = Statics::default();
        statics.stopped(1);
        statics.tree_mut().expand(HEADER);
        assert_eq!(names(&statics), ["Statics", "  [0] loading"]);
        assert_eq!(
            statics.requests(0, 20),
            [Cmd::ExpandStatic {
                path: HEADER.to_owned(),
                start: 0,
                count: PAGE,
            }]
        );
        assert_eq!(statics.requests(0, 20), [], "asked once");

        let nodes = vec![leaf("app::COUNTER", "u64", "42"), leaf("app::NAME", "&str", "\"ferris\"")];
        assert!(statics.page(1, HEADER, 0, Some(2), nodes));
        assert_eq!(names(&statics), ["Statics", "  app::COUNTER", "  app::NAME"]);
        assert_eq!(statics.roots()[0].summary, "2 statics");
        assert_eq!(statics.rows(1, 1)[0].path, "Statics[app::COUNTER]");
    }

    #[test]
    fn a_page_of_another_stop_is_dropped_and_the_count_stays_across_a_stop()
    {
        let mut statics = Statics::default();
        statics.stopped(1);
        statics.tree_mut().expand(HEADER);
        let _ = statics.requests(0, 20);
        assert!(!statics.page(2, HEADER, 0, Some(5), Vec::new()), "another stop's page");
        assert_eq!(statics.roots()[0].summary, "");
        assert!(statics.page(1, HEADER, 0, Some(3), vec![leaf("a", "u8", "1")]));

        statics.stopped(2);
        assert_eq!(statics.total_rows(), 4, "still open, three loading rows");
        assert_eq!(statics.requests(0, 20).len(), 1, "the page is read again");
    }

    #[test]
    fn no_statics_leave_the_header_with_nothing_to_open()
    {
        let mut statics = Statics::default();
        statics.stopped(1);
        statics.tree_mut().expand(HEADER);
        let _ = statics.requests(0, 20);
        assert!(statics.page(1, HEADER, 0, Some(0), Vec::new()));
        assert_eq!(names(&statics), ["Statics"]);
        assert_eq!(statics.roots()[0].summary, "0 statics");
    }
}
