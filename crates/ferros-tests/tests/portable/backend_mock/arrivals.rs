//! A thread that another stop leaves at a breakpoint before its trap ran (issue #1515). The
//! next command must run it into the trap, and the hit is reported once, by the usual rules.
//! A hit that was reported is stepped over, however often that step is cut short.

use std::time::Duration;

use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::backend::{ImageLoadNotifier, ImageRole, LaunchSpec, ResumeRequest, StopEvent, ThreadAction};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::ThreadId;
use ferros_core::{Address, BreakpointLocation, HitCondition, LogMessage, LogicalBreakpointId, Session, arch};

use crate::backend_mock::helpers::*;
use crate::backend_mock::late_steps::{INTERRUPTED, LINES, RETURN, STEPPED, program};
use crate::backend_mock::line_breakpoints::{line_table_image, listed_image};
use crate::backend_mock::stale_return_traps::PEER;

/// The breakpoint: the second line, one instruction after `THREAD`'s start.
const AT: Address = LINES[1];

const ARRIVALS: &[&str] = &["interrupted continue", "interrupted next", "stepi", "signal"];

const COMMANDS: &[&str] = &["continue", "next", "next over a call", "step", "stepi", "finish"];

fn hit(thread: ThreadId) -> StopEvent
{
    StopEvent::Breakpoint { thread, pc: AT }
}

fn step(thread: ThreadId) -> ResumeRequest
{
    ResumeRequest::step(thread)
}

fn go() -> ResumeRequest
{
    ResumeRequest::continue_all()
}

fn set(session: &mut Session, address: Address, hardware: bool) -> LogicalBreakpointId
{
    let location = BreakpointLocation::Address(address);
    if hardware {
        session.set_hardware_breakpoint(location, None)
    } else {
        session.set_breakpoint(location)
    }
    .expect("breakpoint")
}

fn hits(session: &Session, id: LogicalBreakpointId) -> u64
{
    session.breakpoint(id).expect("listed").hit_count
}

fn trapped(mock: &MockBackend) -> bool
{
    mock.peek_memory(AT, 4) == Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec())
}

fn start(session: &mut Session, command: &str)
{
    match command {
        "continue" => session.resume(),
        "next" | "next over a call" => session.step_over(),
        "step" => session.step_into(),
        "stepi" => session.step_instruction(THREAD),
        "finish" => session.step_out(),
        other => panic!("unknown command {other}"),
    }
    .unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Leave `THREAD` at the breakpoint with a stop that is not its hit.
fn arrive(mock: &MockBackend, session: &mut Session, how: &str)
{
    let (command, request, event) = match how {
        "interrupted continue" => ("continue", go(), INTERRUPTED),
        "interrupted next" => ("next", step(THREAD), INTERRUPTED),
        "stepi" => ("stepi", step(THREAD), STEPPED),
        "signal" => (
            "continue",
            go(),
            StopEvent::Signal {
                thread: THREAD,
                signal: 30,
            },
        ),
        other => panic!("unknown arrival {other}"),
    };
    mock.script(MockStop::new(event.clone()).set_pc(THREAD, AT).expect_resume(request));
    start(session, command);
    assert_eq!(session.wait(None).expect("arrive"), Some(event), "{how}");
}

/// `continue` from the reported hit: over the breakpoint once, and no second stop.
fn assert_runs_on(mock: &MockBackend, session: &mut Session, id: LogicalBreakpointId, case: &str)
{
    let before = hits(session, id);
    mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]).expect_resume(step(THREAD)));
    mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
    session.resume().unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(session.wait(None).expect("run on"), Some(INTERRUPTED), "{case}");
    assert_eq!(hits(session, id), before, "{case}");
    assert_eq!(mock.script_len(), 0, "{case}");
}

#[test]
fn a_breakpoint_another_stop_beat_is_hit_once_by_the_next_command()
{
    for hardware in [false, true] {
        for &how in ARRIVALS {
            for &command in COMMANDS {
                let case = format!("{how}, then {command}, hardware: {hardware}");
                let (mock, mut session, _files) = program();
                if command == "next over a call" {
                    // `bl` to the fourth line
                    session.write_memory(AT, &0x9400_0002_u32.to_le_bytes()).expect("a call");
                }
                let id = set(&mut session, AT, hardware);
                arrive(&mock, &mut session, how);
                assert_eq!(hits(&session, id), 0, "{case}");

                let request = if matches!(command, "next" | "step" | "stepi") {
                    step(THREAD)
                } else {
                    go()
                };
                mock.script(MockStop::new(hit(THREAD)).expect_resume(request));
                start(&mut session, command);
                assert_eq!(trapped(&mock), !hardware, "{case}: it runs with the trap in place");
                assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)), "{case}");
                assert_eq!(session.breakpoint_hit().expect("hit").id, id, "{case}");
                assert_eq!(hits(&session, id), 1, "{case}");
                assert_eq!(session.wait(Some(Duration::ZERO)).expect("drained"), None, "{case}");
                assert_runs_on(&mock, &mut session, id, &case);
            }
        }
    }
}

/// The guard that matters most: every `continue` from a breakpoint comes through here. The
/// step off a reported hit is cut short again and again, before the thread moves.
#[test]
fn a_reported_hit_is_never_reported_again()
{
    let peer_signal = StopEvent::Signal {
        thread: PEER,
        signal: 30,
    };
    for hardware in [false, true] {
        for cut in [&INTERRUPTED, &peer_signal] {
            for &command in COMMANDS.iter().filter(|command| **command != "next over a call") {
                let case = format!("{command} cut by {cut:?}, hardware: {hardware}");
                let (mock, mut session, _files) = program();
                let id = set(&mut session, AT, hardware);
                mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go()));
                session.resume().expect("continue");
                assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
                for _ in 0..3 {
                    mock.script(MockStop::new(cut.clone()).expect_resume(step(THREAD)));
                    start(&mut session, command);
                    assert_eq!(session.wait(None).expect("cut"), Some(cut.clone()), "{case}");
                    session.select_thread(THREAD).expect("select");
                    assert_eq!(hits(&session, id), 1, "{case}");
                }
            }
        }
    }
}

/// The same, going on to the end after the cuts.
#[test]
fn a_reported_hit_whose_step_was_cut_short_runs_on()
{
    for hardware in [false, true] {
        for cuts in 0..3 {
            let (mock, mut session, _files) = program();
            let id = set(&mut session, AT, hardware);
            mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
            for _ in 0..cuts {
                mock.script(MockStop::new(INTERRUPTED).expect_resume(step(THREAD)));
                session.resume().expect("continue");
                assert_eq!(session.wait(None).expect("cut"), Some(INTERRUPTED));
            }
            assert_runs_on(&mock, &mut session, id, "after the cuts");
            // Round the loop: a new arrival, a new hit.
            mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go()));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
            assert_eq!(hits(&session, id), 2);
            assert_runs_on(&mock, &mut session, id, "the second hit");
            // Round again, and the interrupt is first this time.
            mock.script(MockStop::new(INTERRUPTED).set_pc(THREAD, AT).expect_resume(go()));
            mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
            for expected in [&INTERRUPTED, &hit(THREAD)] {
                session.resume().expect("continue");
                assert_eq!(session.wait(None).expect("wait").as_ref(), Some(expected));
            }
            assert_eq!(hits(&session, id), 3);
        }
    }
}

/// `next` steps onto a breakpoint on another line and reports it itself, or counts a hit that
/// does not stop: no trap runs for it, then or later.
#[test]
fn a_hit_next_makes_up_is_not_reported_again()
{
    for condition in [None, Some(HitCondition::Equal(9))] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, AT, false);
        session.set_breakpoint_hit_condition(id, condition).expect("condition");
        mock.script(MockStop::new(STEPPED).set_pc(THREAD, AT).expect_resume(step(THREAD)));
        session.step_over().expect("next");
        let expected = if condition.is_none() { hit(THREAD) } else { STEPPED };
        assert_eq!(session.wait(None).expect("wait"), Some(expected));
        assert_eq!(hits(&session, id), 1);
        assert_runs_on(&mock, &mut session, id, "after next");
    }
}

/// A line with a second breakpoint site on it (#580): `next` goes over the site and to the end
/// of the line, as before.
#[test]
fn next_goes_over_a_site_on_its_own_line()
{
    let base = Address::new(0x6_0000_0000);
    let (path, code) = line_table_image("ferros-mock-site", base, "site.rs", &[(7, &LINES[..2]), (8, &LINES[2..3])]);
    let _files = RemoveOnDrop(vec![path.clone()]);
    let mut registers = arm64_registers();
    registers.pc = LINES[0];
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(base, "r-x", code)
        .with_image(listed_image(&path, base, ImageRole::MainExecutable));
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let id = set(&mut session, AT, false);
    mock.script(MockStop::new(STEPPED).set_pc(THREAD, AT).expect_resume(step(THREAD)));
    session.step_over().expect("next");
    assert_eq!(session.wait(Some(Duration::ZERO)).expect("still stepping"), None);
    assert!(!trapped(&mock), "the site is stepped over");
    mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]));
    assert_eq!(session.wait(None).expect("the next line"), Some(STEPPED));
    assert!(trapped(&mock));
    assert_eq!(hits(&session, id), 0);
}

/// A second stop for one arrival takes the place of an interrupt, which still ends the command.
#[test]
fn an_interrupt_that_meets_a_second_stop_still_stops()
{
    let (mock, mut session, _files) = program();
    set(&mut session, AT, false);
    mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
    mock.drop_interrupts();
    mock.script(MockStop::new(hit(THREAD)).expect_resume(step(PEER)));
    session.step_instruction(PEER).expect("stepi of the other thread");
    session.interrupt().expect("interrupt");
    assert!(matches!(
        session.wait(Some(Duration::ZERO)).expect("wait"),
        Some(StopEvent::Interrupted { .. })
    ));
}

/// A new thread with the id of one that had hit the breakpoint, and has not hit it itself.
#[test]
fn a_reused_thread_id_has_hit_nothing()
{
    let (mock, mut session, _files) = program();
    let id = set(&mut session, AT, false);
    mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
    let fresh = session.read_registers_for(THREAD).expect("registers");
    let peer_stepped = StopEvent::SingleStep { thread: PEER };
    mock.script(MockStop::new(peer_stepped.clone()).remove_thread(THREAD));
    mock.script(MockStop::new(peer_stepped.clone()).add_thread(THREAD, fresh));
    for _ in 0..2 {
        session.step_instruction(PEER).expect("stepi of the other thread");
        assert_eq!(session.wait(None).expect("wait"), Some(peer_stepped.clone()));
    }
    mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
    assert_eq!(hits(&session, id), 2);
}

/// A breakpoint set, enabled or set again where a stopped thread already is: the thread goes
/// over it without a hit, also when the first step over it is cut short.
#[test]
fn a_breakpoint_put_where_a_thread_is_is_no_arrival()
{
    for hardware in [false, true] {
        for edit in ["set", "enable", "set again"] {
            let case = format!("{edit}, hardware: {hardware}");
            let (mock, mut session, _files) = program();
            let mut id = set(&mut session, AT, hardware);
            if edit != "set again" {
                session.disable_breakpoint(id).expect("disable");
            }
            arrive(&mock, &mut session, "interrupted continue");
            match edit {
                "set" => id = set(&mut session, AT, hardware),
                "enable" => session.enable_breakpoint(id).expect("enable"),
                _ => {
                    session.delete_breakpoint(id).expect("delete");
                    id = set(&mut session, AT, hardware);
                }
            }
            for _ in 0..2 {
                mock.script(MockStop::new(INTERRUPTED).expect_resume(step(THREAD)));
                session.resume().expect("continue");
                assert_eq!(session.wait(None).expect("cut"), Some(INTERRUPTED), "{case}");
            }
            assert_runs_on(&mock, &mut session, id, &case);
            assert_eq!(hits(&session, id), 0, "{case}");
        }
    }
}

/// Another breakpoint at the address, set while the first one waits for its hit, changes
/// nothing: the hit counts for both.
#[test]
fn a_second_breakpoint_at_the_address_does_not_hide_the_hit()
{
    for (first, second) in [(false, false), (false, true), (true, false)] {
        let (mock, mut session, _files) = program();
        let ids = [set(&mut session, AT, first)];
        arrive(&mock, &mut session, "interrupted continue");
        let ids = [ids[0], set(&mut session, AT, second)];
        mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
        assert_eq!(ids.map(|id| hits(&session, id)), [1, 1]);
    }
}

/// A thread that stays suspended does not arrive, whatever runs meanwhile.
#[test]
fn a_breakpoint_put_where_a_suspended_thread_stays_is_no_arrival()
{
    let (mock, mut session, _files) = program();
    let peer_at = session.read_registers_for(PEER).expect("registers").pc;
    mock.script(MockStop::new(INTERRUPTED));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
    let id = set(&mut session, peer_at, false);
    mock.script(MockStop::new(STEPPED).set_pc(THREAD, AT).expect_resume(step(THREAD)));
    session.step_instruction(THREAD).expect("stepi");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: PEER })
            .set_pc(PEER, peer_at + 4)
            .expect_resume(step(PEER)),
    );
    mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
    assert_eq!(hits(&session, id), 0);
}

/// A pc the caller wrote is no arrival. Other registers written at a breakpoint that waits for
/// its hit do not lose it.
#[test]
fn a_written_pc_is_no_arrival()
{
    for moved in [false, true] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, AT, false);
        if moved {
            mock.script(MockStop::new(INTERRUPTED));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
        } else {
            arrive(&mock, &mut session, "interrupted continue");
        }
        let mut registers = session.read_registers_for(THREAD).expect("registers");
        registers.pc = AT;
        registers.general[0] = 7;
        session.write_registers_for(THREAD, &registers).expect("write");
        if moved {
            assert_runs_on(&mock, &mut session, id, "moved");
            assert_eq!(hits(&session, id), 0);
        } else {
            mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
            assert_eq!(hits(&session, id), 1);
        }
    }
}

/// Two threads at one breakpoint, one of which has hit it: that one steps over, alone, and the
/// other then hits.
#[test]
fn each_threads_arrival_counts_once()
{
    for hardware in [false, true] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, AT, hardware);
        mock.script(
            MockStop::new(hit(THREAD))
                .set_pc(THREAD, AT)
                .set_pc(PEER, AT)
                .expect_resume(go()),
        );
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("first"), Some(hit(THREAD)));
        mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]).expect_resume(step(THREAD)));
        mock.script(MockStop::new(hit(PEER)).expect_resume(go()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("second"), Some(hit(PEER)));
        assert_eq!(hits(&session, id), 2);
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: PEER })
                .set_pc(PEER, LINES[2])
                .expect_resume(step(PEER)),
        );
        mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("run on"), Some(INTERRUPTED));
        assert_eq!(hits(&session, id), 2);
    }
}

/// Conditions and log messages see the hit like any other, and the command goes on.
#[test]
fn a_hit_that_does_not_stop_is_counted_and_the_command_goes_on()
{
    for log in [false, true] {
        for command in ["continue", "next", "stepi"] {
            let case = format!("{command}, log: {log}");
            let (mock, mut session, _files) = program();
            let id = set(&mut session, AT, false);
            if log {
                let message = LogMessage::parse("here").expect("message");
                session.set_breakpoint_log_message(id, Some(message)).expect("log");
            } else {
                session
                    .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(2)))
                    .expect("condition");
            }
            arrive(&mock, &mut session, "interrupted continue");
            let first = if command == "continue" { go() } else { step(THREAD) };
            mock.script(MockStop::new(hit(THREAD)).expect_resume(first));
            mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]).expect_resume(step(THREAD)));
            let expected = if command == "continue" {
                mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
                INTERRUPTED
            } else {
                STEPPED
            };
            start(&mut session, command);
            assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}");
            assert_eq!(hits(&session, id), 1, "{case}");
            assert_eq!(session.take_logpoint_messages().len(), usize::from(log), "{case}");
            assert_eq!(mock.script_len(), 0, "{case}");
            assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, LINES[2], "{case}");
        }
    }
}

/// Issue #1538: another thread's hit that does not stop comes during a `stepi`. The step goes
/// on as a step: started again if it had not run, reported if it had.
#[test]
fn a_stepi_goes_on_after_another_threads_hit_that_does_not_stop()
{
    for ran in [false, true] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, LINES[3], false);
        session
            .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(9)))
            .expect("condition");
        let peer_hit = StopEvent::Breakpoint {
            thread: PEER,
            pc: LINES[3],
        };
        let consumed = MockStop::new(peer_hit).set_pc(PEER, LINES[3]).expect_resume(step(THREAD));
        if ran {
            mock.script(consumed.set_pc(THREAD, AT));
        } else {
            mock.script(consumed);
            mock.script(MockStop::new(STEPPED).set_pc(THREAD, AT).expect_resume(step(THREAD)));
        }
        session.step_instruction(THREAD).expect("stepi");
        assert_eq!(session.wait(None).expect("wait"), Some(STEPPED), "ran: {ran}");
        assert_eq!(hits(&session, id), 1);
        assert_eq!(mock.script_len(), 0);
        // If the completion comes after all, it is late.
        if ran {
            mock.script(MockStop::new(STEPPED).expect_resume(step(PEER)));
            mock.script(
                MockStop::new(StopEvent::SingleStep { thread: PEER })
                    .set_pc(PEER, LINES[3] + 4)
                    .expect_resume(step(PEER)),
            );
            mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("wait"), Some(INTERRUPTED));
        }
    }
}

/// A backend can raise two stops for one arrival, when it answers the first before it publishes
/// it. The second is dropped: queued with the first, or during the step over the breakpoint.
#[test]
fn a_second_stop_for_one_arrival_is_dropped()
{
    for queued in [false, true] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, AT, false);
        let mut stops = vec![MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go())];
        if queued {
            stops.push(MockStop::new(hit(THREAD)));
        }
        mock.script_simultaneous(stops);
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
        let reasons = session.thread_stop_reasons().expect("reasons");
        assert!(reasons.iter().all(|reason| !reason.queued), "{reasons:?}");
        if !queued {
            mock.script(MockStop::new(hit(THREAD)).expect_resume(step(THREAD)));
        }
        assert_runs_on(&mock, &mut session, id, "after two stops");
        assert_eq!(hits(&session, id), 1);
    }
}

/// `next` over a call, with its thread at the private return trap before it ran, when another
/// thread's hit that does not stop is consumed. Stepped over the trap, it would run away.
#[test]
fn next_does_not_step_over_its_own_return_trap()
{
    let (mock, mut session, _files) = program();
    // `bl` from the first line to `RETURN`
    session
        .write_memory(LINES[0], &0x9400_0040_u32.to_le_bytes())
        .expect("a call");
    let id = set(&mut session, LINES[3], false);
    session
        .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(9)))
        .expect("condition");
    let peer_hit = StopEvent::Breakpoint {
        thread: PEER,
        pc: LINES[3],
    };
    mock.script(
        MockStop::new(peer_hit)
            .set_pc(PEER, LINES[3])
            .set_pc(THREAD, AT)
            .expect_resume(go()),
    );
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: PEER })
            .set_pc(PEER, RETURN)
            .expect_resume(step(PEER)),
    );
    mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
    session.step_over().expect("next");
    assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, AT);
    assert_eq!(mock.script_len(), 0);
}

/// The internal trap on the loader's notifier: an interrupt stops the program there before the
/// trap ran. Stepped over, the new library's breakpoint would stay unresolved.
#[test]
fn a_library_load_an_interrupt_beat_still_resolves_breakpoints()
{
    const LIBRARY: Address = Address::new(0x7_4000_0000);
    let (mock, session, _files) = program();
    drop(session);
    let mock = mock.with_image_load_notifier(ImageLoadNotifier::Notifier(AT));
    let code = LIBRARY + 0x1000;
    let (path, bytes) = line_table_image("ferros-mock-loaded", LIBRARY, "loaded.rs", &[(3, &[code])]);
    let _library = RemoveOnDrop(vec![path.clone()]);
    let mock = mock.with_region(LIBRARY, "r-x", bytes);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let id = session
        .set_breakpoint(BreakpointLocation::Line {
            file: "loaded.rs".into(),
            line: 3,
        })
        .expect("pending breakpoint");
    assert!(session.breakpoint(id).expect("listed").pending.is_some());
    arrive(&mock, &mut session, "interrupted continue");
    mock.script(
        MockStop::new(hit(THREAD))
            .add_image(listed_image(&path, LIBRARY, ImageRole::Library))
            .expect_resume(go()),
    );
    mock.script(MockStop::new(INTERRUPTED));
    session.resume().expect("continue");
    let _ = session.wait(None).expect("wait");
    assert_eq!(session.breakpoint(id).expect("listed").pending, None, "the load was missed");
}

/// A signal handler that returns to the breakpoint its thread had hit is waited for, not
/// taken for a second hit, also when an interrupt stops the program in between.
#[test]
fn a_handlers_return_to_a_reported_hit_is_no_hit()
{
    let signal = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };
    for interrupted in [false, true] {
        let (mock, mut session, _files) = program();
        let id = set(&mut session, AT, false);
        mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
        mock.script(MockStop::new(signal.clone()).expect_resume(step(THREAD)));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("signal"), Some(signal.clone()));

        let deliver = ResumeRequest::all(ThreadAction::Suspend)
            .with_thread(THREAD, ThreadAction::Continue)
            .with_signal(THREAD, 30);
        if interrupted {
            mock.script(MockStop::new(INTERRUPTED).expect_resume(deliver));
            session.resume_with_signal().expect("deliver");
            assert_eq!(session.wait(None).expect("interrupt"), Some(INTERRUPTED));
        } else {
            mock.script(MockStop::new(hit(THREAD)).expect_resume(deliver));
        }
        mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]).expect_resume(step(THREAD)));
        mock.script(MockStop::new(INTERRUPTED).expect_resume(go()));
        if interrupted {
            session.resume().expect("continue");
        } else {
            session.resume_with_signal().expect("deliver");
        }
        assert_eq!(session.wait(None).expect("run on"), Some(INTERRUPTED), "{interrupted}");
        assert_eq!(hits(&session, id), 1, "{interrupted}");
        assert_eq!(mock.script_len(), 0, "{interrupted}");
    }
}

/// `b .`, which an empty loop compiles to.
fn branch_to_itself(session: &mut Session, hardware: bool) -> LogicalBreakpointId
{
    session.write_memory(AT, &0x1400_0000_u32.to_le_bytes()).expect("b .");
    set(session, AT, hardware)
}

/// `THREAD` has hit the breakpoint on `b .`.
fn hit_on_a_branch_to_itself(hardware: bool) -> (MockBackend, Session, RemoveOnDrop, LogicalBreakpointId)
{
    let (mock, mut session, files) = program();
    let id = branch_to_itself(&mut session, hardware);
    mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
    (mock, session, files, id)
}

/// The next command must run `THREAD` into the trap.
fn assert_hits_again(mock: &MockBackend, session: &mut Session, id: LogicalBreakpointId, command: &str, case: &str)
{
    let before = hits(session, id);
    let request = if command == "stepi" { step(THREAD) } else { go() };
    mock.script(MockStop::new(hit(THREAD)).expect_resume(request));
    start(session, command);
    assert_eq!(session.wait(None).expect("hit again"), Some(hit(THREAD)), "{case}");
    assert_eq!(hits(session, id), before + 1, "{case}");
    assert_eq!(mock.script_len(), 0, "{case}");
}

/// The step over the breakpoint ends where it started, but the instruction ran: the thread has
/// arrived again (review of PR #1540). The step's completion comes on time.
#[test]
fn a_branch_to_itself_is_hit_every_time()
{
    for hardware in [false, true] {
        for command in ["stepi", "continue"] {
            let (mock, mut session, _files, id) = hit_on_a_branch_to_itself(hardware);
            for round in 0..3 {
                let case = format!("{command}, round {round}, hardware: {hardware}");
                mock.script(MockStop::new(STEPPED).expect_resume(step(THREAD)));
                session.step_instruction(THREAD).expect("stepi");
                assert_eq!(session.wait(None).expect("wait"), Some(STEPPED), "{case}");
                assert_hits_again(&mock, &mut session, id, command, &case);
            }
        }
    }
}

/// A `continue` that ends after its step over the breakpoint, before it lets the threads run.
#[test]
fn a_continue_cut_after_its_step_leaves_a_branch_to_itself_to_be_hit()
{
    let signal = StopEvent::Signal {
        thread: PEER,
        signal: 30,
    };
    for hardware in [false, true] {
        for cut in ["interrupt", "another stop", "another thread's step"] {
            let case = format!("{cut}, hardware: {hardware}");
            let (mock, mut session, _files) = program();
            let id = branch_to_itself(&mut session, hardware);
            let mut both = MockStop::new(hit(THREAD)).set_pc(THREAD, AT);
            if cut == "another thread's step" {
                both = both.set_pc(PEER, AT);
            }
            mock.script(both);
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)));
            let mut expected = INTERRUPTED;
            let completed = MockStop::new(STEPPED).expect_resume(step(THREAD));
            match cut {
                "interrupt" => {
                    mock.drop_interrupts();
                    mock.hold_scripted_stops(1);
                    mock.script(completed);
                    session.resume().expect("continue");
                    session.interrupt().expect("interrupt");
                }
                "another stop" => {
                    expected = signal.clone();
                    mock.script_simultaneous(vec![completed, MockStop::new(expected.clone())]);
                    session.resume().expect("continue");
                }
                _ => {
                    // Both threads are to be stepped over; the second step is cut short.
                    mock.script(completed);
                    mock.script(MockStop::new(hit(PEER)).expect_resume(go()));
                    session.resume().expect("continue");
                    assert_eq!(session.wait(None).expect("the other one"), Some(hit(PEER)), "{case}");
                    mock.script(MockStop::new(hit(THREAD)).expect_resume(step(PEER)));
                    session.resume().expect("continue");
                    assert_eq!(session.wait(None).expect("again"), Some(hit(THREAD)), "{case}");
                    assert_eq!(hits(&session, id), 3, "{case}");
                    continue;
                }
            }
            assert_eq!(session.wait(None).expect("cut"), Some(expected), "{case}");
            session.select_thread(THREAD).expect("select");
            assert_hits_again(&mock, &mut session, id, "stepi", &case);
        }
    }
}

/// Two threads that both have hit it: the first is stepped over, the step of the second is cut
/// short. The first has arrived again, the second has not left.
#[test]
fn a_step_over_cut_on_the_second_thread_keeps_only_that_ones_hit()
{
    for hardware in [false, true] {
        let (mock, mut session, _files) = program();
        let id = branch_to_itself(&mut session, hardware);
        mock.script_simultaneous(vec![
            MockStop::new(hit(THREAD)).set_pc(THREAD, AT).set_pc(PEER, AT),
            MockStop::new(hit(PEER)),
        ]);
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("first"), Some(hit(THREAD)));
        assert_eq!(session.wait(None).expect("second"), Some(hit(PEER)));
        mock.script(MockStop::new(STEPPED).expect_resume(step(THREAD)));
        mock.script(MockStop::new(INTERRUPTED).expect_resume(step(PEER)));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("cut"), Some(INTERRUPTED));
        // Only the second is stepped over; then the first runs into the trap.
        mock.script(MockStop::new(StopEvent::SingleStep { thread: PEER }).expect_resume(step(PEER)));
        mock.script(MockStop::new(hit(THREAD)).expect_resume(go()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("again"), Some(hit(THREAD)));
        assert_eq!(hits(&session, id), 3, "hardware: {hardware}");
    }
}

/// An interrupt beats the completion of the step over the breakpoint. Dropped or returned, it
/// says that the instruction ran.
#[test]
fn a_late_completion_on_a_branch_to_itself_is_a_new_arrival()
{
    for hardware in [false, true] {
        for command in ["continue", "stepi"] {
            let case = format!("{command}, hardware: {hardware}");
            let (mock, mut session, _files, id) = hit_on_a_branch_to_itself(hardware);
            mock.script_simultaneous(vec![
                MockStop::new(INTERRUPTED).expect_resume(step(THREAD)),
                MockStop::new(STEPPED),
            ]);
            start(&mut session, command);
            assert_eq!(session.wait(None).expect("cut"), Some(INTERRUPTED), "{case}");
            let returned = (command == "stepi").then_some(STEPPED);
            assert_eq!(session.wait(Some(Duration::ZERO)).expect("late"), returned, "{case}");
            assert_hits_again(&mock, &mut session, id, "stepi", &case);
        }
    }
}

/// The same completion, only once another thread is stepped over the breakpoint.
#[test]
fn a_late_completion_during_another_threads_step_is_a_new_arrival()
{
    let (mock, mut session, _files, id) = hit_on_a_branch_to_itself(false);
    mock.script(MockStop::new(INTERRUPTED).set_pc(PEER, AT).expect_resume(step(THREAD)));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("cut"), Some(INTERRUPTED));
    // `stepi` of the other thread, which the caller put at the breakpoint.
    let mut elsewhere = session.read_registers_for(PEER).expect("registers");
    elsewhere.pc = LINES[3];
    session.write_registers_for(PEER, &elsewhere).expect("away");
    elsewhere.pc = AT;
    session.write_registers_for(PEER, &elsewhere).expect("back");
    mock.script(MockStop::new(STEPPED).expect_resume(step(PEER)));
    mock.script(MockStop::new(StopEvent::SingleStep { thread: PEER }).expect_resume(step(PEER)));
    session.step_instruction(PEER).expect("stepi of the other thread");
    assert_eq!(
        session.wait(None).expect("wait"),
        Some(StopEvent::SingleStep { thread: PEER })
    );
    session.select_thread(THREAD).expect("select");
    assert_hits_again(&mock, &mut session, id, "stepi", "late under another step");
}

/// The guard against the double stop that could bring: the completion of the step that brought
/// the thread to the breakpoint comes behind the hit. It says nothing about the instruction
/// there, also when that one branches to itself. The hit stays reported.
#[test]
fn a_late_completion_at_a_reported_hit_does_not_bring_it_back()
{
    for hardware in [false, true] {
        for itself in [false, true] {
            for ended_by_wait in [false, true] {
                let case = format!("hardware: {hardware}, b .: {itself}, drained by wait: {ended_by_wait}");
                let (mock, mut session, _files) = program();
                let id = if itself {
                    branch_to_itself(&mut session, hardware)
                } else {
                    set(&mut session, AT, hardware)
                };
                // The step to the breakpoint, with its completion still to come.
                arrive(&mock, &mut session, "interrupted next");
                mock.script_simultaneous(vec![MockStop::new(hit(THREAD)).expect_resume(go()), MockStop::new(STEPPED)]);
                session.resume().expect("continue");
                assert_eq!(session.wait(None).expect("hit"), Some(hit(THREAD)), "{case}");
                if ended_by_wait {
                    assert_eq!(session.wait(Some(Duration::ZERO)).expect("late"), None, "{case}");
                }
                assert_runs_on(&mock, &mut session, id, &case);
                assert_eq!(hits(&session, id), 1, "{case}");
            }
        }
    }
}

/// `next` and `step` run over a call to a breakpoint that does not stop, at its return address
/// and at the start of the next line: the end of the call and the start of the line are one
/// arrival, counted and logged once (second review of PR #1540).
#[test]
fn a_hit_a_source_step_runs_to_is_judged_once()
{
    for hardware in [false, true] {
        for log in [false, true] {
            for command in ["next", "step"] {
                let case = format!("{command}, hardware: {hardware}, log: {log}");
                let (mock, mut session, _files) = program();
                // `bl` from the first line to `RETURN`, code without line information
                session
                    .write_memory(LINES[0], &0x9400_0040_u32.to_le_bytes())
                    .expect("a call");
                let id = set(&mut session, AT, hardware);
                if log {
                    let message = LogMessage::parse("here").expect("message");
                    session.set_breakpoint_log_message(id, Some(message)).expect("log");
                } else {
                    session
                        .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(2)))
                        .expect("condition");
                }
                for round in 1..=2 {
                    if command == "step" {
                        mock.script(MockStop::new(STEPPED).set_pc(THREAD, RETURN).expect_resume(step(THREAD)));
                    }
                    mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go()));
                    start(&mut session, command);
                    let expected = if round == 2 && !log { hit(THREAD) } else { STEPPED };
                    assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}, round {round}");
                    assert_eq!(hits(&session, id), round, "{case}, round {round}");
                    let logged = session.take_logpoint_messages().len();
                    assert_eq!(logged, usize::from(log), "{case}, round {round}");
                    // Round the loop, over the breakpoint and back to the call.
                    mock.script(MockStop::new(STEPPED).set_pc(THREAD, LINES[2]).expect_resume(step(THREAD)));
                    mock.script(MockStop::new(INTERRUPTED).set_pc(THREAD, LINES[0]).expect_resume(go()));
                    session.resume().expect("continue");
                    assert_eq!(session.wait(None).expect("round"), Some(INTERRUPTED), "{case}, round {round}");
                    assert_eq!(hits(&session, id), round, "{case}, round {round}");
                }
            }
        }
    }
}

/// A second stop for the arrival that was counted there, as in
/// `a_second_stop_for_one_arrival_is_dropped`, is dropped too.
#[test]
fn a_second_stop_for_a_counted_hit_is_dropped()
{
    for hardware in [false, true] {
        let (mock, mut session, _files) = program();
        session
            .write_memory(LINES[0], &0x9400_0040_u32.to_le_bytes())
            .expect("a call");
        let id = set(&mut session, AT, hardware);
        session
            .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(2)))
            .expect("condition");
        mock.script_simultaneous(vec![
            MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go()),
            MockStop::new(hit(THREAD)),
        ]);
        session.step_over().expect("next");
        assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
        assert_eq!(session.wait(Some(Duration::ZERO)).expect("the second"), None);
        assert_runs_on(&mock, &mut session, id, "after the second stop");
        assert_eq!(hits(&session, id), 1, "hardware: {hardware}");
    }
}

/// Another thread's hit that does not stop, on the way of a source step, is counted once.
#[test]
fn another_threads_hit_on_the_way_of_a_source_step_is_counted_once()
{
    for hardware in [false, true] {
        let (mock, mut session, _files) = program();
        session
            .write_memory(LINES[0], &0x9400_0040_u32.to_le_bytes())
            .expect("a call");
        let id = set(&mut session, AT, hardware);
        session
            .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(9)))
            .expect("condition");
        mock.script(MockStop::new(hit(PEER)).set_pc(PEER, AT).expect_resume(go()));
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: PEER })
                .set_pc(PEER, RETURN)
                .expect_resume(step(PEER)),
        );
        mock.script(MockStop::new(hit(THREAD)).set_pc(THREAD, AT).expect_resume(go()));
        session.step_over().expect("next");
        assert_eq!(session.wait(None).expect("wait"), Some(STEPPED));
        assert_eq!(hits(&session, id), 2, "one for each thread, hardware: {hardware}");
        assert_eq!(mock.script_len(), 0);
    }
}

/// `next`, `step` and `finish` from the hit on `b .`, in code without line information, where a
/// source step is one instruction: they stop at the breakpoint again.
#[test]
fn source_steps_on_a_branch_to_itself_hit_it_again()
{
    for hardware in [false, true] {
        for command in ["next", "step", "finish"] {
            let case = format!("{command}, hardware: {hardware}");
            let (mock, mut session, _files) = program();
            session.write_memory(RETURN, &0x1400_0000_u32.to_le_bytes()).expect("b .");
            let id = set(&mut session, RETURN, hardware);
            let again = StopEvent::Breakpoint {
                thread: THREAD,
                pc: RETURN,
            };
            let mut inside = session.read_registers_for(THREAD).expect("registers");
            inside.pc = RETURN;
            mock.script(MockStop::new(again.clone()).set_registers(THREAD, inside));
            session.resume().expect("continue");
            assert_eq!(session.wait(None).expect("hit"), Some(again.clone()), "{case}");
            mock.script(MockStop::new(STEPPED).expect_resume(step(THREAD)));
            if command == "finish" {
                mock.script(MockStop::new(again.clone()).expect_resume(go()));
            }
            start(&mut session, command);
            assert_eq!(session.wait(None).expect("again"), Some(again), "{case}");
            assert_eq!(hits(&session, id), 2, "{case}");
        }
    }
}

/// `finish` to a return address with the user's breakpoint on it, software or hardware: that
/// breakpoint's hit, once, or passed over by its condition.
#[test]
fn finish_reports_a_breakpoint_at_its_return_address()
{
    for hardware in [false, true] {
        for met in [true, false] {
            let case = format!("hardware: {hardware}, condition met: {met}");
            let (mock, mut session, _files) = program();
            let id = set(&mut session, RETURN, hardware);
            if !met {
                session
                    .set_breakpoint_hit_condition(id, Some(HitCondition::Equal(9)))
                    .expect("condition");
            }
            let mut returned = session.read_registers_for(THREAD).expect("registers");
            returned.pc = RETURN;
            returned.sp = session.stack_trace(8).expect("stack")[1].sp;
            let at_return = StopEvent::Breakpoint {
                thread: THREAD,
                pc: RETURN,
            };
            mock.script(MockStop::new(at_return.clone()).set_registers(THREAD, returned));
            session.step_out().expect("finish");
            let expected = if met { at_return } else { STEPPED };
            assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}");
            assert_eq!(hits(&session, id), 1, "{case}");
            // The trap of the step itself is gone, whatever the user has at the address.
            assert_eq!(session.address_traps().len(), usize::from(!hardware), "{case}");
            assert_runs_on(&mock, &mut session, id, &case);
        }
    }
}

/// Another thread reaches the return address of a `next` first, where the user has a hardware
/// breakpoint: its hit, not the step's own trap.
#[test]
fn another_threads_hit_at_a_return_address_is_reported()
{
    for hardware in [false, true] {
        let (mock, mut session, _files) = program();
        session
            .write_memory(LINES[0], &0x9400_0040_u32.to_le_bytes())
            .expect("a call");
        let id = set(&mut session, AT, hardware);
        mock.script(MockStop::new(hit(PEER)).set_pc(PEER, AT).expect_resume(go()));
        session.step_over().expect("next");
        assert_eq!(session.wait(None).expect("wait"), Some(hit(PEER)), "hardware: {hardware}");
        assert_eq!(hits(&session, id), 1);
    }
}
