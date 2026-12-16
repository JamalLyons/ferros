//! Coroutine state machines (`async fn`, `async` blocks) render their state, live fields
//! and awaited futures, and expand in value trees (issue #1075).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::values::{ChildKind, FormatOptions, Path, ValueChildren, ValueNode, Variable};
use ferros_core::{Session, StopEvent};
use ferros_tests::{fixture, harness};

const FIXTURE: &str = "ferros_fixture_async_futures";
const INFERRED: &str = " (type inferred from vtable methods)";

fn stop_at_inspect(t: &harness::TestContext) -> (harness::Debuggee, Vec<Variable>)
{
    let fixture = fixture!("async_futures");
    let mut d = t.launch(&fixture);
    d.set_breakpoint(fixture.marker_location("inspect"))
        .expect("break at the futures");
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

/// The value a `Pin<Box<_>>` node points at: its one `*` child.
fn pointee(session: &mut Session, node: &ValueNode) -> ValueNode
{
    let pointee = children(node);
    assert_eq!((pointee.kind, pointee.count), (ChildKind::Pointee, 1), "{node:?}");
    let mut nodes = session.expand_value(pointee.handle, 0, 1).expect("expand the pointee");
    nodes.pop().expect("one pointee")
}

fn summaries(nodes: &[ValueNode]) -> Vec<(&str, &str)>
{
    nodes.iter().map(|node| (node.name.as_str(), node.summary.as_str())).collect()
}

fn leaf_suspended(doubled: u32, seed: u32) -> String
{
    format!("Suspend0 {{ doubled: {doubled}, __awaitee: {FIXTURE}::YieldOnce {{ yielded: true }}, seed: {seed} }}")
}

#[test]
fn print_renders_each_coroutine_state()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let options = FormatOptions::default();
        let mut print = |name: &str| d.format_variable(variable(&variables, name), options).text;

        assert_eq!(print("unresumed"), "Unresumed { base: 3 }");
        assert_eq!(
            print("first_await"),
            format!("Suspend0 {{ __awaitee: {}, base: 5 }}", leaf_suspended(10, 5))
        );
        assert_eq!(
            print("second_await"),
            format!("Suspend1 {{ first: 11, __awaitee: {}, base: 5 }}", leaf_suspended(22, 11))
        );
        assert_eq!(print("finished"), "Returned");
        assert_eq!(print("panicked"), "Panicked");
        assert_eq!(
            print("block"),
            format!("Suspend0 {{ inner: 42, __awaitee: {FIXTURE}::YieldOnce {{ yielded: true }}, label: 40 }}")
        );
    });
}

#[test]
fn boxed_dyn_futures_resolve_to_their_coroutine()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let options = FormatOptions::default();
        let mut print = |name: &str| d.format_variable(variable(&variables, name), options).text;

        assert_eq!(
            print("boxed"),
            format!(
                "{FIXTURE}::middle::{{async_fn_env#0}} = Suspend0 {{ __awaitee: {}, base: 7 }}{INFERRED}",
                leaf_suspended(14, 7)
            )
        );
        assert_eq!(
            print("awaits_dyn"),
            format!(
                "Suspend0 {{ __awaitee: {FIXTURE}::leaf::{{async_fn_env#0}} = {}{INFERRED}, seed: 9 }}",
                leaf_suspended(18, 9)
            )
        );
    });
}

#[test]
fn paths_reach_fields_of_the_active_state_and_name_the_others()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let options = FormatOptions::default();
        let second_await = variable(&variables, "second_await");
        let mut print = |path: &str| {
            let path = Path::parse(path).expect("path");
            d.format_path(second_await, &path, options).map(|value| value.text)
        };
        assert_eq!(print("second_await.first").expect("a local"), "11");
        assert_eq!(print("second_await.__awaitee.doubled").expect("a nested local"), "22");

        let unresumed = variable(&variables, "unresumed");
        let path = Path::parse("unresumed.first").expect("path");
        let error = d
            .format_path(unresumed, &path, options)
            .expect_err("a field of another state");
        assert!(
            error.to_string().contains("is Unresumed, not Suspend1"),
            "error names states: {error}"
        );
    });
}

#[test]
fn coroutines_expand_to_the_live_fields_of_their_state()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let options = FormatOptions::default();

        let unresumed = d
            .variable_node(variable(&variables, "unresumed"), options)
            .expect("unresumed");
        assert_eq!(unresumed.summary, "Unresumed { base: 3 }");
        assert_eq!(summaries(&expand_all(&mut d, &unresumed)), vec![("base", "3")]);

        let boxed = d
            .variable_node(variable(&variables, "second_await"), options)
            .expect("second_await");
        let second = pointee(&mut d, &boxed);
        assert_eq!(second.summary, boxed.summary, "the box shows its coroutine");
        let fields = expand_all(&mut d, &second);
        let names: Vec<_> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, vec!["first", "__awaitee", "base"]);
        let awaitee = &fields[1];
        assert_eq!(
            awaitee.type_name.as_deref(),
            Some(format!("{FIXTURE}::leaf::{{async_fn_env#0}}").as_str())
        );
        assert_eq!(awaitee.summary, leaf_suspended(22, 11));
        assert_eq!(
            summaries(&expand_all(&mut d, awaitee)),
            vec![
                ("doubled", "22"),
                ("__awaitee", format!("{FIXTURE}::YieldOnce {{ yielded: true }}").as_str()),
                ("seed", "11"),
            ]
        );

        for finished in ["finished", "panicked"] {
            let boxed = d.variable_node(variable(&variables, finished), options).expect(finished);
            let node = pointee(&mut d, &boxed);
            assert!(node.children.is_none(), "{finished} has no live fields: {node:?}");
        }
    });
}

#[test]
fn a_boxed_dyn_future_expands_to_its_coroutine()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let options = FormatOptions::default();

        let boxed = d.variable_node(variable(&variables, "boxed"), options).expect("boxed");
        let concrete = pointee(&mut d, &boxed);
        assert_eq!(
            concrete.type_name.as_deref(),
            Some(format!("{FIXTURE}::middle::{{async_fn_env#0}}").as_str())
        );
        assert_eq!(
            concrete.summary,
            format!("Suspend0 {{ __awaitee: {}, base: 7 }}", leaf_suspended(14, 7))
        );
        let fields = expand_all(&mut d, &concrete);
        let names: Vec<_> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, vec!["__awaitee", "base"]);

        // A coroutine awaiting a `Pin<Box<dyn Future>>` expands through it.
        let awaits_dyn = d
            .variable_node(variable(&variables, "awaits_dyn"), options)
            .expect("awaits_dyn");
        let coroutine = pointee(&mut d, &awaits_dyn);
        let fields = expand_all(&mut d, &coroutine);
        let awaitee = fields
            .iter()
            .find(|field| field.name == "__awaitee")
            .expect("the awaited future");
        let inner = pointee(&mut d, awaitee);
        assert_eq!(inner.summary, leaf_suspended(18, 9));
        assert_eq!(
            summaries(&expand_all(&mut d, &inner)),
            vec![
                ("doubled", "18"),
                ("__awaitee", format!("{FIXTURE}::YieldOnce {{ yielded: true }}").as_str()),
                ("seed", "9"),
            ]
        );
    });
}
