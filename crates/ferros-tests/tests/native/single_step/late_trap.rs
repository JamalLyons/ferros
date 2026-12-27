//! A private trap's stop that is published only once the next command runs, because an
//! interrupt ended the step that owned the trap first (issue #1498).
//!
//! The kernel raises the trap's exception as the interrupt stops the program, and the
//! exception thread can take long to publish it: the next command has drained the queue
//! and started by then. The publication pause forces that order in a real process.

use std::time::{Duration, Instant};

use ferros_core::{Address, BreakpointLocation, Session, StopEvent, ThreadId};
use ferros_macos::MacOSBackend;
use ferros_macos::exception::ReplyFaultInjector;
use ferros_tests::{fixture, harness};

use super::helpers::*;

/// Release a paused exception loop even if an assertion unwinds.
struct Release(ReplyFaultInjector);
impl Drop for Release
{
    fn drop(&mut self)
    {
        self.0.cancel_stop_publication();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool)
{
    let deadline = Instant::now() + STOP_TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Run to `address`, with a breakpoint that is removed again.
fn run_to(d: &mut Session, location: BreakpointLocation) -> (ThreadId, Address)
{
    let id = d.set_breakpoint(location).expect("breakpoint");
    d.resume().expect("continue");
    let Some(StopEvent::Breakpoint { thread, pc }) = d.wait(Some(STOP_TIMEOUT)).expect("wait") else {
        panic!("expected a breakpoint stop, got {:?}", d.last_stop());
    };
    d.delete_breakpoint(id).expect("remove the breakpoint");
    (thread, pc)
}

fn interrupt(d: &mut Session)
{
    d.interrupt().expect("interrupt");
    let event = d.wait(Some(STOP_TIMEOUT)).expect("wait");
    assert!(matches!(event, Some(StopEvent::Interrupted { .. })), "got {event:?}");
}

/// `next` over the first of two calls in a row on the endless line of `hot_loop`,
/// interrupted at its return trap, then `next` over the second call, during which the
/// first trap's stop is published. Returns the stepping thread and the second call's
/// return address, with that second `next` running. `before_second` runs between the two.
fn late_trap_during_next(
    d: &mut Session,
    faults: &ReplyFaultInjector,
    line: BreakpointLocation,
    before_second: impl FnOnce(&mut Session, Address),
) -> (ThreadId, Address)
{
    let (_, pc) = run_to(d, line);
    let code = d.disassemble(pc, 16).expect("the endless line's code");
    let first = code
        .windows(2)
        .find(|pair| pair.iter().all(|instruction| instruction.mnemonic == "bl"))
        .expect("two calls in a row on the endless line of hot_loop")[0]
        .address;
    let (thread, _) = run_to(d, BreakpointLocation::Address(first));
    let (second, after_second) = (first + 4, first + 8);

    faults.pause_next_stop_publication();
    d.step_over().expect("next over the first call");
    wait_until("the return trap's exception never came", || {
        faults.stop_publication_is_paused()
    });
    interrupt(d);
    assert_eq!(d.read_registers_for(thread).expect("registers").pc, second);
    assert!(d.address_traps().is_empty(), "the interrupted step removed its trap");

    before_second(d, after_second);
    d.step_over().expect("next over the second call");
    faults.release_stop_publication();
    wait_until("the late stop was never published", || faults.has_pending_stop());
    (thread, after_second)
}

#[test]
fn next_runs_on_past_a_late_trap_and_never_reports_its_own()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let _release = Release(faults.clone());
        let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
        let line = BreakpointLocation::Line {
            file: "hot_loop.rs".into(),
            line: fixture.marker_line("spin_line"),
        };
        late_trap_during_next(&mut d, &faults, line, |_, _| ());
        for round in 0..3 {
            assert_eq!(
                d.wait(Some(Duration::from_millis(50))).expect("still stepping"),
                None,
                "next left the endless line in round {round}"
            );
            interrupt(&mut d);
            assert!(d.address_traps().is_empty(), "a private trap stayed after round {round}");
            d.step_over().expect("next");
        }
        interrupt(&mut d);
    });
}

#[test]
fn next_past_a_late_trap_still_reports_a_user_breakpoint_at_its_return_address()
{
    harness::run(|t| {
        let fixture = fixture!("hot_loop");
        let debugger = MacOSBackend::new().expect("backend");
        let faults = debugger.reply_fault_injector();
        let _release = Release(faults.clone());
        let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
        let line = BreakpointLocation::Line {
            file: "hot_loop.rs".into(),
            line: fixture.marker_line("spin_line"),
        };
        let mut id = None;
        let (thread, pc) = late_trap_during_next(&mut d, &faults, line, |d, address| {
            id = Some(
                d.set_breakpoint(BreakpointLocation::Address(address))
                    .expect("user breakpoint"),
            );
        });
        let id = id.expect("set above");
        assert_eq!(
            d.wait(Some(STOP_TIMEOUT)).expect("wait"),
            Some(StopEvent::Breakpoint { thread, pc })
        );
        assert_eq!(d.breakpoint_hit().expect("the user breakpoint's hit").id, id);
        assert_eq!(d.breakpoint(id).expect("breakpoint").hit_count, 1);
    });
}
