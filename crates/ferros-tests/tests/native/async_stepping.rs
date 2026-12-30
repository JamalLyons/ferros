//! Await-aware `next`, `step`, and `finish` across `.await` suspension points (issue #1080):
//! stepping over a pending `.await` follows the same task even across work-stealing OS
//! threads, concurrent tasks polling the same `async fn` do not hijack the continuation,
//! `finish` out of an awaited `async fn` stops in its awaiting caller, `step` skips
//! executor poll dispatch, and continuation traps are cleaned up on interrupt or kill.
//! A running `async fn` body lists each argument once, with its live value (issue #1235).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, FormatOptions, Session, StepFilter, StopEvent};
use ferros_tests::fixture::Fixture;
use ferros_tests::{fixture, harness};

const TIMEOUT: Duration = Duration::from_secs(10);

fn stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(TIMEOUT))
        .expect("wait")
        .expect("step completed within ten seconds")
}

fn start_at(session: &mut Session, fixture: &Fixture, marker: &str)
{
    let id = session
        .set_breakpoint(fixture.marker_location(marker))
        .expect("set starting breakpoint");
    session.resume().expect("resume to starting marker");
    let event = stop(session);
    assert!(
        matches!(event, StopEvent::Breakpoint { .. }),
        "expected breakpoint at {marker}, got {event:?}"
    );
    session.delete_breakpoint(id).expect("remove starting breakpoint");
}

/// Break on `before` (which only runs on the initial poll, before any `Suspend` jump
/// target) and step over until `await_marker` is reached on the first poll.
fn advance_to_initial_await(session: &mut Session, fixture: &Fixture, before: &str, await_marker: &str)
{
    start_at(session, fixture, before);
    let target = fixture.marker_line(await_marker);
    for _ in 0..4 {
        if current_line(session) == target {
            return;
        }
        session.step_over().expect("step to initial .await");
        let event = stop(session);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep toward {await_marker}, got {event:?}"
        );
    }
    assert_eq!(current_line(session), target, "did not reach {await_marker}");
}

fn current_line(session: &mut Session) -> u32
{
    let pc = session.read_registers().expect("registers").pc;
    session.source_position(pc).expect("position").line.expect("source line")
}

fn current_function(session: &mut Session) -> String
{
    let pc = session.read_registers().expect("registers").pc;
    session
        .source_position(pc)
        .expect("position")
        .function
        .expect("function name")
}

#[test]
fn next_over_pending_await_stops_on_next_line()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["next"]);
        advance_to_initial_await(&mut d, &fixture, "next_before", "next_await");

        d.step_over().expect("next over pending .await");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep after pending .await, got {event:?}"
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("next_after"));
        assert!(
            current_function(&mut d).contains("await_oneshot"),
            "unexpected function: {}",
            current_function(&mut d)
        );
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

/// Issue #1515: the user's breakpoint on the poll function, where `next` waits for the task to
/// be polled again, is that breakpoint's hit, software or hardware.
#[test]
fn next_over_pending_await_reports_a_user_breakpoint_on_the_poll()
{
    harness::run(|t| {
        for (hardware, met) in [(false, true), (true, true), (false, false), (true, false)] {
            let case = format!("hardware: {hardware}, condition met: {met}");
            let fixture = fixture!("async_stepping");
            let mut d = t.launch_with_args(&fixture, &["next"]);
            advance_to_initial_await(&mut d, &fixture, "next_before", "next_await");
            let location = BreakpointLocation::Function(current_function(&mut d));
            let id = if hardware {
                d.set_hardware_breakpoint(location, None)
            } else {
                d.set_breakpoint(location)
            }
            .expect("breakpoint on the poll function");
            if !met {
                d.set_breakpoint_hit_condition(id, Some(ferros_core::HitCondition::Equal(9)))
                    .expect("condition");
            }
            d.step_over().expect("next over pending .await");
            let event = stop(&mut d);
            if met {
                assert!(matches!(event, StopEvent::Breakpoint { .. }), "{case}, got {event:?}");
                assert_eq!(d.breakpoint_hit().expect("hit").id, id, "{case}");
            } else {
                assert!(matches!(event, StopEvent::SingleStep { .. }), "{case}, got {event:?}");
                assert_eq!(current_line(&mut d), fixture.marker_line("next_after"), "{case}");
            }
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
        }
    });
}

#[test]
fn next_over_pending_await_follows_work_stealing_thread()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["work_steal"]);
        advance_to_initial_await(&mut d, &fixture, "steal_before", "steal_await");
        let thread_before = d.selected_thread().expect("thread before .await");

        d.step_over().expect("next over work-stolen .await");
        let event = stop(&mut d);
        let StopEvent::SingleStep { thread: thread_after } = event else {
            panic!("expected SingleStep after work-stolen .await, got {event:?}");
        };
        assert_ne!(
            thread_after, thread_before,
            "expected task to resume on a different OS worker thread"
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("steal_after"));
        assert!(
            current_function(&mut d).contains("steal_task"),
            "unexpected function: {}",
            current_function(&mut d)
        );
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

#[test]
fn step_into_over_pending_await_follows_work_stealing_thread()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["work_steal"]);
        d.set_step_filter(StepFilter::Deps);
        advance_to_initial_await(&mut d, &fixture, "steal_before", "steal_await");
        let thread_before = d.selected_thread().expect("thread before .await");

        d.step_into().expect("step across work-stolen .await");
        let event = stop(&mut d);
        let StopEvent::SingleStep { thread: thread_after } = event else {
            panic!("expected SingleStep after work-stolen .await, got {event:?}");
        };
        assert_eq!(current_line(&mut d), fixture.marker_line("steal_after"));
        assert!(
            current_function(&mut d).contains("steal_task"),
            "unexpected function: {}",
            current_function(&mut d)
        );
        assert_ne!(
            thread_after, thread_before,
            "expected task to resume on a different OS worker thread"
        );
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

#[test]
fn finish_over_pending_await_follows_work_stealing_thread()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["work_steal"]);
        start_at(&mut d, &fixture, "steal_before");
        let thread_before = d.selected_thread().expect("thread before .await");

        d.step_out().expect("finish out of work-stolen async fn");
        let event = stop(&mut d);
        let StopEvent::SingleStep { thread: thread_after } = event else {
            panic!("expected SingleStep in awaiting caller, got {event:?}");
        };
        assert_ne!(
            thread_after, thread_before,
            "expected task to resume on a different OS worker thread"
        );
        assert!(
            current_function(&mut d).contains("steal_caller"),
            "expected to stop in steal_caller, got {}",
            current_function(&mut d)
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("steal_caller_await"));
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

#[test]
fn concurrent_tasks_do_not_hijack_step_continuation()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["concurrent"]);
        advance_to_initial_await(&mut d, &fixture, "conc_before", "conc_await");

        d.step_over().expect("next over .await with concurrent decoys");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep on target task, got {event:?}"
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("conc_after"));
        let vars = d.selected_frame_variables().expect("frame variables");
        let base = vars
            .iter()
            .find(|var| var.name == "base")
            .expect("base local in shared_worker");
        let formatted = d.format_variable(base, FormatOptions::default());
        assert_eq!(
            formatted.text, "100",
            "expected target task (task_id=1 -> base=100), not a decoy task: {formatted:?}"
        );
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

/// Issue #1440: with the awaiting `outer_awaiter` selected in a stop in the future it
/// awaits, `finish` follows `outer_awaiter` across the pending `.await`, until it is done.
#[test]
fn finish_of_a_selected_awaiting_caller_follows_it_until_it_completes()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["finish"]);
        start_at(&mut d, &fixture, "finish_inner_start");
        let trace = d.stack_trace(32).expect("trace");
        let outer = trace
            .iter()
            .position(|frame| {
                frame
                    .symbol
                    .as_ref()
                    .is_some_and(|symbol| symbol.display_name().contains("outer_awaiter"))
            })
            .unwrap_or_else(|| panic!("no outer_awaiter frame: {trace:?}"));
        d.select_frame(outer).expect("select the awaiting caller");

        d.step_out().expect("finish the awaiting caller");
        let event = stop(&mut d);
        assert!(matches!(event, StopEvent::SingleStep { .. }), "{event:?}");
        assert!(d.address_traps().is_empty(), "continuation trap leaked");

        // `outer_awaiter` ran to its end, so its last lines never run again.
        d.set_breakpoint(fixture.marker_location("finish_outer_after"))
            .expect("breakpoint after the .await");
        d.resume().expect("run to the exit");
        let event = stop(&mut d);
        assert!(matches!(event, StopEvent::Exited { .. }), "{event:?}");
    });
}

#[test]
fn finish_out_of_awaited_async_fn_stops_in_awaiting_caller()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["finish"]);
        start_at(&mut d, &fixture, "finish_inner_start");

        d.step_out().expect("finish out of awaited async fn");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep in awaiting caller, got {event:?}"
        );
        assert!(
            current_function(&mut d).contains("outer_awaiter"),
            "expected to stop in outer_awaiter, got {}",
            current_function(&mut d)
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("finish_outer_await"));
        assert!(d.address_traps().is_empty(), "continuation trap leaked");

        // Stepping once more in the caller advances cleanly past the completed .await.
        d.step_over().expect("next in outer_awaiter");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep in outer_awaiter, got {event:?}"
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("finish_outer_after"));
    });
}

#[test]
fn step_into_across_pending_await_skips_executor_poll_dispatch()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["step"]);
        d.set_step_filter(StepFilter::Deps);
        advance_to_initial_await(&mut d, &fixture, "step_before", "step_await");

        d.step_into().expect("step into across pending .await");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::SingleStep { .. }),
            "expected SingleStep after pending .await, got {event:?}"
        );
        assert_eq!(current_line(&mut d), fixture.marker_line("step_after"));
        assert!(
            current_function(&mut d).contains("step_oneshot"),
            "unexpected function: {}",
            current_function(&mut d)
        );
        assert!(d.address_traps().is_empty(), "continuation trap leaked");
    });
}

#[test]
fn continuation_trap_cleaned_up_on_interrupt_and_kill()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["cancel"]);
        advance_to_initial_await(&mut d, &fixture, "cancel_before", "cancel_await");

        d.step_over().expect("next on never-waking .await");
        std::thread::sleep(Duration::from_millis(50));
        d.interrupt().expect("interrupt waiting async step");
        let event = stop(&mut d);
        assert!(
            matches!(event, StopEvent::Interrupted { .. }),
            "expected Interrupted, got {event:?}"
        );
        assert!(
            d.address_traps().is_empty(),
            "continuation trap must be removed after interrupt"
        );
        d.kill().expect("kill");
    });
}

/// The selected frame's variables, by name and rendered value, in order.
fn frame_values(session: &mut Session) -> Vec<(String, String)>
{
    let variables = session.selected_frame_variables().expect("frame variables");
    variables
        .iter()
        .map(|variable| {
            let value = session.format_variable(variable, FormatOptions::default());
            (variable.name.clone(), value.text)
        })
        .collect()
}

fn names(values: &[(String, String)]) -> Vec<&str>
{
    values.iter().map(|(name, _)| name.as_str()).collect()
}

fn value<'a>(values: &'a [(String, String)], name: &str) -> &'a str
{
    values
        .iter()
        .find(|(found, _)| found == name)
        .map_or_else(|| panic!("no variable {name} in {values:?}"), |(_, value)| value.as_str())
}

/// Issue #1235: a resume function's frame describes each argument twice, as the captured
/// upvar and as the local the body moves it into. Before the first `.await` the local is
/// listed; after the poll resumes from one, a local on the stack is stale, so the upvar is
/// listed when its bytes survive the move (`tag`), the local rustc saved in the coroutine
/// is listed (`started`), and an argument moved out (`rx`, into the awaited receiver) is
/// not listed at all.
#[test]
fn running_async_fn_lists_each_argument_once_with_its_live_value()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["step"]);

        start_at(&mut d, &fixture, "step_before");
        let first_poll = frame_values(&mut d);
        assert_eq!(names(&first_poll), ["tag", "started", "rx"], "{first_poll:?}");
        assert_eq!(value(&first_poll, "tag"), "7", "{first_poll:?}");
        assert!(
            value(&first_poll, "rx").starts_with("tokio::sync::oneshot::Receiver<u32> { inner: Some("),
            "{first_poll:?}"
        );

        start_at(&mut d, &fixture, "step_after");
        let resumed = frame_values(&mut d);
        assert_eq!(names(&resumed), vec!["tag", "started", "prefix", "received"], "{resumed:?}");
        assert_eq!(value(&resumed, "tag"), "7", "{resumed:?}");
        assert!(value(&resumed, "started").ends_with(" true"), "{resumed:?}");
        assert_eq!(value(&resumed, "prefix"), "70", "{resumed:?}");
        assert_eq!(value(&resumed, "received"), "42", "{resumed:?}");
    });
}

/// Issue #1235: after an awaited `async fn` returns, the caller's frame lists its integer
/// argument once, with the value it was called with, and not the arguments it moved into
/// the call.
#[test]
fn async_fn_after_await_omits_arguments_moved_into_the_call()
{
    harness::run(|t| {
        let fixture = fixture!("async_stepping");
        let mut d = t.launch_with_args(&fixture, &["finish"]);
        start_at(&mut d, &fixture, "finish_outer_after");
        let values = frame_values(&mut d);
        assert_eq!(names(&values), ["tag", "got"], "{values:?}");
        assert_eq!(value(&values, "tag"), "4", "{values:?}");
        assert_eq!(value(&values, "got"), "45", "{values:?}");
    });
}
