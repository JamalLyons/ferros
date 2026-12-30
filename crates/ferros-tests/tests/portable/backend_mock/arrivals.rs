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
