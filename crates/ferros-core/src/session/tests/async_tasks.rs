use super::*;

/// The backend calls one `async_tasks` makes.
fn discovery_calls(session: &mut Session, mock: &MockBackend) -> Vec<MockCall>
{
    let _ = mock.take_calls();
    let found = session.async_tasks().expect("async tasks");
    assert_eq!((found.runtime, found.tasks.len()), (None, 0), "{found:?}");
    mock.take_calls()
}

#[test]
fn async_tasks_are_cached_within_a_stop()
{
    let mock = process();
    let mut session = launched(&mock);
    let first = discovery_calls(&mut session, &mock);
    assert!(!first.is_empty(), "the first call reads the target");
    assert_eq!(
        discovery_calls(&mut session, &mock),
        [],
        "a second call in the stop is cached"
    );
}

#[test]
fn async_tasks_cache_invalidates_on_writes_and_resume()
{
    let mock = process();
    let mut session = launched(&mock);
    let first = discovery_calls(&mut session, &mock);
    let assert_rereads = |session: &mut Session, mock: &MockBackend, label: &str| {
        assert_eq!(discovery_calls(session, mock), first, "{label} did not invalidate the cache");
        assert_eq!(discovery_calls(session, mock), [], "{label} did not re-cache");
    };

    session.write_registers(&regs_at(CODE)).expect("write registers");
    assert_rereads(&mut session, &mock, "write_registers");

    session.write_memory(Address::new(CODE), &[0; 4]).expect("write memory");
    assert_rereads(&mut session, &mock, "write_memory");

    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }));
    session.step_instruction(T1).expect("step");
    session.wait(None).expect("wait");
    assert_rereads(&mut session, &mock, "step_instruction");
}

#[test]
fn async_backtrace_of_an_unknown_task_is_an_error()
{
    let mock = process();
    let mut session = launched(&mock);
    let error = session.async_backtrace(7).expect_err("no such task");
    assert!(matches!(error, DebuggerError::InvalidArgument(_)), "{error}");
}

#[test]
fn async_queries_need_a_stopped_process()
{
    let mock = process();
    let mut session = session(&mock);
    assert!(matches!(session.async_tasks(), Err(DebuggerError::NotAttached)));
    assert!(matches!(session.async_backtrace(1), Err(DebuggerError::NotAttached)));
}
