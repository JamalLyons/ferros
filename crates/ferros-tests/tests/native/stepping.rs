//! Source stepping and signal-safe breakpoint step-resume (issue #39).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, LogicalBreakpointId, Session, StopEvent, ThreadId};
use ferros_tests::{Fixture, fixture, harness, transcript};

const TIMEOUT: Duration = Duration::from_secs(5);

fn location(fixture: &Fixture, marker: &str) -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: format!("{}.rs", fixture.name()),
        line: fixture.marker_line(marker),
    }
}

fn stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(TIMEOUT))
        .expect("wait")
        .expect("step completed within five seconds")
}

fn at(session: &mut Session, fixture: &Fixture, marker: &str) -> LogicalBreakpointId
{
    let id = session.set_breakpoint(location(fixture, marker)).expect("source breakpoint");
    session.resume().expect("continue");
    assert!(matches!(stop(session), StopEvent::Breakpoint { .. }));
    assert_eq!(session.breakpoint_hit().expect("logical hit").id, id);
    id
}

fn start(session: &mut Session, fixture: &Fixture, marker: &str)
{
    let id = at(session, fixture, marker);
    session.delete_breakpoint(id).expect("remove starting breakpoint");
}

fn line(session: &mut Session) -> u32
{
    let pc = session.read_registers().expect("registers").pc;
    session.source_position(pc).expect("position").line.expect("source line")
}

/// The thread a step must stop on, captured before the step resumes it.
fn thread_before_step(session: &Session) -> ThreadId
{
    session.selected_thread().expect("a selected thread before the step")
}

fn stepped(session: &mut Session, thread: ThreadId)
{
    let event = stop(session);
    assert_eq!(
        event,
        StopEvent::SingleStep { thread },
        "expected a source step on the thread that was resumed"
    );
}

#[test]
fn next_moves_to_the_following_marked_line()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_b");
        let thread = thread_before_step(&d);
        d.step_over().expect("next");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("call_c"));
    });
}

#[test]
fn next_over_a_call_never_stops_inside_it()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_a");
        let thread = thread_before_step(&d);
        d.step_over().expect("next over level_a");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_calls"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

#[test]
fn step_enters_the_callee_after_its_prologue()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_a");
        let thread = thread_before_step(&d);
        d.step_into().expect("step into level_a");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("in_a"));
        let pc = d.read_registers().expect("registers").pc;
        let entry = d
            .set_breakpoint(BreakpointLocation::Function("level_a".into()))
            .expect("entry");
        let site = &d.breakpoints().iter().find(|bp| bp.id == entry).expect("breakpoint").sites[0];
        assert_eq!(pc, site.address, "same post-prologue pc as a function breakpoint");
    });
}

/// `step` at `call` stops on `inside`, at the same post-prologue pc a breakpoint on
/// that line gets: the callee is found by its address, not its name.
fn step_into_stops_after_the_prologue(call: &'static str, inside: &'static str)
{
    harness::run(move |t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, call);
        let thread = thread_before_step(&d);
        d.step_into().expect("step into the call");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line(inside), "stopped in the callee from {call}");
        let pc = d.read_registers().expect("registers").pc;
        let bp = d.set_breakpoint(location(&fixture, inside)).expect("callee line");
        let sites = &d
            .breakpoints()
            .iter()
            .find(|logical| logical.id == bp)
            .expect("breakpoint")
            .sites;
        assert!(
            sites.iter().any(|site| site.address == pc),
            "{pc} is not the line's statement address {sites:?}"
        );
    });
}

/// Issue #120 (3): a trait-impl method whose demangled name does not parse as a path.
#[test]
fn step_enters_a_trait_method_after_its_prologue()
{
    step_into_stops_after_the_prologue("call_trait", "in_trait");
}

/// Issue #120 (3): a closure whose demangled name does not parse as a path.
#[test]
fn step_enters_a_closure_after_its_prologue()
{
    step_into_stops_after_the_prologue("call_closure", "in_closure");
}

/// Issue #782: `step` on a `format!` line runs over the standard-library calls it makes
/// (`core::fmt::rt::Argument::new_display`, with line information under `/rustc/`) and
/// stops on the user's next line.
#[test]
fn step_runs_over_standard_library_callees_by_default()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        assert_eq!(d.step_filter(), ferros_core::StepFilter::Std, "std by default");
        start(&mut d, &fixture, "call_format");
        let thread = thread_before_step(&d);
        d.step_into().expect("step");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_format"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Issue #782: with the filter off, the same `step` enters standard-library code.
#[test]
fn step_enters_standard_library_callees_when_asked()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        d.set_step_filter(ferros_core::StepFilter::Off);
        start(&mut d, &fixture, "call_format");
        let thread = thread_before_step(&d);
        d.step_into().expect("step");
        stepped(&mut d, thread);
        let frame = d.stack_trace(1).expect("stack").remove(0);
        assert_eq!(
            frame.origin(),
            ferros_core::FrameOrigin::Std,
            "stopped in {:?} at {:?}",
            frame.symbol,
            frame.location
        );
    });
}

/// Issue #875: `step` on `values.iter().map(|value| value + 1).sum()` runs over the
/// standard-library calls but stops in the user closure `sum` calls, after its prologue,
/// still on the call's line.
#[test]
fn step_enters_a_closure_called_from_the_standard_library()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_map");
        let thread = thread_before_step(&d);
        d.step_into().expect("step");
        stepped(&mut d, thread);
        let frame = d.stack_trace(1).expect("stack").remove(0);
        let name = frame
            .symbol
            .as_ref()
            .map_or_default(|symbol| symbol.display_name().to_owned());
        assert!(
            name.contains("total") && name.contains("closure"),
            "stopped in {name:?} at {:?}",
            frame.location
        );
        assert_eq!(line(&mut d), fixture.marker_line("call_map"));
        assert!(d.address_traps().is_empty(), "private closure trap leaked");
    });
}

/// Issue #1515: the user's breakpoint where `step` traps that closure, software or hardware, is
/// that breakpoint's hit.
#[test]
fn step_reports_a_user_breakpoint_where_it_enters_a_closure()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        // How far the closure's trap is from the call, the same in every process.
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_map");
        let call = d.read_registers().expect("registers").pc;
        d.step_into().expect("step");
        stop(&mut d);
        let entered = d.read_registers().expect("registers").pc;
        d.kill().expect("kill");
        for (hardware, met) in [(false, true), (true, true), (false, false), (true, false)] {
            let case = format!("hardware: {hardware}, condition met: {met}");
            let mut d = t.launch(&fixture);
            start(&mut d, &fixture, "call_map");
            let now = d.read_registers().expect("registers").pc;
            let at = ferros_core::Address::new(now.value() + entered.value() - call.value());
            let location = BreakpointLocation::Address(at);
            let id = if hardware {
                d.set_hardware_breakpoint(location, None)
            } else {
                d.set_breakpoint(location)
            }
            .expect("breakpoint in the closure");
            if !met {
                d.set_breakpoint_hit_condition(id, Some(ferros_core::HitCondition::Equal(9)))
                    .expect("condition");
            }
            let thread = thread_before_step(&d);
            d.step_into().expect("step");
            let expected = if met {
                StopEvent::Breakpoint { thread, pc: at }
            } else {
                StopEvent::SingleStep { thread }
            };
            assert_eq!(stop(&mut d), expected, "{case}");
            assert_eq!(d.read_registers().expect("registers").pc, at, "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
        }
    });
}

/// Issue #875: a standard-library call that calls no closure is still run over, though
/// the function defines one.
#[test]
fn step_runs_over_a_standard_library_call_that_calls_no_closure()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_len");
        let thread = thread_before_step(&d);
        d.step_into().expect("step");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_len"));
        assert!(d.address_traps().is_empty(), "private closure trap leaked");
    });
}

/// The display name of the selected thread's innermost frame.
fn frame_name(session: &mut Session) -> String
{
    let frame = session.stack_trace(1).expect("stack").remove(0);
    frame
        .symbol
        .as_ref()
        .map_or_default(|symbol| symbol.display_name().to_owned())
}

/// The closure `collect_bumped` passes to `map`.
const CLOSURE: &str = "ferros_fixture_step_targets::collect_bumped::{closure";

/// Issue #1021: `next` off the closing brace of a closure that `collect` calls returns into the
/// standard library's iterator frames. With the step filter on, the step runs on through
/// them to the closure's next call, and after the last call to the line after `collect`.
#[test]
fn next_off_a_closure_runs_through_filtered_callers()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "map_closure_end");
        let thread = thread_before_step(&d);
        // Three calls: the first is stopped in; two more follow, then `collect` returns.
        for call in 2..=3 {
            d.step_over().expect("next off the closure");
            stepped(&mut d, thread);
            let name = frame_name(&mut d);
            assert!(name.starts_with(CLOSURE), "call {call}: stopped in {name:?}");
            assert_eq!(line(&mut d), fixture.marker_line("in_map_closure"), "call {call}: {name:?}");
            d.step_over().expect("next in the closure");
            stepped(&mut d, thread);
            assert_eq!(line(&mut d), fixture.marker_line("map_closure_last"), "call {call}");
            d.step_over().expect("next to the closing brace");
            stepped(&mut d, thread);
            assert_eq!(line(&mut d), fixture.marker_line("map_closure_end"), "call {call}");
        }
        d.step_over().expect("next off the last call");
        stepped(&mut d, thread);
        let name = frame_name(&mut d);
        assert!(name.ends_with("collect_bumped"), "stopped in {name:?}");
        assert_eq!(line(&mut d), fixture.marker_line("after_collect"), "{name:?}");
        assert!(d.address_traps().is_empty(), "private trap leaked");
    });
}

/// Issue #1021: `step` off the closure's closing brace runs through the standard library the
/// same way.
#[test]
fn step_off_a_closure_runs_through_filtered_callers()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "map_closure_end");
        let thread = thread_before_step(&d);
        d.step_into().expect("step off the closure");
        stepped(&mut d, thread);
        let name = frame_name(&mut d);
        assert!(name.starts_with(CLOSURE), "stopped in {name:?}");
        assert_eq!(line(&mut d), fixture.marker_line("in_map_closure"), "{name:?}");
        assert!(d.address_traps().is_empty(), "private trap leaked");
    });
}

/// Issue #1021: with the step filter off, `next` off the closure stops in the standard
/// library, as before.
#[test]
fn next_off_a_closure_stops_in_the_standard_library_when_unfiltered()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        d.set_step_filter(ferros_core::StepFilter::Off);
        start(&mut d, &fixture, "map_closure_end");
        let thread = thread_before_step(&d);
        d.step_over().expect("next off the closure");
        stepped(&mut d, thread);
        let frame = d.stack_trace(1).expect("stack").remove(0);
        assert_eq!(frame.origin(), ferros_core::FrameOrigin::Std, "stopped in {:?}", frame.symbol);
    });
}

/// Issue #923: `step` on a call of the inline-only `always_inlined` stops in the inlined
/// frame, on its body's line, instead of running on to `main`'s next line. The stop names
/// `always_inlined` (`inline_step_position`), which selects that inlined frame, and `next`
/// from there comes back to `main`.
#[test]
fn step_enters_an_inlined_call()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_inlined_first");
        let thread = thread_before_step(&d);
        d.step_into().expect("step into always_inlined");
        stepped(&mut d, thread);
        let expected = "ferros_fixture_symbols::always_inlined";
        let position = d.inline_step_position(thread).expect("the step entered an inlined call");
        assert_eq!(position.function.as_deref(), Some(expected), "{position:?}");
        assert_eq!(position.line, Some(fixture.marker_line("in_inlined")), "{position:?}");
        // `wrapping_add`, inlined into `always_inlined`, can be frame 0 at the same pc; the
        // stop's position selects `always_inlined`'s inlined frame.
        let index = d.select_frame_at(&position).expect("select the stop's frame");
        let frame = d.selected_stack_frame().expect("selected frame");
        assert!(frame.is_inlined(), "{frame:?}");
        assert_eq!(
            frame.symbol.as_ref().map(ferros_core::SymbolName::display_name),
            Some(expected),
            "frame {index}"
        );
        assert_eq!(frame.location.and_then(|location| location.line), position.line);

        d.step_over().expect("next");
        stepped(&mut d, thread);
        assert!(
            d.inline_step_position(thread).is_none(),
            "a step over reports no inlined entry"
        );
        let pc = d.read_registers().expect("registers").pc;
        let back = d.source_position(pc).expect("position");
        assert!(
            back.function.as_ref().is_some_and(|function| function.ends_with("::main")),
            "{back:?}"
        );
    });
}

/// Issue #923: `next` on the same call still runs over the inlined call.
#[test]
fn next_runs_over_an_inlined_call()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_inlined_first");
        let thread = thread_before_step(&d);
        d.step_over().expect("next");
        stepped(&mut d, thread);
        assert!(d.inline_step_position(thread).is_none());
        assert_eq!(line(&mut d), fixture.marker_line("call_inlined_second"));
    });
}

#[test]
fn finish_returns_to_the_caller()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_c");
        let before = d.stack_trace(64).expect("trace").len();
        let thread = thread_before_step(&d);
        d.step_out().expect("finish");
        stepped(&mut d, thread);
        assert_eq!(d.stack_trace(64).expect("trace").len(), before - 1);
        let pc = d.read_registers().expect("registers").pc;
        assert!(
            d.source_position(pc)
                .expect("position")
                .function
                .expect("function")
                .ends_with("::level_b")
        );
    });
}

/// Issue #935: `finish` stopped in the inlined `scaled` (frame 0 at its breakpoint, which
/// selects it) stops back in `caller`, on the call's line or the next, instead of running
/// on past `caller`'s return into `main`.
#[test]
fn finish_from_an_inlined_frame_stops_in_its_caller()
{
    harness::run(|t| {
        let fixture = fixture!("inlined_calls");
        let mut d = t.launch(&fixture);
        let id = at(&mut d, &fixture, "in_scaled");
        let site = d.breakpoint_hit().expect("logical hit").site.position;
        d.select_frame_at(&site).expect("select the stop's frame");
        let selected = d.selected_stack_frame().expect("selected frame");
        assert!(selected.is_inlined(), "{selected:?}");
        assert!(
            selected
                .symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::scaled")),
            "{selected:?}"
        );
        d.delete_breakpoint(id).expect("remove starting breakpoint");

        let thread = thread_before_step(&d);
        d.step_out().expect("finish");
        stepped(&mut d, thread);
        let pc = d.read_registers().expect("registers").pc;
        let position = d.source_position(pc).expect("position");
        assert!(
            position
                .function
                .as_ref()
                .is_some_and(|function| function.ends_with("::caller")),
            "{position:?}"
        );
        let lines = [fixture.marker_line("call_scaled"), fixture.marker_line("after_call")];
        assert!(
            position.line.is_some_and(|line| lines.contains(&line)),
            "{position:?} not on {lines:?}"
        );
        let logical = d.stack_trace(8).expect("trace");
        assert!(
            !logical.iter().take_while(|frame| frame.is_inlined()).any(|frame| frame
                .symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::scaled"))),
            "still in scaled: {logical:?}"
        );
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Issue #935: after `step` enters the inline-only `always_inlined` (its frame selected,
/// with `wrapping_add` possibly inlined in front of it), `finish` comes back to `main` on
/// the call's line or the next call's, not past `main`'s return.
#[test]
fn finish_after_stepping_into_an_inlined_call_returns_to_main()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_inlined_first");
        let thread = thread_before_step(&d);
        d.step_into().expect("step into always_inlined");
        stepped(&mut d, thread);
        let position = d.inline_step_position(thread).expect("the step entered an inlined call");
        d.select_frame_at(&position).expect("select the stop's frame");

        d.step_out().expect("finish");
        stepped(&mut d, thread);
        assert!(d.inline_step_position(thread).is_none(), "main is the physical caller");
        let pc = d.read_registers().expect("registers").pc;
        let back = d.source_position(pc).expect("position");
        assert!(
            back.function.as_ref().is_some_and(|function| function.ends_with("::main")),
            "{back:?}"
        );
        let lines = [
            fixture.marker_line("call_inlined_first"),
            fixture.marker_line("call_inlined_second"),
        ];
        assert!(
            back.line.is_some_and(|line| lines.contains(&line)),
            "{back:?} not on {lines:?}"
        );
    });
}

/// Issue #935: in a debug build the code right after the inlined `scale` in `boost` has no
/// source line (its overflow checks). `finish` from `scale` goes on to a line of `boost`
/// instead of stopping where no line can be shown, or past `boost`'s return.
#[test]
fn finish_from_an_inlined_frame_stops_on_a_line_of_its_caller()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_scale");
        let thread = thread_before_step(&d);
        d.step_into().expect("step into scale");
        stepped(&mut d, thread);
        let position = d.inline_step_position(thread).expect("the step entered an inlined call");
        assert_eq!(position.line, Some(fixture.marker_line("in_scale")), "{position:?}");
        d.select_frame_at(&position).expect("select the stop's frame");

        d.step_out().expect("finish");
        stepped(&mut d, thread);
        let pc = d.read_registers().expect("registers").pc;
        let back = d.source_position(pc).expect("position");
        assert!(
            back.function.as_ref().is_some_and(|function| function.ends_with("::boost")),
            "{back:?}"
        );
        let lines = [fixture.marker_line("call_scale"), fixture.marker_line("after_scale")];
        assert!(
            back.line.is_some_and(|line| lines.contains(&line)),
            "{back:?} not on {lines:?}"
        );
    });
}

/// A call line has a line-table statement before the call and another after it returns
/// (issue #580); its breakpoint has one site, at the first (issue #766). After `step` into
/// the callee and `finish` back, `next` reaches the following line.
#[test]
fn next_after_finish_skips_the_call_lines_second_site()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        let id = at(&mut d, &fixture, "call_add");
        let call_line = fixture.marker_line("call_add");
        let sites = d
            .breakpoints()
            .iter()
            .find(|breakpoint| breakpoint.id == id)
            .expect("call breakpoint")
            .sites
            .clone();
        assert_eq!(sites.len(), 1, "one site for the call line's statements: {sites:?}");

        let thread = thread_before_step(&d);
        d.step_into().expect("step");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("in_add"));

        d.step_out().expect("finish");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), call_line);

        d.step_over().expect("next");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_add"));
        assert_eq!(d.breakpoints()[0].hit_count, 1, "the statement after the call was not a hit");
    });
}

#[test]
fn finish_from_recursive_depth_three_stops_at_depth_two()
{
    harness::run(|t| {
        let fixture = fixture!("recursion");
        let mut d = t.launch_with_args(&fixture, &["3"]);
        start(&mut d, &fixture, "bottom");
        let trace = d.stack_trace(64).expect("trace");
        let count = |frames: &[ferros_core::StackFrame]| {
            frames
                .iter()
                .filter(|frame| {
                    frame
                        .symbol
                        .as_ref()
                        .is_some_and(|symbol| symbol.display_name().ends_with("::descend"))
                })
                .count()
        };
        assert_eq!(count(&trace), 4, "depth zero plus three recursive calls");
        let thread = thread_before_step(&d);
        d.step_out().expect("finish from depth three");
        stepped(&mut d, thread);
        let after = d.stack_trace(64).expect("caller trace");
        assert_eq!(after.len(), trace.len() - 1);
        assert_eq!(count(&after), 3);
        // Finish again at the repeated return address: the frame guard must skip
        // the deeper recursion sharing that address.
        let thread = thread_before_step(&d);
        d.step_out().expect("finish from depth two");
        stepped(&mut d, thread);
        assert_eq!(count(&d.stack_trace(64).expect("trace")), 2);
    });
}

/// The number of `descend` frames on the stack of `recursion`.
fn descend_frames(session: &mut Session) -> usize
{
    let trace = session.stack_trace(256).expect("trace");
    trace.iter().filter(|frame| names(frame, "::descend")).count()
}

/// Whether `frame`'s function ends with `suffix`.
fn names(frame: &ferros_core::StackFrame, suffix: &str) -> bool
{
    frame
        .symbol
        .as_ref()
        .is_some_and(|symbol| symbol.display_name().ends_with(suffix))
}

/// Select the innermost frame whose function ends with `suffix`.
fn select_function(session: &mut Session, suffix: &str) -> ferros_core::StackFrame
{
    let trace = session.stack_trace(64).expect("trace");
    let index = trace
        .iter()
        .position(|frame| names(frame, suffix))
        .unwrap_or_else(|| panic!("no frame of {suffix}: {trace:?}"));
    session.select_frame(index).expect("select frame")
}

/// Issue #1440: with `level_b` selected in a stop in `level_c`, `finish` runs until
/// `level_b` has returned to `level_a`.
#[test]
fn finish_after_up_returns_from_the_selected_frame()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_c");
        let before = d.stack_trace(64).expect("trace").len();
        select_function(&mut d, "::level_b");
        let thread = thread_before_step(&d);
        d.step_out().expect("finish");
        stepped(&mut d, thread);
        assert!(frame_name(&mut d).ends_with("::level_a"), "{}", frame_name(&mut d));
        assert_eq!(line(&mut d), fixture.marker_line("call_b"));
        assert_eq!(d.stack_trace(64).expect("trace").len(), before - 2);
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Issue #1440: `step_out_for` (DAP `stepOut`) names a thread, not a frame, so it finishes
/// the top frame though a caller is selected.
#[test]
fn finish_by_thread_ignores_the_selected_caller()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_c");
        select_function(&mut d, "::level_b");
        let thread = thread_before_step(&d);
        d.step_out_for(thread).expect("finish the thread's top frame");
        stepped(&mut d, thread);
        assert!(frame_name(&mut d).ends_with("::level_b"), "{}", frame_name(&mut d));
    });
}

/// Issue #1440: a breakpoint reached on the way to the selected frame's return ends the step.
#[test]
fn finish_of_a_selected_frame_stops_at_a_breakpoint_on_the_way()
{
    harness::run(|t| {
        let fixture = fixture!("recursion");
        let mut d = t.launch_with_args(&fixture, &["3"]);
        start(&mut d, &fixture, "bottom");
        let id = d
            .set_breakpoint(location(&fixture, "after_recurse"))
            .expect("breakpoint after the recursive call");
        d.select_frame(2).expect("select the third call");
        d.step_out().expect("finish");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("logical hit").id, id);
        assert_eq!(descend_frames(&mut d), 3);
    });
}

/// Issue #1440: every call of `descend` returns to the same address; `finish` of a selected
/// call stops in that call's caller, not in a deeper one's. Also past 32 frames.
#[test]
fn finish_of_a_selected_recursive_call_stops_in_its_own_caller()
{
    for (depth, selected) in [("3", 2), ("60", 45)] {
        harness::run(move |t| {
            let fixture = fixture!("recursion");
            let mut d = t.launch_with_args(&fixture, &[depth]);
            start(&mut d, &fixture, "bottom");
            let calls = descend_frames(&mut d);
            let frame = d.select_frame(selected).expect("select a call");
            assert!(names(&frame, "::descend"), "{frame:?}");
            let thread = thread_before_step(&d);
            d.step_out().expect("finish the selected call");
            stepped(&mut d, thread);
            assert_eq!(descend_frames(&mut d), calls - selected - 1);
            assert_eq!(line(&mut d), fixture.marker_line("recurse"));
        });
    }
}

/// Issue #1440: with the inlined `relay` of the outer function `route` selected in a stop in
/// `leaf`, `finish` leaves `relay` (over its second call of `leaf`) and stops in `route`.
#[test]
fn finish_of_an_inlined_frame_of_an_outer_function_stops_in_its_caller()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_leaf");
        let selected = select_function(&mut d, "::relay");
        assert!(selected.is_inlined() && selected.index > 0, "{selected:?}");
        let thread = thread_before_step(&d);
        d.step_out().expect("finish the inlined frame");
        stepped(&mut d, thread);
        let logical = d.stack_trace(16).expect("trace");
        assert!(
            !logical.iter().any(|frame| names(frame, "::relay") || names(frame, "::leaf")),
            "{logical:?}"
        );
        let route = logical.iter().find(|frame| !frame.is_inlined()).expect("a physical frame");
        assert!(names(route, "::route"), "{logical:?}");
        let line = route.location.as_ref().and_then(|location| location.line).expect("line");
        let lines = [fixture.marker_line("call_relay"), fixture.marker_line("after_relay")];
        assert!(lines.contains(&line), "{line} not in {lines:?}");
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Issue #1440: a panic in a call of the selected inlined `holds` lands in `holds`' own
/// cleanup code. `finish` runs on until the unwinding has left `holds`.
#[test]
fn finish_of_an_inlined_frame_that_unwinds_runs_past_its_cleanup()
{
    harness::run(|t| {
        let fixture = fixture!("caught_panic");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_burst");
        let selected = select_function(&mut d, "::holds");
        assert!(selected.is_inlined() && selected.index > 0, "{selected:?}");
        let thread = thread_before_step(&d);
        d.step_out().expect("finish the inlined frame");
        stepped(&mut d, thread);
        let logical = d.stack_trace(32).expect("trace");
        assert!(
            !logical.iter().any(|frame| names(frame, "::holds") || names(frame, "::burst")),
            "{logical:?}"
        );
        assert!(logical.iter().any(|frame| names(frame, "::main")), "{logical:?}");
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Issue #1440: `finish` of the outermost frame, which has no caller, is an error and
/// leaves the program stopped where it is.
#[test]
fn finish_of_a_frame_without_a_caller_is_an_error()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_c");
        let pc = d.read_registers().expect("registers").pc;
        let last = d.stack_trace(256).expect("trace").len() - 1;
        d.select_frame(last).expect("select the outermost frame");
        let error = d.step_out().expect_err("no caller to finish to").to_string();
        assert!(
            error.contains(&format!("cannot recover the caller of frame {last}")),
            "{error}"
        );
        assert_eq!(d.read_registers().expect("still stopped").pc, pc);
        assert_eq!(d.selected_frame(), last, "the selection is kept");
    });
}

/// Issue #1440: `up`, then `finish` at the prompt.
#[test]
fn finish_command_returns_from_the_frame_up_selected()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let tag = t.tag();
        let break_at = format!("break nested_calls.rs:{}", fixture.marker_line("in_c"));
        let commands = vec![break_at.as_str(), "continue", "up", "finish"];
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        let (_, finished) = run.stdout.split_once("(ferros) finish\n").expect("a finish reply");
        let place = format!("nested_calls.rs:{}", fixture.marker_line("call_b"));
        assert!(
            finished.contains("::level_a at ") && finished.contains(&place),
            "not in level_a at {place}: {finished}"
        );
    });
}

#[test]
fn next_stops_at_a_user_breakpoint_inside_the_call()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_a");
        let id = d.set_breakpoint(location(&fixture, "in_c")).expect("callee breakpoint");
        d.step_over().expect("next");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        let hit = d.breakpoint_hit().expect("user breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(fixture.marker_line("in_c")));
        assert_eq!(d.address_traps().len(), 1, "private return breakpoint leaked");
    });
}

#[test]
fn ten_next_commands_follow_loop_lines_in_order()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["5"]);
        start(&mut d, &fixture, "loop_call");
        let mut visited = Vec::new();
        for _ in 0..10 {
            let thread = thread_before_step(&d);
            d.step_over().expect("next");
            stepped(&mut d, thread);
            let pc = d.read_registers().expect("registers").pc;
            let position = d.source_position(pc).expect("source position");
            assert!(position.function.expect("function").ends_with("::main"));
            visited.push(position.line.expect("line"));
        }
        let markers = vec![
            "loop_progress",
            "loop_sleep_check",
            "loop_sleep",
            "loop_header",
            "loop_call",
            "loop_progress",
            "loop_sleep_check",
            "loop_sleep",
            "loop_header",
            "loop_call",
        ];
        let expected: Vec<_> = markers.iter().map(|marker| fixture.marker_line(marker)).collect();
        assert_eq!(visited, expected);
    });
}

#[test]
fn stepping_past_main_reports_exit()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_exit");
        d.step_over().expect("next over exit");
        assert_eq!(stop(&mut d), StopEvent::Exited { code: 0 });
    });
}

/// A native signal stop saves the pc of the instruction still to execute. Putting a
/// breakpoint there recreates the R3 step-resume state deterministically, without
/// racing an externally sent signal against a single instruction. The handler must
/// run, return to the saved pc, and execute that instruction without a user hit.
#[test]
fn signal_handler_return_does_not_count_the_step_resume_breakpoint()
{
    harness::run(|t| {
        let fixture = fixture!("signal_handler");
        let mut d = t.launch_with_args(&fixture, &["--step-resume"]);
        d.resume().expect("run to signal");
        assert!(matches!(stop(&mut d), StopEvent::Signal { signal: 30, .. }));
        let pc = d.read_registers().expect("signal registers").pc;
        let id = d
            .set_breakpoint(ferros_core::BreakpointLocation::Address(pc))
            .expect("break at signal pc");
        let after = d.set_breakpoint(location(&fixture, "after_signal")).expect("after handler");
        d.resume_with_signal().expect("pass SIGUSR1 through step-resume");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint(id).expect("original breakpoint").hit_count, 0);
        assert_eq!(d.breakpoint_hit().expect("after handler hit").id, after);
        d.delete_breakpoint(id).expect("remove original breakpoint");
        d.delete_breakpoint(after).expect("remove after breakpoint");
        d.resume().expect("finish");
        assert_eq!(stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("signal handled: true", TIMEOUT));
    });
}

/// Issue #120 (2): the handler of a signal passed at a breakpoint stops at another
/// breakpoint before it returns. When the user continues, the handler's return to the
/// original breakpoint's address is the step-resume rendezvous, not a second hit.
#[test]
fn a_handler_stop_during_step_resume_does_not_count_the_return_as_a_hit()
{
    harness::run(|t| {
        let fixture = fixture!("signal_handler");
        let mut d = t.launch_with_args(&fixture, &["--handler-stop"]);
        d.resume().expect("run to signal");
        assert!(matches!(stop(&mut d), StopEvent::Signal { signal: 30, .. }));
        let pc = d.read_registers().expect("signal registers").pc;
        let id = d
            .set_breakpoint(ferros_core::BreakpointLocation::Address(pc))
            .expect("break at signal pc");
        let handler = d.set_breakpoint(location(&fixture, "in_handler")).expect("in handler");
        let after = d.set_breakpoint(location(&fixture, "after_signal")).expect("after handler");
        d.resume_with_signal().expect("pass SIGUSR1 through step-resume");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("handler hit").id, handler);
        d.resume().expect("let the handler return");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("after handler hit").id, after);
        assert_eq!(d.breakpoint(id).expect("original breakpoint").hit_count, 0);
        d.delete_breakpoint(id).expect("remove original breakpoint");
        d.delete_breakpoint(handler).expect("remove handler breakpoint");
        d.delete_breakpoint(after).expect("remove after breakpoint");
        d.resume().expect("finish");
        assert_eq!(stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("signal handled: true", TIMEOUT));
    });
}

/// Issue #120 (1): `next` over a call whose panic is caught further out never sees the
/// call return. It stops in the frame that catches it instead of running on.
#[test]
fn next_over_a_call_that_unwinds_past_its_caller_stops_in_the_outer_frame()
{
    harness::run(|t| {
        let fixture = fixture!("caught_panic");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_inner");
        let before = d.stack_trace(64).expect("trace").len();
        let thread = thread_before_step(&d);
        d.step_over().expect("next over a panicking call");
        stepped(&mut d, thread);
        let after = d.stack_trace(64).expect("trace").len();
        assert!(
            after < before,
            "stopped in a frame outer than middle ({after} >= {before} frames)"
        );
        assert!(
            d.address_traps().is_empty(),
            "private breakpoints leaked: {:?}",
            d.address_traps()
        );
        let at = d.set_breakpoint(location(&fixture, "after_catch")).expect("after catch");
        d.resume().expect("continue");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("hit").id, at);
        d.delete_breakpoint(at).expect("remove");
        d.resume().expect("finish");
        assert_eq!(stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("caught panic: true", TIMEOUT));
    });
}

/// Issue #120 (1): `finish` from a frame that unwinds past its caller stops in the frame
/// that catches it.
#[test]
fn finish_from_a_frame_that_unwinds_stops_in_the_outer_frame()
{
    harness::run(|t| {
        let fixture = fixture!("caught_panic");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_inner");
        let before = d.stack_trace(64).expect("trace").len();
        let thread = thread_before_step(&d);
        d.step_out().expect("finish from a panicking frame");
        stepped(&mut d, thread);
        let after = d.stack_trace(64).expect("trace").len();
        assert!(
            after + 1 < before,
            "stopped in a frame outer than middle ({after} vs {before} frames)"
        );
        assert!(
            d.address_traps().is_empty(),
            "private breakpoints leaked: {:?}",
            d.address_traps()
        );
    });
}

#[test]
fn next_through_the_return_from_main_eventually_reports_exit()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "hello_print");
        for _ in 0..32 {
            let thread = thread_before_step(&d);
            d.step_over().expect("next through main return");
            match stop(&mut d) {
                StopEvent::Exited { code: 0 } => return,
                StopEvent::SingleStep { thread: stopped } if stopped == thread => {}
                other => panic!("unexpected stop: {other:?}"),
            }
        }
        panic!("stepping past main never reported exit");
    });
}

#[test]
fn next_over_recursion_ignores_deeper_frames_at_the_same_return_pc()
{
    harness::run(|t| {
        let fixture = fixture!("recursion");
        let mut d = t.launch_with_args(&fixture, &["3"]);
        start(&mut d, &fixture, "recurse");
        let before = d
            .stack_trace(64)
            .expect("trace")
            .iter()
            .filter(|frame| !frame.is_inlined())
            .count();
        let thread = thread_before_step(&d);
        d.step_over().expect("next over recursion");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_recurse"));
        assert_eq!(
            d.stack_trace(64)
                .expect("trace")
                .iter()
                .filter(|frame| !frame.is_inlined())
                .count(),
            before
        );
        assert!(d.address_traps().is_empty());
    });
}

#[test]
fn step_reports_a_user_breakpoint_on_the_callees_first_line()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_a");
        let id = d.set_breakpoint(location(&fixture, "in_a")).expect("callee breakpoint");
        d.step_into().expect("step");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("callee hit").id, id);
        assert_eq!(d.breakpoints()[0].hit_count, 1);
    });
}

#[test]
fn finish_reports_a_user_breakpoint_at_its_return_address()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "in_c");
        let address = d
            .stack_trace(64)
            .expect("trace")
            .iter()
            .find(|frame| !frame.is_inlined())
            .expect("physical frame")
            .return_address
            .expect("return pc");
        let id = d
            .set_breakpoint(ferros_core::BreakpointLocation::Address(address))
            .expect("return breakpoint");
        d.step_out().expect("finish");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { pc, .. } if pc == address));
        assert_eq!(d.breakpoint(id).expect("user breakpoint").hit_count, 1);
        assert!(d.breakpoint(id).expect("user breakpoint").enabled);
    });
}

/// With scheduler locking on, `next` keeps every other thread suspended, over calls too.
#[test]
fn next_holds_other_threads_even_when_their_pc_is_a_user_breakpoint()
{
    harness::run(|t| {
        let fixture = fixture!("threads");
        let mut d = t.launch(&fixture);
        d.set_scheduler_locking(true);
        let main = d.selected_thread().expect("main thread");
        start(&mut d, &fixture, "worker_body");
        // Both workers may have hit the initial trap in the same exception batch.
        // Drain that legitimate retained user stop before starting a new command.
        while d
            .wait(Some(Duration::from_millis(20)))
            .expect("drain initial stops")
            .is_some()
        {}
        let selected = d.selected_thread().expect("selected worker");
        let others: Vec<_> = d
            .threads()
            .expect("threads")
            .into_iter()
            .filter(|thread| *thread != selected)
            .map(|thread| (thread, d.read_registers_for(thread).expect("peer registers")))
            .collect();
        // Adding a trap at a suspended peer's pc must not single-step that peer as
        // part of the selected worker's call-skipping request.
        for (thread, registers) in &others {
            if *thread != main {
                continue;
            }
            d.set_breakpoint(ferros_core::BreakpointLocation::Address(registers.pc))
                .expect("peer breakpoint");
        }
        let thread = thread_before_step(&d);
        d.step_over().expect("next");
        stepped(&mut d, thread);
        // The next line includes a sleep call, so this also checks the temporary
        // return-breakpoint phase, rather than only hardware single-step.
        let thread = thread_before_step(&d);
        d.step_over().expect("next over sleep");
        stepped(&mut d, thread);
        for (thread, before) in others {
            let after = d.read_registers_for(thread).expect("peer registers");
            assert_eq!(after.pc, before.pc, "suspended peer {thread:?} moved");
            assert_eq!(after.sp, before.sp, "suspended peer {thread:?} changed frame");
        }
    });
}

/// `next` on a line that never ends (a loop calling a function forever) keeps stepping;
/// `interrupt` must stop it. The engine is driven directly, so no terminal `SIGINT` reaches
/// the program, as when attached: only the session's own interrupt can end the step.
#[test]
fn interrupt_ends_a_next_that_never_leaves_its_line()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let mut d = t.launch_with_args(&fixture, &["one-line"]);
        start(&mut d, &fixture, "spin_line");
        for _ in 0..5 {
            d.step_over().expect("next");
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(
                d.wait(Some(Duration::ZERO)).expect("still stepping"),
                None,
                "next left the endless line"
            );
            d.interrupt().expect("interrupt");
            let event = stop(&mut d);
            assert!(
                matches!(event, StopEvent::Interrupted { .. }),
                "interrupt must end the step, got {event:?}"
            );
            // While `next` runs over a call, the interrupt can stop the thread inside the
            // callee; `finish` brings it back to the loop line for the next round.
            // It can be two calls deep (`spin_site` calling std's atomic add).
            for _ in 0..4 {
                if line(&mut d) == fixture.marker_line("spin_line") {
                    break;
                }
                let thread = thread_before_step(&d);
                d.step_out().expect("finish");
                stepped(&mut d, thread);
            }
            assert_eq!(line(&mut d), fixture.marker_line("spin_line"), "still on the endless line");
        }
    });
}

#[test]
fn non_selected_thread_can_be_inspected_and_stepped_by_thread_id()
{
    harness::run(|t| {
        let fixture = fixture!("threads");
        let mut d = t.launch_with_args(&fixture, &["0", "1"]);
        // Without scheduler locking, `step_over_for` over a call and `step_out_for`
        // resume peers while running to their return trap, allowing the other worker
        // to exit and wake `main` from `join`. Lock peers so `main` must stay put.
        d.set_scheduler_locking(true);
        let main = d.selected_thread().expect("main thread");
        start(&mut d, &fixture, "worker_body");
        while d
            .wait(Some(Duration::from_millis(20)))
            .expect("drain simultaneous stops")
            .is_some()
        {}
        let worker = d.selected_thread().expect("stopped worker");
        assert_ne!(worker, main);

        // Select `main` so `worker` is a non-selected thread.
        d.select_thread(main).expect("select main");
        let main_before = d.read_registers_for(main).expect("main registers");

        let trace = d.stack_trace_with_registers_for(worker, 64).expect("worker trace");
        assert_eq!(d.selected_thread(), Some(main));
        assert!(trace.frames().iter().all(|frame| frame.thread == worker));
        assert!(
            trace.frames()[0]
                .symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::worker_body")),
            "unexpected worker frame: {:?}",
            trace.frames()[0]
        );
        let worker_line_before = trace.frames()[0]
            .location
            .as_ref()
            .and_then(|location| location.line)
            .expect("worker source line");
        assert_eq!(worker_line_before, fixture.marker_line("worker_body"));

        // Step the non-selected `worker` thread over one source line.
        d.step_over_for(worker).expect("step_over_for worker");
        assert_eq!(d.selected_thread(), Some(main));
        stepped(&mut d, worker);
        // Stopping selects the thread named by the stop event, as documented.
        assert_eq!(d.selected_thread(), Some(worker));

        let after_over = d.stack_trace_with_registers_for(worker, 64).expect("worker after step_over");
        assert!(after_over.frames().iter().all(|frame| frame.thread == worker));
        let worker_line_after = after_over.frames()[0]
            .location
            .as_ref()
            .and_then(|location| location.line)
            .expect("worker line after step_over");
        assert_eq!(worker_line_after, worker_line_before + 1);

        let main_after = d.read_registers_for(main).expect("main registers after step_over");
        assert_eq!(main_after.pc, main_before.pc, "selected main thread moved");
        assert_eq!(main_after.sp, main_before.sp, "selected main thread changed frame");

        // Switch selection back to `main` and step `worker` out of `worker_body`.
        d.select_thread(main).expect("reselect main");
        let depth_before_out = d.stack_trace_for(worker, 64).expect("worker trace before step_out").len();
        d.step_out_for(worker).expect("step_out_for worker");
        assert_eq!(d.selected_thread(), Some(main));
        stepped(&mut d, worker);
        assert_eq!(d.selected_thread(), Some(worker));

        let after_out = d.stack_trace_for(worker, 64).expect("worker trace after step_out");
        assert!(
            after_out.len() < depth_before_out,
            "expected fewer frames after step_out ({} < {})",
            after_out.len(),
            depth_before_out
        );
        assert!(
            !after_out[0]
                .symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::worker_body")),
            "worker still inside worker_body: {:?}",
            after_out[0]
        );
        let main_after_out = d.read_registers_for(main).expect("main registers after step_out");
        assert_eq!(main_after_out.pc, main_before.pc, "selected main thread moved on step_out");
        assert_eq!(
            main_after_out.sp, main_before.sp,
            "selected main thread changed frame on step_out"
        );
    });
}

/// The stack's function names, innermost first, for the frames that have one.
fn functions(session: &mut Session) -> Vec<String>
{
    session
        .stack_trace(64)
        .expect("trace")
        .iter()
        .filter_map(|frame| frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()))
        .collect()
}

/// `next` over a call that waits for a worker (`std::thread::scope`, then `spawn` and
/// `join`) lets the worker run, so the call returns and the step stops on the next line
/// (issue #585).
#[test]
fn next_over_a_call_that_joins_a_worker_stops_on_the_next_line()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_scope");
        let thread = thread_before_step(&d);
        d.step_over().expect("next over the scoped worker");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_scope"));
        d.step_over().expect("next");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("call_join"));
        d.step_over().expect("next over the joined worker");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_join"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Each joining function's line inside it, the line of its call, and its name.
const JOINING_CALLS: &[(&str, &str, &str)] = &[
    ("in_scope", "call_scope", "::run_on_worker"),
    ("in_join", "call_join", "::join_spawned"),
];

/// `finish` out of a function that waits for a worker returns to its caller (issue #585).
#[test]
fn finish_out_of_a_call_that_joins_a_worker_returns_to_the_caller()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch(&fixture);
        for &(inside, call, function) in JOINING_CALLS {
            start(&mut d, &fixture, inside);
            assert!(functions(&mut d)[0].ends_with(function));
            let thread = thread_before_step(&d);
            d.step_out().expect("finish");
            stepped(&mut d, thread);
            assert!(
                functions(&mut d)[0].ends_with("::main"),
                "not back in main: {:?}",
                functions(&mut d)
            );
            assert_eq!(line(&mut d), fixture.marker_line(call));
        }
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// With scheduler locking on, the worker stays suspended and the call cannot return: the
/// step runs until interrupted.
#[test]
fn scheduler_locking_keeps_a_joined_worker_suspended()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch(&fixture);
        d.set_scheduler_locking(true);
        assert!(d.scheduler_locking());
        start(&mut d, &fixture, "call_scope");
        d.step_over().expect("next over the scoped worker");
        assert_eq!(
            d.wait(Some(Duration::from_millis(500))).expect("wait"),
            None,
            "the call returned with its worker suspended"
        );
        d.interrupt().expect("interrupt");
        assert!(matches!(stop(&mut d), StopEvent::Interrupted { .. }));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// A worker that hits a user breakpoint while `next` runs over a call ends the step with
/// that breakpoint's stop, on the worker.
#[test]
fn a_worker_breakpoint_during_next_is_reported()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_scope");
        let main = thread_before_step(&d);
        let id = d.set_breakpoint(location(&fixture, "in_worker")).expect("worker breakpoint");
        d.step_over().expect("next over the scoped worker");
        let event = stop(&mut d);
        let StopEvent::Breakpoint { thread, .. } = event else {
            panic!("expected the worker's breakpoint, got {event:?}");
        };
        assert_ne!(thread, main, "the breakpoint is the worker's");
        assert_eq!(d.breakpoint_hit().expect("user breakpoint hit").id, id);
        assert_eq!(d.address_traps().len(), 1, "private return breakpoint leaked");
    });
}

/// Another thread passing the step's private return trap is stepped over it unreported:
/// only the stepping thread's own return ends `finish` (issue #585).
#[test]
fn finish_ignores_another_thread_at_its_return_address()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch_with_args(&fixture, &["--shared-return"]);
        start(&mut d, &fixture, "in_gate");
        let thread = thread_before_step(&d);
        d.step_out().expect("finish out of gate");
        stepped(&mut d, thread);
        assert!(functions(&mut d)[0].ends_with("::leaf"));
        // `leaf` now sleeps while the worker keeps returning from its own `leaf` calls to
        // the address this `finish` waits at.
        d.step_out().expect("finish out of leaf");
        stepped(&mut d, thread);
        let names = functions(&mut d);
        assert!(names[0].ends_with("::hop"), "not back in hop: {names:?}");
        assert!(
            names[1].ends_with("::shared_return"),
            "stopped in the worker's hop: {names:?}"
        );
        assert_eq!(line(&mut d), fixture.marker_line("call_leaf"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// `next` over a recursive call hits its private return trap once in a deeper frame,
/// so the run-over continues. A peer that existed at the start of the step has exited
/// by then. That continue must not read the dead thread (issue #585).
#[test]
fn next_over_recursion_continues_after_a_peer_exits()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch_with_args(&fixture, &["--dying-peer"]);
        start(&mut d, &fixture, "call_recur");
        let thread = thread_before_step(&d);
        d.step_over().expect("next over the recursive call");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_recur"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// `next` over a line that calls a function joining a peer, then another function, runs
/// over both calls. The peer was running during the first run-over and has exited by
/// the second, which must not read the dead thread (issue #771).
#[test]
fn next_over_a_second_call_after_a_peer_exits()
{
    harness::run(|t| {
        let fixture = fixture!("join_worker");
        let mut d = t.launch_with_args(&fixture, &["--exiting-peer"]);
        start(&mut d, &fixture, "call_release");
        assert!(d.threads().expect("threads").len() >= 2, "the peer exists before the step");
        let thread = thread_before_step(&d);
        d.step_over().expect("next over both calls");
        stepped(&mut d, thread);
        assert_eq!(line(&mut d), fixture.marker_line("after_release"));
        assert!(d.address_traps().is_empty(), "private return breakpoint leaked");
    });
}

/// Log lines written by a thread-local `tracing` subscriber at trace level.
#[derive(Clone, Default)]
struct TraceLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl TraceLog
{
    fn install(&self) -> impl Sized
    {
        use tracing_subscriber::util::SubscriberInitExt as _;
        let log = self.clone();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
            .with_writer(move || log.clone())
            .finish()
            .set_default()
    }

    fn text(&self) -> String
    {
        String::from_utf8_lossy(&self.0.lock().expect("log lock")).into_owned()
    }
}

impl std::io::Write for TraceLog
{
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>
    {
        self.0.lock().expect("log lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()>
    {
        Ok(())
    }
}

// #628: a source step logs its work inside nested spans, both when it starts
// (`line_step` > `step_instruction`) and when `wait` consumes its internal stops
// (`wait` > `line_stopped`, which runs over the call with `run_line_to`).
#[test]
fn next_over_a_call_logs_nested_spans_at_trace_level()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        start(&mut d, &fixture, "call_a");
        let thread = thread_before_step(&d);
        let log = TraceLog::default();
        let guard = log.install();
        d.step_over().expect("next over level_a");
        stepped(&mut d, thread);
        drop(guard);
        let text = log.text();
        assert!(
            text.lines()
                .any(|line| line.contains("line_step{") && line.contains(":step_instruction{")),
            "no event inside line_step > step_instruction:\n{text}"
        );
        assert!(
            text.lines()
                .any(|line| line.contains("wait{") && line.contains(":line_stopped{") && line.contains(":run_line_to{")),
            "no event inside wait > line_stopped > run_line_to:\n{text}"
        );
        assert_eq!(line(&mut d), fixture.marker_line("after_calls"));
    });
}

/// Run `commands` at the `(ferros)` prompt of a batch launch of `step_targets`, after a
/// breakpoint at `marker` is hit, and return each command's reply by its command line.
fn step_targets_replies(t: &harness::TestContext, marker: &str, commands: &[&str]) -> Vec<(String, String)>
{
    let fixture = fixture!("step_targets");
    let tag = t.tag();
    let break_at = format!("break step_targets.rs:{}", fixture.marker_line(marker));
    let mut all = vec![break_at.as_str(), "continue"];
    all.extend_from_slice(commands);
    let run = transcript::launch_batch(&tag, &fixture, &[], &all);
    assert!(run.status.success(), "status {}: {run:?}", run.status);
    assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    run.stdout
        .split("(ferros) ")
        .filter_map(|reply| reply.split_once('\n'))
        .map(|(command, rest)| (command.to_owned(), rest.to_owned()))
        .collect()
}

/// The reply to the `nth` (0-based) `command` in `replies`.
fn reply<'a>(replies: &'a [(String, String)], command: &str, nth: usize) -> &'a str
{
    replies
        .iter()
        .filter(|(line, _)| line == command)
        .nth(nth)
        .map_or_else(|| panic!("no reply {nth} to {command}: {replies:?}"), |(_, reply)| reply)
}

/// The `file:line` suffix the stop location line of a source-step reply ends with.
fn stopped_at(reply: &str) -> &str
{
    reply
        .lines()
        .nth(1)
        .unwrap_or_else(|| panic!("no location line in {reply:?}"))
}

/// Print the level, turn the filter off, print it again, then `step`.
const SHOW_THEN_TURN_OFF: &[&str] = &["step-filter", "step-filter off", "step-filter", "step"];

/// Issue #807: `step-filter` with no argument prints the level (`std` by default);
/// `step-filter off` then `step` on a `format!` line stops in `core::fmt`, and
/// `step-filter std` then `step` stops on the next user line.
#[test]
fn step_filter_command_chooses_whether_step_enters_std()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let replies = step_targets_replies(t, "call_format", SHOW_THEN_TURN_OFF);
        assert_eq!(reply(&replies, "step-filter", 0), "step filter: std\n");
        assert_eq!(reply(&replies, "step-filter off", 0), "step filter: off\n");
        assert_eq!(reply(&replies, "step-filter", 1), "step filter: off\n");
        let entered = stopped_at(reply(&replies, "step", 0));
        assert!(entered.contains("core::fmt"), "{entered:?}");

        let replies = step_targets_replies(t, "call_format", &["step-filter off", "step-filter std", "step"]);
        assert_eq!(reply(&replies, "step-filter std", 0), "step filter: std\n");
        let over = stopped_at(reply(&replies, "step", 0));
        let after = format!("/fixtures/step_targets.rs:{}", fixture.marker_line("after_format"));
        assert!(over.ends_with(&after), "{over:?}");
    });
}

/// Issue #807: `step` on a call into a dependency (`rustc_demangle::demangle`) enters it
/// at the default `std` level, and runs over it after `step-filter deps`.
#[test]
fn step_filter_deps_runs_over_dependency_callees()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let replies = step_targets_replies(t, "call_dependency", &["step"]);
        let entered = stopped_at(reply(&replies, "step", 0));
        assert!(entered.contains("rustc_demangle::"), "{entered:?}");

        let replies = step_targets_replies(t, "call_dependency", &["step-filter deps", "step"]);
        assert_eq!(reply(&replies, "step-filter deps", 0), "step filter: deps\n");
        let over = stopped_at(reply(&replies, "step", 0));
        let after = format!("/fixtures/step_targets.rs:{}", fixture.marker_line("after_dependency"));
        assert!(over.ends_with(&after), "{over:?}");
    });
}

/// Issue #807: a bad `step-filter` level is an error naming the levels, and the filter
/// keeps its level.
#[test]
fn step_filter_rejects_an_unknown_level()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture, &[], &["step-filter all", "step-filter"]);
        assert!(
            run.stderr.contains("unknown step filter 'all' (use off, std or deps)"),
            "{run:?}"
        );
        assert!(run.stdout.contains("step filter: std\n"), "{run:?}");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// Parse every JSON-lines response (`kind == "response"`) from batch `--json` output.
fn batch_json_responses(stdout: &str) -> Vec<serde_json::Value>
{
    stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap_or_else(|e| panic!("bad JSON {line}: {e}")))
        .filter(|msg| msg["kind"] == "response")
        .collect()
}

/// Unchanged locals in `run_twenty_line_step` after the first `acc += delta;` step.
const STEP_UNCHANGED: &[&str] = &["step_count", "delta", "threshold", "checksum", "phase"];

/// Issue #1275: stepping a loop with `--delta` reports only the changed variable on each
/// step, keeps every unchanged variable (including a never-changing value) visible in
/// `same`, and `--full` returns full locals and refreshes the baseline.
#[test]
fn delta_stepping_reports_only_changed_and_keeps_unchanged_in_same_and_full()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("token_budget");
        let tag = t.tag();
        let line = fixture.marker_line("step_start");
        let bp = format!("break token_budget/main.rs:{line}");
        let commands = vec![
            bp.as_str(),
            "continue --delta",
            "next --delta",
            "next --delta",
            "next --delta --full",
            "next --delta",
            "quit",
        ];
        let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &["twenty-line-step"], &commands, None);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stderr, "", "{out:?}");

        let responses = batch_json_responses(&out.stdout);
        assert_eq!(responses.len(), 7, "{responses:#?}");

        // 1. First stop in frame: full locals with `delta_fallback: "first_stop"`.
        let first = &responses[1]["data"];
        assert_eq!(first["delta_fallback"], "first_stop", "{first}");
        assert!(first.get("delta").is_none(), "{first}");
        let first_stop = first["stop"].as_u64().expect("first stop generation");
        let first_locals = first["locals"].as_array().expect("first locals");
        assert!(first_locals.iter().any(|v| v["name"] == "acc" && v["value"] == "10"));
        assert!(first_locals.iter().any(|v| v["name"] == "threshold" && v["value"] == "250"));

        // 2. Step over `acc += delta;`: only `acc` changed, rest (including never-changing `threshold` and `phase`) in `same`.
        let second = &responses[2]["data"];
        assert!(second.get("delta_fallback").is_none(), "{second}");
        assert!(second.get("locals").is_none(), "{second}");
        let delta = &second["delta"];
        assert_eq!(delta["base"], first_stop, "{delta}");
        assert_eq!(
            delta["changed"],
            serde_json::json!([{"path": "acc", "old": "10", "new": "13"}]),
            "{delta}"
        );
        let same: Vec<&str> = delta["same"]
            .as_array()
            .expect("same array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        for &unchanged in STEP_UNCHANGED {
            assert!(same.contains(&unchanged), "missing {unchanged} in same: {same:?}");
        }
        assert!(!same.contains(&"acc"), "{same:?}");
        let second_stop = second["stop"].as_u64().expect("second stop generation");

        // 3. Step over `step_count += 1;`: only `step_count` changed, `acc` and `threshold` in `same`.
        let third = &responses[3]["data"];
        assert_eq!(third["delta"]["base"], second_stop, "{third}");
        assert_eq!(
            third["delta"]["changed"],
            serde_json::json!([{"path": "step_count", "old": "0", "new": "1"}]),
            "{third}"
        );
        let same3: Vec<&str> = third["delta"]["same"]
            .as_array()
            .expect("same")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert!(same3.contains(&"acc"), "{same3:?}");
        assert!(same3.contains(&"threshold"), "{same3:?}");

        // 4. `--full` escape hatch: returns full locals (`explicit_full`), showing unchanged `threshold` value explicitly.
        let full = &responses[4]["data"];
        assert_eq!(full["delta_fallback"], "explicit_full", "{full}");
        assert!(full.get("delta").is_none(), "{full}");
        let full_locals = full["locals"].as_array().expect("full locals");
        assert!(full_locals.iter().any(|v| v["name"] == "threshold" && v["value"] == "250"));
        assert!(
            full_locals
                .iter()
                .any(|v| v["name"] == "phase" && v["value"] == "\"accumulate\"")
        );
        let full_stop = full["stop"].as_u64().expect("full stop generation");

        // 5. Next `--delta` after `--full` diffs against the refreshed baseline.
        let after_full = &responses[5]["data"];
        assert_eq!(after_full["delta"]["base"], full_stop, "{after_full}");
        assert_eq!(
            after_full["delta"]["changed"],
            serde_json::json!([{"path": "delta", "old": "3", "new": "5"}]),
            "{after_full}"
        );
    });
}

/// Issue #1275: base mismatch, stepping into a new frame, and switching threads all fall
/// back to full locals with the ADR 0004 fallback reason; returning to a still-cached
/// caller frame resumes delta reporting.
#[test]
fn delta_fallbacks_on_base_mismatch_new_frame_and_thread_switch()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let tag = t.tag();

        // Base mismatch + recovery on `token_budget`.
        let budget = fixture!("token_budget");
        let line = budget.marker_line("step_start");
        let bp = format!("break token_budget/main.rs:{line}");
        let commands = vec![
            bp.as_str(),
            "continue --delta",
            "next --delta --base 99999",
            "next --delta",
            "quit",
        ];
        let out = transcript::launch_batch_with(&tag, &budget, &["--json"], &["twenty-line-step"], &commands, None);
        assert!(out.status.success(), "{out:?}");
        let responses = batch_json_responses(&out.stdout);
        assert_eq!(responses[1]["data"]["delta_fallback"], "first_stop");
        let mismatch = &responses[2]["data"];
        assert_eq!(mismatch["delta_fallback"], "base_mismatch", "{mismatch}");
        assert!(mismatch["locals"].is_array(), "{mismatch}");
        let mismatch_stop = mismatch["stop"].as_u64().expect("mismatch stop");
        let recovered = &responses[3]["data"];
        assert_eq!(recovered["delta"]["base"], mismatch_stop, "{recovered}");

        // First stop in a new frame (`step --delta` into `level_a`), then `finish --delta` back to caller.
        let nested = fixture!("nested_calls");
        let call_a = format!("break nested_calls.rs:{}", nested.marker_line("call_a"));
        let commands = vec![
            call_a.as_str(),
            "continue --delta",
            "step --delta",
            "next --delta",
            "finish --delta",
            "quit",
        ];
        let out = transcript::launch_batch_with(&tag, &nested, &["--json"], &[], &commands, None);
        assert!(out.status.success(), "{out:?}");
        let responses = batch_json_responses(&out.stdout);
        assert_eq!(responses[1]["data"]["delta_fallback"], "first_stop");
        // Entered `level_a`: new FrameKey -> `first_stop` with full locals.
        let entered = &responses[2]["data"];
        assert_eq!(entered["delta_fallback"], "first_stop", "{entered}");
        assert!(entered["locals"].is_array(), "{entered}");
        // Stepped inside `level_a`: delta against `level_a`'s first stop.
        let in_a = &responses[3]["data"];
        assert_eq!(in_a["delta"]["base"], entered["stop"], "{in_a}");
        // Finished back to `main` (compact-unwind frame record after `bl`): CFA is
        // unverified, so ADR 0004 safely falls back with `missing_cfa` instead of guessing.
        let returned = &responses[4]["data"];
        assert_eq!(returned["delta_fallback"], "missing_cfa", "{returned}");
        assert!(returned["locals"].is_array(), "{returned}");

        // Thread switch on `threads` fixture: two worker threads hit `worker_body`.
        let threads = fixture!("threads");
        let wb = format!("break threads.rs:{}", threads.marker_line("worker_body"));
        let commands = vec![wb.as_str(), "continue --delta", "continue --delta", "quit"];
        let out = transcript::launch_batch_with(&tag, &threads, &["--json"], &[], &commands, None);
        assert!(out.status.success(), "{out:?}");
        let responses = batch_json_responses(&out.stdout);
        assert_eq!(responses[1]["data"]["delta_fallback"], "first_stop");
        let switched = &responses[2]["data"];
        assert_eq!(switched["delta_fallback"], "thread_switched", "{switched}");
        assert!(switched["locals"].is_array(), "{switched}");
    });
}

/// Issue #1275: `pin`, `pins`, and `unpin` report pinned expressions on every stop (even
/// when unchanged in `--delta` mode) and stop reporting them once unpinned.
#[test]
fn pins_report_on_every_stop_and_support_unpin()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("token_budget");
        let tag = t.tag();
        let line = fixture.marker_line("step_start");
        let bp = format!("break token_budget/main.rs:{line}");
        let commands = vec![
            bp.as_str(),
            "pin acc",
            "pin threshold",
            "pins",
            "continue --delta",
            "next --delta",
            "unpin 1",
            "unpin threshold",
            "pins",
            "next --delta",
            "quit",
        ];
        let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &["twenty-line-step"], &commands, None);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stderr, "", "{out:?}");
        let responses = batch_json_responses(&out.stdout);
        assert_eq!(responses.len(), 11, "{responses:#?}");

        assert_eq!(responses[1]["type"], "pin");
        assert_eq!(responses[1]["data"], serde_json::json!({"id": 1, "path": "acc"}));
        assert_eq!(responses[2]["data"], serde_json::json!({"id": 2, "path": "threshold"}));
        assert_eq!(
            responses[3]["data"]["pins"],
            serde_json::json!([{"id": 1, "path": "acc"}, {"id": 2, "path": "threshold"}])
        );

        // First stop reports both pins.
        let pins1 = responses[4]["data"]["pins"].as_array().expect("pins on stop 1");
        assert_eq!(pins1[0]["path"], "acc");
        assert_eq!(pins1[0]["value"], "10");
        assert_eq!(pins1[1]["path"], "threshold");
        assert_eq!(pins1[1]["value"], "250");

        // Second stop (delta) reports updated `acc` AND unchanged `threshold`.
        let pins2 = responses[5]["data"]["pins"].as_array().expect("pins on stop 2");
        assert_eq!(pins2[0]["path"], "acc");
        assert_eq!(pins2[0]["value"], "13");
        assert_eq!(pins2[1]["path"], "threshold");
        assert_eq!(pins2[1]["value"], "250");

        // Unpin by id and by path.
        assert_eq!(responses[6]["type"], "pin_deleted");
        assert_eq!(responses[6]["data"]["id"], 1);
        assert_eq!(responses[7]["type"], "pin_deleted");
        assert_eq!(responses[7]["data"]["path"], "threshold");
        assert_eq!(responses[8]["data"]["pins"], serde_json::json!([]));

        // Subsequent stop has no `pins` field.
        assert!(responses[9]["data"].get("pins").is_none(), "{}", responses[9]);
    });
}
