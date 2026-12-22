//! Read-only value queries from a stopped Rust program: filter, project and count a
//! collection in the debugger within budgets (issue #1276).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::values::{
    BudgetLimit, FormatOptions, Path, Query, QueryOptions, QueryOutput, QueryValue, ValueNode, Variable, VariantCount,
};
use ferros_core::{Address, BreakpointLocation, StopEvent};
use ferros_tests::{fixture, harness};

fn stop_at_query(t: &harness::TestContext) -> (harness::Debuggee, Vec<Variable>)
{
    let fixture = fixture!("values_query");
    let mut d = t.launch(&fixture);
    d.set_breakpoint(BreakpointLocation::Line {
        file: "values_query.rs".to_owned(),
        line: fixture.marker_line("query"),
    })
    .expect("break at the query values");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
    assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
    let variables = d.selected_frame_variables().expect("fixture locals");
    (d, variables)
}

/// The default options with time to spare. The default time budget (250 ms) ends a walk of
/// 3,000 elements early on a loaded Mac; `ferros-core`'s unit tests cover running out of it.
fn unhurried() -> QueryOptions
{
    let mut options = QueryOptions::default();
    options.budget.max_time = Duration::from_secs(20);
    options
}

fn run(d: &mut harness::Debuggee, variables: &[Variable], text: &str, options: QueryOptions) -> QueryOutput
{
    let query = Query::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"));
    let root = variables
        .iter()
        .find(|variable| variable.name == query.path().root())
        .unwrap_or_else(|| panic!("no local {}", query.path().root()));
    d.query(root, &query, options)
        .unwrap_or_else(|error| panic!("{text}: {error}"))
}

fn nodes(output: &QueryOutput) -> Vec<(&str, &str)>
{
    let nodes: &[ValueNode] = match &output.value {
        QueryValue::Nodes(nodes) => nodes,
        QueryValue::Extreme(Some(node)) => std::slice::from_ref(node),
        other => panic!("not nodes: {other:?}"),
    };
    nodes.iter().map(|node| (node.name.as_str(), node.summary.as_str())).collect()
}

fn count(output: &QueryOutput) -> u64
{
    match output.value {
        QueryValue::Count(count) => count,
        ref other => panic!("not a count: {other:?}"),
    }
}

/// An address read from a pointer-sized place the path selects.
fn address_at(d: &mut harness::Debuggee, variables: &[Variable], path: &str) -> Address
{
    let path = Path::parse(path).expect("path");
    let root = variables.iter().find(|variable| variable.name == path.root()).expect("root");
    let node = d.path_node(root, &path, FormatOptions::default()).expect("path node");
    node.address.unwrap_or_else(|| panic!("{path} has no address"))
}

#[test]
fn a_vec_of_results_is_counted_and_filtered_by_variant()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_query(t);
        let options = unhurried();

        let output = run(&mut d, &variables, "results | len", options);
        assert_eq!((count(&output), output.visited, output.total), (3000, 0, Some(3000)));

        let output = run(&mut d, &variables, "results | variants", options);
        assert_eq!(
            output.value,
            QueryValue::Variants {
                counts: vec![
                    VariantCount {
                        name: "Ok".to_owned(),
                        count: 2996
                    },
                    VariantCount {
                        name: "Err".to_owned(),
                        count: 4
                    },
                ],
                other: 0,
            }
        );
        assert_eq!((output.visited, output.budget_exceeded), (3000, None));

        let output = run(&mut d, &variables, "results | where is Err | map .0", options);
        assert_eq!(
            nodes(&output),
            vec![
                ("[749]", r#""e749""#),
                ("[1499]", r#""e1499""#),
                ("[2249]", r#""e2249""#),
                ("[2999]", r#""e2999""#),
            ]
        );
        let output = run(&mut d, &variables, "results | slice 2998..", options);
        assert_eq!(nodes(&output), vec![("[2998]", "Ok(2998)"), ("[2999]", r#"Err("e2999")"#)]);
        assert_eq!(output.visited, 2, "a leading slice visits only its range");
        let output = run(&mut d, &variables, "results | where is Ok | map .0 | max", options);
        assert_eq!(nodes(&output), vec![("[2998]", "2998")]);
    });
}

#[test]
fn structs_and_maps_are_projected_compared_and_keyed()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_query(t);
        let options = unhurried();

        let output = run(&mut d, &variables, "jobs | where .id > 1 | map .name", options);
        assert_eq!(nodes(&output), vec![("[0]", r#""fetch""#), ("[2]", r#""store""#)]);
        let output = run(&mut d, &variables, "jobs | where .state is Err | map .state.0", options);
        assert_eq!(nodes(&output), vec![("[1]", r#""bad input""#)]);
        let output = run(&mut d, &variables, r#"jobs | where .name == "store" | count"#, options);
        assert_eq!(count(&output), 1);
        let output = run(&mut d, &variables, "jobs | map .name | min", options);
        assert_eq!(nodes(&output), vec![("[0]", r#""fetch""#)]);

        let output = run(&mut d, &variables, "scores | keys", options);
        let QueryValue::Keys(mut keys) = output.value else {
            panic!("keys");
        };
        keys.sort();
        assert_eq!(keys, [r#""ann""#, r#""bob""#, r#""cy""#]);
        let output = run(&mut d, &variables, "scores | where >= 12 | count", options);
        assert_eq!(count(&output), 2);
        let output = run(&mut d, &variables, "list | map . | max", options);
        assert_eq!(nodes(&output), vec![("[3]", "4")]);
    });
}

#[test]
fn budgets_return_a_partial_result_with_a_cursor()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_query(t);
        let mut options = unhurried();
        options.budget.max_visited = 1000;

        let output = run(&mut d, &variables, "results | where is Err | count", options);
        assert_eq!(count(&output), 1, "only [749] is in the first 1000");
        let exceeded = output.budget_exceeded.expect("over the element budget");
        assert_eq!((exceeded.limit, exceeded.cursor), (BudgetLimit::Elements, 1000));
        assert_eq!((output.visited, output.total), (1000, Some(3000)));

        options.start = exceeded.cursor;
        options.budget.max_visited = 10_000;
        let output = run(&mut d, &variables, "results | where is Err | count", options);
        assert_eq!(count(&output), 3, "the rest, from the cursor");
        assert_eq!((output.visited, output.budget_exceeded), (2000, None));

        let mut options = unhurried();
        options.budget.max_bytes = 1;
        let output = run(&mut d, &variables, "results | variants", options);
        assert_eq!(
            output.budget_exceeded.map(|exceeded| exceeded.limit),
            Some(BudgetLimit::Bytes)
        );
    });
}

#[test]
fn corrupt_lengths_and_cyclic_links_end_the_walk()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_query(t);
        let options = unhurried();
        // Variables keep the bytes they were read with: read them again after a write.
        let reread = |d: &mut harness::Debuggee| d.selected_frame_variables().expect("fixture locals");

        // A LinkedList whose length says 2^40 nodes: the walk stops at the traversal limit
        // or at the missing links, never reads 2^40 nodes.
        let len = address_at(&mut d, &variables, "list.len");
        d.write_memory(len, &(1_u64 << 40).to_le_bytes()).expect("corrupt the length");
        let variables = reread(&mut d);
        let output = run(&mut d, &variables, "list | count", options);
        assert_eq!(output.total, Some(1 << 40));
        let reason = output.incomplete.expect("the walk cannot finish");
        assert!(reason.contains("LinkedList"), "{reason}");
        assert!(output.visited < 5000, "{}", output.visited);

        // A LinkedList whose first node links back to itself.
        let head = address_at(&mut d, &variables, "(*cyclic.head.0.pointer).next");
        let node = address_at(&mut d, &variables, "*cyclic.head.0.pointer");
        d.write_memory(head, &node.value().to_le_bytes())
            .expect("link the head to itself");
        let output = run(&mut d, &variables, "cyclic | count", options);
        let reason = output.incomplete.expect("the walk cannot finish");
        assert!(reason.contains("repeated LinkedList node"), "{reason}");
        assert_eq!(output.total, Some(3));
    });
}
