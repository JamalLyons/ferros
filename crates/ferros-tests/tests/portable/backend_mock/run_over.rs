//! Run-over of a source step while other threads are live: a non-local exit's instruction
//! trace, and a peer that exits before the run-over continues (issue #585).

use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::backend::{ImageRole, LaunchSpec, LoadedImage, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::{MockObjectFormat, MockObjectImage};
use ferros_core::types::{Address, ThreadId};
use ferros_core::{Session, arch};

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

/// The stepping thread hits an exit entry, and a peer's stop at the private return trap
/// is still queued, so the instruction step that follows the exit defers it. While the
/// exit is being traced, that peer stop must not resume the stepping thread: the next
/// resume is one instruction of the trace, and the step ends when the trace lands in the
/// guarded frame. The peer stays at the trap.
#[test]
fn a_peer_private_trap_does_not_resume_a_thread_leaving_an_exit()
{
    const EXIT: Address = Address::new(0x2_0000_0400);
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
