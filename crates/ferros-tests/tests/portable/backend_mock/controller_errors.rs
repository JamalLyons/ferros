//! `catch err` through a [`Controller`] (issue #1531): setting it in every state, and reading
//! what was recorded after a stop, a timeout, an exit and a relaunch.

use std::time::Duration;

use ferros_controller::{
    Controller, ControllerEvent, ControllerOptions, ErrorCatchMode, MAX_ERROR_HITS, MAX_ERROR_SITES, Request, Response,
    ResumeMode, RunOutcome, SourcePosition, StepEditPolicy, Target,
};
use ferros_core::backend::mock::{MockBackend, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, LaunchSpec, StopEvent};
use ferros_core::{Address, DebuggerError};

use super::error_returns::{BASE, CODE, Image, LIBRARY, NOP, RESULT, hit, is_trapped, place, process};
use crate::backend_mock::helpers::THREAD;

const STACK: Address = Address::new(0x3_0000_0000);
const EXIT: StopEvent = StopEvent::Exited { code: 0 };
/// Long enough for any event here; a hang fails instead of blocking.
const LONG: Duration = Duration::from_secs(30);

fn controller(program: &Image, options: ControllerOptions) -> (MockBackend, Controller)
{
    let (mock, session) = process(program);
    // A frame record: the caller's frame pointer and return address.
    let mut record = vec![0; 8];
    record.extend_from_slice(&(BASE + CODE + 0x80).to_le_bytes());
    let mock = mock.with_region(STACK, "rw-", record);
    (mock, Controller::spawn(session, options).expect("spawn"))
}

fn start(controller: &Controller)
{
    controller
        .start(Target::Launch(LaunchSpec::new("/mock/prog")))
        .expect("launch");
}

/// The next program is in memory of its own, without the traps of the last.
fn relaunch(mock: &MockBackend, controller: &Controller)
{
    mock.overwrite_memory(place(BASE, 0), &NOP.repeat(2));
    controller.relaunch().expect("relaunch");
}

/// The thread arrives at the first place. Nothing describes the code of its caller, so a frame
/// can be missing after that: the error counts as the program's, without a value.
fn script_error(mock: &MockBackend)
{
    let mut registers = arm64_registers();
    registers.pc = place(BASE, 0);
    registers.general[30] = BASE + CODE + 0x40;
    (registers.sp, registers.fp) = (STACK, STACK);
    mock.script(hit(place(BASE, 0)).set_registers(THREAD, registers));
}

/// An error that is recorded, and the step over its trap.
fn script_recorded(mock: &MockBackend)
{
    script_error(mock);
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, place(BASE, 1)));
}

fn script_exit(mock: &MockBackend)
{
    mock.script(MockStop::new(EXIT));
}

fn run(controller: &Controller) -> Option<StopEvent>
{
    controller.continue_and_wait(Some(LONG)).expect("the program runs")
}

fn recorded(controller: &Controller) -> usize
{
    let (total, chains) = controller.error_chains(0, MAX_ERROR_HITS).expect("chains");
    assert_eq!(total, chains.len());
    assert_eq!(total, controller.error_catch_status().expect("status").recorded);
    total
}

#[test]
fn each_mode_is_set_before_a_launch_and_kept_for_the_next_program()
{
    for mode in [ErrorCatchMode::Off, ErrorCatchMode::Stop, ErrorCatchMode::Record] {
        let program = Image::new(BASE, RESULT, 2);
        let (mock, controller) = controller(&program, ControllerOptions::default());
        let status = controller.error_catch_status().expect("without a process");
        assert_eq!((status.mode, status.sites), (ErrorCatchMode::Off, 0));
        assert_eq!(recorded(&controller), 0);
        controller.set_error_catch(mode).expect("before the launch");

        let traps = if mode == ErrorCatchMode::Off { 0 } else { 2 };
        for launch in [true, false] {
            if launch {
                start(&controller);
            } else {
                relaunch(&mock, &controller);
            }
            let status = controller.error_catch_status().expect("status");
            assert_eq!((status.mode, status.sites), (mode, traps));
            assert_eq!(is_trapped(&mock, place(BASE, 1)), traps > 0);
            script_exit(&mock);
            assert_eq!(run(&controller), Some(EXIT));
            let status = controller.error_catch_status().expect("after the exit");
            assert_eq!((status.mode, status.sites), (mode, 0));
        }
        controller.set_error_catch(ErrorCatchMode::Off).expect("after the exit");
        assert_eq!(controller.error_catch_status().expect("status").mode, ErrorCatchMode::Off);
    }
}

/// The program is interrupted for each change and runs on, without an event.
#[test]
fn each_mode_is_set_while_the_program_runs()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    start(&controller);
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(
        controller.next_event(Some(LONG)),
        Ok(Some(ControllerEvent::Continued { .. }))
    ));
    for mode in [ErrorCatchMode::Stop, ErrorCatchMode::Off, ErrorCatchMode::Record] {
        controller.set_error_catch(mode).expect("while it runs");
        let status = controller.error_catch_status().expect("while it runs");
        let trapped = mode != ErrorCatchMode::Off;
        assert_eq!((status.mode, status.sites), (mode, if trapped { 2 } else { 0 }));
        assert_eq!(is_trapped(&mock, place(BASE, 0)), trapped);
        assert!(controller.status().expect("status").running);
    }
    assert_eq!(recorded(&controller), 0, "while it runs");
    assert!(controller.next_event(Some(Duration::ZERO)).expect("alive").is_none());
    let interrupts = mock
        .calls()
        .iter()
        .filter(|call| call.kind() == MockCallKind::Interrupt)
        .count();
    assert_eq!(interrupts, 3);
}

#[test]
fn a_mode_set_during_a_step_waits_for_it_or_is_refused()
{
    for policy in [StepEditPolicy::Hold, StepEditPolicy::Reject] {
        let program = Image::new(BASE, RESULT, 2);
        let (mock, controller) = controller(&program, ControllerOptions::new().step_edits(policy));
        start(&controller);
        controller.resume(ResumeMode::StepInstruction(THREAD)).expect("step");
        let answer = controller.submit(Request::SetErrorCatch(ErrorCatchMode::Stop));
        // Served after that request was.
        let status = controller.error_catch_status().expect("status");
        assert_eq!(status.mode, ErrorCatchMode::Off);
        if policy == StepEditPolicy::Reject {
            let refused = answer.recv().expect("an answer");
            assert!(matches!(refused, Err(DebuggerError::EditDuringStep)), "{refused:?}");
            continue;
        }
        mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
        answer.recv().expect("an answer").expect("set at the step's stop");
        assert!(is_trapped(&mock, place(BASE, 0)));
        let interrupted = mock.calls().iter().any(|call| call.kind() == MockCallKind::Interrupt);
        assert!(!interrupted, "the step is not interrupted");
    }
}

#[test]
fn a_trap_that_cannot_be_set_is_an_error_and_turns_it_off()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    start(&controller);
    mock.fail_on_nth(MockCallKind::WriteMemory, 2, BackendError::NotFound("gone".to_owned()));
    controller
        .set_error_catch(ErrorCatchMode::Record)
        .expect_err("the second trap fails");
    let status = controller.error_catch_status().expect("status");
    assert_eq!((status.mode, status.sites), (ErrorCatchMode::Off, 0));
}

/// The value cannot be read here. The stop says so, and why, wherever it is asked.
#[test]
fn a_stop_has_the_error_in_its_details()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    controller.set_error_catch(ErrorCatchMode::Stop).expect("stop");
    start(&controller);
    script_error(&mock);
    let stop = run(&controller).expect("a stop");
    let pc = place(BASE, 0);
    let expected = StopEvent::ErrorPropagated {
        thread: THREAD,
        pc,
        error: None,
    };
    assert_eq!(stop, expected);
    let details = controller.stop_details(stop.clone()).expect("details");
    assert_eq!(details.pc, Some(pc));
    let error = details.error.clone().expect("the error");
    assert_eq!((error.thread, error.origin), (THREAD, None));
    assert_eq!(error.error.unavailable.as_deref(), Some("no variable information"));
    assert_eq!(details.position, SourcePosition::default());
    // And so do the JSON stop and its agent view.
    let wire = ferros_protocol::Stop::from(&stop).with_details(&details);
    let json = serde_json::to_value(&wire).expect("JSON");
    assert_eq!(json["reason"], "error_propagated");
    assert_eq!(json["detail"], json["error"]["value"]);
    assert_eq!(json["error"]["value"], "<unavailable: no variable information>");
    assert_eq!(json["error"]["unavailable_reason"], "no variable information");
    let agent = wire.into_agent_view(&ferros_protocol::agent::AgentViewOptions::default());
    let agent = serde_json::to_value(&agent).expect("JSON");
    assert_eq!(agent["detail"], json["detail"]);

    // It is the error of that stop only.
    let other = StopEvent::ErrorPropagated {
        thread: THREAD,
        pc: place(BASE, 1),
        error: None,
    };
    assert_eq!(controller.stop_details(other).expect("details").error, None);
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, place(BASE, 1)));
    script_exit(&mock);
    assert_eq!(run(&controller), Some(EXIT));
    assert_eq!(controller.stop_details(stop).expect("details").error, None);
    assert_eq!(recorded(&controller), 0, "a stop records nothing");
}

#[test]
fn a_recording_is_read_after_a_stop_a_timeout_and_the_exit_until_the_next_one()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    controller.set_error_catch(ErrorCatchMode::Record).expect("record");
    start(&controller);

    script_recorded(&mock);
    let signal = StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    };
    mock.script(MockStop::new(signal.clone()));
    assert_eq!(run(&controller), Some(signal));
    assert_eq!(recorded(&controller), 1, "after a stop");

    script_recorded(&mock);
    while mock.script_len() > 0 {
        let outcome = controller
            .run_until_stop_or_deadline(ResumeMode::Continue, Duration::from_millis(20))
            .expect("the run ends");
        assert!(matches!(outcome, RunOutcome::TimedOut(_)), "{outcome:?}");
    }
    assert_eq!(recorded(&controller), 2, "after a timeout");

    script_recorded(&mock);
    script_exit(&mock);
    assert_eq!(run(&controller), Some(EXIT));
    assert_eq!(recorded(&controller), 3, "after the exit");
    let (_, chains) = controller.error_chains(0, 1).expect("chains");
    let [frame] = chains[0].frames.as_slice() else {
        panic!("{chains:#?}");
    };
    assert_eq!(chains[0].thread, THREAD);
    assert_eq!(frame.error.unavailable.as_deref(), Some("no variable information"));

    // Setting what is set, and turning it off, keep it.
    for mode in [ErrorCatchMode::Record, ErrorCatchMode::Off] {
        controller.set_error_catch(mode).expect("after the exit");
        assert_eq!(recorded(&controller), 3, "{mode:?}");
    }
    controller.set_error_catch(ErrorCatchMode::Record).expect("record again");
    assert_eq!(recorded(&controller), 0, "a new recording");
}

#[test]
fn a_relaunch_starts_a_new_recording()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    controller.set_error_catch(ErrorCatchMode::Record).expect("record");
    start(&controller);
    for errors in [2, 1] {
        for _ in 0..errors {
            script_recorded(&mock);
        }
        script_exit(&mock);
        assert_eq!(run(&controller), Some(EXIT));
        assert_eq!(recorded(&controller), errors);
        relaunch(&mock, &controller);
        assert_eq!(recorded(&controller), 0);
    }
}

#[test]
fn a_full_recording_says_that_it_ended_and_is_read_in_pages()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, controller) = controller(&program, ControllerOptions::default());
    controller.set_error_catch(ErrorCatchMode::Record).expect("record");
    start(&controller);
    for _ in 0..MAX_ERROR_HITS {
        script_recorded(&mock);
    }
    let interrupted = StopEvent::Interrupted { thread: Some(THREAD) };
    mock.script(MockStop::new(interrupted.clone()));
    assert_eq!(run(&controller), Some(interrupted));
    let status = controller.error_catch_status().expect("status");
    assert_eq!((status.recorded, status.truncated, status.sites), (MAX_ERROR_HITS, false, 2));

    // One more ends it, and the program goes on without a trap.
    script_error(&mock);
    script_exit(&mock);
    assert_eq!(run(&controller), Some(EXIT));
    let status = controller.error_catch_status().expect("status");
    assert_eq!((status.recorded, status.truncated, status.sites), (MAX_ERROR_HITS, true, 0));

    let (total, all) = controller.error_chains(0, usize::MAX).expect("all");
    assert_eq!((total, all.len()), (MAX_ERROR_HITS, MAX_ERROR_HITS));
    let pages = vec![
        (0, 0, 0..0),
        (250, 4, 250..254),
        (254, 4, 254..256),
        (256, 1, 0..0),
        (usize::MAX, 1, 0..0),
    ];
    for (start, count, expected) in pages {
        let (total, page) = controller.error_chains(start, count).expect("a page");
        assert_eq!(total, MAX_ERROR_HITS);
        assert_eq!(page, all[expected]);
    }
}

#[test]
fn places_without_a_trap_are_counted_to_the_next_launch()
{
    for mode in [ErrorCatchMode::Stop, ErrorCatchMode::Record] {
        let program = Image::new(BASE, RESULT, 2);
        let library = Image::new(LIBRARY, RESULT, MAX_ERROR_SITES + 1);
        let (mock, controller) = controller(&program, ControllerOptions::default());
        let mock = library.map(mock).with_image(library.loaded());
        start(&controller);
        controller.set_error_catch(mode).expect("catch errors");
        let untrapped = || {
            let status = controller.error_catch_status().expect("status");
            (status.untrapped, status.truncated)
        };
        assert_eq!(untrapped(), (MAX_ERROR_SITES + 1, false));
        if mode == ErrorCatchMode::Record {
            for _ in 0..MAX_ERROR_HITS {
                script_recorded(&mock);
            }
            script_error(&mock);
            let interrupted = StopEvent::Interrupted { thread: Some(THREAD) };
            mock.script(MockStop::new(interrupted.clone()));
            assert_eq!(run(&controller), Some(interrupted));
            assert_eq!(untrapped(), (MAX_ERROR_SITES + 1, true), "after truncation");
        }
        script_exit(&mock);
        assert_eq!(run(&controller), Some(EXIT));
        assert_eq!(
            untrapped(),
            (MAX_ERROR_SITES + 1, mode == ErrorCatchMode::Record),
            "after the exit"
        );

        mock.set_images(vec![program.loaded()]);
        relaunch(&mock, &controller);
        assert_eq!(untrapped(), (0, false), "another program");
    }
}

/// A library that came and went had errors that were not seen.
#[test]
fn a_recording_keeps_the_places_of_a_library_that_is_gone()
{
    let program = Image::new(BASE, RESULT, 2);
    let library = Image::new(LIBRARY, RESULT, MAX_ERROR_SITES + 1);
    for (mode, expected) in [(ErrorCatchMode::Stop, 0), (ErrorCatchMode::Record, MAX_ERROR_SITES + 1)] {
        let (mock, controller) = controller(&program, ControllerOptions::default());
        let mock = library.map(mock).with_image(library.loaded());
        controller.set_error_catch(mode).expect("catch errors");
        start(&controller);
        let interrupted = StopEvent::Interrupted { thread: Some(THREAD) };
        for images in [vec![program.loaded(), library.loaded()], vec![program.loaded()]] {
            mock.set_images(images);
            mock.script(MockStop::new(interrupted.clone()));
            assert_eq!(run(&controller), Some(interrupted.clone()));
        }
        assert_eq!(
            controller.error_catch_status().expect("status").untrapped,
            expected,
            "{mode:?}"
        );
    }
}

/// The recording of the old program, with its limits, is read at the stop of an `exec`, and
/// nothing of it is left once the new one runs, however it is resumed.
#[test]
fn the_old_programs_recording_is_read_until_the_new_one_runs()
{
    for next in [Some(ResumeMode::Continue), Some(ResumeMode::StepInstruction(THREAD)), None] {
        let program = Image::new(BASE, RESULT, 2);
        let library = Image::new(LIBRARY, RESULT, MAX_ERROR_SITES + 1);
        let (mock, controller) = controller(&program, ControllerOptions::default());
        let mock = library.map(mock).with_image(library.loaded());
        controller.set_error_catch(ErrorCatchMode::Record).expect("record");
        start(&controller);
        for _ in 0..MAX_ERROR_HITS {
            script_recorded(&mock);
        }
        script_error(&mock);
        let replaced = StopEvent::Exec {
            thread: THREAD,
            program: None,
        };
        let interrupted = StopEvent::Interrupted { thread: Some(THREAD) };
        mock.script(MockStop::new(interrupted.clone()));
        assert_eq!(run(&controller), Some(interrupted));
        mock.set_images(vec![program.loaded()]);
        mock.overwrite_memory(place(BASE, 0), &NOP.repeat(2));
        mock.script(MockStop::new(replaced.clone()));
        assert_eq!(run(&controller), Some(replaced));
        let status = controller.error_catch_status().expect("status");
        assert_eq!((status.truncated, status.untrapped), (true, MAX_ERROR_SITES + 1));
        assert_eq!(recorded(&controller), MAX_ERROR_HITS, "at the exec");
        // The new program is covered from its start.
        assert_eq!(status.sites, 2);
        assert!(is_trapped(&mock, place(BASE, 0)));

        let Some(next) = next else {
            controller.kill().expect("kill");
            assert_eq!(recorded(&controller), MAX_ERROR_HITS, "the new program never ran");
            continue;
        };
        controller.resume(next).expect("resume");
        let status = controller.error_catch_status().expect("status");
        assert_eq!((status.recorded, status.truncated, status.untrapped), (0, false, 0));
        assert_eq!(recorded(&controller), 0, "the new program runs");
        if next != ResumeMode::Continue {
            mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
            let step = controller.wait_for_stop(Some(LONG)).expect("wait");
            assert_eq!(step, Some(StopEvent::SingleStep { thread: THREAD }));
            controller.resume(ResumeMode::Continue).expect("resume");
        }
        script_recorded(&mock);
        script_exit(&mock);
        assert_eq!(controller.wait_for_stop(Some(LONG)).expect("wait"), Some(EXIT));
        assert_eq!(recorded(&controller), 1, "after the exit");
    }
}

/// Which code counts is a test of `ferros-core` (`symbols::image`) and of real programs
/// (`native/error_returns.rs`). The mock's debug information has no unit of a Rust crate.
#[test]
fn whether_the_program_is_optimized_is_asked_while_it_is_stopped()
{
    let program = Image::new(BASE, RESULT, 1);
    let (_, controller) = controller(&program, ControllerOptions::default());
    let answer = controller.is_own_code_optimized();
    assert!(matches!(answer, Err(DebuggerError::NotAttached)), "{answer:?}");
    start(&controller);
    assert_eq!(controller.is_own_code_optimized().expect("an answer"), None);
    controller.resume(ResumeMode::Continue).expect("resume");
    let answer = controller.is_own_code_optimized();
    assert!(matches!(answer, Err(DebuggerError::NotStopped)), "{answer:?}");
}

/// An embedder that sends requests itself gets the same answers.
#[test]
fn the_requests_answer_with_their_own_responses()
{
    let program = Image::new(BASE, RESULT, 2);
    let (_, controller) = controller(&program, ControllerOptions::default());
    let answer = controller.request(Request::SetErrorCatch(ErrorCatchMode::Record));
    assert!(matches!(answer, Ok(Response::Done)), "{answer:?}");
    let answer = controller.request(Request::ErrorCatchStatus);
    assert!(
        matches!(answer, Ok(Response::ErrorCatchStatus(status)) if status.mode == ErrorCatchMode::Record),
        "{answer:?}"
    );
    let answer = controller.request(Request::ErrorChains { start: 0, count: 1 });
    assert!(
        matches!(&answer, Ok(Response::ErrorChains { total: 0, chains }) if chains.is_empty()),
        "{answer:?}"
    );
}
