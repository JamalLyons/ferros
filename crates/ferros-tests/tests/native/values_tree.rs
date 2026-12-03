//! Value trees: a node per value with a summary, and children expanded by handle a page
//! at a time (issue #450).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::values::format::FormatOptions;
use ferros_core::values::path::Path;
use ferros_core::values::scope::Variable;
use ferros_core::values::tree::{ChildKind, ValueChildren, ValueNode};
use ferros_core::{BreakpointLocation, DebuggerError, Session, StopEvent};
use ferros_tests::{fixture, harness};

const FIXTURE: &str = "ferros_fixture_values_paths";

fn stop_at_value_tree(t: &harness::TestContext) -> (harness::Debuggee, Vec<Variable>)
{
    let fixture = fixture!("values_paths");
    let mut d = t.launch(&fixture);
    d.set_breakpoint(BreakpointLocation::Line {
        file: "values_paths.rs".to_owned(),
        line: fixture.marker_line("value_tree"),
    })
    .expect("break at the value-tree values");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
    assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
    let variables = d.selected_frame_variables().expect("fixture locals");
    (d, variables)
}

fn variable<'a>(variables: &'a [Variable], name: &str) -> &'a Variable
{
    variables
        .iter()
        .find(|variable| variable.name == name)
        .unwrap_or_else(|| panic!("no local {name}"))
}

fn children(node: &ValueNode) -> ValueChildren
{
    node.children
        .unwrap_or_else(|| panic!("{} has no children: {node:?}", node.name))
}

fn expand_all(session: &mut Session, node: &ValueNode) -> Vec<ValueNode>
{
    let children = children(node);
    let count = usize::try_from(children.count).expect("child count");
    session.expand_value(children.handle, 0, count).expect("expand")
}

fn summaries(nodes: &[ValueNode]) -> Vec<(&str, &str)>
{
    nodes.iter().map(|node| (node.name.as_str(), node.summary.as_str())).collect()
}

#[test]
fn a_struct_expands_to_fields_a_vec_map_and_paged_large_vec()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_value_tree(t);
        let options = FormatOptions::default();
        let inventory = variable(&variables, "inventory");

        let root = d.variable_node(inventory, options).expect("inventory node");
        assert_eq!(root.name, "inventory");
        assert_eq!(root.type_name.as_deref(), Some(format!("{FIXTURE}::Inventory").as_str()));
        assert_eq!(
            root.summary,
            d.format_variable(inventory, options).1,
            "summary is the print text"
        );
        assert!(
            root.summary
                .starts_with(&format!(r#"{FIXTURE}::Inventory {{ label: "stock", items: [1, 2, 3]"#))
        );
        let fields = children(&root);
        assert_eq!((fields.kind, fields.count), (ChildKind::Fields, 4));

        let fields = expand_all(&mut d, &root);
        let names: Vec<_> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, vec!["label", "items", "counts", "big"]);
        assert_eq!(fields[0].summary, r#""stock""#);
        assert!(fields[0].children.is_none(), "a string is a leaf");

        // Every child's summary is what `print` renders for its path.
        for field in &fields {
            let path = Path::parse(&format!("inventory.{}", field.name)).expect("path");
            let (type_name, text) = d.format_path(inventory, &path, options).expect("format path");
            assert_eq!(field.summary, text, "{}", field.name);
            assert_eq!(field.type_name, type_name, "{}", field.name);
        }

        let items = &fields[1];
        assert_eq!(items.summary, "[1, 2, 3] (len: 3, capacity: 3)");
        let elements = children(items);
        assert_eq!((elements.kind, elements.count), (ChildKind::Elements, 3));
        let elements = expand_all(&mut d, items);
        assert_eq!(summaries(&elements), vec![("[0]", "1"), ("[1]", "2"), ("[2]", "3")]);
        assert_eq!(elements[0].type_name.as_deref(), Some("u32"));

        let counts = &fields[2];
        assert_eq!(counts.summary, format!("{{7: {FIXTURE}::Inner {{ x: 70, y: 71 }}}}"));
        let entries = children(counts);
        assert_eq!((entries.kind, entries.count), (ChildKind::Entries, 1));
        let entries = expand_all(&mut d, counts);
        assert_eq!(
            summaries(&entries),
            vec![("7", format!("{FIXTURE}::Inner {{ x: 70, y: 71 }}").as_str())]
        );
        let inner = expand_all(&mut d, &entries[0]);
        assert_eq!(summaries(&inner), vec![("x", "70"), ("y", "71")]);

        let big = &fields[3];
        let elements = children(big);
        assert_eq!((elements.kind, elements.count), (ChildKind::Elements, 1000));
        let page = d.expand_value(elements.handle, 500, 3).expect("a page");
        assert_eq!(summaries(&page), vec![("[500]", "500"), ("[501]", "501"), ("[502]", "502")]);
        let tail = d.expand_value(elements.handle, 998, 10).expect("the last page");
        assert_eq!(summaries(&tail), vec![("[998]", "998"), ("[999]", "999")]);
        assert_eq!(d.expand_value(elements.handle, 1000, 10).expect("past the end").len(), 0);
    });
}

#[test]
fn an_enum_expands_to_its_active_variant_only()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_value_tree(t);
        let options = FormatOptions::default();

        let circle = d.variable_node(variable(&variables, "circle"), options).expect("circle");
        assert_eq!(circle.summary, "Circle { r: 1.5 }");
        assert_eq!(summaries(&expand_all(&mut d, &circle)), vec![("r", "1.5")]);

        let square = d.variable_node(variable(&variables, "square"), options).expect("square");
        assert_eq!(square.summary, format!("Square(9, {FIXTURE}::Inner {{ x: 90, y: 91 }})"));
        let fields = expand_all(&mut d, &square);
        assert_eq!(
            summaries(&fields),
            vec![("0", "9"), ("1", format!("{FIXTURE}::Inner {{ x: 90, y: 91 }}").as_str())]
        );
        assert_eq!(summaries(&expand_all(&mut d, &fields[1])), vec![("x", "90"), ("y", "91")]);

        let empty = d.variable_node(variable(&variables, "empty"), options).expect("empty");
        assert_eq!(empty.summary, "Empty");
        assert!(empty.children.is_none(), "a variant without fields is a leaf");
    });
}

#[test]
fn pointers_and_paths_expand_and_handles_end_at_resume()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_value_tree(t);
        let options = FormatOptions::default();

        let shared = variable(&variables, "shared");
        let node = d.variable_node(shared, options).expect("shared");
        assert_eq!(node.summary, d.format_variable(shared, options).1);
        let pointee = children(&node);
        assert_eq!((pointee.kind, pointee.count), (ChildKind::Pointee, 1));
        let target = expand_all(&mut d, &node);
        assert_eq!(target[0].name, "*");
        assert_eq!(summaries(&expand_all(&mut d, &target[0])), vec![("x", "3"), ("y", "4")]);

        let inventory = variable(&variables, "inventory");
        let path = Path::parse("inventory.counts[7]").expect("path");
        let node = d.path_node(inventory, &path, options).expect("path node");
        assert_eq!(node.name, "inventory.counts[7]");
        assert_eq!(node.summary, d.format_path(inventory, &path, options).expect("print").1);
        assert_eq!(summaries(&expand_all(&mut d, &node)), vec![("x", "70"), ("y", "71")]);

        let handle = children(&node).handle;
        d.step_over().expect("step over");
        d.wait(Some(Duration::from_secs(5))).expect("wait").expect("a stop");
        let error = d.expand_value(handle, 0, 2).expect_err("a handle from the previous stop");
        assert!(matches!(error, DebuggerError::InvalidArgument(_)), "got {error:?}");
    });
}

#[test]
fn large_map_pages_reach_every_entry_and_late_tree_pages()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_value_tree(t);
        let options = FormatOptions::default();

        // A page past the buckets a preview scans still holds entries, not an empty page.
        let big_hash = d.variable_node(variable(&variables, "big_hash"), options).expect("big_hash");
        let entries = children(&big_hash);
        assert_eq!((entries.kind, entries.count), (ChildKind::Entries, 70_000));
        let late = d.expand_value(entries.handle, 60_000, 10).expect("a late hash page");
        assert_eq!(late.len(), 10, "{late:?}");
        let mut keys = Vec::new();
        let mut start = 0;
        while start < 70_000 {
            let page = d.expand_value(entries.handle, start, 4096).expect("a hash page");
            assert!(!page.is_empty(), "empty page at {start}");
            for node in &page {
                let key: u32 = node.name.parse().expect("u32 key");
                assert_eq!(node.summary, (key + 1).to_string());
                keys.push(key);
            }
            start += page.len() as u64;
        }
        keys.sort_unstable();
        assert_eq!(keys, (0..70_000).collect::<Vec<_>>(), "each entry exactly once");

        let big_tree = d.variable_node(variable(&variables, "big_tree"), options).expect("big_tree");
        let entries = children(&big_tree);
        assert_eq!((entries.kind, entries.count), (ChildKind::Entries, 100_000));
        let late = d.expand_value(entries.handle, 99_997, 10).expect("a late tree page");
        assert_eq!(
            summaries(&late),
            vec![("99997", "99998"), ("99998", "99999"), ("99999", "100000")]
        );
        let middle = d.expand_value(entries.handle, 50_000, 2).expect("a middle tree page");
        assert_eq!(summaries(&middle), vec![("50000", "50001"), ("50001", "50002")]);
    });
}
