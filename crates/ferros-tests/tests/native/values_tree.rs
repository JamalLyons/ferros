//! Value trees: a node per value with a summary, and children expanded by handle a page
//! at a time (issue #450).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::values::{ChildKind, FormatOptions, Path, ValueChildren, ValueNode, Variable};
use ferros_core::{BreakpointLocation, DebuggerError, LaunchSpec, Session, StopEvent};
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
            d.format_variable(inventory, options).text,
            "summary is the print text"
        );
        assert_eq!(root.unavailable, None, "a readable value has no unavailable reason");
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
            let formatted = d.format_path(inventory, &path, options).expect("format path");
            assert_eq!(field.summary, formatted.text, "{}", field.name);
            assert_eq!(field.type_name, formatted.type_name, "{}", field.name);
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
        assert_eq!(node.summary, d.format_variable(shared, options).text);
        let pointee = children(&node);
        assert_eq!((pointee.kind, pointee.count), (ChildKind::Pointee, 1));
        let target = expand_all(&mut d, &node);
        assert_eq!(target[0].name, "*");
        assert_eq!(summaries(&expand_all(&mut d, &target[0])), vec![("x", "3"), ("y", "4")]);
        assert_eq!(target[0].unavailable, None);

        // A raw pointer into unmapped memory expands to a pointee that cannot be read: the
        // child node says why, and its summary is the marker with that reason (issue #805).
        let unmapped = d.variable_node(variable(&variables, "unmapped"), options).expect("unmapped");
        assert_eq!(unmapped.unavailable, None, "the pointer itself is readable");
        let target = expand_all(&mut d, &unmapped);
        let reason = target[0].unavailable.as_deref().expect("the pointee is unreadable");
        assert_eq!(target[0].summary, format!("<unavailable: {reason}>"));

        let inventory = variable(&variables, "inventory");
        let path = Path::parse("inventory.counts[7]").expect("path");
        let node = d.path_node(inventory, &path, options).expect("path node");
        assert_eq!(node.name, "inventory.counts[7]");
        assert_eq!(node.summary, d.format_path(inventory, &path, options).expect("print").text);
        assert_eq!(summaries(&expand_all(&mut d, &node)), vec![("x", "70"), ("y", "71")]);

        let handle = children(&node).handle;
        d.step_over().expect("step over");
        d.wait(Some(Duration::from_secs(5))).expect("wait").expect("a stop");
        let error = d.expand_value(handle, 0, 2).expect_err("a handle from the previous stop");
        assert!(matches!(error, DebuggerError::StaleHandle), "got {error:?}");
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

#[test]
fn memory_and_register_writes_invalidate_value_handles()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_value_tree(t);
        let options = FormatOptions::default();
        let inventory = variable(&variables, "inventory");

        let root = d.variable_node(inventory, options).expect("inventory node");
        let before_mem_write = children(&root).handle;
        let regs = d.read_registers().expect("read registers");
        let sp = regs.sp;
        let byte = d.read_memory(sp, 1).expect("read stack byte");
        d.write_memory(sp, &byte).expect("write stack byte");

        let error = d
            .expand_value(before_mem_write, 0, 1)
            .expect_err("handle from before write_memory must be stale");
        assert!(matches!(error, DebuggerError::StaleHandle), "got {error:?}");

        // Minting a new handle after the write must not resurrect the pre-write handle.
        let after_mem_write = d.variable_node(inventory, options).expect("fresh inventory node");
        let before_reg_write = children(&after_mem_write).handle;
        let error = d
            .expand_value(before_mem_write, 0, 1)
            .expect_err("pre-write handle must stay stale after minting a new handle");
        assert!(matches!(error, DebuggerError::StaleHandle), "got {error:?}");

        d.write_registers(&regs).expect("write registers");
        let error = d
            .expand_value(before_reg_write, 0, 1)
            .expect_err("handle from before write_registers must be stale");
        assert!(matches!(error, DebuggerError::StaleHandle), "got {error:?}");
    });
}

#[test]
fn too_large_local_expands_through_frame_nodes()
{
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        let tag = t.tag();
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path()).arg(tag.as_str()).arg("--large-values"),
            ))
            .expect("launch values_paths --large-values");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "values_paths.rs".to_owned(),
                line: fixture.marker_line("inspect_large_values"),
            })
            .expect("break at inspect_large_values");
        controller.resume(ResumeMode::Continue).expect("resume");

        let thread = loop {
            match controller.next_event(Some(Duration::from_secs(5))).expect("controller alive") {
                Some(ControllerEvent::Stopped(StopEvent::Breakpoint { thread, .. })) => break thread,
                Some(ControllerEvent::Continued { .. }) => {}
                other => panic!("expected the breakpoint stop, got {other:?}"),
            }
        };

        let nodes = controller.frame_nodes(thread, 0).expect("frame_nodes");
        let big_local = nodes
            .iter()
            .find(|node| node.name == "big_local")
            .expect("big_local in inspect_large_values");
        let fields = children(big_local);
        assert_eq!((fields.kind, fields.count), (ChildKind::Fields, 2));
        let expanded = controller.expand_value(fields.handle, 0, 2).expect("expand big_local fields");
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].name, "padding");
        assert_eq!(expanded[1].name, "field");
        assert_eq!(expanded[1].summary, "73");
    });
}

/// `Session::static_node` finds a main-executable static by name and returns a node with
/// the `print` summary and children expandable by handle; an unknown name is `Ok(None)`
/// (issue #619).
#[test]
fn a_static_node_expands_and_an_unknown_static_is_none()
{
    harness::run(|t| {
        let fixture = fixture!("values_statics");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_statics.rs".to_owned(),
            line: fixture.marker_line("inspect"),
        })
        .expect("break at inspect");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let options = FormatOptions::default();

        let table = d
            .static_node("TABLE", options)
            .expect("look up TABLE")
            .expect("TABLE is a static");
        assert_eq!(table.name, "ferros_fixture_values_statics::TABLE");
        assert_eq!(table.type_name.as_deref(), Some("[u32; 4]"));
        assert_eq!(table.summary, "[1, 2, 3, 4]");
        let found = d.static_variable("TABLE").expect("static_variable").expect("TABLE");
        assert_eq!(table.summary, d.format_variable(&found.variable, options).text);
        let elements = children(&table);
        assert_eq!((elements.kind, elements.count), (ChildKind::Elements, 4));
        assert_eq!(
            summaries(&expand_all(&mut d, &table)),
            vec![("[0]", "1"), ("[1]", "2"), ("[2]", "3"), ("[3]", "4")]
        );

        let limit = d
            .static_node("config::LIMIT", options)
            .expect("look up config::LIMIT")
            .expect("config::LIMIT is a static");
        assert_eq!(limit.summary, "512");
        assert!(limit.children.is_none(), "a u16 is a leaf");

        assert!(d.static_node("NO_SUCH_STATIC", options).expect("look up").is_none());
        // A thread-local is not a static `static_node` finds.
        assert!(d.static_node("PER_THREAD", options).expect("look up").is_none());
    });
}

/// A node for a local the optimized `inlined_calls` cannot read at its stop (`start` has
/// an entry-value location in `caller`'s epilogue) carries the reason in `unavailable`,
/// and its summary stays the `print` text; a readable local has none (issue #805).
#[test]
fn an_unreadable_local_node_carries_its_unavailable_reason()
{
    harness::run(|t| {
        let fixture = fixture!("inlined_calls");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "inlined_calls.rs".to_owned(),
            line: fixture.marker_line("after_call") + 1,
        })
        .expect("break in caller's epilogue");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let variables = d.selected_frame_variables().expect("caller locals");
        let options = FormatOptions::default();

        let start = variable(&variables, "start");
        let formatted = d.format_variable(start, options);
        let reason = formatted.unavailable.clone().expect("start is unavailable here");
        let node = d.variable_node(start, options).expect("start node");
        assert_eq!(node.unavailable.as_deref(), Some(reason.as_str()), "{node:?}");
        assert_eq!(node.summary, formatted.text, "summary is unchanged");
        assert_eq!(node.summary, format!("<unavailable: {reason}>"));
        assert!(node.children.is_none());
    });
}

/// A node's `data_address` is where the data a pointer, `Box`, slice, `Vec` or string
/// refers to starts (issue #960); a scalar or an empty container has none.
#[test]
fn a_node_gives_the_address_of_the_data_a_value_refers_to()
{
    harness::run(|t| {
        let fixture = fixture!("values_std");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_std.rs".to_owned(),
            line: fixture.marker_line("inspect"),
        })
        .expect("break at the standard library values");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let variables = d.selected_frame_variables().expect("fixture locals");
        let options = FormatOptions::default();

        let mut point = Vec::new();
        point.extend_from_slice(&(-7_i32).to_le_bytes());
        point.extend_from_slice(&12_i32.to_le_bytes());
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("bytes", vec![1, 2, 3]),
            ("owned", "naïve\n".as_bytes().to_vec()),
            ("text", "café\n\"quoted\"".as_bytes().to_vec()),
            ("point", point),
            ("boxed_array", vec![3, 5]),
            ("boxed_slice", vec![6, 7]),
            ("boxed_str", b"boxed".to_vec()),
        ];
        for (name, expected) in cases {
            let node = d.variable_node(variable(&variables, name), options).expect("node");
            let address = node
                .data_address
                .unwrap_or_else(|| panic!("{name} has no data address: {node:?}"));
            let bytes = d.read_memory(address, expected.len()).expect("read the data");
            assert_eq!(bytes, expected, "the data of {name} at {address}");
        }

        // A path node: a `String` element of a `Vec`, read from target memory.
        let strings = variable(&variables, "strings");
        let node = d
            .path_node(strings, &Path::parse("strings[1]").expect("path"), options)
            .expect("element node");
        let address = node.data_address.expect("a String element's data");
        assert_eq!(d.read_memory(address, 3).expect("read the element"), b"two");

        for name in ["empty", "empty_slice"] {
            let node = d.variable_node(variable(&variables, name), options).expect("node");
            assert_eq!(node.data_address, None, "{name} is empty: {node:?}");
        }
        let slice = variable(&variables, "slice");
        let element = d
            .path_node(slice, &Path::parse("slice[0]").expect("path"), options)
            .expect("element node");
        assert_eq!(element.data_address, None, "a scalar refers to nothing: {element:?}");
    });
}

/// Memory-backed values over the 1 MiB read limit render the same text in
/// `format_variable`/`format_path` and `variable_node`/`path_node` (issue #1014):
/// an array summarizes its prefix from memory, while a struct over the limit reports
/// the read limit as unavailable while remaining expandable.
#[test]
fn over_limit_memory_values_agree_between_format_and_node()
{
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let mut d = t.launch_with_args(&fixture, &["--large-values"]);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_paths.rs".to_owned(),
            line: fixture.marker_line("inspect_large_values"),
        })
        .expect("break at inspect_large_values");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let options = FormatOptions::default();

        // Over-limit static array: both `format_variable` and `variable_node` (and bare-variable
        // `format_path` / `path_node`) render the prefix from memory.
        let big = d.static_variable("BIG").expect("static lookup").expect("BIG static");
        let expected_prefix = "[0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, ...]";
        let formatted_big = d.format_variable(&big.variable, options);
        let node_big = d.variable_node(&big.variable, options).expect("BIG node");
        assert_eq!(formatted_big.text, expected_prefix);
        assert_eq!(formatted_big.unavailable, None);
        assert_eq!(node_big.summary, formatted_big.text);
        assert_eq!(node_big.unavailable, formatted_big.unavailable);
        assert_eq!(node_big.type_name, formatted_big.type_name);
        let big_children = children(&node_big);
        assert_eq!((big_children.kind, big_children.count), (ChildKind::Elements, 1 << 20));

        let big_path = Path::parse("BIG").expect("BIG path");
        let formatted_big_path = d.format_path(&big.variable, &big_path, options).expect("format BIG");
        let node_big_path = d.path_node(&big.variable, &big_path, options).expect("node BIG");
        assert_eq!(formatted_big_path.text, expected_prefix);
        assert_eq!(node_big_path.summary, formatted_big_path.text);
        assert_eq!(node_big_path.unavailable, None);

        // Over-limit local struct: both render `<unavailable: ...>` and agree on the reason.
        let variables = d.selected_frame_variables().expect("locals");
        let big_local = variable(&variables, "big_local");
        let formatted_local = d.format_variable(big_local, options);
        let node_local = d.variable_node(big_local, options).expect("big_local node");
        assert_eq!(
            formatted_local.text,
            "<unavailable: value exceeds the 1048576-byte read limit>"
        );
        assert_eq!(
            formatted_local.unavailable.as_deref(),
            Some("value exceeds the 1048576-byte read limit")
        );
        assert_eq!(node_local.summary, formatted_local.text);
        assert_eq!(node_local.unavailable, formatted_local.unavailable);
        assert_eq!(node_local.type_name, formatted_local.type_name);
        let local_children = children(&node_local);
        assert_eq!((local_children.kind, local_children.count), (ChildKind::Fields, 2));

        let local_path = Path::parse("big_local").expect("big_local path");
        let formatted_local_path = d.format_path(big_local, &local_path, options).expect("format big_local");
        let node_local_path = d.path_node(big_local, &local_path, options).expect("node big_local");
        assert_eq!(node_local_path.summary, formatted_local_path.text);
        assert_eq!(node_local_path.unavailable, formatted_local_path.unavailable);
    });
}

#[test]
fn expanding_a_large_hash_map_page_bulk_prefetches_buckets()
{
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    use ferros_core::backend::record::{BackendCall, RecordingBackend, Trace};
    use ferros_macos::{MacOSBackend, MacOSRuntime, MachOFormat};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Buffer
    {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize>
        {
            self.0.lock().expect("buffer").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()>
        {
            Ok(())
        }
    }

    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let tag = t.tag();
        let buffer = Buffer::default();
        let recording = RecordingBackend::new(MacOSBackend::new().expect("backend"), buffer.clone()).expect("recorder");
        let mut session = Session::new(Box::new(recording), MachOFormat::shared()).with_runtime(MacOSRuntime::shared());
        let spec = LaunchSpec::new(fixture.path())
            .arg(tag.as_str())
            .stdout(ferros_core::backend::StdioSpec::Null)
            .stderr(ferros_core::backend::StdioSpec::Null);
        session.launch(&spec).expect("launch values_paths");
        session
            .set_breakpoint(BreakpointLocation::Line {
                file: "values_paths.rs".to_owned(),
                line: fixture.marker_line("value_tree"),
            })
            .expect("break at value_tree");
        session.resume().expect("resume");
        let stop = session.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let variables = session.selected_frame_variables().expect("fixture locals");
        let options = FormatOptions::default();
        let big_hash = session
            .variable_node(variable(&variables, "big_hash"), options)
            .expect("big_hash");
        let entries = children(&big_hash);

        let before_count = {
            let raw = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8 trace");
            Trace::from_reader(Cursor::new(raw))
                .expect("trace before expand")
                .records
                .len()
        };

        let page = session.expand_value(entries.handle, 0, 4096).expect("expand big_hash page");
        assert_eq!(page.len(), 4096);
        drop(session);

        let raw = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("utf-8 trace");
        let trace = Trace::from_reader(Cursor::new(raw)).expect("trace after expand");
        let read_memory_calls = trace.records[before_count..]
            .iter()
            .filter(|record| matches!(record.call, BackendCall::ReadMemory { .. }))
            .count();
        assert!(
            read_memory_calls < 64,
            "expanding a 4096-entry HashMap page should bulk-prefetch buckets instead of reading per entry (got \
             {read_memory_calls} ReadMemory calls)"
        );
    });
}

/// Issue #1260: `expand_value` defaults to 16 children (`FormatOptions::max_elements`) in
/// REPL, JSON-lines and `ferros rpc`, preserves `start` and `total`, and still allows an
/// explicit `count` up to 4096.
#[test]
fn expand_value_defaults_to_16_children_and_allows_explicit_4096()
{
    use ferros_tests::transcript::{self, Interactive, JsonSession};
    use serde_json::{Value, json};

    let _ = transcript::ferros_bin();

    // JSON-lines: omitted count defaults to 16, explicit start + omitted count defaults to
    // 16, structured args with omitted count default to 16, and explicit 4096 returns 4096.
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let tree_line = fixture.marker_line("value_tree");
        let mut session = JsonSession::launch(t.tag(), &fixture, &["launch", "--json"], &[]);

        let next_json = |session: &mut JsonSession| -> Value {
            let line = session.next_line();
            serde_json::from_str(&line).unwrap_or_else(|err| panic!("not JSON: {err}: {line}"))
        };

        let launched = next_json(&mut session);
        assert_eq!(launched["event"], "launched", "{launched}");

        session.send(&json!({"id": 1, "command": "break", "args": format!("values_paths.rs:{tree_line}")}).to_string());
        let bp = next_json(&mut session);
        assert_eq!(bp["type"], "breakpoint", "{bp}");

        session.send(&json!({"id": 2, "command": "continue"}).to_string());
        loop {
            let msg = next_json(&mut session);
            if msg["event"] == "stopped" {
                break;
            }
        }

        session.send(&json!({"id": 3, "command": "print", "args": "big_hash"}).to_string());
        let printed = next_json(&mut session);
        assert_eq!(printed["type"], "print", "{printed}");
        let handle = printed["data"]["variable"]["children_handle"]
            .as_u64()
            .unwrap_or_else(|| panic!("big_hash missing children_handle: {printed}"));

        // Text args without count: defaults to 16 and reports real total.
        session.send(&json!({"id": 4, "command": "expand_value", "args": handle.to_string()}).to_string());
        let page = next_json(&mut session);
        assert_eq!(page["type"], "value_children", "{page}");
        assert_eq!(page["data"]["start"], 0, "{page}");
        assert_eq!(page["data"]["total"], 70_000, "{page}");
        assert_eq!(page["data"]["children"].as_array().expect("children").len(), 16, "{page}");

        // Text args with start and omitted count: next page of 16.
        session.send(&json!({"id": 5, "command": "expand_value", "args": format!("{handle} 16")}).to_string());
        let next_page = next_json(&mut session);
        assert_eq!(next_page["type"], "value_children", "{next_page}");
        assert_eq!(next_page["data"]["start"], 16, "{next_page}");
        assert_eq!(next_page["data"]["total"], 70_000, "{next_page}");
        assert_eq!(
            next_page["data"]["children"].as_array().expect("children").len(),
            16,
            "{next_page}"
        );

        // Structured args with omitted count: defaults to 16.
        session.send(&json!({"id": 6, "command": "expand_value", "args": {"handle": handle}}).to_string());
        let structured = next_json(&mut session);
        assert_eq!(structured["type"], "value_children", "{structured}");
        assert_eq!(structured["data"]["start"], 0, "{structured}");
        assert_eq!(structured["data"]["total"], 70_000, "{structured}");
        assert_eq!(
            structured["data"]["children"].as_array().expect("children").len(),
            16,
            "{structured}"
        );

        // Explicit count of 4096 still returns 4096 children.
        session.send(&json!({"id": 7, "command": "expand_value", "args": format!("{handle} 0 4096")}).to_string());
        let full = next_json(&mut session);
        assert_eq!(full["type"], "value_children", "{full}");
        assert_eq!(full["data"]["start"], 0, "{full}");
        assert_eq!(full["data"]["total"], 70_000, "{full}");
        assert_eq!(full["data"]["children"].as_array().expect("children").len(), 4096);

        session.send(&json!({"id": 8, "command": "quit"}).to_string());
        let _ = next_json(&mut session);
        let (status, _) = session.finish();
        assert!(status.success(), "ferros exited with {status}");
    });

    // REPL text mode: `expand_value <h>` without count prints 16 lines.
    harness::run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let tree_line = fixture.marker_line("value_tree");
        let mut repl = Interactive::launch(&tag, &fixture, &[]);
        repl.send(&format!("break values_paths.rs:{tree_line}"));
        repl.send("continue");
        let printed = repl.send("print big_hash");
        let handle = printed
            .trim()
            .rsplit_once(" #")
            .and_then(|(_, id)| id.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("no handle on print big_hash line: {printed:?}"));

        let page = repl.send(&format!("expand_value {handle}"));
        assert_eq!(page.lines().count(), 16, "REPL expand_value default page:\n{page}");

        let _ = repl.send("kill");
        let (status, _) = repl.finish();
        assert!(status.success(), "ferros exited with {status}");
    });
}
