//! Breakpoint edits while the target runs (issue #452).
//!
//! Setting a breakpoint on a running `loop_counter` interrupts it, plants the trap, and
//! resumes without publishing that stop. The next stop the front end sees is the new
//! breakpoint.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent};
use ferros_tests::{fixture, harness};

/// Long enough for the running loop to reach the new breakpoint; a hang fails instead.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Iterations so `loop_counter` outlives the edit (10 ms each).
const LONG_LOOP: &str = "100000";

#[test]
fn breakpoint_set_while_running_stops_there_without_an_extra_stop()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let line = fixture.marker_line("tick_body");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path()).arg(LONG_LOOP).arg(tag.as_str()),
            ))
            .expect("launch");

        controller.resume(ResumeMode::Continue).expect("resume");
        assert!(
            matches!(
                controller.next_event(Some(STOP_TIMEOUT)).expect("controller alive"),
                Some(ControllerEvent::Continued { .. })
            ),
            "the resume publishes Continued"
        );

        let breakpoint = controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "loop_counter.rs".into(),
                line,
            })
            .expect("set a breakpoint while the program runs");
        assert!(breakpoint.pending.is_none(), "resolved while stopped: {breakpoint:?}");
        assert_eq!(breakpoint.sites.len(), 1, "{breakpoint:?}");

        let stop = controller
            .next_event(Some(STOP_TIMEOUT))
            .expect("controller alive")
            .expect("the breakpoint stop");
        let ControllerEvent::Stopped(event) = stop else {
            panic!("the next event is the breakpoint stop, not {stop:?}");
        };
        assert!(matches!(event, StopEvent::Breakpoint { .. }), "no extra stop: {event:?}");
        let details = controller.stop_details(event).expect("stop details");
        let hit = details.breakpoint.expect("the new breakpoint");
        assert_eq!(hit.id, breakpoint.id);
        assert_eq!(hit.site.position.line, Some(line));

        let extra = controller
            .next_event(Some(Duration::from_millis(200)))
            .expect("controller alive");
        assert!(extra.is_none(), "an event after the breakpoint stop: {extra:?}");
    });
}
