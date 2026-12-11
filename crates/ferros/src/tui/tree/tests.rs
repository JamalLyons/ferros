//! T1 tests of the value tree: paths, virtual rows, pages and stale reads.

use ferros_controller::{ChildKind, ValueNode};

use super::*;
use crate::tui::test_util::{ITEMS, leaf, value_nodes};

/// `items` from [`value_nodes`] with `count` children instead of 1,000.
fn items_of(count: u64) -> ValueNode
{
    let mut items = value_nodes().remove(1);
    if let Some(children) = items.children.as_mut() {
        children.count = count;
    }
    items
}

/// The page `start..start + len` of `items`' children, as the driver reads it.
fn element_page(start: usize, len: usize) -> Vec<ValueNode>
{
    (start..start + len)
        .map(|i| leaf(&format!("[{i}]"), "u8", &(i % 256).to_string()))
        .collect()
}

fn labels(rows: &[Row<'_>]) -> Vec<String>
{
    rows.iter()
        .map(|row| match row.entry {
            Entry::Value { node, .. } => format!("{}{}", "  ".repeat(row.depth), node.name),
            Entry::Loading { index, .. } => format!("{}…{index}", "  ".repeat(row.depth)),
        })
        .collect()
}

#[test]
fn child_paths_are_what_print_takes()
{
    assert_eq!(child_path("inventory", ChildKind::Fields, "owner"), "inventory.owner");
    assert_eq!(child_path("pair", ChildKind::Fields, "0"), "pair.0");
    assert_eq!(child_path("numbers", ChildKind::Elements, "[3]"), "numbers[3]");
    assert_eq!(child_path("stock", ChildKind::Entries, "\"bolts\""), "stock[\"bolts\"]");
    assert_eq!(child_path("set", ChildKind::Entries, "[2]"), "set[2]");
    assert_eq!(child_path("boxed", ChildKind::Pointee, "*"), "(*boxed)");
    assert_eq!(
        child_path(&child_path("boxed", ChildKind::Pointee, "*"), ChildKind::Fields, "x"),
        "(*boxed).x"
    );
}

#[test]
fn a_closed_tree_is_its_top_level_and_asks_for_nothing()
{
    let roots = value_nodes();
    let mut tree = Tree::default();
    tree.stopped(1);
    assert_eq!(tree.total_rows(&roots), 2);
    assert_eq!(labels(&tree.rows(&roots, 0, 10)), ["point", "items"]);
    assert_eq!(tree.requests(&roots, 0, 10), []);
}

#[test]
fn an_open_node_asks_for_the_page_on_screen_once_and_shows_it_when_it_arrives()
{
    let roots = value_nodes();
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("point");
    assert_eq!(labels(&tree.rows(&roots, 0, 10)), ["point", "  …0", "  …1", "items"]);
    let cmds = tree.requests(&roots, 0, 10);
    assert_eq!(
        cmds,
        [Cmd::Expand {
            path: "point".to_owned(),
            start: 0,
            count: PAGE
        }]
    );
    assert_eq!(tree.requests(&roots, 0, 10), [], "asked once");

    assert!(tree.page(1, "point", 0, vec![leaf("x", "u8", "3"), leaf("y", "u8", "4")]));
    let rows = tree.rows(&roots, 0, 10);
    assert_eq!(labels(&rows), ["point", "  x", "  y", "items"]);
    assert_eq!(rows[1].path, "point.x");
    assert_eq!(tree.requests(&roots, 0, 10), [], "answered");
}

/// Decision 5: the expanded set is kept by path, so after a step the same values are open
/// and asked for again in the new stop, with no handle kept.
#[test]
fn a_stop_keeps_what_is_open_and_asks_for_it_again()
{
    let roots = value_nodes();
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("point");
    let _ = tree.requests(&roots, 0, 10);
    assert!(tree.page(1, "point", 0, vec![leaf("x", "u8", "3"), leaf("y", "u8", "4")]));

    tree.stopped(2);
    assert!(tree.is_expanded("point"));
    assert_eq!(labels(&tree.rows(&roots, 0, 10)), ["point", "  …0", "  …1", "items"]);
    assert_eq!(tree.requests(&roots, 0, 10).len(), 1, "re-read in the new stop");
    assert!(tree.page(2, "point", 0, vec![leaf("x", "u8", "5"), leaf("y", "u8", "6")]));
    let rows = tree.rows(&roots, 1, 1);
    assert_eq!(rows[0].node().map(|node| node.summary.as_str()), Some("5"));
}

#[test]
fn a_page_of_an_earlier_stop_or_never_asked_for_is_dropped()
{
    let roots = value_nodes();
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("point");
    let _ = tree.requests(&roots, 0, 10);
    tree.stopped(2);
    assert!(!tree.page(1, "point", 0, vec![leaf("x", "u8", "3")]), "an earlier stop");
    assert!(
        !tree.page(2, "point", 0, vec![leaf("x", "u8", "3")]),
        "not asked in this stop"
    );
    assert_eq!(tree.loaded_children(), 0);
    assert!(!tree.frame(1), "a frame read of an earlier stop");
}

/// A `Vec` of 1,000,000 elements is one summary row until opened; opened, it is a million
/// rows of which only the window is built, and only the page on screen is asked for.
#[test]
fn a_million_elements_show_a_summary_until_opened_and_then_page_lazily()
{
    const MILLION: usize = 1_000_000;
    let roots = vec![items_of(MILLION as u64)];
    let mut tree = Tree::default();
    tree.stopped(1);
    assert_eq!(tree.total_rows(&roots), 1);
    assert_eq!(tree.requests(&roots, 0, 30), []);

    tree.expand("items");
    assert_eq!(tree.total_rows(&roots), 1 + MILLION);
    let rows = tree.rows(&roots, 0, 30);
    assert_eq!(rows.len(), 30, "only the window is built");
    let cmds = tree.requests(&roots, 0, 30);
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        Cmd::Expand {
            start: 0,
            count: PAGE,
            ..
        }
    ));
    assert!(tree.page(1, "items", 0, element_page(0, PAGE)));

    // Scrolled far down: the page there is asked for, not the ones in between.
    let far = 750_123;
    let cmds = tree.requests(&roots, far, 30);
    assert_eq!(
        cmds,
        [Cmd::Expand {
            path: "items".to_owned(),
            start: (far - 1) / PAGE * PAGE,
            count: PAGE
        }]
    );
    let start = (far - 1) / PAGE * PAGE;
    assert!(tree.page(1, "items", start, element_page(start, PAGE)));
    let rows = tree.rows(&roots, far, 1);
    assert_eq!(labels(&rows), [format!("  [{}]", far - 1)]);
    assert_eq!(tree.loaded_children(), 2 * PAGE, "two pages, not a million children");

    // The pages kept are bounded however far the user scrolls.
    for page in 0..(MAX_PAGES * 3) {
        let start = page * 10 * PAGE;
        let _ = tree.requests(&roots, start + 1, 1);
        tree.page(1, "items", start, element_page(start, PAGE));
    }
    assert!(tree.loaded_children() <= MAX_PAGES * PAGE);
}

#[test]
fn a_window_across_a_page_boundary_asks_for_both_pages()
{
    let roots = vec![items_of(ITEMS)];
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("items");
    let cmds = tree.requests(&roots, PAGE - 5, 10);
    let starts: Vec<usize> = cmds
        .iter()
        .map(|cmd| match cmd {
            Cmd::Expand { start, .. } => *start,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(starts, [0, PAGE]);
}

#[test]
fn ancestors_name_the_rows_that_hold_a_row()
{
    let mut roots = value_nodes();
    // A loaded child that is itself open: `point.x` with one child of its own.
    let mut nested = roots[0].clone();
    nested.name = "x".to_owned();
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("point");
    let _ = tree.requests(&roots, 0, 10);
    assert!(tree.page(1, "point", 0, vec![nested, leaf("y", "u8", "4")]));
    tree.expand("point.x");
    let _ = tree.requests(&roots, 0, 10);
    assert_eq!(
        labels(&tree.rows(&roots, 0, 10)),
        ["point", "  x", "    …0", "    …1", "  y", "items"]
    );
    assert_eq!(tree.ancestors(&roots, 0), Vec::<usize>::new());
    assert_eq!(tree.ancestors(&roots, 1), [0]);
    assert_eq!(tree.ancestors(&roots, 3), [0, 1]);
    assert_eq!(tree.ancestors(&roots, 4), [0]);
    assert_eq!(tree.ancestors(&roots, 5), Vec::<usize>::new());
    roots.truncate(1);
    assert_eq!(tree.ancestors(&roots, 9), Vec::<usize>::new(), "past the end");
}

/// A failed page read is not asked again on every draw, and is asked again once the node
/// is closed and opened, or at the next stop.
#[test]
fn a_failed_page_is_asked_again_only_after_a_reopen_or_a_stop()
{
    let roots = value_nodes();
    let mut tree = Tree::default();
    tree.stopped(1);
    tree.expand("point");
    assert_eq!(tree.requests(&roots, 0, 10).len(), 1);
    assert!(tree.failed("point", 0));
    assert_eq!(tree.requests(&roots, 0, 10), [], "not retried on the next draw");

    tree.collapse("point");
    tree.expand("point");
    assert_eq!(tree.requests(&roots, 0, 10).len(), 1, "asked again after a reopen");
    assert!(tree.failed("point", 0));
    tree.stopped(2);
    assert_eq!(tree.requests(&roots, 0, 10).len(), 1, "asked again at the next stop");
    assert!(!tree.failed("other", 0), "a failure for a page never asked for is ignored");
}

#[test]
fn a_path_holds_its_fields_elements_and_pointee_but_not_a_longer_name()
{
    use super::holds;
    assert!(holds("inventory", "inventory"));
    assert!(holds("inventory", "inventory.owner"));
    assert!(holds("numbers", "numbers[3]"));
    assert!(holds("boxed", "(*boxed)"));
    assert!(holds("boxed", "(*boxed).0"));
    assert!(holds("(*boxed)", "(*boxed).0"));
    assert!(!holds("inventory", "inventory_count"));
    assert!(!holds("inventory.owner", "inventory"));
    assert!(!holds("numbers", "other[3]"));
}
