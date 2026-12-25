use super::*;
use crate::session::{BreakpointLocation, StepFilter};

fn exec() -> StopEvent
{
    StopEvent::Exec {
        thread: T2,
        program: Some("/bin/new".into()),
    }
}

/// An `exec` as the platform shows it: one new thread, and other bytes where the traps were.
fn exec_stop() -> MockStop
{
    MockStop::new(exec())
        .remove_thread(T1)
        .set_pc(T2, Address::new(CODE))
        .write_memory(Address::new(CODE), vec![0xee; 32])
}

fn assert_new_program_untouched(mock: &MockBackend)
{
    assert_eq!(
        mock.peek_memory(Address::new(CODE), 32).expect("mapped"),
        vec![0xee; 32],
        "something of the old program was written into the new one"
    );
}

/// The stop is reported once; the traps, saved bytes and held signal of the old program are
/// forgotten, and the process stays the same one.
#[test]
fn exec_forgets_the_old_program_without_writing_to_the_new_one()
{
    let mock = process();
    let mut session = session(&mock);
    let function = session
        .set_breakpoint(BreakpointLocation::Function("work".into()))
        .expect("function");
    session.launch(&spec()).expect("launch");
    session
        .set_breakpoint(BreakpointLocation::Address(Address::new(BP)))
        .expect("address");
    mock.script(MockStop::new(StopEvent::Signal { thread: T1, signal: 30 }));
    mock.script(exec_stop());
    session.resume().expect("resume");
    session.wait(None).expect("wait");
    // Discarded by the exec, not delivered to a thread of the new program.
    session.resume().expect("resume");
    let _ = mock.take_calls();
    assert_eq!(session.wait(None).expect("wait"), Some(exec()));

    assert_eq!(session.state(), SessionState::Stopped);
    assert_eq!(session.last_stop(), Some(&exec()));
    assert_eq!(session.pid(), Some(ProcessId::new(42)));
    assert_eq!(session.ownership(), Some(ProcessOwnership::Launched));
    assert_eq!(session.selected_thread(), Some(T2));
    assert_eq!(session.threads().expect("threads"), [T2]);
    assert!(session.address_traps().is_empty());
    let [breakpoint] = session.breakpoints() else {
        panic!("the address breakpoint must go: {:?}", session.breakpoints());
    };
    assert_eq!(breakpoint.id, function);
    assert!(breakpoint.pending.is_some());
    assert_eq!(
        session
            .take_breakpoint_changes()
            .iter()
            .map(|changed| changed.id)
            .collect::<Vec<_>>(),
        [function]
    );
    assert_new_program_untouched(&mock);

    mock.script(MockStop::new(StopEvent::Exited { code: 7 }).expect_resume(ResumeRequest::continue_all()));
    session.resume().expect("resume the new program");
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 7 }));
}

/// The `exec` can come out of an internal step over a breakpoint, out of a user's instruction
/// step, or be queued behind another stop. The trap is not put back.
#[test]
fn exec_during_a_step_is_reported_and_restores_nothing()
{
    type Start = fn(&mut Session) -> Result<()>;
    let starts: [(&str, Start); 2] = [("resume", Session::resume), ("step", |session| session.step_instruction(T1))];
    for (name, start) in starts {
        let mock = process();
        let mut session = launched(&mock);
        session.set_step_filter(StepFilter::Off);
        // T1 is at the trap, so either call first steps over it.
        session
            .set_breakpoint(BreakpointLocation::Address(Address::new(CODE)))
            .expect("address");
        mock.script(exec_stop());
        start(&mut session).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(session.wait(None).expect("wait"), Some(exec()), "{name}");
        assert_new_program_untouched(&mock);
    }
}

/// Dropping an attached session that finds an `exec` as its last stop lets the new program go
/// as it is.
#[test]
fn dropping_an_attached_session_at_an_unseen_exec_restores_nothing()
{
    let mock = process();
    let mut session = session(&mock);
    session.attach(ProcessId::new(42)).expect("attach");
    session
        .set_breakpoint(BreakpointLocation::Address(Address::new(BP)))
        .expect("address");
    mock.script(exec_stop());
    mock.script_wins_over_interrupt();
    session.resume().expect("resume");
    drop(session);
    assert_new_program_untouched(&mock);
    assert_eq!(mock.state(), MockState::NoProcess);
}
