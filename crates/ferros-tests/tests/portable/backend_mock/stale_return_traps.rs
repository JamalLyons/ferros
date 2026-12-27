//! Stale return-trap stops and stops that arrive after a drain, or after the resume it led to.

use ferros_core::backend::mock::{MockBackend, MockState, MockStop, arm64_registers};
use ferros_core::backend::{LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::{Address, ThreadId};
use ferros_core::{BreakpointLocation, Session, SessionState, arch};

use crate::backend_mock::helpers::*;
use crate::backend_mock::line_breakpoints::{line_table_image, listed_image};

#[test]
fn enabling_a_breakpoint_at_a_line_step_site_keeps_it_enabled_and_armed()
{
    // Issue #133: a line step puts a temporary trap on a disabled site and disables the
    // site again when the step ends. The session is running for the whole step, so
    // enabling a logical breakpoint there is refused and the release cannot undo it.
    let mock = returning_to_breakpoint();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let id = session.set_breakpoint(BreakpointLocation::Address(BREAKPOINT)).unwrap();
    session.disable_breakpoint(id).unwrap();
    step_out_to_breakpoint(&mock, &mut session);
    assert!(matches!(
        session.enable_breakpoint(id),
        Err(ferros_core::DebuggerError::NotStopped)
    ));
    assert_eq!(session.wait(None).unwrap(), Some(StopEvent::SingleStep { thread: THREAD }));
    assert!(!session.breakpoints()[0].enabled);
    assert_eq!(session.breakpoints()[0].hit_count, 0);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));

    // Enabled once the step has stopped, it is armed; the next line step through the
    // site reports the hit and leaves it enabled and armed.
    session.enable_breakpoint(id).unwrap();
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    let back = in_callee(session.read_registers_for(THREAD).unwrap());
    session.write_registers_for(THREAD, &back).unwrap();
    step_out_to_breakpoint(&mock, &mut session);
    assert_eq!(
        session.wait(None).unwrap(),
        Some(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT
        })
    );
    assert!(session.breakpoints()[0].enabled);
    assert_eq!(session.breakpoints()[0].hit_count, 1);
    assert!(session.address_traps()[0].enabled);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

/// Complement the real signal-handler step-resume test with the exact ordering: a user hit, a signal
/// interrupting the instruction step before it executes, then handler return to
/// that same pc. This ordering cannot be forced by sending a signal to a stopped
/// process: the kernel may deliver it after the instruction completes instead. The real
/// handler test is `tests/native/stepping.rs::signal_handler_return_does_not_count_the_step_resume_breakpoint`.
#[test]
fn signal_during_breakpoint_step_does_not_report_or_count_a_second_hit()
{
    use ferros_core::backend::ThreadAction;

    let thread = ThreadId::new(1);
    let address = Address::new(0x1000);
    let next = address + 4;
    let mut registers = arm64_registers();
    registers.pc = address + 16;
    registers.sp = Address::new(0x8000);
    let mock = MockBackend::new()
        .with_thread(thread, registers)
        .with_region(address, "r-x", vec![0; 64]);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("scripted-signal-step")).expect("launch mock");
    let id = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(address))
        .expect("breakpoint");
    mock.script(
        MockStop::new(StopEvent::Breakpoint { thread, pc: address })
            .set_pc(thread, address)
            .expect_resume(ResumeRequest::continue_all()),
    );
    session.resume().expect("run to user hit");
    assert!(matches!(
        session.wait(None).expect("wait").expect("stop"),
        StopEvent::Breakpoint { .. }
    ));
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
    mock.script(MockStop::new(StopEvent::Signal { thread, signal: 30 }).expect_resume(ResumeRequest::step(thread)));
    session.resume().expect("signal interrupts original instruction");
    assert!(matches!(
        session.wait(None).expect("wait").expect("stop"),
        StopEvent::Signal { .. }
    ));
    mock.script(
        MockStop::new(StopEvent::Breakpoint { thread, pc: address })
            .set_pc(thread, address)
            .expect_resume(
                ResumeRequest::all(ThreadAction::Suspend)
                    .with_thread(thread, ThreadAction::Continue)
                    .with_signal(thread, 30),
            ),
    );
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread })
            .set_pc(thread, next)
            .expect_resume(ResumeRequest::step(thread)),
    );
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(thread) }).expect_resume(ResumeRequest::continue_all()));
    session
        .resume_with_signal()
        .expect("handler returns, original instruction executes");
    assert_eq!(
        session.wait(None).expect("wait").expect("stop"),
        StopEvent::Interrupted { thread: Some(thread) }
    );
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
    assert_eq!(mock.peek_registers(thread).expect("registers").pc, next);
}

/// A signal passed at breakpoint A whose handler stops at breakpoint B leaves A's
/// step-resume rendezvous pending. Removing and re-adding A drops it, so the thread's
/// next arrival at A in the same frame is a real hit (issue #120 review).
#[test]
fn removing_the_breakpoint_drops_a_stopped_handlers_rendezvous()
{
    use ferros_core::backend::ThreadAction;

    let thread = ThreadId::new(1);
    let original = Address::new(0x1000);
    let handler = Address::new(0x1020);
    let mut registers = arm64_registers();
    registers.pc = original;
    registers.sp = Address::new(0x8000);
    let mock = MockBackend::new()
        .with_thread(thread, registers.clone())
        .with_region(original, "r-x", vec![0; 64]);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session
        .launch(&LaunchSpec::new("scripted-handler-stop"))
        .expect("launch mock");
    mock.script(MockStop::new(StopEvent::Signal { thread, signal: 30 }).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("run to signal");
    assert!(matches!(session.wait(None).expect("wait"), Some(StopEvent::Signal { .. })));
    let id = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(original))
        .expect("breakpoint at the signal pc");
    let in_handler = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(handler))
        .expect("breakpoint in the handler");
    let mut handler_registers = arm64_registers();
    handler_registers.pc = handler;
    handler_registers.sp = Address::new(0x7000);
    mock.script(
        MockStop::new(StopEvent::Breakpoint { thread, pc: handler })
            .set_registers(thread, handler_registers)
            .expect_resume(
                ResumeRequest::all(ThreadAction::Suspend)
                    .with_thread(thread, ThreadAction::Continue)
                    .with_signal(thread, 30),
            ),
    );
    session.resume_with_signal().expect("pass the signal");
    assert!(matches!(session.wait(None).expect("wait"), Some(StopEvent::Breakpoint { pc, .. }) if pc == handler));

    session.delete_breakpoint(id).expect("remove the original breakpoint");
    let id = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(original))
        .expect("re-add it");
    session.delete_breakpoint(in_handler).expect("remove the handler breakpoint");
    // The handler returns to the original pc, in the frame it interrupted.
    mock.script(
        MockStop::new(StopEvent::Breakpoint { thread, pc: original })
            .set_registers(thread, registers)
            .expect_resume(ResumeRequest::continue_all()),
    );
    session.resume().expect("let the handler return");
    assert_eq!(
        session.wait(None).expect("wait"),
        Some(StopEvent::Breakpoint { thread, pc: original })
    );
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
}

#[test]
fn resume_drops_a_stale_return_trap_stop_and_continues()
{
    let mock = returning_to_breakpoint();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    step_out_interrupted_at_return_trap(&mock, &mut session, Vec::new());

    // Resume drains the stale stop, then really continues the process.
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("resume");
    assert_eq!(mock.pending_len(), 0);
    assert_eq!(session.wait(None).unwrap(), Some(StopEvent::Exited { code: 0 }));
    assert_eq!(mock.script_len(), 0);
}

#[test]
fn step_instruction_drops_a_stale_return_trap_stop_and_steps()
{
    let mock = returning_to_breakpoint();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    step_out_interrupted_at_return_trap(&mock, &mut session, Vec::new());

    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: THREAD })
            .set_pc(THREAD, BREAKPOINT + 4)
            .expect_resume(ResumeRequest::step(THREAD)),
    );
    session.step_instruction(THREAD).expect("step");
    assert_eq!(mock.pending_len(), 0);
    assert_eq!(session.wait(None).unwrap(), Some(StopEvent::SingleStep { thread: THREAD }));
    assert_eq!(mock.script_len(), 0);
    assert_eq!(session.read_registers_for(THREAD).unwrap().pc, BREAKPOINT + 4);
}

#[test]
fn resume_still_reports_a_queued_stop_at_an_armed_breakpoint()
{
    // A second thread is stopped at a real breakpoint in the same group, queued behind
    // the stale return-trap stop. Only the stale one is dropped.
    let other = ThreadId::new(2);
    let user = CALLEE + 16;
    let mut registers = arm64_registers();
    registers.pc = CALLEE + 32;
    let mock = returning_to_breakpoint().with_thread(other, registers);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");
    let id = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(user))
        .expect("user breakpoint");
    step_out_interrupted_at_return_trap(
        &mock,
        &mut session,
        vec![MockStop::new(StopEvent::Breakpoint { thread: other, pc: user }).set_pc(other, user)],
    );
    assert_eq!(session.address_traps().len(), 1);

    session.resume().expect("resume");
    assert_eq!(
        session.wait(None).unwrap(),
        Some(StopEvent::Breakpoint { thread: other, pc: user })
    );
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
    assert_eq!(mock.pending_len(), 0);
}

#[test]
fn resume_reports_a_drained_breakpoint_stop_at_an_armed_breakpoint()
{
    // Two threads stop at real breakpoints at once: `wait` reports the first, and the
    // second, drained by the next `resume`, still holds a trap, so it is reported too.
    let other = ThreadId::new(2);
    let first = CALLEE + 16;
    let second = CALLEE + 32;
    let mut registers = arm64_registers();
    registers.pc = CALLEE + 40;
    let mock = returning_to_breakpoint().with_thread(other, registers);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let a = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(first))
        .expect("first breakpoint");
    let b = session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(second))
        .expect("second breakpoint");
    mock.script_simultaneous(vec![
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: first,
        })
        .set_pc(THREAD, first)
        .expect_resume(ResumeRequest::continue_all()),
        MockStop::new(StopEvent::Breakpoint {
            thread: other,
            pc: second,
        })
        .set_pc(other, second),
    ]);
    session.resume().expect("resume");
    assert_eq!(
        session.wait(None).unwrap(),
        Some(StopEvent::Breakpoint {
            thread: THREAD,
            pc: first
        })
    );
    session.resume().expect("resume with a stop queued");
    assert_eq!(
        session.wait(None).unwrap(),
        Some(StopEvent::Breakpoint {
            thread: other,
            pc: second
        })
    );
    assert_eq!(session.breakpoint(a).expect("first").hit_count, 1);
    assert_eq!(session.breakpoint(b).expect("second").hit_count, 1);
}

/// #150: a stop can arrive after `Session::resume` drained the backend's queue and before
/// the backend checks it, so the backend refuses the resume with `StopPending`. The
/// session defers that stop as it does a drained one: it becomes running, the next
/// `wait` reports the stop, and the step over the breakpoint at the pc is undone.
#[test]
fn resume_reports_a_stop_that_arrives_after_its_drain()
{
    let mock = scripted_process();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(BREAKPOINT))
        .expect("breakpoint");
    session.resume().expect("run to the breakpoint");
    assert!(matches!(
        session.wait(None).expect("wait"),
        Some(StopEvent::Breakpoint { .. })
    ));

    let late = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };
    mock.stop_before_next_resume(std::iter::once(MockStop::new(late.clone())));
    let _ = mock.take_calls();
    session.resume().expect("a stop raced the resume");
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(mock.state(), MockState::Stopped, "nothing ran");
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    assert_eq!(session.wait(None).expect("wait"), Some(late.clone()));
    assert_eq!(session.last_stop(), Some(&late));
    assert_eq!(session.address_traps()[0].hit_count, 1);

    // The process runs on from there: the breakpoint is stepped over and the exit reported.
    session.resume().expect("resume after the late stop");
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 0 }));
}

/// #150: the same race for `step_instruction`: the late stop is reported, not an error.
#[test]
fn step_instruction_reports_a_stop_that_arrives_after_its_drain()
{
    let mock = scripted_process();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let late = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };
    mock.stop_before_next_resume(std::iter::once(MockStop::new(late.clone())));
    session.step_instruction(THREAD).expect("a stop raced the step");
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(session.wait(None).expect("wait"), Some(late));
    assert_eq!(mock.script_len(), 3, "no scripted stop was consumed");
}

/// #150: the same race for a source step that runs to a private return trap: the late
/// stop is reported and the private trap is gone with the step.
#[test]
fn step_out_reports_a_stop_that_arrives_after_its_drain()
{
    let mock = returning_to_breakpoint();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let late = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };
    mock.stop_before_next_resume(std::iter::once(MockStop::new(late.clone())));
    session.step_out().expect("a stop raced the step");
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]), "private trap released");
    assert!(session.address_traps().is_empty());
    assert_eq!(session.wait(None).expect("wait"), Some(late));
}

/// #150: the race can also hit the final continue of `resume`'s step over the breakpoint
/// at the pc: the late stop is reported from `wait`, the trap is armed again, and the
/// signal meant for the continue stays held for the next `resume_with_signal`.
#[test]
fn step_over_reports_a_stop_that_arrives_before_its_final_continue()
{
    let mock = scripted_process();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(BREAKPOINT))
        .expect("breakpoint");
    session.resume().expect("run to the breakpoint");
    assert!(matches!(
        session.wait(None).expect("wait"),
        Some(StopEvent::Breakpoint { .. })
    ));

    // Resume 1 is the step off the breakpoint (scripted SingleStep); resume 2 is the
    // final continue, which the late stop races.
    let late = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };
    mock.stop_before_nth_resume(2, std::iter::once(MockStop::new(late.clone())));
    session.resume().expect("a stop raced the final continue");
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(mock.state(), MockState::Stopped, "the final continue ran nothing");
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    assert_eq!(session.wait(None).expect("wait"), Some(late));
    assert_eq!(session.address_traps()[0].hit_count, 1);
    assert_eq!(mock.script_len(), 1, "only the exit is left");
}

// Issue #1498: an interrupt can stop a thread as it reaches a private trap, before the trap's
// exception is raised. The step ends and removes the trap; the exception comes only once the
// thread runs again, under the next command. No drain sees it.

pub(crate) const LATE_BASE: Address = Address::new(0x5_0000_0000);

/// Line 7 of `late.rs`: a call.
pub(crate) const CALL: Address = Address::new(0x5_0000_1000);

/// Line 8: where the call returns to.
pub(crate) const AFTER_CALL: Address = Address::new(0x5_0000_1004);

/// Code without line information, called from `CALL`'s caller.
pub(crate) const LATE_CALLEE: Address = Address::new(0x5_0000_1100);

pub(crate) const PEER: ThreadId = ThreadId::new(2);

/// A launched program with `THREAD` in `LATE_CALLEE`, which returns to `CALL`, and `PEER`
/// elsewhere. The target has debug registers.
pub(crate) fn late_program() -> (MockBackend, Session, RemoveOnDrop)
{
    use ferros_core::backend::ImageRole;

    let (path, mut code) = line_table_image("ferros-mock-late", LATE_BASE, "late.rs", &[(7, &[CALL]), (8, &[AFTER_CALL])]);
    let files = RemoveOnDrop(vec![path.clone()]);
    // `bl #0x100`
    code[0x1000..0x1004].copy_from_slice(&0x9400_0040_u32.to_le_bytes());
    let mut stack = vec![0u8; 32];
    stack[8..16].copy_from_slice(&CALL.value().to_le_bytes());
    let mut registers = arm64_registers();
    registers.pc = LATE_CALLEE;
    registers.fp = STACK;
    registers.sp = STACK;
    let mut peer = arm64_registers();
    peer.pc = LATE_CALLEE + 0x40;
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_thread(PEER, peer)
        .with_region(LATE_BASE, "r-x", code)
        .with_region(STACK, "rw-", stack)
        .with_image(listed_image(&path, LATE_BASE, ImageRole::MainExecutable))
        .with_debug_slots(4);
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session.select_thread(THREAD).expect("select the stepping thread");
    (mock, session, files)
}

/// A thread at `CALL` after an interrupted `finish` to it: the private trap that was there is
/// gone, and its exception (`late_trap`) is still to come.
fn interrupted_at_a_private_trap() -> (MockBackend, Session, RemoveOnDrop)
{
    let (mock, mut session, files) = late_program();
    let caller = session.stack_trace(8).expect("stack")[1].clone();
    assert_eq!(caller.pc, CALL);
    let mut at_call = session.read_registers_for(THREAD).expect("registers");
    at_call.pc = CALL;
    at_call.sp = caller.sp;
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }).set_registers(THREAD, at_call));
    session.step_out().expect("finish");
    assert_eq!(mock.peek_memory(CALL, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    assert_eq!(
        session.wait(None).expect("interrupt"),
        Some(StopEvent::Interrupted { thread: Some(THREAD) })
    );
    assert_ne!(mock.peek_memory(CALL, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    assert!(session.address_traps().is_empty());
    let _ = mock.take_calls();
    (mock, session, files)
}

/// The exception of the trap that was at `CALL`, raised once `request` runs the thread.
pub(crate) fn late_trap(request: ResumeRequest) -> MockStop
{
    stale_trap_stop(THREAD, CALL).expect_resume(request)
}

fn assert_no_private_traps(mock: &MockBackend, session: &Session)
{
    assert!(session.address_traps().is_empty(), "{:?}", session.address_traps());
    for address in [CALL, AFTER_CALL] {
        assert_ne!(
            mock.peek_memory(address, 4),
            Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()),
            "a private trap is still at {address}"
        );
    }
}

/// The failure of #1498: a late stop during `next`'s run over a call made the step take its own
/// return trap for a user's. An interrupt then left that trap behind, and the following `next`
/// reported it.
#[test]
fn next_never_reports_its_return_trap_after_a_late_stop_and_an_interrupt()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }).expect_resume(ResumeRequest::continue_all()));
    session.step_over().expect("next");
    assert_eq!(
        session.wait(None).expect("interrupt"),
        Some(StopEvent::Interrupted { thread: Some(THREAD) })
    );

    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: AFTER_CALL,
        })
        .set_pc(THREAD, AFTER_CALL)
        .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_over().expect("next again");
    assert_eq!(
        session.wait(None).expect("the next line"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_no_private_traps(&mock, &session);
    assert_eq!(mock.script_len(), 0);
}

/// A user breakpoint at the return address is still that breakpoint's stop, once.
#[test]
fn next_still_reports_a_user_breakpoint_at_its_return_address_after_a_late_stop()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    let id = session
        .set_breakpoint(BreakpointLocation::Address(AFTER_CALL))
        .expect("user breakpoint");
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: AFTER_CALL,
    };
    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(
        MockStop::new(hit.clone())
            .set_pc(THREAD, AFTER_CALL)
            .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_over().expect("next");
    assert_eq!(session.wait(None).expect("user breakpoint"), Some(hit));
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
    assert_eq!(session.breakpoint_hit().expect("hit").id, id);
    assert_eq!(mock.peek_memory(AFTER_CALL, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

/// A breakpoint the user disabled at the return address stays disabled.
#[test]
fn next_leaves_a_disabled_breakpoint_at_its_return_address_disabled_after_a_late_stop()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    let id = session
        .set_breakpoint(BreakpointLocation::Address(AFTER_CALL))
        .expect("user breakpoint");
    session.disable_breakpoint(id).expect("disable");
    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }));
    session.step_over().expect("next");
    assert!(matches!(
        session.wait(None).expect("interrupt"),
        Some(StopEvent::Interrupted { .. })
    ));
    assert!(session.address_traps().iter().all(|trap| !trap.enabled));
    assert_ne!(mock.peek_memory(AFTER_CALL, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

/// `finish` runs on to the caller; the late stop does not end it one instruction in.
#[test]
fn finish_runs_on_to_the_caller_past_a_late_stop()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    // `CALL` is its function's first instruction: the return address is still in `lr`.
    let mut frame = session.read_registers_for(THREAD).expect("registers");
    frame.general[30] = AFTER_CALL.value();
    session.write_registers_for(THREAD, &frame).expect("place the frame");
    let caller = session.stack_trace(8).expect("stack")[1].clone();
    assert_eq!(caller.pc, AFTER_CALL);
    let mut returned = frame.clone();
    returned.pc = AFTER_CALL;
    returned.sp = caller.sp;

    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: AFTER_CALL,
        })
        .set_registers(THREAD, returned)
        .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_out().expect("finish");
    assert_eq!(
        session.wait(None).expect("returned"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, AFTER_CALL);
    assert_no_private_traps(&mock, &session);
}

/// `step` and an instruction step run their instruction, not end on the late stop.
#[test]
fn an_instruction_runs_after_a_late_stop()
{
    for source_step in [false, true] {
        let (mock, mut session, _files) = interrupted_at_a_private_trap();
        mock.script(late_trap(ResumeRequest::step(THREAD)));
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: THREAD })
                .set_pc(THREAD, AFTER_CALL)
                .expect_resume(ResumeRequest::step(THREAD)),
        );
        if source_step {
            // Stand in for the callee: stepping lands on line 8 at once.
            session
                .write_memory(CALL, &0xD503_201F_u32.to_le_bytes())
                .expect("a `nop` for the call");
            session.step_into().expect("step");
        } else {
            session.step_instruction(THREAD).expect("step instruction");
        }
        assert_eq!(
            session.wait(None).expect("stepped"),
            Some(StopEvent::SingleStep { thread: THREAD }),
            "source step: {source_step}"
        );
        assert_eq!(session.read_registers_for(THREAD).expect("registers").pc, AFTER_CALL);
        assert_eq!(mock.script_len(), 0);
    }
}

/// `continue` (and a run to a location, which continues to a breakpoint) runs on.
#[test]
fn continue_runs_on_past_a_late_stop_to_the_user_breakpoint()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    let id = session
        .set_breakpoint(BreakpointLocation::Address(AFTER_CALL))
        .expect("where to run to");
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: AFTER_CALL,
    };
    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(MockStop::new(hit.clone()).set_pc(THREAD, AFTER_CALL));
    session.resume().expect("continue");
    assert_eq!(session.wait(None).expect("user breakpoint"), Some(hit));
    assert_eq!(session.breakpoint(id).expect("breakpoint").hit_count, 1);
}

/// The late stop can be another thread's: it ran into the trap while the step was interrupted.
#[test]
fn next_runs_on_past_another_threads_late_stop()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    mock.script(
        stale_trap_stop(PEER, CALL)
            .set_pc(PEER, CALL)
            .expect_resume(ResumeRequest::continue_all()),
    );
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: AFTER_CALL,
        })
        .set_pc(THREAD, AFTER_CALL)
        .expect_resume(ResumeRequest::continue_all()),
    );
    session.step_over().expect("next");
    assert_eq!(
        session.wait(None).expect("the next line"),
        Some(StopEvent::SingleStep { thread: THREAD })
    );
    assert_no_private_traps(&mock, &session);
}

/// An interrupt the backend dropped because the late stop was already queued still ends the
/// command.
#[test]
fn an_interrupt_that_races_a_late_stop_is_not_lost()
{
    for next in [false, true] {
        let (mock, mut session, _files) = interrupted_at_a_private_trap();
        mock.script(late_trap(ResumeRequest::continue_all()));
        mock.drop_interrupts();
        if next {
            session.step_over().expect("next");
        } else {
            session.resume().expect("continue");
        }
        session.interrupt().expect("interrupt");
        assert!(
            matches!(
                session.wait(Some(std::time::Duration::ZERO)).expect("wait"),
                Some(StopEvent::Interrupted { .. })
            ),
            "next: {next}"
        );
        assert_eq!(session.state(), SessionState::Stopped);
        assert_no_private_traps(&mock, &session);
    }
}

/// A late stop still queued at a stop is neither listed nor returned by `wait`.
#[test]
fn a_queued_stale_stop_is_not_listed_or_returned()
{
    let mock = returning_to_breakpoint();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    step_out_interrupted_at_return_trap(&mock, &mut session, Vec::new());
    let reasons = session.thread_stop_reasons().expect("reasons");
    assert!(reasons.iter().all(|reason| !reason.queued), "{reasons:?}");
    assert_eq!(session.wait(Some(std::time::Duration::ZERO)).expect("drain"), None);
    assert_eq!(mock.pending_len(), 0);
    assert_eq!(session.state(), SessionState::Stopped);
}

/// An instruction that raises a breakpoint exception itself, where a private trap once was, is
/// stopped at again as soon as it runs: that second stop is the program's own.
#[test]
fn an_instruction_that_raises_the_stop_again_is_reported()
{
    let (mock, mut session, _files) = interrupted_at_a_private_trap();
    mock.script(late_trap(ResumeRequest::continue_all()));
    mock.script(late_trap(ResumeRequest::continue_all()));
    session.resume().expect("continue");
    assert_eq!(
        session.wait(None).expect("the program's own stop"),
        Some(StopEvent::Breakpoint {
            thread: THREAD,
            pc: CALL
        })
    );
}
