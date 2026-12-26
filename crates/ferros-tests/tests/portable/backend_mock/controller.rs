//! The controller thread (issue #451) driven through its handle with `MockBackend`:
//! launch, resume, interrupt from another thread, stop events, shutdown, and the typed
//! inspection requests (issue #465).

use std::time::Duration;

use ferros_controller::{
    CaptureEndpoints, CapturedStream, Controller, ControllerEvent, ControllerOptions, Output, OutputStream, Released,
    Request, ResumeMode, StdioCapture, StreamProbe, Target,
};
use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockState, MockStop};
use ferros_core::backend::{LaunchSpec, ResumeRequest, StdioSpec, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::types::ProcessId;
use ferros_core::{DebuggerError, Session, SessionState};

use crate::backend_mock::helpers::THREAD;

/// Long enough for any event in these tests; a hang fails instead of blocking.
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

fn mock() -> MockBackend
{
    let mut registers = ferros_core::backend::mock::arm64_registers();
    registers.pc = ferros_core::types::Address::new(0x1_0000_0000);
    MockBackend::new()
        .with_pid(ProcessId::new(4242))
        .with_thread(THREAD, registers)
}

fn spawn(mock: &MockBackend, suppress_on_continue: Vec<i32>) -> Controller
{
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    Controller::spawn(
        session,
        ControllerOptions::new()
            .suppress_on_continue(suppress_on_continue)
            .wait_slice(Duration::from_millis(5)),
    )
    .expect("spawn")
}

fn launch() -> Target
{
    Target::Launch(LaunchSpec::new("/bin/prog"))
}

/// A handle call made after the worker ended reports [`DebuggerError::ControllerStopped`].
#[track_caller]
fn assert_worker_stopped<T: std::fmt::Debug>(result: &Result<T, DebuggerError>)
{
    assert!(matches!(result, Err(DebuggerError::ControllerStopped)), "{result:?}");
}

fn next(controller: &Controller) -> ControllerEvent
{
    controller
        .next_event(Some(EVENT_TIMEOUT))
        .expect("controller alive")
        .expect("an event before the timeout")
}

fn resumes(mock: &MockBackend) -> Vec<ResumeRequest>
{
    mock.calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Resume(request) => Some(request),
            _ => None,
        })
        .collect()
}

#[test]
fn launch_resume_publishes_continued_then_the_stop()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 7 }));
    let controller = spawn(&mock, Vec::new());

    assert_eq!(controller.start(launch()).expect("launch"), ProcessId::new(4242));
    let status = controller.status().expect("status");
    assert!(status.at_entry);
    assert_eq!(status.state, SessionState::Stopped);
    assert_eq!(status.target, Some(launch()));

    controller.resume(ResumeMode::Continue).expect("resume");
    // A continue runs every thread.
    assert!(matches!(next(&controller), ControllerEvent::Continued { thread: None }));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Signal {
            thread: THREAD,
            signal: 11
        })
    ));
    assert!(!controller.status().expect("status").at_entry);

    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Exited(StopEvent::Exited { code: 7 })
    ));
    assert_eq!(controller.status().expect("status").state, SessionState::Exited);
    // The signal is passed back on the second continue.
    assert_eq!(
        resumes(&mock),
        vec![
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all().with_signal(THREAD, 11),
        ]
    );
}

#[test]
fn an_interrupter_on_another_thread_stops_a_running_program()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    // Nothing is scripted: the program runs until it is interrupted.
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    assert!(
        controller
            .next_event(Some(Duration::from_millis(50)))
            .expect("alive")
            .is_none()
    );
    assert!(controller.status().expect("status").running);

    let interrupter = controller.interrupter();
    std::thread::spawn(move || interrupter.interrupt())
        .join()
        .expect("interrupting thread")
        .expect("interrupt");

    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { thread: Some(THREAD) })
    ));
    let status = controller.status().expect("status");
    assert_eq!(status.state, SessionState::Stopped);
    assert!(!status.running);
    assert!(mock.calls().iter().any(|call| call.kind() == MockCallKind::Interrupt));
}

#[test]
fn suppressed_signals_are_not_passed_back_on_continue()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 2,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let controller = spawn(&mock, vec![2]);
    controller.start(launch()).expect("launch");
    for _ in 0..2 {
        controller.resume(ResumeMode::Continue).expect("resume");
        assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
        let _ = next(&controller);
    }
    assert_eq!(
        resumes(&mock),
        vec![ResumeRequest::continue_all(), ResumeRequest::continue_all()]
    );
}

#[test]
fn a_step_resumes_the_thread_and_publishes_its_stop()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).expect_resume(ResumeRequest::step(THREAD)));
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::StepInstruction(THREAD)).expect("step");
    // The other threads stay suspended, so the event names the stepped thread.
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::SingleStep { thread: THREAD })
    ));
}

/// `start` and `relaunch` leave the process stopped at entry and publish nothing, not
/// even a wake (issue #768): the first events are the first resume's.
#[test]
fn start_and_relaunch_publish_no_event_for_the_stop_at_entry()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&wakes);
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .event_wake(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
    )
    .expect("spawn");

    controller.start(launch()).expect("launch");
    let status = controller.status().expect("status");
    assert!(status.at_entry);
    assert_eq!(status.state, SessionState::Stopped);
    assert!(controller.drain_events().is_empty());
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0);

    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { thread: None }));
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));

    controller.relaunch().expect("relaunch");
    assert!(controller.status().expect("status").at_entry);
    assert!(controller.drain_events().is_empty());
}

#[test]
fn a_failed_resume_publishes_nothing()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    // No process yet.
    assert!(matches!(
        controller.resume(ResumeMode::Continue),
        Err(DebuggerError::NotAttached)
    ));
    assert!(controller.drain_events().is_empty());
}

#[test]
fn kill_publishes_the_exit_and_relaunch_starts_at_entry()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));

    let killed = controller.kill().expect("kill");
    assert!(killed.is_terminal());
    assert!(matches!(next(&controller), ControllerEvent::Exited(event) if event == killed));
    assert_eq!(mock.state(), MockState::NoProcess);

    assert_eq!(controller.relaunch().expect("relaunch"), ProcessId::new(4242));
    let status = controller.status().expect("status");
    assert!(status.at_entry);
    assert_eq!(status.state, SessionState::Stopped);
}

#[test]
fn an_attached_process_cannot_be_relaunched_and_is_detached_on_release()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
    assert!(matches!(controller.relaunch(), Err(DebuggerError::InvalidArgument(_))));
    assert_eq!(
        controller.release().expect("release"),
        Some(Released::Detached(ProcessId::new(4242)))
    );
    assert_eq!(controller.release().expect("release"), None);
    let kinds: Vec<_> = mock.calls().iter().map(MockCall::kind).collect();
    assert!(kinds.contains(&MockCallKind::Detach), "{kinds:?}");
    assert!(!kinds.contains(&MockCallKind::Kill), "{kinds:?}");
}

#[test]
fn the_session_is_used_only_on_the_controller_thread()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    let name = controller
        .with_session(|_| std::thread::current().name().map(str::to_owned))
        .expect("task");
    assert_eq!(name.as_deref(), Some("ferros-controller"));
    let pid = controller.with_session(|session| session.pid()).expect("task");
    assert_eq!(pid, None);
}

#[test]
fn dropping_the_handle_kills_a_running_launched_process()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::Continue).expect("resume");
    let interrupter = controller.interrupter();
    drop(controller);
    assert_eq!(mock.state(), MockState::NoProcess);
    assert!(mock.calls().iter().any(|call| call.kind() == MockCallKind::Kill));
    // The worker is gone; a leftover interrupter reports it instead of hanging.
    assert_worker_stopped(&interrupter.interrupt());
}

#[test]
fn dropping_the_handle_detaches_a_stopped_attached_process()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
    drop(controller);
    assert_eq!(mock.state(), MockState::NoProcess);
    let kinds: Vec<_> = mock.calls().iter().map(MockCall::kind).collect();
    assert!(kinds.contains(&MockCallKind::Detach), "{kinds:?}");
    assert!(!kinds.contains(&MockCallKind::Kill), "{kinds:?}");
}

/// A signal watcher ends the session while another thread holds the controller (#1389): the
/// process is released by the time `shutdown` returns, and nothing resumes it afterwards.
#[test]
fn shutdown_from_another_thread_releases_a_running_process()
{
    for attached in [true, false] {
        let target = if attached {
            Target::Attach(ProcessId::new(4242))
        } else {
            launch()
        };
        let mock = mock();
        let controller = spawn(&mock, Vec::new());
        controller.start(target).expect("start");
        controller.resume(ResumeMode::Continue).expect("resume");
        let requester = controller.requester();
        let gone = std::thread::spawn(move || requester.shutdown(EVENT_TIMEOUT))
            .join()
            .expect("join");
        assert!(gone);
        assert_eq!(mock.state(), MockState::NoProcess);
        let kinds: Vec<_> = mock.calls().iter().map(MockCall::kind).collect();
        assert_eq!(kinds.contains(&MockCallKind::Detach), attached, "{kinds:?}");
        assert_eq!(kinds.contains(&MockCallKind::Kill), !attached, "{kinds:?}");
        assert_worker_stopped(&controller.resume(ResumeMode::Continue));
        assert!(controller.shutdown(Duration::ZERO), "a second shutdown finds the worker gone");
    }
}

#[test]
fn dropping_the_handle_interrupts_and_detaches_a_running_attached_process()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    let interrupter = controller.interrupter();
    drop(controller);
    assert_eq!(mock.state(), MockState::NoProcess);
    let kinds: Vec<_> = mock.calls().iter().map(MockCall::kind).collect();
    let interrupt_pos = kinds
        .iter()
        .position(|kind| *kind == MockCallKind::Interrupt)
        .expect("mock recorded interrupt");
    let detach_pos = kinds
        .iter()
        .position(|kind| *kind == MockCallKind::Detach)
        .expect("mock recorded detach");
    assert!(interrupt_pos < detach_pos, "interrupt must precede detach: {kinds:?}");
    assert!(!kinds.contains(&MockCallKind::Kill), "{kinds:?}");
    assert_worker_stopped(&interrupter.interrupt());
}

#[test]
fn a_stream_of_requests_does_not_hold_back_the_stop()
{
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");

    // Keep the inbox from ever running empty, then let the program run.
    let done = Arc::new(AtomicBool::new(false));
    let pollers: Vec<_> = (0..64)
        .map(|_| {
            let requester = controller.requester();
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let _ = requester.request(Request::Status);
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(20));
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    let event = controller.next_event(Some(Duration::from_secs(2))).expect("controller alive");
    done.store(true, Ordering::Relaxed);
    for poller in pollers {
        poller.join().expect("poller");
    }
    assert!(
        matches!(event, Some(ControllerEvent::Exited(StopEvent::Exited { code: 3 }))),
        "{event:?}"
    );
}

#[test]
fn a_panicking_task_is_answered_with_an_error_and_releases_the_process()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    let result = controller.with_session(|_| -> () { panic!("task bug") });
    assert!(
        matches!(&result, Err(DebuggerError::Io(error)) if error.to_string().contains("panicked")),
        "{result:?}"
    );
    // The worker released the launched process and ended.
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_worker_stopped(&controller.status());
}

#[test]
fn a_request_from_inside_a_task_fails_instead_of_deadlocking()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    let interrupter = controller.interrupter();
    let inner = controller.with_session(move |_| interrupter.interrupt()).expect("task");
    assert!(matches!(inner, Err(DebuggerError::InvalidArgument(_))), "{inner:?}");
    // The controller still serves requests.
    assert_eq!(controller.status().expect("status").state, SessionState::Stopped);
}

/// Issue #465: every typed inspection request of the controller, served from a stopped
/// mock process with synthetic DWARF (a local, a static, a breakpoint and its hit).
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through every typed inspection request")]
fn each_typed_inspection_request_is_served()
{
    use ferros_controller::{Evaluation, ValueOrigin};
    use ferros_core::types::Address;
    use ferros_core::values::Path;
    use ferros_core::{BreakpointLocation, ThreadId};
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, Expression};

    use crate::backend_mock::values::{BASE, PC, dwarf_function, local, register_location, session_with, variable};

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    local(unit, function, "x", byte, register_location());
    let root = unit.root();
    let krate = unit.add(root, gimli::DW_TAG_namespace);
    unit.get_mut(krate).set(gimli::DW_AT_name, Attr::String(b"app".to_vec()));
    let limit = Address::new(BASE + 0x300);
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(limit.value()));
    let id = variable(unit, krate, gimli::DW_TAG_variable, Attr::String(b"LIMIT".to_vec()), byte);
    unit.get_mut(id).set(gimli::DW_AT_location, Attr::Exprloc(location));

    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session.write_memory(limit, &[42]).expect("store the static");
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");

    // Threads, selection, registers, memory, images.
    assert_eq!(controller.threads().expect("threads"), (vec![THREAD], Some(THREAD)));
    controller.select_thread(THREAD).expect("select thread");
    assert!(matches!(
        controller.select_thread(ThreadId::new(99)),
        Err(DebuggerError::ThreadNotFound(99))
    ));
    assert_eq!(controller.registers().expect("registers").pc, Address::new(PC));
    assert_eq!(controller.read_memory(limit, 1).expect("memory"), vec![42]);
    let images = controller.images().expect("images");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].load_address, Address::new(BASE));

    // Frames.
    let (frames, selected) = controller.backtrace(8).expect("backtrace");
    assert_eq!(selected, 0);
    assert_eq!(frames[0].pc, Address::new(PC));
    assert_eq!(controller.select_frame(0).expect("select frame").pc, Address::new(PC));
    assert!(matches!(
        controller.select_frame(99),
        Err(DebuggerError::FrameNotFound { index: 99, count: 1 })
    ));
    assert_eq!(controller.selected_frame().expect("selected frame").index, 0);
    let status = controller.status().expect("status");
    assert_eq!((status.selected_thread, status.selected_frame), (Some(THREAD), 0));

    // Values.
    let locals = controller.locals().expect("locals");
    assert_eq!(locals.len(), 1);
    assert_eq!(
        (
            locals[0].name.as_str(),
            locals[0].type_name.as_deref(),
            locals[0].text.as_str()
        ),
        ("x", Some("u8"), "7")
    );
    assert_eq!(locals[0].origin, ValueOrigin::Local { address: None });
    let globals = controller.globals(None).expect("globals");
    assert_eq!(globals.len(), 1);
    assert_eq!((globals[0].name.as_str(), globals[0].text.as_str()), ("app::LIMIT", "42"));
    let static_origin = ValueOrigin::Static {
        address: Some(limit),
        file_address: limit.value(),
        name: "app::LIMIT".to_owned(),
    };
    assert_eq!(globals[0].origin, static_origin);
    assert_eq!(controller.globals(Some("nothing".to_owned())).expect("globals"), Vec::new());
    let evaluate = |text: &str| controller.evaluate(Path::parse(text).expect("path")).expect("evaluate");
    let local = ValueOrigin::Local { address: None };
    assert!(matches!(evaluate("x"), Evaluation::Value(value) if value.text == "7" && value.origin == local));
    assert!(matches!(
        evaluate("LIMIT"),
        Evaluation::Value(value) if value.name == "app::LIMIT" && value.text == "42"
            && value.origin == static_origin
    ));
    assert_eq!(evaluate("missing"), Evaluation::NotFound);
    assert!(matches!(evaluate("x.field"), Evaluation::Invalid(_)));

    // Breakpoints.
    let site = Address::new(BASE + 0x110);
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(site))
        .expect("set breakpoint");
    assert_eq!(breakpoint.sites[0].address, site);
    assert_eq!(breakpoint.sites[0].position.function.as_deref(), Some("function"));
    let spare = controller
        .set_breakpoint(BreakpointLocation::Address(site + 4))
        .expect("set breakpoint");
    controller.disable_breakpoint(spare.id).expect("disable");
    assert!(!controller.breakpoints().expect("list")[1].enabled);
    controller.enable_breakpoint(spare.id).expect("enable");
    assert!(controller.breakpoints().expect("list")[1].enabled);
    controller.delete_breakpoint(spare.id).expect("delete");
    assert!(matches!(
        controller.delete_breakpoint(spare.id),
        Err(DebuggerError::BreakpointIdNotFound(_))
    ));
    assert_eq!(controller.breakpoints().expect("list"), vec![breakpoint.clone()]);

    // Stop details: a single step, then a hit of the breakpoint.
    let step = StopEvent::SingleStep { thread: THREAD };
    let details = controller.stop_details(step).expect("details");
    assert_eq!(details.pc, Some(Address::new(PC)));
    assert_eq!(details.position.function.as_deref(), Some("function"));
    assert_eq!(details.breakpoint, None);
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: site,
    };
    mock.script(MockStop::new(hit.clone()).set_pc(THREAD, site));
    controller.resume(ResumeMode::Continue).expect("resume");
    let timeout = Some(EVENT_TIMEOUT);
    let continued = controller.next_event(timeout);
    assert!(matches!(continued, Ok(Some(ControllerEvent::Continued { .. }))));
    assert!(matches!(controller.next_event(timeout), Ok(Some(ControllerEvent::Stopped(event))) if event == hit));
    let details = controller.stop_details(hit.clone()).expect("details");
    assert_eq!(details.breakpoint.map(|hit| hit.id), Some(breakpoint.id));
    assert_eq!(details.position, breakpoint.sites[0].position);
    assert_eq!(controller.status().expect("status").last_stop, Some(hit));
    assert_eq!(controller.breakpoints().expect("list")[0].hit_count, 1);
}

/// Issue #1452: the notices about the process, a stop and a frame's variables are answered
/// where their message is read, and are empty without a warning. An exit has none.
#[test]
fn notices_are_answered_with_the_message_they_go_with()
{
    use ferros_controller::{Notice, NoticeCode, NoticePlace};

    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("start");
    let step = || StopEvent::SingleStep { thread: THREAD };
    assert_eq!(controller.process_notices().expect("process"), []);
    assert_eq!(controller.stop_details(step()).expect("details").notices, []);
    assert_eq!(controller.frame_notices(THREAD, 0).expect("frame"), []);

    let compiler = Notice::new(NoticeCode::UnverifiedCompiler, "newer compiler");
    let stale = Notice::new(NoticeCode::SourceStale, "source changed");
    let no_info = Notice::new(NoticeCode::NoVariableInfo, "no variable information");
    for (place, notice) in [
        (NoticePlace::Process, &compiler),
        (NoticePlace::Stop, &stale),
        (NoticePlace::Frame, &no_info),
    ] {
        controller.add_notice(place, notice.clone()).expect("add");
    }
    assert_eq!(controller.process_notices().expect("process"), [compiler]);
    assert_eq!(controller.stop_details(step()).expect("details").notices, [stale]);
    let read = controller.frame_notices_stamped(THREAD, 0).expect("frame");
    assert_eq!(read.value, [no_info]);
    assert_eq!(read.stop_generation, controller.status().expect("status").stop_generation);
    let exit = controller.stop_details(StopEvent::Exited { code: 0 }).expect("details");
    assert_eq!(exit.notices, []);
}

/// Issue #662: scheduler locking is set through the controller and reaches the session,
/// and a format override is refused on a request that renders no values.
#[test]
fn scheduler_locking_and_format_overrides_are_served()
{
    use ferros_controller::{FormatOptions, Response, StepFilter};

    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    assert!(!controller.scheduler_locking().expect("locking"));
    controller.set_scheduler_locking(true).expect("lock");
    assert!(controller.scheduler_locking().expect("locking"));
    assert!(controller.with_session(|session| session.scheduler_locking()).expect("task"));
    assert_eq!(
        controller.step_filter().expect("filter"),
        StepFilter::Std,
        "std by default (#782)"
    );
    controller.set_step_filter(StepFilter::Off).expect("enter std");
    assert_eq!(
        controller.with_session(|session| session.step_filter()).expect("task"),
        StepFilter::Off
    );
    let refused = controller.request(Request::WithFormat {
        format: FormatOptions::default(),
        request: Box::new(Request::Status),
    });
    assert!(matches!(refused, Err(DebuggerError::InvalidArgument(_))), "{refused:?}");
    // A wrapped request that renders values is served as itself (here: no process yet).
    let locals = controller.request(Request::WithFormat {
        format: FormatOptions::default(),
        request: Box::new(Request::Locals),
    });
    assert!(matches!(locals, Err(DebuggerError::NotAttached)), "{locals:?}");
    assert!(matches!(
        controller.request(Request::SchedulerLocking),
        Ok(Response::SchedulerLocking(true))
    ));
}

/// Issue #454: a formal parameter is reported as an argument and a local as a local,
/// and a value in memory carries its runtime address (a register-resident one has none).
#[test]
fn frame_values_report_their_scope_and_address()
{
    use ferros_controller::{Evaluation, ValueOrigin};
    use ferros_core::types::Address;
    use ferros_core::values::Path;
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, Expression};

    use crate::backend_mock::values::{BASE, dwarf_function, local, register_location, session_with, variable};

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let count = Address::new(BASE + 0x310);
    let mut in_memory = Expression::new();
    in_memory.op_addr(DwarfAddress::Constant(count.value()));
    let argument = variable(
        unit,
        function,
        gimli::DW_TAG_formal_parameter,
        Attr::String(b"count".to_vec()),
        byte,
    );
    unit.get_mut(argument).set(gimli::DW_AT_location, Attr::Exprloc(in_memory));
    local(unit, function, "x", byte, register_location());
    let total = Address::new(BASE + 0x318);
    let mut total_location = Expression::new();
    total_location.op_addr(DwarfAddress::Constant(total.value()));
    local(unit, function, "total", byte, total_location);

    let (mut session, _mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session.write_memory(count, &[3]).expect("store the argument");
    session.write_memory(total, &[9]).expect("store the local");
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");

    let locals = controller.locals().expect("locals");
    let origins: Vec<_> = locals
        .iter()
        .map(|value| (value.name.as_str(), value.text.as_str(), value.origin.clone()))
        .collect();
    assert_eq!(
        origins,
        vec![
            ("count", "3", ValueOrigin::Argument { address: Some(count) }),
            ("x", "7", ValueOrigin::Local { address: None }),
            ("total", "9", ValueOrigin::Local { address: Some(total) }),
        ]
    );
    let evaluate = |text: &str| controller.evaluate(Path::parse(text).expect("path")).expect("evaluate");
    assert!(matches!(
        evaluate("count"),
        Evaluation::Value(value) if value.origin == ValueOrigin::Argument { address: Some(count) }
    ));
    assert!(matches!(
        evaluate("total"),
        Evaluation::Value(value) if value.origin == ValueOrigin::Local { address: Some(total) }
    ));
}

/// Issue #658: a value that cannot be read carries its reason in
/// [`RenderedValue::unavailable`](ferros_controller::RenderedValue::unavailable), so a
/// front end never parses the text; a readable value has none.
#[test]
fn unreadable_values_carry_their_reason()
{
    use gimli::write::{AttributeValue as Attr, Expression};

    use crate::backend_mock::values::{dwarf_function, local, session_with, variable};

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let mut constant = Expression::new();
    constant.op_constu(5);
    constant.op(gimli::DW_OP_stack_value);
    local(unit, function, "present", byte, constant);
    // No location at all: optimized out.
    variable(unit, function, gimli::DW_TAG_variable, Attr::String(b"gone".to_vec()), byte);

    let (session, _mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");
    let locals = controller.locals().expect("locals");
    let found: Vec<_> = locals
        .iter()
        .map(|value| (value.name.as_str(), value.text.as_str(), value.unavailable.as_deref()))
        .collect();
    assert_eq!(
        found,
        vec![
            ("present", "5", None),
            ("gone", "<unavailable: optimized out>", Some("optimized out")),
        ]
    );
}

/// Issue #988: `locals`, `globals` and `evaluate` render each value once, so a reference's
/// pointee is read from the target once per request, not once for the text and again for
/// the children.
#[test]
fn values_are_rendered_with_one_read_of_their_pointee()
{
    use ferros_controller::Evaluation;
    use ferros_core::types::Address;
    use ferros_core::values::Path;
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, Expression};

    use crate::backend_mock::values::{BASE, dwarf_function, local, session_with, variable};

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let reference = variable(
        unit,
        unit.root(),
        gimli::DW_TAG_pointer_type,
        Attr::String(b"&u8".to_vec()),
        byte,
    );
    let slot = Address::new(BASE + 0x320);
    let pointee = Address::new(BASE + 0x330);
    let mut in_memory = Expression::new();
    in_memory.op_addr(DwarfAddress::Constant(slot.value()));
    local(unit, function, "r", reference, in_memory);
    let global = Address::new(BASE + 0x340);
    let mut static_location = Expression::new();
    static_location.op_addr(DwarfAddress::Constant(global.value()));
    let id = variable(
        unit,
        unit.root(),
        gimli::DW_TAG_variable,
        Attr::String(b"REF".to_vec()),
        reference,
    );
    unit.get_mut(id).set(gimli::DW_AT_location, Attr::Exprloc(static_location));

    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session.write_memory(slot, &pointee.value().to_le_bytes()).expect("store r");
    session
        .write_memory(global, &pointee.value().to_le_bytes())
        .expect("store REF");
    session.write_memory(pointee, &[5]).expect("store the pointee");
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");
    let pointee_reads = || {
        mock.take_calls()
            .into_iter()
            .filter(|call| matches!(call, MockCall::ReadMemory { address, .. } if *address == pointee))
            .count()
    };
    pointee_reads();

    let locals = controller.locals().expect("locals");
    assert_eq!(locals.len(), 1);
    assert!(locals[0].text.ends_with("-> 5"), "{:?}", locals[0]);
    assert!(locals[0].children.is_some(), "{:?}", locals[0]);
    assert_eq!(pointee_reads(), 1, "locals reads r's pointee once");

    // `r` has a fixed address, so it is listed as a static too.
    let globals = controller.globals(Some("REF".to_owned())).expect("globals");
    assert_eq!(globals.len(), 1);
    assert!(globals[0].text.ends_with("-> 5"), "{:?}", globals[0]);
    assert!(globals[0].children.is_some(), "{:?}", globals[0]);
    assert_eq!(pointee_reads(), 1, "globals reads REF's pointee once");

    for path in ["r", "REF"] {
        let Evaluation::Value(value) = controller.evaluate(Path::parse(path).expect("path")).expect("evaluate") else {
            panic!("{path} evaluates");
        };
        assert!(value.text.ends_with("-> 5"), "{value:?}");
        assert!(value.children.is_some(), "{value:?}");
        assert_eq!(pointee_reads(), 1, "evaluate {path} reads its pointee once");
    }
}

/// A [`StdioCapture`] over in-memory readers: the program's "output" is whatever the
/// readers hold, and the spec the backend sees names a fake path per stream.
struct MemoryCapture
{
    stdout: &'static [u8],
    stderr: &'static [u8],
}

impl StdioCapture for MemoryCapture
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: StdioSpec::Path("/capture/stdout".into()),
                reader: Box::new(std::io::Cursor::new(self.stdout)),
                probe: None,
            },
            stderr: CapturedStream {
                spec: StdioSpec::Path("/capture/stderr".into()),
                reader: Box::new(std::io::Cursor::new(self.stderr)),
                probe: None,
            },
            stdin: None,
            launch_guard: Box::new(()),
            handoff: None,
        })
    }
}

/// A capturing controller launches with the capture's specs and publishes what the
/// readers hold as `Output` events, all before `Exited` (issue #453).
#[test]
fn captured_output_is_published_before_exited()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new().wait_slice(Duration::from_millis(5)),
        Box::new(MemoryCapture {
            stdout: b"to stdout\n",
            stderr: b"to stderr\n",
        }),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");
    let spec = mock
        .calls()
        .into_iter()
        .find_map(|call| match call {
            MockCall::Launch(spec) => Some(spec),
            _ => None,
        })
        .expect("a launch");
    assert_eq!(spec.stdout, StdioSpec::Path("/capture/stdout".into()));
    assert_eq!(spec.stderr, StdioSpec::Path("/capture/stderr".into()));

    controller.resume(ResumeMode::Continue).expect("resume");
    let mut outputs = Vec::new();
    loop {
        match next(&controller) {
            ControllerEvent::Output(output) => outputs.push(output),
            ControllerEvent::Continued { .. } => {}
            ControllerEvent::Exited(StopEvent::Exited { code: 0 }) => break,
            other => panic!("unexpected event {other:?}"),
        }
    }
    outputs.sort_by_key(|output| output.stream.as_str());
    assert_eq!(
        outputs,
        vec![
            Output {
                stream: OutputStream::Stderr,
                text: "to stderr\n".to_owned()
            },
            Output {
                stream: OutputStream::Stdout,
                text: "to stdout\n".to_owned()
            },
        ]
    );
}

/// An attached process is never captured: the capture is not asked for endpoints.
#[test]
fn an_attached_process_is_not_captured()
{
    struct Refuse;
    impl StdioCapture for Refuse
    {
        fn open(&mut self) -> std::io::Result<CaptureEndpoints>
        {
            Err(std::io::Error::other("an attach asked for capture endpoints"))
        }
    }
    let mock = mock();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(session, ControllerOptions::default(), Box::new(Refuse)).expect("spawn");
    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
}

/// A reader that blocks until its sender sends or drops, as a stream a running program
/// still holds open does.
struct Held(std::sync::mpsc::Receiver<Vec<u8>>);

impl std::io::Read for Held
{
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
    {
        match self.0.recv() {
            Ok(bytes) => {
                buffer[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            Err(_) => Ok(0),
        }
    }
}

/// The first launch's streams stay open (the detached program keeps them); later
/// launches get readers that end at once.
struct DetachedThenFresh
{
    first: Option<(Held, Held)>,
}

impl StdioCapture for DetachedThenFresh
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        let (stdout, stderr): (Box<dyn std::io::Read + Send>, Box<dyn std::io::Read + Send>) = match self.first.take() {
            Some((stdout, stderr)) => (Box::new(stdout), Box::new(stderr)),
            None => (Box::new(std::io::empty()), Box::new(std::io::empty())),
        };
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: StdioSpec::Path("/capture/stdout".into()),
                reader: stdout,
                probe: None,
            },
            stderr: CapturedStream {
                spec: StdioSpec::Path("/capture/stderr".into()),
                reader: stderr,
                probe: None,
            },
            stdin: None,
            launch_guard: Box::new(()),
            handoff: None,
        })
    }
}

/// Detaching a captured launch abandons its readers: a new launch does not wait for the
/// detached program's still-open streams, and what that program writes afterwards is not
/// published (issue #453 review).
#[test]
fn a_detached_launch_neither_delays_the_next_nor_publishes_its_output()
{
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (_stderr_tx, stderr_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mock = mock();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::default(),
        Box::new(DetachedThenFresh {
            first: Some((Held(stdout_rx), Held(stderr_rx))),
        }),
    )
    .expect("spawn");
    controller.start(launch()).expect("first launch");
    controller.detach().expect("detach the launched program");

    let started = std::time::Instant::now();
    controller.start(launch()).expect("second launch");
    assert!(
        started.elapsed() < ferros_controller::OUTPUT_DRAIN_TIMEOUT,
        "the second launch waited {:?} for the detached program's streams",
        started.elapsed()
    );

    stdout_tx.send(b"from the detached program\n".to_vec()).expect("write");
    std::thread::sleep(Duration::from_millis(100));
    let late: Vec<_> = controller
        .drain_events()
        .into_iter()
        .filter(|event| matches!(event, ControllerEvent::Output(_)))
        .collect();
    assert!(late.is_empty(), "a detached program's output was published: {late:?}");
}

/// Output events among `events`, as text.
fn output_texts(events: &[ControllerEvent]) -> Vec<&str>
{
    events
        .iter()
        .filter_map(|event| match event {
            ControllerEvent::Output(output) => Some(output.text.as_str()),
            _ => None,
        })
        .collect()
}

/// A stream an ended program left open past the drain timeout (a descendant holds it)
/// is still published after `Exited`, but not once the next launch starts: its output
/// must not mix with the new program's (quality pass 2026-12-04, finding 4).
#[test]
fn output_of_a_stream_left_open_stops_at_the_next_launch()
{
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (_stderr_tx, stderr_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .output_drain_timeout(Duration::from_millis(50)),
        Box::new(DetachedThenFresh {
            first: Some((Held(stdout_rx), Held(stderr_rx))),
        }),
    )
    .expect("spawn");
    controller.start(launch()).expect("first launch");
    controller.resume(ResumeMode::Continue).expect("resume");
    loop {
        match next(&controller) {
            ControllerEvent::Exited(_) => break,
            ControllerEvent::Continued { .. } => {}
            other => panic!("unexpected event {other:?}"),
        }
    }

    // Until the next start, the open stream is still the ended program's output.
    stdout_tx.send(b"late\n".to_vec()).expect("write");
    match next(&controller) {
        ControllerEvent::Output(output) => assert_eq!(output.text, "late\n"),
        other => panic!("expected the late output, got {other:?}"),
    }

    controller.start(launch()).expect("second launch");
    stdout_tx.send(b"stale\n".to_vec()).expect("write");
    std::thread::sleep(Duration::from_millis(100));
    let events = controller.drain_events();
    assert!(
        output_texts(&events).is_empty(),
        "the first program's stream was published into the second launch: {events:?}"
    );
}

/// `Duration::MAX` as the wait slice or the output drain timeout means "no limit"; it
/// does not panic the worker when added to now (quality pass 2026-12-04, finding 5).
/// A held scripted stop makes one slice find nothing, the stop settles the captured
/// streams, and the exit drains them.
#[test]
fn a_maximal_wait_slice_and_drain_timeout_do_not_panic_the_worker()
{
    let mock = mock();
    mock.hold_scripted_stops(1);
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (stdout, stderr) = (ProbedPipe::default(), ProbedPipe::default());
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::MAX)
            .output_drain_timeout(Duration::MAX),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");
    stdout.write(b"before the stop\n");
    controller.resume(ResumeMode::Continue).expect("resume");
    let (out, _, stop) = output_until_stop(&controller, EVENT_TIMEOUT);
    assert!(
        matches!(stop, ControllerEvent::Stopped(StopEvent::Interrupted { .. })),
        "{stop:?}"
    );
    assert_eq!(out, "before the stop\n");

    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume to exit");
    let (_, _, exit) = output_until_stop(&controller, EVENT_TIMEOUT);
    assert!(
        matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
        "{exit:?}"
    );
}

/// An in-memory stream with a [`StreamProbe`]: what a test writes stays unread until the
/// probe is first asked how much is unread, as if the reader thread were behind. A stop
/// published without settling the stream therefore comes before all of its output.
#[derive(Clone, Default)]
struct ProbedPipe(std::sync::Arc<(std::sync::Mutex<PipeState>, std::sync::Condvar)>);

#[derive(Default)]
struct PipeState
{
    bytes: std::collections::VecDeque<u8>,
    /// The probe was asked `unread`: the reader may go on.
    released: bool,
    /// Every writer closed: end of file once `bytes` is empty.
    closed: bool,
}

impl ProbedPipe
{
    fn change(&self, change: impl FnOnce(&mut PipeState))
    {
        change(&mut self.0.0.lock().expect("pipe lock"));
        self.0.1.notify_all();
    }

    fn write(&self, bytes: &[u8])
    {
        self.change(|state| state.bytes.extend(bytes));
    }

    fn close(&self)
    {
        self.change(|state| state.closed = true);
    }

    fn wait_empty(&self)
    {
        self.when(|state| state.bytes.is_empty(), |_| {});
    }

    /// Wait until `ready` holds for the state, then run `then` on it.
    fn when<T>(&self, ready: impl Fn(&PipeState) -> bool, then: impl FnOnce(&mut PipeState) -> T) -> T
    {
        let (lock, changed) = &*self.0;
        let mut state = changed
            .wait_while(lock.lock().expect("pipe lock"), |state| !ready(state))
            .expect("pipe lock");
        then(&mut state)
    }

    fn stream(&self, path: &str) -> CapturedStream
    {
        CapturedStream {
            spec: StdioSpec::Path(path.into()),
            reader: Box::new(self.clone()),
            probe: Some(Box::new(self.clone())),
        }
    }
}

impl std::io::Read for ProbedPipe
{
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
    {
        let n = self.when(
            |state| !state.bytes.is_empty() || state.closed,
            |state| {
                let len = buffer.len().min(state.bytes.len());
                for (slot, byte) in buffer.iter_mut().zip(state.bytes.drain(..len)) {
                    *slot = byte;
                }
                len
            },
        );
        self.0.1.notify_all();
        Ok(n)
    }
}

impl StreamProbe for ProbedPipe
{
    fn unread(&self) -> std::io::Result<usize>
    {
        let unread = self.0.0.lock().expect("pipe lock").bytes.len();
        self.change(|state| state.released = true);
        Ok(unread)
    }

    fn wait_readable(&self) -> std::io::Result<()>
    {
        self.when(|state| (state.released && !state.bytes.is_empty()) || state.closed, |_| ());
        Ok(())
    }
}

/// A capture whose single launch gets the two pipes.
struct PipeCapture(Option<(ProbedPipe, ProbedPipe)>);

impl StdioCapture for PipeCapture
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        let (stdout, stderr) = self.0.take().expect("one launch");
        Ok(CaptureEndpoints {
            stdout: stdout.stream("/capture/stdout"),
            stderr: stderr.stream("/capture/stderr"),
            stdin: None,
            launch_guard: Box::new(()),
            handoff: None,
        })
    }
}

/// A capturing controller over two [`ProbedPipe`]s with `drain` as its output timeout.
fn spawn_piped(mock: &MockBackend, drain: Duration) -> (Controller, ProbedPipe, ProbedPipe)
{
    let (stdout, stderr) = (ProbedPipe::default(), ProbedPipe::default());
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .output_drain_timeout(drain),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    (controller, stdout, stderr)
}

/// Output events up to the first stop or exit, and that event; `Continued` is skipped.
fn output_until_stop(controller: &Controller, timeout: Duration) -> (String, String, ControllerEvent)
{
    let (mut stdout, mut stderr) = (String::new(), String::new());
    loop {
        match controller.next_event(Some(timeout)).expect("controller alive") {
            Some(ControllerEvent::Output(output)) => match output.stream {
                OutputStream::Stdout => stdout.push_str(&output.text),
                OutputStream::Stderr => stderr.push_str(&output.text),
            },
            Some(ControllerEvent::Continued { .. }) => {}
            Some(event) => return (stdout, stderr, event),
            None => panic!("no stop within {timeout:?}"),
        }
    }
}

/// Before `Stopped`, the worker settles every probed stream: everything written before
/// the stop (several reads' worth here) is published first (issue #453 follow-up). The
/// pipe hands nothing to its reader until the probe is consulted, so a stop published
/// without the settle would come before all of it.
#[test]
fn output_written_before_a_stop_is_published_before_stopped()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (controller, stdout, stderr) = spawn_piped(&mock, Duration::from_secs(5));
    controller.start(launch()).expect("launch");

    let burst = "z".repeat(20_000);
    stdout.write(burst.as_bytes());
    stderr.write(b"to stderr\n");
    controller.resume(ResumeMode::Continue).expect("resume");
    let (out, err, stop) = output_until_stop(&controller, EVENT_TIMEOUT);
    assert!(
        matches!(
            stop,
            ControllerEvent::Stopped(StopEvent::Interrupted { thread: Some(THREAD) })
        ),
        "{stop:?}"
    );
    assert!(out == burst, "stdout before Stopped: {} of {} bytes", out.len(), burst.len());
    assert_eq!(err, "to stderr\n");

    stdout.write(b"after\n");
    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume to exit");
    let (out, err, exit) = output_until_stop(&controller, EVENT_TIMEOUT);
    assert!(
        matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
        "{exit:?}"
    );
    assert_eq!(out, "after\n");
    assert_eq!(err, "");
}

/// A stop with nothing unread, or with only an incomplete UTF-8 character held by the
/// reader, is published at once: the settle does not wait for the drain timeout. The
/// timeout here is long, so a wait for it would show.
#[test]
fn a_stop_with_nothing_left_to_publish_is_not_delayed()
{
    let drain = Duration::from_secs(30);
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    let (controller, stdout, stderr) = spawn_piped(&mock, drain);
    controller.start(launch()).expect("launch");
    let prompt = Duration::from_secs(5);

    let started = std::time::Instant::now();
    controller.resume(ResumeMode::Continue).expect("resume");
    let (out, err, stop) = output_until_stop(&controller, drain);
    assert!(matches!(stop, ControllerEvent::Stopped(_)), "{stop:?}");
    assert!(started.elapsed() < prompt, "an empty stop waited {:?}", started.elapsed());
    assert_eq!((out.as_str(), err.as_str()), ("", ""));

    // "a" and the first byte of a snowman: the reader publishes "a" and holds the byte.
    let snowman = "\u{2603}".as_bytes();
    stdout.write(&[b"a".as_slice(), &snowman[..1]].concat());
    let started = std::time::Instant::now();
    controller.resume(ResumeMode::Continue).expect("resume");
    let (out, _, stop) = output_until_stop(&controller, drain);
    assert!(matches!(stop, ControllerEvent::Stopped(_)), "{stop:?}");
    assert!(
        started.elapsed() < prompt,
        "a held partial character delayed the stop {:?}",
        started.elapsed()
    );
    assert_eq!(out, "a");

    // The rest of the character completes it.
    stdout.write(&snowman[1..]);
    stdout.close();
    stderr.close();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    controller.resume(ResumeMode::Continue).expect("resume to exit");
    let (out, _, exit) = output_until_stop(&controller, EVENT_TIMEOUT);
    assert!(matches!(exit, ControllerEvent::Exited(_)), "{exit:?}");
    assert_eq!(out, "\u{2603}");
}

/// `ControllerOptions::output_drain_timeout` bounds the wait before `Exited` for a stream
/// that never reaches end of file (a descendant keeps it open).
#[test]
fn the_configured_drain_timeout_bounds_the_exit_drain()
{
    let drain = Duration::from_millis(100);
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    // Neither pipe is ever closed.
    let (controller, _stdout, _stderr) = spawn_piped(&mock, drain);
    controller.start(launch()).expect("launch");

    let started = std::time::Instant::now();
    controller.resume(ResumeMode::Continue).expect("resume");
    let (_, _, exit) = output_until_stop(&controller, EVENT_TIMEOUT);
    let waited = started.elapsed();
    assert!(matches!(exit, ControllerEvent::Exited(_)), "{exit:?}");
    assert!(waited >= drain, "Exited after {waited:?}, before the drain timeout");
    assert!(
        waited < ferros_controller::OUTPUT_DRAIN_TIMEOUT,
        "Exited after {waited:?}: the configured {drain:?} was not used"
    );
}

/// Wait until the controller's `running` flag clears without reading from its event queue.
fn wait_until_idle(controller: &Controller)
{
    let deadline = std::time::Instant::now() + EVENT_TIMEOUT;
    while controller.status().expect("status").running {
        assert!(std::time::Instant::now() < deadline, "controller stayed running");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// With an unread event receiver, a chatty target keeps queued output bytes bounded by
/// `DEFAULT_MAX_QUEUED_OUTPUT_BYTES` and never drops or reorders `Stopped`/`Exited`
/// events (issue #466).
#[test]
fn unread_output_is_bounded_and_never_drops_or_reorders_stops()
{
    let mock = mock();
    let first_stop = StopEvent::Signal {
        signal: 5,
        thread: THREAD,
    };
    let second_stop = StopEvent::SingleStep { thread: THREAD };
    let exit_stop = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(first_stop.clone()));
    mock.script(MockStop::new(second_stop.clone()));
    mock.script(MockStop::new(exit_stop.clone()));

    let (controller, stdout, stderr) = spawn_piped(&mock, ferros_controller::OUTPUT_DRAIN_TIMEOUT);
    controller.start(launch()).expect("launch");

    let chunk = vec![b'a'; 700 * 1024];
    stdout.write(&chunk);
    controller.resume(ResumeMode::Continue).expect("resume 1");
    wait_until_idle(&controller);

    stdout.write(&chunk);
    controller.resume(ResumeMode::StepInstruction(THREAD)).expect("resume 2");
    wait_until_idle(&controller);

    stdout.write(&chunk);
    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume 3");
    wait_until_idle(&controller);

    let total_written = (chunk.len() * 3) as u64;
    let events = controller.drain_events();
    let queued_bytes: usize = events
        .iter()
        .filter_map(|event| match event {
            ControllerEvent::Output(output) => Some(output.text.len()),
            _ => None,
        })
        .sum();
    assert!(
        queued_bytes <= ferros_controller::DEFAULT_MAX_QUEUED_OUTPUT_BYTES,
        "queued output {queued_bytes} exceeded default bound {}",
        ferros_controller::DEFAULT_MAX_QUEUED_OUTPUT_BYTES
    );
    assert!(queued_bytes > 0, "expected some recent output to remain queued");
    let dropped = controller.dropped_output_bytes();
    assert!(dropped > 0, "expected excess unread output to be dropped");
    assert_eq!(queued_bytes as u64 + dropped, total_written);

    let lifecycle: Vec<_> = events
        .into_iter()
        .filter(|event| !matches!(event, ControllerEvent::Output(_) | ControllerEvent::OutputDropped { .. }))
        .collect();
    assert_eq!(
        lifecycle.len(),
        6,
        "expected 3 Continued + 2 Stopped + 1 Exited, got {lifecycle:?}"
    );
    assert!(matches!(&lifecycle[0], ControllerEvent::Continued { .. }));
    assert!(matches!(&lifecycle[1], ControllerEvent::Stopped(stop) if stop == &first_stop));
    assert!(matches!(&lifecycle[2], ControllerEvent::Continued { .. }));
    assert!(matches!(&lifecycle[3], ControllerEvent::Stopped(stop) if stop == &second_stop));
    assert!(matches!(&lifecycle[4], ControllerEvent::Continued { .. }));
    assert!(matches!(&lifecycle[5], ControllerEvent::Exited(stop) if stop == &exit_stop));
}

/// A small `max_queued_output_bytes` bound drops oldest output (including trimming a
/// single oversized chunk at a UTF-8 boundary) while preserving the newest tail and all
/// lifecycle events.
#[test]
fn bounded_output_keeps_newest_tail_and_valid_utf8_across_stops()
{
    let mock = mock();
    let exit_event = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    mock.script(MockStop::new(exit_event.clone()));

    let stdout = ProbedPipe::default();
    let stderr = ProbedPipe::default();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .max_queued_output_bytes(ferros_controller::OUTPUT_EVENT_OVERHEAD + 16),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");

    let first = "0123456789abcdef";
    let second = "🦀🦀🦀🦀TAIL";
    stdout.write(first.as_bytes());
    controller.resume(ResumeMode::Continue).expect("resume 1");
    wait_until_idle(&controller);

    stdout.write(second.as_bytes());
    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume 2");
    wait_until_idle(&controller);

    let events = controller.drain_events();
    let mut collected = String::new();
    let mut lifecycle = Vec::new();
    for event in events {
        match event {
            ControllerEvent::Output(output) => collected.push_str(&output.text),
            ControllerEvent::OutputDropped { .. } => {}
            other => lifecycle.push(other),
        }
    }
    assert!(collected.len() <= 16, "queued {} bytes > 16: {collected:?}", collected.len());
    assert!(collected.ends_with("TAIL"), "expected newest tail, got {collected:?}");
    assert_eq!(
        collected.len() as u64 + controller.dropped_output_bytes(),
        (first.len() + second.len()) as u64
    );
    assert_eq!(lifecycle.len(), 4, "got {lifecycle:?}");
    assert!(matches!(&lifecycle[0], ControllerEvent::Continued { .. }));
    assert!(matches!(
        &lifecycle[1],
        ControllerEvent::Stopped(StopEvent::Interrupted { thread: Some(THREAD) })
    ));
    assert!(matches!(&lifecycle[2], ControllerEvent::Continued { .. }));
    assert!(matches!(&lifecycle[3], ControllerEvent::Exited(stop) if stop == &exit_event));
}

/// Trimming a single oversized chunk whose cut point lands inside a multi-byte UTF-8
/// character advances to the next char boundary, keeps valid UTF-8, and records the
/// dropped prefix in an `OutputDropped` marker.
#[test]
fn bounded_output_trims_inside_multibyte_char_to_valid_utf8()
{
    let mock = mock();
    let exit_event = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(exit_event.clone()));

    let stdout = ProbedPipe::default();
    let stderr = ProbedPipe::default();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .max_queued_output_bytes(ferros_controller::OUTPUT_EVENT_OVERHEAD + 16),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");

    // 10 ASCII + 4-byte crab + 14 ASCII = 28 bytes. With max text = 16, cut point is 12,
    // which lands inside the crab (bytes 10..14) and must advance to 14.
    let payload = "0123456789🦀0123456789abcd";
    stdout.write(payload.as_bytes());
    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume");
    wait_until_idle(&controller);

    let events = controller.drain_events();
    assert_eq!(events.len(), 4, "got {events:?}");
    let drop_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::OutputDropped { bytes: 14 }))
        .unwrap_or_else(|| panic!("missing OutputDropped(14) in {events:?}"));
    let out_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::Output(output) if output.text == "0123456789abcd"))
        .unwrap_or_else(|| panic!("missing trimmed Output in {events:?}"));
    let exit_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::Exited(stop) if stop == &exit_event))
        .unwrap_or_else(|| panic!("missing Exited in {events:?}"));
    assert!(drop_pos < out_pos && out_pos < exit_pos, "unexpected order: {events:?}");
    assert_eq!(controller.dropped_output_bytes(), 14);
}

/// Many small writes to the same stream are coalesced into far fewer `Output` events.
#[test]
fn bounded_output_coalesces_many_small_writes_on_same_stream()
{
    let mock = mock();
    let exit_event = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(exit_event));

    let (controller, stdout, stderr) = spawn_piped(&mock, ferros_controller::OUTPUT_DRAIN_TIMEOUT);
    controller.start(launch()).expect("launch");
    stdout.change(|state| state.released = true);

    controller.resume(ResumeMode::Continue).expect("resume");
    for _ in 0..50 {
        stdout.write(b"x");
        stdout.wait_empty();
    }
    stdout.close();
    stderr.close();
    wait_until_idle(&controller);

    let events = controller.drain_events();
    let output_events: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ControllerEvent::Output(output) => Some(output),
            _ => None,
        })
        .collect();
    assert!(
        output_events.len() < 5,
        "expected coalesced Output events, got {} events",
        output_events.len()
    );
    let combined: String = output_events.iter().map(|output| output.text.as_str()).collect();
    assert_eq!(combined, "x".repeat(50));
}

/// When queued output ahead of a `Stopped` is evicted by later output, an `OutputDropped`
/// marker sits in its place before that `Stopped`.
#[test]
fn bounded_output_places_drop_marker_before_affected_stop()
{
    let mock = mock();
    let exit_stop = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    mock.script(MockStop::new(exit_stop.clone()));

    let stdout = ProbedPipe::default();
    let stderr = ProbedPipe::default();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .max_queued_output_bytes(ferros_controller::OUTPUT_EVENT_OVERHEAD + 16),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");

    stdout.write(b"0123456789abcdef");
    controller.resume(ResumeMode::Continue).expect("resume 1");
    wait_until_idle(&controller);

    stdout.write(b"ghijklmnopqrstuv");
    stdout.close();
    stderr.close();
    controller.resume(ResumeMode::Continue).expect("resume 2");
    wait_until_idle(&controller);

    let events = controller.drain_events();
    assert_eq!(events.len(), 6, "got {events:?}");
    let drop_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::OutputDropped { bytes: 16 }))
        .unwrap_or_else(|| panic!("missing OutputDropped(16) in {events:?}"));
    let stop_pos = events
        .iter()
        .position(|event| {
            matches!(
                event,
                ControllerEvent::Stopped(StopEvent::Interrupted { thread: Some(THREAD) })
            )
        })
        .unwrap_or_else(|| panic!("missing first Stopped in {events:?}"));
    let out_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::Output(output) if output.text == "ghijklmnopqrstuv"))
        .unwrap_or_else(|| panic!("missing second Output in {events:?}"));
    let exit_pos = events
        .iter()
        .position(|event| matches!(event, ControllerEvent::Exited(stop) if stop == &exit_stop))
        .unwrap_or_else(|| panic!("missing Exited in {events:?}"));
    assert!(
        drop_pos < stop_pos && stop_pos < out_pos && out_pos < exit_pos,
        "unexpected order: {events:?}"
    );
}

/// Alternating tiny chunks between stdout and stderr cannot coalesce, so per-event
/// overhead keeps total queued event memory within `max_queued_output_bytes`.
#[test]
fn bounded_output_alternating_tiny_chunks_stay_within_memory_bound()
{
    let mock = mock();
    let exit_stop = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(exit_stop));

    let cap = 512;
    let stdout = ProbedPipe::default();
    let stderr = ProbedPipe::default();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .max_queued_output_bytes(cap),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");
    stdout.change(|state| state.released = true);
    stderr.change(|state| state.released = true);

    controller.resume(ResumeMode::Continue).expect("resume");
    for _ in 0..25 {
        stdout.write(b"o");
        stdout.wait_empty();
        stderr.write(b"e");
        stderr.wait_empty();
    }
    stdout.close();
    stderr.close();
    wait_until_idle(&controller);

    let events = controller.drain_events();
    let mut queued_events = 0usize;
    let mut queued_text_bytes = 0usize;
    for event in &events {
        if let ControllerEvent::Output(output) = event {
            queued_events += 1;
            queued_text_bytes += output.text.len();
        }
    }
    let approx_memory = queued_events * ferros_controller::OUTPUT_EVENT_OVERHEAD + queued_text_bytes;
    assert!(approx_memory <= cap, "approximate memory {approx_memory} exceeded cap {cap}");
    assert!(
        queued_events < 50,
        "expected old alternating events to be evicted, got {queued_events}"
    );
    assert!(controller.dropped_output_bytes() > 0);
    assert_eq!(queued_text_bytes as u64 + controller.dropped_output_bytes(), 50);
}

/// Evicting many alternating tiny chunks merges adjacent `OutputDropped` markers so the
/// queue holds a small bounded number of markers whose `bytes` sum equals
/// `dropped_output_bytes()`.
#[test]
fn bounded_output_merges_adjacent_drop_markers()
{
    let mock = mock();
    let exit_stop = StopEvent::Exited { code: 0 };
    mock.script(MockStop::new(exit_stop));

    let cap = 512;
    let stdout = ProbedPipe::default();
    let stderr = ProbedPipe::default();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing(
        session,
        ControllerOptions::new()
            .wait_slice(Duration::from_millis(5))
            .max_queued_output_bytes(cap),
        Box::new(PipeCapture(Some((stdout.clone(), stderr.clone())))),
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");
    stdout.change(|state| state.released = true);
    stderr.change(|state| state.released = true);

    controller.resume(ResumeMode::Continue).expect("resume");
    for _ in 0..25 {
        stdout.write(b"o");
        stdout.wait_empty();
        stderr.write(b"e");
        stderr.wait_empty();
    }
    stdout.close();
    stderr.close();
    wait_until_idle(&controller);

    let events = controller.drain_events();
    let mut dropped_sum = 0u64;
    let mut markers_in_segment = 0usize;
    let mut max_markers_in_segment = 0usize;
    for event in &events {
        match event {
            ControllerEvent::OutputDropped { bytes } => {
                dropped_sum += *bytes;
                markers_in_segment += 1;
                max_markers_in_segment = max_markers_in_segment.max(markers_in_segment);
            }
            ControllerEvent::Output(_) => {}
            _ => {
                markers_in_segment = 0;
            }
        }
    }
    assert!(dropped_sum > 0, "expected evictions, got {events:?}");
    assert_eq!(dropped_sum, controller.dropped_output_bytes());
    assert!(
        max_markers_in_segment <= 2,
        "expected merged OutputDropped markers (<= 2 between lifecycle events), got {max_markers_in_segment} in {events:?}"
    );
}

/// A stamped read carries the stop it was served in: the status's generation while
/// stopped, a new one after the next stop; only inspection reads can be stamped.
#[test]
fn stamped_reads_name_the_stop_they_were_served_in()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    let entry = controller.status().expect("status").stop_generation;
    let registers = controller.thread_registers_stamped(THREAD).expect("registers");
    assert_eq!(registers.stop_generation, entry);
    assert_eq!(registers.value.pc, ferros_core::types::Address::new(0x1_0000_0000));
    let trace = controller.stack_trace_stamped(THREAD, 4).expect("trace");
    assert_eq!(trace.stop_generation, entry);

    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    assert!(matches!(next(&controller), ControllerEvent::Stopped(_)));
    let after = controller.thread_registers_stamped(THREAD).expect("registers");
    assert_ne!(after.stop_generation, entry, "a new stop");
    assert_eq!(after.stop_generation, controller.status().expect("status").stop_generation);

    let raw = controller
        .request(Request::Stamped(ferros_controller::ReadRequest::ThreadRegisters(THREAD)))
        .expect("raw stamped read");
    assert!(
        matches!(raw, ferros_controller::Response::Stamped(stamped) if stamped.stop_generation == after.stop_generation),
        "expected stamped registers for stop {}",
        after.stop_generation
    );
}

/// Killing or detaching ends the stop: its generation is not the one of the last stop.
#[test]
fn kill_and_detach_end_the_stop_generation()
{
    let mock = mock();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    let before = controller.status().expect("status").stop_generation;
    controller.kill().expect("kill");
    assert_ne!(controller.status().expect("status").stop_generation, before, "kill");

    controller.start(Target::Attach(ProcessId::new(4242))).expect("attach");
    let before = controller.status().expect("status").stop_generation;
    controller.detach().expect("detach");
    assert_ne!(controller.status().expect("status").stop_generation, before, "detach");
}

/// Issue #607: when an interrupt arrives mid-step while a breakpoint edit A is held in
/// `deferred`, A must still be applied before a subsequent edit B.
#[test]
fn held_step_edit_is_applied_before_an_edit_sent_after_a_mid_step_interrupt()
{
    use ferros_controller::Response;
    use ferros_core::BreakpointLocation;
    use ferros_core::types::Address;

    let site = Address::new(0x1_0000_0020);
    let mock = mock().with_region(Address::new(0x1_0000_0000), "r-x", vec![0; 0x80]);
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller =
        Controller::spawn(session, ControllerOptions::new().wait_slice(Duration::from_secs(30))).expect("spawn");
    controller.start(launch()).expect("launch");
    let bp = controller
        .set_breakpoint(BreakpointLocation::Address(site))
        .expect("set breakpoint");
    assert!(bp.enabled);

    // Start a step with no scripted stop so it stays running until interrupted.
    controller.resume(ResumeMode::StepOver).expect("step over");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));

    // Edit A is held in `deferred` while stepping. `status()` synchronizes with the
    // worker so A is guaranteed to be deferred before the interrupt is sent.
    let requester = controller.requester();
    let edit_a = requester.submit(Request::DisableBreakpoint(bp.id));
    assert!(controller.status().expect("status while stepping").running);

    // Interrupt mid-step, then send edit B (re-enable the same breakpoint).
    controller.interrupt().expect("interrupt mid-step");
    controller.enable_breakpoint(bp.id).expect("edit B after mid-step interrupt");

    assert!(matches!(
        edit_a.recv_timeout(EVENT_TIMEOUT).expect("edit A answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));

    // A (disable) must have been applied before B (enable), leaving the breakpoint enabled.
    let list = controller.breakpoints().expect("breakpoints");
    assert_eq!(list.len(), 1);
    assert!(
        list[0].enabled,
        "edit A (disable) was applied after edit B (enable), leaving the breakpoint disabled"
    );
}

/// Issue #607: when edit A, an interrupt, and edit B are all queued together during a
/// step, the worker still pops A from `deferred` before taking B from the inbox, so
/// `coalesce` applies B after A.
#[test]
fn held_step_edit_precedes_queued_edit_behind_mid_step_interrupt()
{
    use std::sync::mpsc;

    use ferros_controller::{Response, SessionTask};
    use ferros_core::BreakpointLocation;
    use ferros_core::types::Address;

    let site = Address::new(0x1_0000_0020);
    let mock = mock().with_region(Address::new(0x1_0000_0000), "r-x", vec![0; 0x80]);
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller =
        Controller::spawn(session, ControllerOptions::new().wait_slice(Duration::from_secs(30))).expect("spawn");
    controller.start(launch()).expect("launch");
    let bp = controller
        .set_breakpoint(BreakpointLocation::Address(site))
        .expect("set breakpoint");
    assert!(bp.enabled);

    controller.resume(ResumeMode::StepOver).expect("step over");
    assert!(matches!(
        next(&controller),
        ControllerEvent::Continued { thread: Some(THREAD) }
    ));

    // Hold the worker so edit A, interrupt, and edit B queue together in the inbox.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let blocker_req = controller.requester();
    let blocker = std::thread::spawn(move || {
        let _ = blocker_req.request(Request::WithSession(SessionTask::new(move |_| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        })));
    });
    entered_rx.recv_timeout(EVENT_TIMEOUT).expect("worker entered blocker");

    let requester = controller.requester();
    let edit_a = requester.submit(Request::DisableBreakpoint(bp.id));
    let interrupt = requester.submit(Request::Interrupt);
    let edit_b = requester.submit(Request::EnableBreakpoint(bp.id));
    release_tx.send(()).expect("release worker");
    blocker.join().expect("blocker thread");

    assert!(matches!(
        edit_a.recv_timeout(EVENT_TIMEOUT).expect("edit A answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        interrupt.recv_timeout(EVENT_TIMEOUT).expect("interrupt answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        edit_b.recv_timeout(EVENT_TIMEOUT).expect("edit B answered"),
        Ok(Response::Done)
    ));
    assert!(matches!(
        next(&controller),
        ControllerEvent::Stopped(StopEvent::Interrupted { .. })
    ));

    let list = controller.breakpoints().expect("breakpoints");
    assert_eq!(list.len(), 1);
    assert!(
        list[0].enabled,
        "edit A (disable) was applied after edit B (enable), leaving the breakpoint disabled"
    );
}

/// Issue #616: when spawning the stderr reader thread fails after stdout started, the
/// shared `EventSender` is cleared so the event receiver disconnects as soon as the
/// worker exits (even while stdout has not reached EOF), and the unspawned stderr stream
/// stays open while the child runs so writes do not hit EPIPE.
#[test]
fn partial_stdio_reader_spawn_failure_releases_event_sender_and_keeps_pipes_open()
{
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let mock = mock();
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing_failing_reader(
        session,
        ControllerOptions::default(),
        Box::new(DetachedThenFresh {
            first: Some((Held(stdout_rx), Held(stderr_rx))),
        }),
        OutputStream::Stderr,
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");

    // Both streams stay open while the child is alive: stdout is drained by its
    // already-started thread, and stderr is held open by the worker.
    stdout_tx.send(b"from stdout\n".to_vec()).expect("stdout pipe stayed open");
    stderr_tx.send(b"from stderr\n".to_vec()).expect("stderr pipe stayed open");

    // Force the worker to exit while stdout_tx is still open (no EOF on stdout).
    let result = controller.with_session(|_| -> () { panic!("task bug") });
    assert!(
        matches!(&result, Err(DebuggerError::Io(error)) if error.to_string().contains("panicked")),
        "{result:?}"
    );
    assert_eq!(mock.state(), MockState::NoProcess);

    // Shutdown releases the launched process (publishing Exited); after that, the event
    // receiver must disconnect immediately rather than waiting for stdout EOF.
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));
    assert_worker_stopped(&controller.next_event(Some(EVENT_TIMEOUT)));

    // Keep stdout_tx alive past the disconnect check so stdout never reached EOF.
    drop(stdout_tx);
    drop(stderr_tx);
}

/// Issue #616: when spawning the first (stdout) reader thread fails, both unspawned
/// streams stay open while the child runs and are released once the process exits.
#[test]
fn first_stdio_reader_spawn_failure_keeps_both_pipes_open_until_exit()
{
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let mock = mock();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn_capturing_failing_reader(
        session,
        ControllerOptions::default(),
        Box::new(DetachedThenFresh {
            first: Some((Held(stdout_rx), Held(stderr_rx))),
        }),
        OutputStream::Stdout,
    )
    .expect("spawn");
    controller.start(launch()).expect("launch");

    stdout_tx.send(b"from stdout\n".to_vec()).expect("stdout pipe stayed open");
    stderr_tx.send(b"from stderr\n".to_vec()).expect("stderr pipe stayed open");

    controller.kill().expect("kill");
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));

    // After the process exits, the held streams are dropped so descriptors are not leaked.
    assert!(stdout_tx.send(b"after exit".to_vec()).is_err());
    assert!(stderr_tx.send(b"after exit".to_vec()).is_err());
}

/// `ControllerOptions::event_wake` and `Controller::set_event_wake` wake an external
/// channel when events are published, and clearing the hook releases the closure.
#[test]
fn event_wake_notifies_external_channel_and_can_be_replaced()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    mock.hold_scripted_stops(usize::MAX);

    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let options = ControllerOptions::new().event_wake(move || {
        let _ = wake_tx.send(());
    });
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let controller = Controller::spawn(session, options).expect("spawn");
    controller.start(launch()).expect("launch");

    controller.resume(ResumeMode::Continue).expect("resume");
    wake_rx.recv_timeout(EVENT_TIMEOUT).expect("wake for Continued");
    let events = controller.drain_events();
    assert!(
        events.iter().any(|event| matches!(event, ControllerEvent::Continued { .. })),
        "expected Continued, got {events:?}"
    );
    while wake_rx.try_recv().is_ok() {}

    // Releasing the held stop must wake the channel without polling `next_event`.
    mock.hold_scripted_stops(0);
    wake_rx.recv_timeout(EVENT_TIMEOUT).expect("wake for Stopped");
    let events = controller.drain_events();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ControllerEvent::Stopped(StopEvent::Signal { signal: 11, .. }))),
        "expected Stopped(11), got {events:?}"
    );

    // Replacing the wake callback routes subsequent wakes to the new channel and drops the old sender.
    let (wake2_tx, wake2_rx) = std::sync::mpsc::channel();
    controller.set_event_wake(Some(std::sync::Arc::new(move || {
        let _ = wake2_tx.send(());
    })));

    controller.kill().expect("kill");
    wake2_rx.recv_timeout(EVENT_TIMEOUT).expect("wake for Exited");
    // By now the worker has served `kill`, so any in-flight `Arc` of the old wake is dropped.
    assert!(matches!(
        wake_rx.recv_timeout(EVENT_TIMEOUT),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    ));
    let events = controller.drain_events();
    assert!(
        events.iter().any(|event| matches!(event, ControllerEvent::Exited(_))),
        "expected Exited, got {events:?}"
    );

    controller.set_event_wake(None);
    while wake2_rx.try_recv().is_ok() {}
    // Wait briefly via a synchronous request so any in-flight wake closure on the worker has returned.
    let _ = controller.status().expect("status");
    assert!(matches!(
        wake2_rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
}

/// Issue #660: a breakpoint edit sent while a step runs is held until the step stops
/// under [`StepEditPolicy::Hold`] (the default), and refused at once with
/// [`DebuggerError::EditDuringStep`] under [`StepEditPolicy::Reject`], changing nothing.
/// Under either, the step keeps running and an edit after its stop is applied.
#[test]
fn a_step_edit_is_held_or_rejected_per_the_policy()
{
    use ferros_controller::{Response, StepEditPolicy};
    use ferros_core::BreakpointLocation;
    use ferros_core::types::Address;

    for policy in [StepEditPolicy::Hold, StepEditPolicy::Reject] {
        let site = Address::new(0x1_0000_0020);
        let mock = mock().with_region(Address::new(0x1_0000_0000), "r-x", vec![0; 0x80]);
        let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        let controller = Controller::spawn(
            session,
            ControllerOptions::new()
                .wait_slice(Duration::from_millis(5))
                .step_edits(policy),
        )
        .expect("spawn");
        controller.start(launch()).expect("launch");
        let bp = controller
            .set_breakpoint(BreakpointLocation::Address(site))
            .expect("set breakpoint");

        // No scripted stop: the step runs until one is scripted.
        controller.resume(ResumeMode::StepInstruction(THREAD)).expect("step");
        assert!(matches!(
            next(&controller),
            ControllerEvent::Continued { thread: Some(THREAD) }
        ));

        let edit = controller.requester().submit(Request::DisableBreakpoint(bp.id));
        // `status` is served after the edit, so the edit has been held or rejected.
        assert!(controller.status().expect("status").running, "{policy:?}");
        match policy {
            StepEditPolicy::Hold => assert!(
                matches!(edit.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
                "a held edit is answered only at the step's stop"
            ),
            StepEditPolicy::Reject => {
                let answer = edit.recv_timeout(EVENT_TIMEOUT).expect("rejected at once");
                assert!(matches!(answer, Err(DebuggerError::EditDuringStep)), "{answer:?}");
            }
            other => unreachable!("{other:?}"),
        }

        mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
        assert!(
            matches!(
                next(&controller),
                ControllerEvent::Stopped(StopEvent::SingleStep { thread: THREAD })
            ),
            "{policy:?}: the step still stops"
        );
        let enabled = controller.breakpoints().expect("breakpoints")[0].enabled;
        if policy == StepEditPolicy::Hold {
            let answer = edit.recv_timeout(EVENT_TIMEOUT).expect("held edit answered");
            assert!(matches!(answer, Ok(Response::Done)), "{answer:?}");
            assert!(!enabled, "the held disable was applied at the stop");
        } else {
            assert!(enabled, "the rejected disable changed nothing");
            controller
                .disable_breakpoint(bp.id)
                .expect("an edit after the stop is applied");
            assert!(!controller.breakpoints().expect("breakpoints")[0].enabled);
        }
    }
}

/// Issue #661: a cloned `Requester` exposes every typed request method from another
/// thread without holding the `Controller`.
#[test]
fn typed_requester_runs_typed_methods_from_another_thread()
{
    use ferros_core::BreakpointLocation;
    use ferros_core::types::Address;

    let code = Address::new(0x1_0000_0000);
    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    let controller = spawn(&mock, Vec::new());
    let requester = controller.requester();

    let handle = std::thread::spawn(move || {
        let pid = requester.start(launch()).expect("start from thread");
        assert_eq!(pid, ProcessId::new(4242));
        assert_eq!(requester.status().expect("status").state, SessionState::Stopped);
        let bp = requester
            .set_breakpoint(BreakpointLocation::Address(code + 8))
            .expect("set_breakpoint");
        assert_eq!(requester.breakpoints().expect("breakpoints").len(), 1);
        assert_eq!(requester.registers().expect("registers").pc, code);
        assert_eq!(requester.locals().expect("locals"), Vec::new());
        let stamped = requester.thread_registers_stamped(THREAD).expect("stamped");
        assert_eq!(stamped.value.pc, code);
        requester.delete_breakpoint(bp.id).expect("delete_breakpoint");
        assert_eq!(requester.breakpoints().expect("breakpoints"), Vec::new());
        requester.kill().expect("kill");
    });
    handle.join().expect("requester thread");
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));
}

/// Issue #661: `wait_for_stop`, `continue_and_wait`, and `step_instruction_and_wait`
/// skip intermediate events, honor timeouts, propagate `WaitFailed`, and discard stale
/// events from prior runs.
#[test]
fn wait_for_stop_and_resume_helpers_skip_intermediate_events_and_respect_timeout()
{
    let code = ferros_core::types::Address::new(0x1_0000_0000);
    let bp_stop = StopEvent::Breakpoint {
        thread: THREAD,
        pc: code + 8,
    };
    let step_stop = StopEvent::SingleStep { thread: THREAD };
    let exit_stop = StopEvent::Exited { code: 7 };

    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    mock.script(MockStop::new(bp_stop.clone()));
    mock.script(MockStop::new(step_stop.clone()));
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }));
    mock.script(MockStop::new(exit_stop.clone()));

    let (controller, stdout, stderr) = spawn_piped(&mock, ferros_controller::OUTPUT_DRAIN_TIMEOUT);
    controller.start(launch()).expect("launch");

    // 1. `continue_and_wait` skips `Continued` and captured `Output` and returns the stop.
    stdout.write(b"before breakpoint\n");
    let hit = controller.continue_and_wait(Some(EVENT_TIMEOUT)).expect("continue_and_wait");
    assert_eq!(hit, Some(bp_stop));

    // 2. `step_instruction_and_wait` returns the single-step stop.
    let step = controller
        .step_instruction_and_wait(THREAD, Some(EVENT_TIMEOUT))
        .expect("step_instruction_and_wait");
    assert_eq!(step, Some(step_stop));

    // 3. A stale unread `Stopped` from an earlier manual `resume` is discarded before
    // `continue_and_wait` resumes again.
    controller.resume(ResumeMode::Continue).expect("manual resume");
    wait_until_idle(&controller);
    // Do NOT read the `Interrupted` event; now close stdio and `continue_and_wait` to exit.
    stdout.close();
    stderr.close();
    let exit = controller.continue_and_wait(Some(EVENT_TIMEOUT)).expect("exit");
    assert_eq!(exit, Some(exit_stop));

    // 4. `wait_for_stop` returns `Ok(None)` when the timeout elapses without a stop,
    // and propagates `WaitFailed` as `Err` once consecutive wait failures reach the limit.
    let mock2 = mock_with_wait_failure();
    let controller2 = spawn(&mock2, Vec::new());
    controller2.start(launch()).expect("launch");
    controller2.resume(ResumeMode::Continue).expect("resume");
    let timed_out = controller2
        .wait_for_stop(Some(Duration::from_millis(20)))
        .expect("timeout is Ok(None)");
    assert_eq!(timed_out, None);
    for _ in 0..8 {
        mock2.fail_next(
            ferros_core::backend::mock::MockCallKind::Wait,
            ferros_core::BackendError::Unsupported("wait boom".to_owned()),
        );
    }
    let failed = controller2.wait_for_stop(Some(EVENT_TIMEOUT));
    assert!(failed.is_err(), "expected WaitFailed error, got {failed:?}");
}

fn mock_with_wait_failure() -> MockBackend
{
    let mock = mock();
    mock.hold_scripted_stops(usize::MAX);
    mock
}

/// Issue #661 / C16: `evaluate` and `evaluate_node` name both bare variables and
/// projected paths (`point.x`) consistently.
#[test]
fn evaluate_and_evaluate_node_name_projected_paths_consistently()
{
    use ferros_controller::{Evaluation, NodeEvaluation};
    use ferros_core::types::Address;
    use ferros_core::values::Path;
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, Expression};

    use crate::backend_mock::values::{BASE, dwarf_function, local, session_with, variable};

    const CASES: &[(&str, &str)] = &[("point", "point"), ("point.x", "point.x"), ("LIMIT", "app::LIMIT")];

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));

    let root = unit.root();
    let point_ty = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(point_ty).set(gimli::DW_AT_name, Attr::String(b"Point".to_vec()));
    unit.get_mut(point_ty).set(gimli::DW_AT_byte_size, Attr::Data1(1));
    let member_x = unit.add(point_ty, gimli::DW_TAG_member);
    unit.get_mut(member_x).set(gimli::DW_AT_name, Attr::String(b"x".to_vec()));
    unit.get_mut(member_x).set(gimli::DW_AT_type, Attr::UnitRef(byte));
    unit.get_mut(member_x).set(gimli::DW_AT_data_member_location, Attr::Data1(0));

    let point_addr = Address::new(BASE + 0x200);
    let mut point_loc = Expression::new();
    point_loc.op_addr(DwarfAddress::Constant(point_addr.value()));
    local(unit, function, "point", point_ty, point_loc);

    let krate = unit.add(root, gimli::DW_TAG_namespace);
    unit.get_mut(krate).set(gimli::DW_AT_name, Attr::String(b"app".to_vec()));
    let limit = Address::new(BASE + 0x300);
    let mut limit_loc = Expression::new();
    limit_loc.op_addr(DwarfAddress::Constant(limit.value()));
    let id = variable(unit, krate, gimli::DW_TAG_variable, Attr::String(b"LIMIT".to_vec()), byte);
    unit.get_mut(id).set(gimli::DW_AT_location, Attr::Exprloc(limit_loc));

    let (mut session, _mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session.write_memory(point_addr, &[9]).expect("store point");
    session.write_memory(limit, &[42]).expect("store static");
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");

    for &(expr, expected_name) in CASES {
        let path = Path::parse(expr).expect("path");
        let eval_name = match controller.evaluate(path.clone()).expect("evaluate") {
            Evaluation::Value(value) => value.name,
            other => panic!("evaluate({expr}): {other:?}"),
        };
        let node_name = match controller.evaluate_node(THREAD, 0, path).expect("evaluate_node") {
            NodeEvaluation::Value(node) => node.name,
            other => panic!("evaluate_node({expr}): {other:?}"),
        };
        assert_eq!(eval_name, expected_name, "evaluate({expr})");
        assert_eq!(node_name, expected_name, "evaluate_node({expr})");
        assert_eq!(eval_name, node_name, "evaluate vs evaluate_node for {expr}");
    }
}

/// Issue #807: `ControllerOptions::step_filter` reaches the session when the controller
/// spawns, and `Request::StepFilter` reports it.
#[test]
fn step_filter_option_is_set_on_the_session()
{
    use ferros_controller::{Response, StepFilter};

    let mock = mock();
    let session = Session::new(Box::new(mock), MockObjectFormat::shared());
    let controller = Controller::spawn(session, ControllerOptions::new().step_filter(StepFilter::Deps)).expect("spawn");
    assert_eq!(
        controller.with_session(|session| session.step_filter()).expect("task"),
        StepFilter::Deps
    );
    assert!(matches!(
        controller.request(Request::StepFilter),
        Ok(Response::StepFilter(StepFilter::Deps))
    ));
}

/// Issue #846: `Request::Threads` carries each thread's backend name, `None` for an
/// unnamed thread; `threads` keeps answering ids only. A name that cannot be read leaves
/// that thread unnamed instead of failing the list.
#[test]
fn threads_carry_backend_names()
{
    let worker = ferros_core::ThreadId::new(THREAD.raw() + 1);
    let mock = mock()
        .with_thread(worker, ferros_core::backend::mock::arm64_registers())
        .with_thread_name(worker, "fixture-worker-1");
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");

    let (threads, selected) = controller.named_threads().expect("named threads");
    assert_eq!(threads, vec![(THREAD, None), (worker, Some("fixture-worker-1".to_owned()))]);
    assert_eq!(selected, Some(THREAD));
    assert_eq!(controller.threads().expect("threads"), (vec![THREAD, worker], Some(THREAD)));
    match controller.request(Request::Threads).expect("raw threads") {
        ferros_controller::Response::Threads { names, .. } => {
            assert_eq!(names, vec![None, Some("fixture-worker-1".to_owned())]);
        }
        other => panic!("expected threads, got {other:?}"),
    }

    mock.fail_next(
        MockCallKind::ThreadName,
        ferros_core::backend::BackendError::NotFound("gone".into()),
    );
    let (threads, _) = controller.named_threads().expect("named threads after a failed name");
    assert_eq!(threads, vec![(THREAD, None), (worker, Some("fixture-worker-1".to_owned()))]);
}

/// Issue #847: with two threads stopped together at one breakpoint, `Request::Threads`
/// gives both that breakpoint as their stop reason, the queued one marked queued, and a
/// thread that is only suspended none. Looking does not take the queued stop. Reasons
/// that cannot be read leave every thread without one instead of failing the list.
#[test]
fn threads_carry_each_threads_stop_reason()
{
    use ferros_core::BreakpointLocation;
    use ferros_core::types::{Address, ThreadId};

    let site = Address::new(0x1_0000_0020);
    let worker = ThreadId::new(THREAD.raw() + 1);
    let idle = ThreadId::new(THREAD.raw() + 2);
    let mock = mock()
        .with_thread(worker, ferros_core::backend::mock::arm64_registers())
        .with_thread(idle, ferros_core::backend::mock::arm64_registers())
        .with_region(Address::new(0x1_0000_0000), "r-x", vec![0; 0x80]);
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    let breakpoint = controller
        .set_breakpoint(BreakpointLocation::Address(site))
        .expect("breakpoint");
    let (infos, _) = controller.thread_infos().expect("infos at launch");
    assert!(infos.iter().all(|info| info.stop_reason.is_none()), "{infos:?}");

    let hit = |thread| StopEvent::Breakpoint { thread, pc: site };
    mock.script_simultaneous(vec![MockStop::new(hit(worker)), MockStop::new(hit(THREAD))]);
    controller.resume(ResumeMode::Continue).expect("continue");
    loop {
        match next(&controller) {
            ControllerEvent::Stopped(event) => {
                assert_eq!(event, hit(worker));
                break;
            }
            ControllerEvent::Continued { .. } => {}
            other => panic!("expected a stop, got {other:?}"),
        }
    }

    let (infos, selected) = controller.thread_infos().expect("infos at the stop");
    assert_eq!(selected, Some(worker));
    let reason = |thread| {
        infos
            .iter()
            .find(|info| info.thread == thread)
            .and_then(|info| info.stop_reason.clone())
    };
    let reported = reason(worker).expect("the reported thread");
    assert_eq!(
        (reported.event, reported.breakpoint, reported.queued),
        (hit(worker), Some(breakpoint.id), false)
    );
    let queued = reason(THREAD).expect("the queued thread");
    assert_eq!(
        (queued.event, queued.breakpoint, queued.queued),
        (hit(THREAD), Some(breakpoint.id), true)
    );
    assert_eq!(reason(idle), None);
    assert_eq!(mock.pending_len(), 1, "looking did not take the queued stop");

    // JSON `threads_list` entries carry the same reasons as an optional `stop_reason`.
    let json = serde_json::to_value(ferros_protocol::payloads::ThreadsList::with_infos(&infos, selected)).expect("json");
    let entry = |thread: ThreadId| {
        json["threads"]
            .as_array()
            .expect("threads")
            .iter()
            .find(|entry| entry["thread_id"] == thread.raw())
            .cloned()
            .expect("entry")
    };
    let id = breakpoint.id.raw();
    assert_eq!(
        entry(worker)["stop_reason"],
        serde_json::json!({"reason": "breakpoint", "pc": "0x100000020", "breakpoint_id": id, "queued": false})
    );
    assert_eq!(
        entry(THREAD)["stop_reason"],
        serde_json::json!({"reason": "breakpoint", "pc": "0x100000020", "breakpoint_id": id, "queued": true})
    );
    assert!(entry(idle).get("stop_reason").is_none(), "{json}");

    mock.fail_next(
        MockCallKind::PendingStops,
        ferros_core::backend::BackendError::Os {
            code: 1,
            message: "unreadable".into(),
        },
    );
    let (infos, _) = controller.thread_infos().expect("infos after a failed read");
    assert!(infos.iter().all(|info| info.stop_reason.is_none()), "{infos:?}");
    assert_eq!(infos.len(), 3);
}

/// Issue #1439: a transient backend wait failure leaves the session running and keeps the
/// controller worker waiting, so the next stop is reported and `interrupt` and `kill` work.
#[test]
fn a_failed_wait_keeps_the_worker_waiting()
{
    let code = ferros_core::types::Address::new(0x1_0000_0000);
    let bp_stop = StopEvent::Breakpoint {
        thread: THREAD,
        pc: code + 8,
    };
    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");

    // 1. One failed wait while running -> next stop is still reported.
    controller.resume(ResumeMode::Continue).expect("continue 1");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    mock.fail_next(
        MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure".into(),
        },
    );
    // Give the worker time to hit the failed wait, then verify status still agrees.
    let deadline = std::time::Instant::now() + EVENT_TIMEOUT;
    while !mock.calls().iter().any(|call| matches!(call, MockCall::Wait(_))) {
        assert!(std::time::Instant::now() < deadline, "worker never called wait");
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = controller.status().expect("status after transient wait failure");
    assert_eq!(status.state, SessionState::Running);
    assert!(status.running, "worker must still be waiting while session is Running");

    mock.script(MockStop::new(bp_stop.clone()));
    match next(&controller) {
        ControllerEvent::Stopped(event) => assert_eq!(event, bp_stop),
        other => panic!("expected Stopped, got {other:?}"),
    }

    // 2. One failed wait while running -> `interrupt` still delivers its stop.
    controller.resume(ResumeMode::Continue).expect("continue 2");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    mock.fail_next(
        MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure".into(),
        },
    );
    controller.interrupt().expect("interrupt after transient wait failure");
    assert!(
        matches!(next(&controller), ControllerEvent::Stopped(StopEvent::Interrupted { .. })),
        "interrupt stop must still be reported"
    );

    // 3. One failed wait while running -> `kill` still works.
    controller.resume(ResumeMode::Continue).expect("continue 3");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    mock.fail_next(
        MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure".into(),
        },
    );
    let killed = controller.kill().expect("kill after transient wait failure");
    assert!(killed.is_terminal());
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));
}

/// Issue #1439: a transient wait failure during a live breakpoint edit keeps the worker
/// waiting; the edit succeeds on retry and later stops, `interrupt`, and `kill` still work.
#[test]
fn a_failed_wait_during_breakpoint_edit_keeps_the_worker_waiting()
{
    let code = ferros_core::types::Address::new(0x1_0000_0000);
    let site = code + 0x20;
    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::Continue).expect("continue");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));

    // Fail the first wait that the breakpoint edit's internal interrupt performs.
    mock.fail_next(
        MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure during edit".into(),
        },
    );
    let bp = controller
        .set_breakpoint(ferros_core::BreakpointLocation::Address(site))
        .expect("breakpoint edit retries past a transient wait failure");
    assert_eq!(bp.sites.len(), 1);

    let status = controller.status().expect("status after edit");
    assert_eq!(status.state, SessionState::Running);
    assert!(status.running, "worker must still be waiting after edit");

    // The next stop is reported as usual.
    let hit = StopEvent::Breakpoint {
        thread: THREAD,
        pc: site,
    };
    mock.script(MockStop::new(hit.clone()));
    match next(&controller) {
        ControllerEvent::Stopped(event) => assert_eq!(event, hit),
        other => panic!("expected Stopped, got {other:?}"),
    }

    // `kill` works cleanly afterward.
    controller.kill().expect("kill");
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));
}

/// The sleeps after failed waits can use up the time an edit gives its interrupt. The stop is
/// there by then, so the edit takes it instead of reporting a timeout.
#[test]
fn failed_waits_that_use_up_the_edits_time_do_not_fail_the_edit()
{
    let code = ferros_core::types::Address::new(0x1_0000_0000);
    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let options = ControllerOptions::new().wait_slice(Duration::from_millis(20));
    let controller = Controller::spawn(session, options).expect("spawn");
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::Continue).expect("continue");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));

    // An edit waits eight slices. The sleeps after four failures are one, two and four slices,
    // and then what is left: the last one always ends past the deadline.
    controller
        .with_session(move |_| {
            for _ in 0..4 {
                mock.fail_next(
                    MockCallKind::Wait,
                    ferros_core::BackendError::Os {
                        code: 1,
                        message: "transient reply failure during edit".into(),
                    },
                );
            }
        })
        .expect("inject");
    let bp = controller
        .set_breakpoint(ferros_core::BreakpointLocation::Address(code + 0x20))
        .expect("the interrupt's stop was there");
    assert_eq!(bp.sites.len(), 1);
    assert!(controller.status().expect("status after edit").running);
}

/// Issue #1439: a wait that fails after an internal stop leaves the session stopped
/// (`ControllerEvent::WaitStopped`), and `continue` works afterward.
#[test]
fn a_failed_wait_that_stops_the_session_allows_continue()
{
    let code = ferros_core::types::Address::new(0x1_0000_0000);
    let site = code + 0x10;
    let next_stop = StopEvent::Breakpoint {
        thread: THREAD,
        pc: code + 0x20,
    };
    let mock = mock().with_region(code, "r-x", vec![0; 0x80]);
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");

    // A breakpoint with hit condition `>= 2` triggers an internal trap step-over on its
    // first hit. Failing `Resume` during that internal step-over makes `Session::wait`
    // transition the session to `SessionState::Stopped` and return `Err`.
    controller
        .set_breakpoint_with_condition(
            ferros_core::BreakpointLocation::Address(site),
            Some(ferros_core::HitCondition::GreaterOrEqual(2)),
        )
        .expect("conditional breakpoint");
    mock.script(MockStop::new(StopEvent::Breakpoint {
        thread: THREAD,
        pc: site,
    }));
    // Fail the internal single-step resume (the second Resume after our `continue`).
    mock.fail_on_nth(
        MockCallKind::Resume,
        2,
        ferros_core::BackendError::Unsupported("internal step-over failed".to_owned()),
    );

    controller.resume(ResumeMode::Continue).expect("continue");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    match next(&controller) {
        ControllerEvent::WaitStopped(error) => {
            assert!(error.to_string().contains("internal step-over failed"), "{error}");
        }
        other => panic!("expected WaitStopped, got {other:?}"),
    }

    let status = controller.status().expect("status after WaitStopped");
    assert_eq!(status.state, SessionState::Stopped);
    assert!(!status.running);

    // `continue` works after the session stopped.
    mock.script(MockStop::new(next_stop.clone()));
    controller.resume(ResumeMode::Continue).expect("continue after WaitStopped");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));
    match next(&controller) {
        ControllerEvent::Stopped(event) => assert_eq!(event, next_stop),
        other => panic!("expected Stopped, got {other:?}"),
    }
}

/// Issue #1439: when every wait fails, retries are bounded, the worker does not spin or
/// flood events, `status` never reports `Running` while not waiting, and both `kill` and
/// quitting still work.
#[test]
fn repeated_wait_failures_are_bounded_and_allow_kill_and_shutdown()
{
    let mock = mock_with_wait_failure();
    let controller = spawn(&mock, Vec::new());
    controller.start(launch()).expect("launch");
    controller.resume(ResumeMode::Continue).expect("continue");
    assert!(matches!(next(&controller), ControllerEvent::Continued { .. }));

    for _ in 0..20 {
        mock.fail_next(
            MockCallKind::Wait,
            ferros_core::BackendError::Unsupported("persistent wait failure".to_owned()),
        );
    }

    match next(&controller) {
        ControllerEvent::WaitFailed(error) => {
            assert!(error.to_string().contains("persistent wait failure"), "{error}");
        }
        other => panic!("expected WaitFailed, got {other:?}"),
    }

    let wait_calls_at_report = mock.calls().iter().filter(|call| matches!(call, MockCall::Wait(_))).count();

    // Pause briefly: the worker must not spin and must not emit another WaitFailed.
    std::thread::sleep(Duration::from_millis(80));
    let extra_events = controller.drain_events();
    assert!(
        extra_events.is_empty(),
        "expected no repeated WaitFailed events, got {extra_events:?}"
    );
    let wait_calls_after_pause = mock.calls().iter().filter(|call| matches!(call, MockCall::Wait(_))).count();
    assert_eq!(
        wait_calls_after_pause, wait_calls_at_report,
        "worker spun after reporting WaitFailed"
    );

    // `status` never reports `Running` while the worker is not waiting.
    let status = controller.status().expect("status after WaitFailed");
    assert!(
        status.state != SessionState::Running || status.running,
        "status reported Running while worker was not waiting: {status:?}"
    );

    // `kill` still works.
    let killed = controller.kill().expect("kill after WaitFailed");
    assert!(killed.is_terminal());
    assert!(matches!(next(&controller), ControllerEvent::Exited(_)));
    let after_kill = controller.status().expect("status after kill");
    assert_eq!(after_kill.state, SessionState::Exited);
    assert!(!after_kill.running);

    // Quitting (dropping the controller) after repeated wait failures also works cleanly.
    let mock2 = mock_with_wait_failure();
    let controller2 = spawn(&mock2, Vec::new());
    controller2.start(launch()).expect("launch 2");
    controller2.resume(ResumeMode::Continue).expect("continue 2");
    assert!(matches!(next(&controller2), ControllerEvent::Continued { .. }));
    for _ in 0..20 {
        mock2.fail_next(
            MockCallKind::Wait,
            ferros_core::BackendError::Unsupported("persistent wait failure 2".to_owned()),
        );
    }
    assert!(matches!(next(&controller2), ControllerEvent::WaitFailed(_)));
    drop(controller2);
}
