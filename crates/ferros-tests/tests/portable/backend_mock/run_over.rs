//! Run-over of a source step while other threads are live: a non-local exit's instruction
//! trace, a breakpoint where it lands (issue #1541), and a peer that exits before the run-over
//! continues (issue #585).

use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::backend::{ImageRole, LaunchSpec, LoadedImage, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::{MockObjectFormat, MockObjectImage};
use ferros_core::types::{Address, ThreadId};
use ferros_core::{BreakpointLocation, HitCondition, LogMessage, LogicalBreakpointId, Session, ValueCondition, arch};

use crate::backend_mock::helpers::*;

const PEER: ThreadId = ThreadId::new(2);

fn with_peer(mock: MockBackend) -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(CALLEE.value() + 16);
    mock.with_thread(PEER, registers)
}

/// `returning_to_breakpoint` plus `EXIT_IMAGE`, so `step_out` with `exit_runtime` traps
/// `EXIT_ENTRY` as well as the return address.
fn returning_with_exit() -> MockBackend
{
    const BASE: u64 = 0x2_0000_0000;
    let entry = BASE + 0x400;
    let symbols = MockObjectImage::new(entry..entry + 16, BASE + 0x1000, BASE + 0x1100).with_symbol(entry, EXIT_ENTRY);
    let mut image = symbols.header_bytes();
    image.resize(0x1000, 0);
    image.extend(symbols.table_bytes());
    image.resize(0x1100, 0);
    image.extend(symbols.name_bytes());
    with_peer(returning_to_breakpoint())
        .with_region(Address::new(BASE), "r-x", image)
        .with_image(LoadedImage {
            path: format!("/usr/lib/{EXIT_IMAGE}").into(),
            load_address: Address::new(BASE),
            build_id: ferros_core::BuildIdentity::Unknown,
            role: ImageRole::Library,
        })
}

fn launched(mock: &MockBackend, name: &str) -> (Session, Address)
{
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(exit_runtime());
    session.launch(&LaunchSpec::new(name)).expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");
    let caller_sp = session.stack_trace(8).expect("stack")[1].sp;
    (session, caller_sp)
}

/// `EXIT_ENTRY` in `returning_with_exit`.
const EXIT: Address = Address::new(0x2_0000_0400);

/// Where the exits of the tests below land, and in which frame: one the step stops in, or one
/// inside the frame it waits for.
const LANDING: Address = Address::new(CALLEE.value() + 32);

/// What the breakpoints at a landing do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At
{
    Stops,
    NotYet,
    Logs,
    /// `NotYet` and `Logs` on one address.
    Two,
    /// `Logs`, and a condition that cannot be evaluated.
    Unreadable,
}

/// Set `at` at `LANDING`; the last one set is the one that stops, if any does.
fn set_at_landing(session: &mut Session, at: At, hardware: bool) -> Vec<LogicalBreakpointId>
{
    let mut set = |condition| {
        let location = BreakpointLocation::Address(LANDING);
        if hardware {
            session.set_hardware_breakpoint(location, condition)
        } else {
            session.set_breakpoint_with_condition(location, condition)
        }
        .expect("breakpoint at the landing")
    };
    let not_yet = Some(HitCondition::Equal(9));
    let ids = match at {
        At::Stops => vec![set(Some(HitCondition::Equal(1)))],
        At::NotYet => vec![set(not_yet)],
        At::Logs => vec![set(None)],
        At::Two => vec![set(None), set(not_yet)],
        At::Unreadable => vec![set(None), set(None)],
    };
    if matches!(at, At::Logs | At::Two | At::Unreadable) {
        let message = LogMessage::parse("landed").expect("message");
        session
            .set_breakpoint_log_message(ids[0], Some(message))
            .expect("log message");
    }
    if at == At::Unreadable {
        let condition = ValueCondition::parse("missing == 1").expect("condition");
        session.set_breakpoint_condition(ids[1], Some(condition)).expect("condition");
    }
    ids
}

fn single_step(registers: &ferros_core::Registers) -> MockStop
{
    MockStop::new(StopEvent::SingleStep { thread: THREAD })
        .set_registers(THREAD, registers.clone())
        .expect_resume(ResumeRequest::step(THREAD))
}

/// Issue #1541: `finish` follows an exit to a breakpoint at the first instruction where it
/// lands. The breakpoint stops only if its conditions say so, a logpoint logs, and each is
/// counted once. Otherwise the step ends as without it: at the landing, or, in a frame inside
/// the one it waits for, at the return.
#[test]
fn a_breakpoint_where_an_exit_lands_is_judged_once()
{
    for hardware in [false, true] {
        for deeper in [false, true] {
            for at in [At::Stops, At::NotYet, At::Logs, At::Two, At::Unreadable] {
                let case = format!("{at:?}, hardware: {hardware}, deeper: {deeper}");
                let mock = returning_with_exit().with_debug_slots(4);
                let (mut session, caller_sp) = launched(&mock, "breakpoint-at-a-landing");
                let ids = set_at_landing(&mut session, at, hardware);
                let mut registers = session.read_registers_for(THREAD).expect("registers");
                registers.pc = EXIT;
                registers.sp = Address::new(caller_sp.value() - 0x100);
                let at_exit = StopEvent::Breakpoint {
                    thread: THREAD,
                    pc: EXIT,
                };
                mock.script(
                    MockStop::new(at_exit)
                        .set_registers(THREAD, registers.clone())
                        .expect_resume(step_out_continue()),
                );
                registers.pc = LANDING;
                registers.sp = Address::new(caller_sp.value() - if deeper { 0x40 } else { 0 });
                mock.script(single_step(&registers));
                let stops = matches!(at, At::Stops | At::Unreadable);
                let past = |registers: &ferros_core::Registers| {
                    let mut past = registers.clone();
                    past.pc = LANDING + 4;
                    single_step(&past)
                };
                if deeper && !stops {
                    // Over the breakpoint, and on to the return.
                    mock.script(past(&registers));
                    registers.pc = BREAKPOINT;
                    registers.sp = caller_sp;
                    let returned = StopEvent::Breakpoint {
                        thread: THREAD,
                        pc: BREAKPOINT,
                    };
                    mock.script(
                        MockStop::new(returned)
                            .set_registers(THREAD, registers.clone())
                            .expect_resume(step_out_continue()),
                    );
                }
                session.step_out().expect("finish");

                let expected = if stops {
                    StopEvent::Breakpoint {
                        thread: THREAD,
                        pc: LANDING,
                    }
                } else {
                    StopEvent::SingleStep { thread: THREAD }
                };
                assert_eq!(session.wait(None).expect("wait"), Some(expected), "{case}");
                assert_eq!(mock.script_len(), 0, "{case}");
                assert_eq!(
                    session.read_registers_for(THREAD).expect("registers").pc,
                    registers.pc,
                    "{case}"
                );
                let logged = usize::from(!matches!(at, At::Stops | At::NotYet));
                assert_eq!(session.take_logpoint_messages().len(), logged, "{case}");
                let hit = session.breakpoint_hit();
                assert_eq!(hit.as_ref().map(|hit| hit.id), stops.then(|| ids[ids.len() - 1]), "{case}");
                let error = hit.and_then(|hit| hit.condition_error);
                assert_eq!(error.is_some(), at == At::Unreadable, "{case}: {error:?}");

                // Not again when the program goes on from there.
                if registers.pc == LANDING {
                    mock.script(past(&registers));
                }
                mock.script(MockStop::new(StopEvent::Interrupted { thread: None }).expect_resume(step_out_continue()));
                session.resume().expect("continue");
                assert!(
                    matches!(session.wait(None).expect("wait"), Some(StopEvent::Interrupted { .. })),
                    "{case}"
                );
                for id in ids {
                    assert_eq!(session.breakpoint(id).expect("listed").hit_count, 1, "{case}");
                }
                assert!(session.take_logpoint_messages().is_empty(), "{case}");
            }
        }
    }
}

/// Issue #1541: another thread's hit at the same address, taken while the exit is followed, is
/// that thread's own: each is judged once, and the step ends at the landing.
#[test]
fn a_peer_at_the_breakpoint_where_an_exit_lands_is_judged_for_itself()
{
    for hardware in [false, true] {
        let mock = returning_with_exit().with_debug_slots(4);
        let (mut session, caller_sp) = launched(&mock, "peer-at-a-landing");
        let ids = set_at_landing(&mut session, At::Two, hardware);
        let mut registers = session.read_registers_for(THREAD).expect("registers");
        registers.pc = EXIT;
        registers.sp = Address::new(caller_sp.value() - 0x100);
        let at_exit = StopEvent::Breakpoint {
            thread: THREAD,
            pc: EXIT,
        };
        let peer_hit = StopEvent::Breakpoint {
            thread: PEER,
            pc: LANDING,
        };
        mock.script_simultaneous(vec![
            MockStop::new(at_exit)
                .set_registers(THREAD, registers.clone())
                .expect_resume(step_out_continue()),
            MockStop::new(peer_hit).set_pc(PEER, LANDING),
        ]);
        registers.pc = LANDING;
        registers.sp = caller_sp;
        mock.script(single_step(&registers));
        session.step_out().expect("finish");
        assert_eq!(
            session.wait(None).expect("wait"),
            Some(StopEvent::SingleStep { thread: THREAD }),
            "hardware: {hardware}"
        );
        let logged: Vec<ThreadId> = session.take_logpoint_messages().iter().map(|log| log.thread).collect();
        assert_eq!(logged, [PEER, THREAD], "hardware: {hardware}");
        for id in ids {
            assert_eq!(session.breakpoint(id).expect("listed").hit_count, 2, "hardware: {hardware}");
        }
        assert_eq!(mock.script_len(), 0);
    }
}

/// The stepping thread hits an exit entry, and a peer's stop at the private return trap
/// is still queued, so the instruction step that follows the exit defers it. While the
/// exit is being traced, that peer stop must not resume the stepping thread: the next
/// resume is one instruction of the trace, and the step ends when the trace lands in the
/// guarded frame. The peer stays at the trap.
#[test]
fn a_peer_private_trap_does_not_resume_a_thread_leaving_an_exit()
{
    let mock = returning_with_exit();
    let (mut session, caller_sp) = launched(&mock, "peer-during-exit-trace");
    assert!(caller_sp.value() > 0x100, "caller sp {caller_sp}");

    let mut at_exit = session.read_registers_for(THREAD).expect("registers");
    at_exit.pc = EXIT;
    at_exit.sp = Address::new(caller_sp.value() - 0x100);
    let mut landed = at_exit.clone();
    landed.pc = CALLEE;
    landed.sp = caller_sp;
    mock.script_simultaneous(vec![
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: EXIT,
        })
        .set_registers(THREAD, at_exit)
        .expect_resume(step_out_continue()),
        MockStop::new(StopEvent::Breakpoint {
            thread: PEER,
            pc: BREAKPOINT,
        })
        .set_pc(PEER, BREAKPOINT),
    ]);
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: THREAD })
            .set_registers(THREAD, landed)
            .expect_resume(ResumeRequest::step(THREAD)),
    );
    let _ = mock.take_calls();
    session.step_out().expect("arm the return trap and the exit hook");
    assert_eq!(
        mock.peek_memory(EXIT, 4),
        Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()),
        "the exit entry is trapped"
    );

    assert_eq!(
        session.wait(None).expect("trace the exit instead of running on"),
        Some(StopEvent::SingleStep { thread: THREAD }),
        "the landing in the guarded frame ends the step"
    );
    assert_eq!(
        resumes(&mock),
        vec![ResumeRequest::continue_all(), ResumeRequest::step(THREAD)],
        "the deferred peer stop resumed the stepping thread instead of tracing the exit"
    );
    assert_eq!(
        mock.peek_registers(PEER).expect("peer registers").pc,
        BREAKPOINT,
        "the peer was resumed off its private trap"
    );
    assert!(session.address_traps().is_empty(), "private traps leaked");
    assert_eq!(mock.script_len(), 0);
    assert_eq!(mock.pending_len(), 0);
}

/// The stepping thread reaches its private return trap in a deeper frame after a peer
/// that was alive at `step_out` has exited. The continue that steps off that trap reads
/// every thread it would resume; the dead peer must already be gone from the list.
#[test]
fn run_over_continues_after_a_peer_thread_exits()
{
    let mock = with_peer(returning_to_breakpoint());
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session
        .launch(&LaunchSpec::new("peer-exits-during-run-over"))
        .expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");
    let caller_sp = session.stack_trace(8).expect("stack")[1].sp;

    let mut deeper = session.read_registers_for(THREAD).expect("registers");
    deeper.pc = BREAKPOINT;
    deeper.sp = Address::new(caller_sp.value() - 0x20);
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT,
        })
        .set_registers(THREAD, deeper)
        .remove_thread(PEER)
        .expect_resume(step_out_continue()),
    );
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: THREAD })
            .set_pc(THREAD, Address::new(BREAKPOINT.value() + 4))
            .expect_resume(ResumeRequest::step(THREAD)),
    );
    let mut at_return = session.read_registers_for(THREAD).expect("registers");
    at_return.pc = BREAKPOINT;
    at_return.sp = caller_sp;
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT,
        })
        .set_registers(THREAD, at_return)
        .expect_resume(step_out_continue()),
    );

    session.step_out().expect("step out");
    assert_eq!(
        session.wait(None).expect("re-continue after the peer exited"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_eq!(session.threads().expect("threads"), vec![THREAD]);
    assert!(session.address_traps().is_empty(), "private return breakpoint leaked");
    assert_eq!(mock.script_len(), 0);
}
