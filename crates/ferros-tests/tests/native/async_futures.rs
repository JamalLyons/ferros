//! Coroutine state machines (`async fn`, `async` blocks) render their state, live fields
//! and awaited futures, and expand in value trees (issue #1075); a suspended future
//! unwinds into a logical async call chain with each `.await`'s source line (issue #1076),
//! also through `ManuallyDrop`, `UnsafeCell`, `Cell` and `RefCell` (issue #1097).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::values::{ChildKind, FormatOptions, Path, ValueChildren, ValueNode, Variable};
use ferros_core::{AsyncFrame, AsyncFrameVariables, CoroutineState, DebuggerError, Session, StopEvent};
use ferros_tests::two_versions::TwoVersions;
use ferros_tests::{fixture, harness, transcript};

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

/// The variables of each of `frames`, read in the stop they were made in.
fn frame_variables(session: &mut Session, frames: &[AsyncFrame]) -> Vec<AsyncFrameVariables>
{
    frames
        .iter()
        .map(|frame| {
            session
                .async_frame_variables(frame, FormatOptions::default())
                .expect("frame variables")
        })
        .collect()
}

/// `(function, state, .await line)` of each frame, and that every `.await` is in the
/// fixture's source file.
fn frame_summaries(frames: &[AsyncFrame]) -> Vec<(&str, CoroutineState, Option<u32>)>
{
    frames
        .iter()
        .map(|frame| {
            if let Some(location) = &frame.await_location {
                assert!(
                    location.file.ends_with("async_futures/main.rs"),
                    "{} awaits in {}",
                    frame.function,
                    location.file
                );
                assert_eq!(location.column, None, "DWARF records no column");
            }
            let line = frame.await_location.as_ref().and_then(|location| location.line);
            (frame.function.as_str(), frame.state, line)
        })
        .collect()
}

#[test]
fn a_nested_chain_unwinds_to_one_frame_per_awaited_coroutine()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let (mut d, variables) = stop_at_inspect(t);
        let frames = d.async_frames(variable(&variables, "nested")).expect("async frames");
        assert_eq!(
            frame_summaries(&frames),
            vec![
                (
                    format!("{FIXTURE}::leaf").as_str(),
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("leaf_await"))
                ),
                (
                    format!("{FIXTURE}::middle").as_str(),
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("middle_first_await"))
                ),
                (
                    format!("{FIXTURE}::outer").as_str(),
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("outer_await"))
                ),
            ]
        );
        let indexes: Vec<_> = frames.iter().map(AsyncFrame::suspend_index).collect();
        assert_eq!(indexes, vec![Some(0); 3]);
        let types: Vec<_> = frames.iter().map(|frame| frame.coroutine_type.as_str()).collect();
        assert_eq!(
            types,
            vec![
                format!("{FIXTURE}::leaf::{{async_fn_env#0}}").as_str(),
                format!("{FIXTURE}::middle::{{async_fn_env#0}}").as_str(),
                format!("{FIXTURE}::outer::{{async_fn_env#0}}").as_str(),
            ]
        );

        // Each frame's awaited future: the innermost awaits a plain future, every other
        // frame awaits the previous (inner) frame's coroutine.
        let variables = frame_variables(&mut d, &frames);
        let awaitees: Vec<_> = variables
            .iter()
            .map(|frame| frame.awaitee.as_ref().expect("a suspended frame awaits").summary.as_str())
            .collect();
        assert_eq!(
            awaitees,
            vec![
                format!("{FIXTURE}::YieldOnce {{ yielded: true }}").as_str(),
                leaf_suspended(8, 4).as_str(),
                format!("Suspend0 {{ __awaitee: {}, base: 4 }}", leaf_suspended(8, 4)).as_str(),
            ]
        );
    });
}

#[test]
fn each_async_frame_exposes_its_live_locals_and_upvars()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let frames = d.async_frames(variable(&variables, "nested")).expect("async frames");
        let read = frame_variables(&mut d, &frames);
        let fields = |nodes: &[ValueNode]| -> Vec<(String, String)> {
            nodes.iter().map(|node| (node.name.clone(), node.summary.clone())).collect()
        };
        let owned = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|&(name, summary)| (name.to_owned(), summary.to_owned()))
                .collect()
        };
        let [leaf, middle, outer] = read.as_slice() else {
            panic!("three frames: {frames:?}");
        };
        assert_eq!(fields(&leaf.locals), owned(&[("doubled", "8")]));
        assert_eq!(fields(&leaf.upvars), owned(&[("seed", "4")]));
        assert_eq!(fields(&middle.locals), owned(&[]));
        assert_eq!(fields(&middle.upvars), owned(&[("base", "4")]));
        assert_eq!(fields(&outer.locals), owned(&[("offset", "104")]));
        assert_eq!(fields(&outer.upvars), owned(&[("start", "4")]));

        // The awaited future expands like any value node.
        let awaitee = outer.awaitee.as_ref().expect("outer awaits middle");
        assert_eq!(
            summaries(&expand_all(&mut d, awaitee)).first().map(|&(name, _)| name),
            Some("__awaitee")
        );

        // At `middle`'s second `.await` the first result is a live local, and the line is
        // the second `.await`'s.
        let fixture = fixture!("async_futures");
        let frames = d.async_frames(variable(&variables, "second_await")).expect("async frames");
        let [_, middle_frame] = frames.as_slice() else {
            panic!("two frames: {frames:?}");
        };
        assert_eq!(
            (middle_frame.state, middle_frame.suspend_index()),
            (CoroutineState::Suspend(1), Some(1))
        );
        assert_eq!(
            middle_frame.await_location.as_ref().and_then(|location| location.line),
            Some(fixture.marker_line("middle_second_await"))
        );
        let read = frame_variables(&mut d, &frames);
        let [leaf, middle] = read.as_slice() else {
            panic!("two frames: {frames:?}");
        };
        assert_eq!(fields(&middle.locals), owned(&[("first", "11")]));
        assert_eq!(fields(&leaf.locals), owned(&[("doubled", "22")]));
        assert_eq!(fields(&leaf.upvars), owned(&[("seed", "11")]));

        // An `async` block's local and its captured upvar.
        let frames = d.async_frames(variable(&variables, "block")).expect("async frames");
        let read = frame_variables(&mut d, &frames);
        let [block] = read.as_slice() else {
            panic!("one frame: {frames:?}");
        };
        assert_eq!(fields(&block.locals), owned(&[("inner", "42")]));
        assert_eq!(fields(&block.upvars), owned(&[("label", "40")]));

        // Before its first poll a coroutine holds its upvars and awaits nothing.
        let frames = d.async_frames(variable(&variables, "unresumed")).expect("async frames");
        let read = frame_variables(&mut d, &frames);
        let [unresumed] = read.as_slice() else {
            panic!("one frame: {frames:?}");
        };
        assert_eq!(fields(&unresumed.locals), owned(&[]));
        assert_eq!(fields(&unresumed.upvars), owned(&[("base", "3")]));
        assert!(unresumed.awaitee.is_none(), "{unresumed:?}");

        // A finished coroutine holds nothing live.
        let frames = d.async_frames(variable(&variables, "finished")).expect("async frames");
        let read = frame_variables(&mut d, &frames);
        let [finished] = read.as_slice() else {
            panic!("one frame: {frames:?}");
        };
        assert_eq!(fields(&finished.locals), owned(&[]));
        assert_eq!(fields(&finished.upvars), owned(&[]));
        assert!(finished.awaitee.is_none(), "{finished:?}");
    });
}

#[test]
fn a_local_that_shadows_a_parameter_is_one_local()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let (mut d, variables) = stop_at_inspect(t);
        let frames = d.async_frames(variable(&variables, "shadowed")).expect("async frames");
        let read = frame_variables(&mut d, &frames);
        let [shadow] = read.as_slice() else {
            panic!("one frame: {frames:?}");
        };
        assert_eq!(
            frame_summaries(&frames),
            vec![(
                format!("{FIXTURE}::shadow").as_str(),
                CoroutineState::Suspend(0),
                Some(fixture.marker_line("shadow_await"))
            )]
        );
        let fields = |nodes: &[ValueNode]| -> Vec<(String, String)> {
            nodes.iter().map(|node| (node.name.clone(), node.summary.clone())).collect()
        };
        // `let id = id + 1` is the local, 21. rustc stores the parameter (20) only until
        // that `let`: its `Suspend0` lists the upvar `id` again at the local's offset, so
        // the parameter is not live there and is listed nowhere, and the local once.
        assert_eq!(fields(&shadow.locals), vec![("id".to_owned(), "21".to_owned())]);
        assert_eq!(fields(&shadow.upvars), vec![]);
        assert_eq!(
            shadow.awaitee.as_ref().map(|awaitee| awaitee.summary.as_str()),
            Some(format!("{FIXTURE}::YieldOnce {{ yielded: true }}").as_str())
        );
    });
}

#[test]
fn async_chains_follow_boxed_dyn_futures_and_stop_at_unsuspended_ones()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let (mut d, variables) = stop_at_inspect(t);
        let mut chain = |name: &str| {
            let frames = d.async_frames(variable(&variables, name)).expect(name);
            frame_summaries(&frames)
                .into_iter()
                .map(|(function, state, line)| (function.to_owned(), state, line))
                .collect::<Vec<_>>()
        };
        let frame =
            |function: &str, state: CoroutineState, line: Option<u32>| (format!("{FIXTURE}::{function}"), state, line);

        // `dynamic` awaits a `Pin<Box<dyn Future>>` holding `leaf`.
        assert_eq!(
            chain("awaits_dyn"),
            vec![
                frame("leaf", CoroutineState::Suspend(0), Some(fixture.marker_line("leaf_await"))),
                frame(
                    "dynamic",
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("dynamic_await"))
                ),
            ]
        );
        // The root itself behind a `Pin<Box<dyn Future>>`.
        assert_eq!(
            chain("boxed"),
            vec![
                frame("leaf", CoroutineState::Suspend(0), Some(fixture.marker_line("leaf_await"))),
                frame(
                    "middle",
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("middle_first_await"))
                ),
            ]
        );
        // A coroutine that is not suspended is one frame with no `.await`.
        assert_eq!(chain("unresumed"), vec![frame("middle", CoroutineState::Unresumed, None)]);
        assert_eq!(chain("finished"), vec![frame("leaf", CoroutineState::Returned, None)]);
        // An `async` block names its enclosing function and its own index, which rustc
        // assigns.
        let block = chain("block");
        let [(function, state, line)] = block.as_slice() else {
            panic!("one frame: {block:?}");
        };
        let index = function
            .strip_prefix(&format!("{FIXTURE}::main::{{async_block#"))
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or_else(|| panic!("an async block's function: {function}"));
        assert!(index.parse::<u32>().is_ok(), "{function}");
        assert_eq!(
            (*state, *line),
            (CoroutineState::Suspend(0), Some(fixture.marker_line("block_await")))
        );
        // A value that holds no coroutine has no chain.
        assert_eq!(chain("label"), vec![]);
    });
}

#[test]
fn async_chains_follow_transparent_wrappers_to_the_coroutine()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let (mut d, variables) = stop_at_inspect(t);
        let mut chain = |name: &str| {
            let frames = d.async_frames(variable(&variables, name)).expect(name);
            frame_summaries(&frames)
                .into_iter()
                .map(|(function, state, line)| (function.to_owned(), state, line))
                .collect::<Vec<_>>()
        };
        let frame =
            |function: &str, state: CoroutineState, line: Option<u32>| (format!("{FIXTURE}::{function}"), state, line);

        // `Pin<Box<ManuallyDrop<F>>>`: a wrapper inside a pointer.
        assert_eq!(
            chain("in_manually_drop"),
            vec![frame("leaf", CoroutineState::Unresumed, None)]
        );
        // `UnsafeCell<F>` and `Cell<F>` (`Cell { value: UnsafeCell<F> }`) at the root.
        assert_eq!(
            chain("in_unsafe_cell"),
            vec![frame("middle", CoroutineState::Unresumed, None)]
        );
        assert_eq!(chain("in_cell"), vec![frame("leaf", CoroutineState::Unresumed, None)]);
        // `RefCell<ManuallyDrop<F>>`: nested wrappers past the `RefCell`'s borrow flag.
        assert_eq!(chain("in_ref_cell"), vec![frame("middle", CoroutineState::Unresumed, None)]);
        // `RefCell<Pin<Box<F>>>`: a suspended chain behind a wrapper and a pointer.
        assert_eq!(
            chain("in_ref_cell_box"),
            vec![
                frame("leaf", CoroutineState::Suspend(0), Some(fixture.marker_line("leaf_await"))),
                frame(
                    "middle",
                    CoroutineState::Suspend(0),
                    Some(fixture.marker_line("middle_first_await"))
                ),
                frame("outer", CoroutineState::Suspend(0), Some(fixture.marker_line("outer_await"))),
            ]
        );
        // A user struct of one field is not a wrapper, even around a coroutine.
        assert_eq!(chain("in_user_struct"), vec![]);
        // A wrapper around a value that is not a future has no chain.
        assert_eq!(chain("not_a_future"), vec![]);
    });
}

#[test]
fn async_frames_are_metadata_whose_variables_read_on_demand_in_their_stop()
{
    harness::run(|t| {
        let (mut d, variables) = stop_at_inspect(t);
        let nested = variable(&variables, "nested");
        let frames = d.async_frames(nested).expect("async frames");
        let [leaf, middle, outer] = frames.as_slice() else {
            panic!("three frames: {frames:?}");
        };

        // The outermost coroutine is the one the variable's `Pin<Box<_>>` points at, and
        // each frame has its own address.
        let boxed = d.variable_node(nested, FormatOptions::default()).expect("nested");
        assert!(boxed.data_address.is_some(), "{boxed:?}");
        assert_eq!(outer.address, boxed.data_address);
        let addresses: Vec<_> = frames.iter().map(|frame| frame.address.expect("in memory")).collect();
        assert!(
            addresses
                .iter()
                .enumerate()
                .all(|(at, address)| !addresses[..at].contains(address)),
            "distinct addresses: {addresses:?}"
        );
        assert_eq!(
            [leaf.state, middle.state, outer.state].map(|state| state.to_string()),
            ["Suspend0"; 3].map(str::to_owned)
        );

        // The same frame formats with whatever options the caller passes, at read time.
        let full = d.async_frame_variables(outer, FormatOptions::default()).expect("variables");
        let shallow = FormatOptions {
            max_depth: 1,
            ..FormatOptions::default()
        };
        let short = d.async_frame_variables(outer, shallow).expect("variables");
        let summary = |read: &AsyncFrameVariables| read.awaitee.as_ref().expect("awaits").summary.clone();
        assert!(summary(&full).contains("YieldOnce"), "{full:?}");
        assert!(!summary(&short).contains("YieldOnce"), "{short:?}");
        assert_eq!(short.upvars.len(), full.upvars.len());

        // A frame's variables are read in the stop the frame was made in.
        d.step_over().expect("next");
        let stepped = d.wait(Some(Duration::from_secs(5))).expect("wait step");
        assert!(matches!(stepped, Some(StopEvent::SingleStep { .. })), "got {stepped:?}");
        let error = d
            .async_frame_variables(outer, FormatOptions::default())
            .expect_err("a frame from an earlier stop");
        assert!(matches!(error, DebuggerError::StaleHandle), "got {error:?}");
    });
}

/// Compiler-saved fields without a source name, such as the drop flag rustc keeps for a
/// parameter an `.await` moves (DWARF `__2`), are not an async frame's locals (#1234).
#[test]
fn an_async_frame_lists_no_compiler_saved_fields()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let (mut d, variables) = stop_at_inspect(t);
        let frames = d.async_frames(variable(&variables, "consuming")).expect("async frames");
        assert_eq!(
            frame_summaries(&frames),
            vec![(
                format!("{FIXTURE}::consume").as_str(),
                CoroutineState::Suspend(0),
                Some(fixture.marker_line("consume_await"))
            )]
        );
        let read = frame_variables(&mut d, &frames);
        let [consume] = read.as_slice() else {
            panic!("one frame: {frames:?}");
        };
        let names = |nodes: &[ValueNode]| -> Vec<String> { nodes.iter().map(|node| node.name.clone()).collect() };
        assert_eq!(names(&consume.locals), vec!["scaled".to_owned()], "{consume:?}");
        assert!(names(&consume.upvars).contains(&"index".to_owned()), "{consume:?}");
        assert!(
            consume.locals.iter().chain(&consume.upvars).all(|node| !node
                .name
                .trim_start_matches('_')
                .bytes()
                .all(|byte| byte.is_ascii_digit())),
            "{consume:?}"
        );
    });
}

/// The locals of a running `async fn` body omit rustc's resume argument `_task_context`
/// (#1234).
#[test]
fn a_running_async_fn_lists_no_task_context()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(fixture.marker_location("running_body"))
            .expect("break in the async fn body");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let variables = d.selected_frame_variables().expect("async fn locals");
        let names: Vec<&str> = variables.iter().map(|variable| variable.name.as_str()).collect();
        assert!(names.contains(&"seed"), "{names:?}");
        assert!(!names.contains(&"_task_context"), "{names:?}");
    });
}

/// Break at `marker`, an `.await` line in `function`, and check that the first stop is
/// there, as lldb's is: the line has one site per lexical block, so the poll path and the
/// resume path after a suspension each get one (issue #1243).
fn assert_first_stop_at_await(marker: &'static str, function: &'static str)
{
    harness::run(move |t| {
        let fixture = fixture!("async_futures");
        let mut d = t.launch(&fixture);
        let id = d
            .set_breakpoint(fixture.marker_location(marker))
            .unwrap_or_else(|err| panic!("break at {marker}: {err}"));
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "{marker}: got {stop:?}");
        let hit = d.breakpoint_hit().expect("a logical breakpoint hit");
        assert_eq!(hit.id, id, "{marker}");
        assert_eq!(
            hit.site.position.function.as_deref(),
            Some(format!("{FIXTURE}::{function}::{{closure#0}}").as_str()),
            "{marker}: {hit:?}"
        );
        assert_eq!(hit.site.position.line, Some(fixture.marker_line(marker)), "{marker}: {hit:?}");
    });
}

/// Issue #1243: with only the resume path's site, `shadow_await` never stopped.
#[test]
fn an_await_line_breakpoint_stops_at_the_first_poll()
{
    assert_first_stop_at_await("shadow_await", "shadow");
}

/// Issue #1243: with only the resume path's site, `consume_await` first stopped in the
/// coroutine's drop glue at the end of `main`.
#[test]
fn an_await_line_breakpoint_stops_before_the_drop_glue()
{
    assert_first_stop_at_await("consume_await", "consume");
}

/// `async_dylib`'s program awaits a `Pin<Box<dyn Future>>` whose coroutine the library it
/// `dlopen`s defines (#1099): the chain continues in the library's types, and the
/// library's frame reads its variables there.
#[test]
fn an_async_chain_continues_into_a_dyn_future_another_image_defines()
{
    harness::run(|t| {
        let fixture = fixture!("async_dylib");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(fixture.marker_location("inspect"))
            .expect("break with both coroutines suspended");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let variables = d.selected_frame_variables().expect("fixture locals");

        let frames = d.async_frames(variable(&variables, "outer")).expect("async frames");
        let chain: Vec<_> = frames
            .iter()
            .map(|frame| {
                let location = frame.await_location.as_ref().expect("suspended at an .await");
                let file = location.file.rsplit('/').take(2).collect::<Vec<_>>();
                (
                    frame.function.as_str(),
                    frame.state,
                    format!("{}/{}", file[1], file[0]),
                    location.line.expect("a line"),
                )
            })
            .collect();
        assert_eq!(
            chain,
            vec![
                (
                    "async_dylib::loaded_leaf",
                    CoroutineState::Suspend(0),
                    "async_dylib/lib.rs".to_owned(),
                    fixture.marker_line_in("async_dylib/lib.rs", "loaded_await"),
                ),
                (
                    "async_dylib_main::awaits_loaded",
                    CoroutineState::Suspend(0),
                    "async_dylib/main.rs".to_owned(),
                    fixture.marker_line("outer_await"),
                ),
            ]
        );

        let [loaded, _] = frames.as_slice() else {
            panic!("two frames: {frames:?}");
        };
        let read = d
            .async_frame_variables(loaded, FormatOptions::default())
            .expect("the library frame's variables");
        assert_eq!(summaries(&read.locals), vec![("tripled", "12")]);
        assert_eq!(summaries(&read.upvars), vec![("seed", "4")]);
        assert_eq!(
            read.awaitee.as_ref().map(|awaitee| awaitee.summary.as_str()),
            Some("async_dylib::YieldOnce { yielded: true }")
        );
    });
}

/// Two versions of a crate have an `async fn` of one name with different arguments: each
/// one's frame shows its argument once, by its own coroutine (issue #1505).
#[test]
fn an_argument_is_listed_once_in_each_crate_version()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let built = TwoVersions::build(t, "2");
        let breaks = ["old/lib.rs", "new/lib.rs"].map(|file| format!("break {}", built.location(file, "in_wait")));
        let commands = vec![
            breaks[0].as_str(),
            &breaks[1],
            "continue",
            "locals",
            "continue",
            "locals",
            "quit",
        ];
        let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        for argument in ["int: u32 = 47", "float: f32 = 7.5"] {
            let shown = run.stdout.lines().filter(|line| line.contains(argument)).count();
            assert_eq!(shown, 1, "{argument}:\n{}", run.stdout);
        }
    });
}
