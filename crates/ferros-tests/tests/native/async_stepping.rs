//! Await-aware `next`, `step`, and `finish` across `.await` suspension points (issue #1080):
//! stepping over a pending `.await` follows the same task even across work-stealing OS
//! threads, concurrent tasks polling the same `async fn` do not hijack the continuation,
//! `finish` out of an awaited `async fn` stops in its awaiting caller, `step` skips
//! executor poll dispatch, and continuation traps are cleaned up on interrupt or kill.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{FormatOptions, Session, StepFilter, StopEvent};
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
