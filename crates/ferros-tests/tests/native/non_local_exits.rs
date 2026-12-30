//! Stepping and step-resume across non-local exits by `longjmp` and `siglongjmp`
//! (issue #141), with the C program of the `long_jump` fixture, and breakpoints where an
//! exit lands (issue #1541), also of a caught panic.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{Address, BreakpointLocation, HitCondition, LogMessage, Session, StopEvent, ValueCondition};
use ferros_tests::harness::{Debuggee, TestContext};
use ferros_tests::{Fixture, fixture, harness};

const TIMEOUT: Duration = Duration::from_secs(5);

fn stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(TIMEOUT))
        .expect("wait")
        .expect("stopped within five seconds")
}

fn function(session: &mut Session) -> String
{
    let frames = session.stack_trace(64).expect("trace");
    frames[0].symbol.as_ref().map_or_else(String::new, |symbol| {
        symbol.demangled().unwrap_or_else(|| symbol.raw()).to_owned()
    })
}

/// After the step, the thread is in `main` and the program finishes from there.
fn finish_in_main(session: &mut Session, fixture: &Fixture)
{
    assert!(
        session.address_traps().is_empty(),
        "private breakpoints leaked: {:?}",
        session.address_traps()
    );
    let after = session
        .set_breakpoint(fixture.marker_location("after_jump"))
        .expect("after jump");
    session.resume().expect("continue");
    assert!(matches!(stop(session), StopEvent::Breakpoint { .. }));
    assert_eq!(session.breakpoint_hit().expect("hit").id, after);
    session.delete_breakpoint(after).expect("remove");
    session.resume().expect("finish");
    assert_eq!(stop(session), StopEvent::Exited { code: 0 });
}

/// `next` over a call whose callee `longjmp`s past it to `main` never sees the call
/// return. It stops where the jump lands in `main` instead of running on.
#[test]
fn next_over_a_call_that_long_jumps_past_its_caller_stops_in_the_outer_frame()
{
    harness::run(|t| {
        let fixture = fixture!("long_jump");
        let mut d = t.launch_to_marker(&fixture, "call_middle");
        let before = d.stack_trace(64).expect("trace").len();
        let thread = d.selected_thread().expect("a selected thread before the step");
        d.step_over().expect("next over a long-jumping call");
        assert_eq!(
            stop(&mut d),
            StopEvent::SingleStep { thread },
            "expected a step stop on the thread that was resumed"
        );
        assert_eq!(function(&mut d), "main");
        assert_eq!(d.stack_trace(64).expect("trace").len(), before);
        finish_in_main(&mut d, &fixture);
        assert!(d.wait_for_stdout("long jump: 5", TIMEOUT));
    });
}

/// `finish` from a frame that `longjmp`s past its caller stops in the frame the jump
/// lands in.
#[test]
fn finish_from_a_frame_that_long_jumps_stops_in_the_outer_frame()
{
    harness::run(|t| {
        let fixture = fixture!("long_jump");
        let mut d = t.launch_to_marker(&fixture, "in_jumper");
        let before = d.stack_trace(64).expect("trace").len();
        let thread = d.selected_thread().expect("a selected thread before the step");
        d.step_out().expect("finish from a long-jumping frame");
        assert_eq!(
            stop(&mut d),
            StopEvent::SingleStep { thread },
            "expected a step stop on the thread that was resumed"
        );
        assert_eq!(function(&mut d), "main");
        assert_eq!(d.stack_trace(64).expect("trace").len() + 2, before);
        finish_in_main(&mut d, &fixture);
    });
}

/// A passed SIGUSR1's handler stops at a breakpoint before returning, then leaves by
/// `siglongjmp`. Its step-resume rendezvous is given up: when the thread next reaches the
/// original breakpoint in the same frame (a second `raise` from the same caller), that is
/// a real hit, reported and counted.
#[test]
fn a_handler_that_leaves_by_siglongjmp_gives_up_its_rendezvous()
{
    harness::run(|t| {
        let fixture = fixture!("long_jump");
        let mut d = t.launch_with_args(&fixture, &["--handler"]);
        d.resume().expect("run to signal");
        assert!(matches!(stop(&mut d), StopEvent::Signal { signal: 30, .. }));
        let pc = d.read_registers().expect("signal registers").pc;
        let original = d
            .set_breakpoint(ferros_core::BreakpointLocation::Address(pc))
            .expect("break at signal pc");
        let handler = d.set_breakpoint(fixture.marker_location("in_handler")).expect("in handler");
        d.resume_with_signal().expect("pass SIGUSR1 through step-resume");
        assert!(matches!(stop(&mut d), StopEvent::Breakpoint { .. }));
        assert_eq!(d.breakpoint_hit().expect("handler hit").id, handler);
        d.delete_breakpoint(handler).expect("remove handler breakpoint");
        let thread = d.selected_thread().expect("a selected thread before the resume");
        d.resume().expect("let the handler siglongjmp out");
        assert_eq!(
            stop(&mut d),
            StopEvent::Breakpoint { thread, pc },
            "the second raise reaches the original breakpoint"
        );
        assert_eq!(d.breakpoint(original).expect("original breakpoint").hit_count, 1);
        d.delete_breakpoint(original).expect("remove original breakpoint");
        assert!(
            d.address_traps().is_empty(),
            "private breakpoints leaked: {:?}",
            d.address_traps()
        );
        d.resume().expect("finish");
        assert_eq!(stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("handler left by siglongjmp: true", TIMEOUT));
    });
}

/// A source step that follows an exit: the fixture and marker it starts at, and the function
/// whose frame `finish` leaves (`None` for a `next`).
struct Route
{
    fixture: Fixture,
    marker: &'static str,
    finish: Option<&'static str>,
}

/// `next` and `finish` over a `longjmp` and over a caught panic, landing in the frame the step
/// waits for or further out. Then the two whose step goes on from the landing: `finish` of an
/// inlined frame whose own cleanup code catches the panic first, and `finish` of a frame
/// further out than the one that catches it.
fn routes() -> Vec<Route>
{
    vec![
        (fixture!("long_jump"), "call_middle", None),
        (fixture!("long_jump"), "in_jumper", Some("jumper")),
        (fixture!("caught_panic"), "call_inner", None),
        (fixture!("caught_panic"), "in_inner", Some("::inner")),
        (fixture!("caught_panic"), "in_burst", Some("::holds")),
        (fixture!("caught_panic"), "in_inner", Some("std::panic::catch_unwind")),
    ]
    .into_iter()
    .map(|(fixture, marker, finish)| Route { fixture, marker, finish })
    .collect()
}

/// Where the main executable is loaded: it differs between launches, offsets in it do not.
fn main_image(session: &mut Session, fixture: &Fixture) -> u64
{
    let images = session.images().expect("images");
    let main = images.iter().find(|image| image.path == fixture.path());
    main.expect("the main executable").load_address.value()
}

/// `stop`, also when `wait` returns early for a logpoint's message.
fn next_stop(session: &mut Session) -> StopEvent
{
    let deadline = std::time::Instant::now() + TIMEOUT;
    while std::time::Instant::now() < deadline {
        if let Some(event) = session.wait(Some(TIMEOUT)).expect("wait") {
            return event;
        }
    }
    panic!("no stop within five seconds");
}

/// Launch to the start of `route` and call `before` with the load address, then step.
fn step_route(t: &TestContext, route: &Route, before: impl FnOnce(&mut Session, u64)) -> (Debuggee, StopEvent, u64)
{
    let mut d = t.launch_to_marker(&route.fixture, route.marker);
    let base = main_image(&mut d, &route.fixture);
    before(&mut d, base);
    if let Some(name) = route.finish {
        let trace = d.stack_trace(64).expect("trace");
        let frame = trace.iter().position(|frame| {
            frame.symbol.as_ref().is_some_and(|symbol| {
                let symbol = symbol.display_name();
                symbol.ends_with(name) || symbol.starts_with(&format!("{name}::<"))
            })
        });
        d.select_frame(frame.unwrap_or_else(|| panic!("no frame of {name}: {trace:?}")))
            .expect("select");
        d.step_out().expect("finish");
    } else {
        d.step_over().expect("next");
    }
    let event = next_stop(&mut d);
    let pc = d.read_registers().expect("registers").pc.value() - base;
    (d, event, pc)
}

/// Where the exit `route` follows lands, as an offset in the main executable, and where its
/// step ends with no breakpoint there. `finish` of the function that exits ends at the landing.
fn landing_and_end(t: &TestContext, route: &Route) -> (u64, u64)
{
    let (_, _, end) = step_route(t, route, |_, _| {});
    let first = Route {
        fixture: route.fixture.clone(),
        marker: route.marker,
        finish: route.finish.map(|_| match route.marker {
            "in_jumper" => "jumper",
            "in_burst" => "::burst",
            _ => "::inner",
        }),
    };
    let (_, event, landing) = step_route(t, &first, |_, _| {});
    assert!(matches!(event, StopEvent::SingleStep { .. }), "{event:?}");
    (landing, end)
}

/// Issue #1541: a breakpoint at the first instruction an exit lands on, whose condition is not
/// met, is counted once and does not end the step, which stops where it does without it.
#[test]
fn a_step_over_an_exit_judges_the_condition_of_a_breakpoint_at_the_landing()
{
    harness::run(|t| {
        for route in routes() {
            let (landing, end) = landing_and_end(t, &route);
            for hardware in [false, true] {
                let case = format!("{} finish {:?}, hardware: {hardware}", route.marker, route.finish);
                let mut id = None;
                let (mut d, event, pc) = step_route(t, &route, |d, base| {
                    let at = BreakpointLocation::Address(Address::new(base + landing));
                    let condition = Some(HitCondition::Equal(9));
                    let set = if hardware {
                        d.set_hardware_breakpoint(at, condition)
                    } else {
                        d.set_breakpoint_with_condition(at, condition)
                    };
                    id = Some(set.expect("breakpoint at the landing"));
                });
                assert!(matches!(event, StopEvent::SingleStep { .. }), "{case}: {event:?}");
                assert_eq!(pc, end, "{case}: {landing:#x}");
                let id = id.expect("set");
                assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
                d.resume().expect("continue");
                assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 }, "{case}");
            }
        }
    });
}

fn log_landing(session: &mut Session, address: u64)
{
    let at = BreakpointLocation::Address(Address::new(address));
    let id = session.set_breakpoint(at).expect("logpoint");
    let message = LogMessage::parse("landed").expect("message");
    session.set_breakpoint_log_message(id, Some(message)).expect("log message");
}

/// Issue #1541: a logpoint at the landing logs once and the step ends as without it. Next to
/// one, a condition that cannot be evaluated stops there and says why.
#[test]
fn a_step_over_an_exit_logs_a_logpoint_at_the_landing_once()
{
    harness::run(|t| {
        for route in routes() {
            let (landing, end) = landing_and_end(t, &route);
            // A later exit of the program can land there too.
            let under_continue = {
                let mut d = t.launch_to_marker(&route.fixture, route.marker);
                let base = main_image(&mut d, &route.fixture);
                log_landing(&mut d, base + landing);
                d.resume().expect("continue");
                assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
                d.take_logpoint_messages().len()
            };
            for unreadable in [false, true] {
                let case = format!("{} finish {:?}, unreadable: {unreadable}", route.marker, route.finish);
                let mut stops = None;
                let (mut d, event, pc) = step_route(t, &route, |d, base| {
                    log_landing(d, base + landing);
                    if unreadable {
                        let at = BreakpointLocation::Address(Address::new(base + landing));
                        let id = d.set_breakpoint(at).expect("breakpoint");
                        d.set_breakpoint_condition(id, Some(ValueCondition::parse("no_such_name == 1").expect("condition")))
                            .expect("condition");
                        stops = Some(id);
                    }
                });
                assert_eq!(d.take_logpoint_messages().len(), 1, "{case}");
                if let Some(id) = stops {
                    assert!(matches!(event, StopEvent::Breakpoint { .. }), "{case}: {event:?}");
                    assert_eq!(pc, landing, "{case}");
                    let hit = d.breakpoint_hit().expect("hit");
                    assert_eq!(hit.id, id, "{case}");
                    assert!(hit.condition_error.is_some(), "{case}");
                    d.delete_breakpoint(id).expect("delete");
                } else {
                    assert!(matches!(event, StopEvent::SingleStep { .. }), "{case}: {event:?}");
                    assert_eq!(pc, end, "{case}");
                }
                d.resume().expect("continue");
                assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 }, "{case}");
                assert_eq!(d.take_logpoint_messages().len(), under_continue - 1, "{case}");
            }
        }
    });
}
