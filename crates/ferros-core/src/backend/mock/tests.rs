use std::time::{Duration, Instant};

use super::*;
use crate::arch;
use crate::backend::{Backend, DetachMode, LaunchSpec, ResumeRequest, ThreadAction};
use crate::types::{Address, MemoryRegionId};

const T1: ThreadId = ThreadId::new(1);
const CODE: u64 = 0x1000;
const BP: u64 = 0x1008;

fn regs_at(pc: u64) -> Registers
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(pc);
    registers
}

fn process() -> MockBackend
{
    MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(T1, regs_at(CODE))
        .with_region(Address::new(CODE), "r-x", (0u8..32).collect::<Vec<_>>())
        .with_region(Address::new(CODE + 32), "rw-", vec![0xAA; 16])
        .with_region(Address::new(0x8000), "r--", vec![0x55; 8])
        .with_image(LoadedImage {
            path: "/bin/prog".into(),
            load_address: Address::new(CODE),
            build_id: crate::types::BuildIdentity::Unknown,
            role: crate::backend::ImageRole::MainExecutable,
        })
}

fn is_invalid_state<T: std::fmt::Debug>(result: &BackendResult<T>) -> bool
{
    matches!(result, Err(BackendError::InvalidState(_)))
}

fn spec() -> LaunchSpec
{
    LaunchSpec::new("/bin/prog")
}

/// Drives the mock the way an engine continues past a breakpoint and asserts the
/// exact call sequence.
#[test]
fn launch_breakpoint_step_exit_records_exact_calls()
{
    let mock = process();
    let arch = arch::for_architecture(mock.architecture()).expect("arm64");
    let trap = arch.trap_instruction().to_vec();
    let bp = Address::new(BP);

    mock.script(
        MockStop::new(StopEvent::Breakpoint { thread: T1, pc: bp })
            .set_pc(T1, bp)
            .expect_resume(ResumeRequest::continue_all()),
    );
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: T1 })
            .set_pc(T1, Address::new(BP + 4))
            .expect_resume(ResumeRequest::step(T1)),
    );
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }).expect_resume(ResumeRequest::continue_all()));

    let mut engine = mock.clone();
    let backend: &mut dyn Backend = &mut engine;

    assert_eq!(backend.launch(&spec()), Ok(ProcessId::new(42)));
    assert_eq!(backend.threads(), Ok(vec![T1]));
    let original = backend.read_memory(bp, trap.len()).expect("read original");
    assert_eq!(original, vec![8, 9, 10, 11]);
    backend.write_memory(bp, &trap).expect("plant trap");
    backend.resume(&ResumeRequest::continue_all()).expect("continue");
    let event = backend.wait(None).expect("wait").expect("event");
    assert_eq!(event, StopEvent::Breakpoint { thread: T1, pc: bp });
    let registers = backend.read_registers(T1).expect("registers");
    let StopEvent::Breakpoint { pc, .. } = event else {
        unreachable!()
    };
    assert_eq!(arch.pc_after_trap(pc), arch.pc(&registers));
    backend.write_memory(bp, &original).expect("restore");
    backend.resume(&ResumeRequest::step(T1)).expect("step");
    assert_eq!(backend.wait(None), Ok(Some(StopEvent::SingleStep { thread: T1 })));
    backend.write_memory(bp, &trap).expect("re-plant trap");
    backend.resume(&ResumeRequest::continue_all()).expect("continue");
    assert_eq!(backend.wait(None), Ok(Some(StopEvent::Exited { code: 0 })));

    assert_eq!(
        mock.take_calls(),
        [
            MockCall::Launch(spec()),
            MockCall::Threads,
            MockCall::ReadMemory { address: bp, len: 4 },
            MockCall::WriteMemory {
                address: bp,
                data: trap.clone()
            },
            MockCall::Resume(ResumeRequest::continue_all()),
            MockCall::Wait(None),
            MockCall::ReadRegisters(T1),
            MockCall::WriteMemory {
                address: bp,
                data: original
            },
            MockCall::Resume(ResumeRequest::step(T1)),
            MockCall::Wait(None),
            MockCall::WriteMemory {
                address: bp,
                data: trap.clone()
            },
            MockCall::Resume(ResumeRequest::continue_all()),
            MockCall::Wait(None),
        ]
    );
    assert!(mock.calls().is_empty());
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.script_len(), 0);
    assert_eq!(mock.peek_memory(bp, 4), Ok(trap));
    assert_eq!(mock.peek_registers(T1).expect("t1").pc, Address::new(BP + 4));
}

#[test]
fn illegal_calls_return_invalid_state_and_keep_state()
{
    let mut mock = process();
    let a = Address::new(CODE);

    // NoProcess.
    assert!(is_invalid_state(&mock.detach(DetachMode::Resume)));
    assert!(is_invalid_state(&mock.kill()));
    assert!(is_invalid_state(&mock.wait(Some(Duration::ZERO))));
    assert!(is_invalid_state(&mock.resume(&ResumeRequest::continue_all())));
    assert!(is_invalid_state(&mock.interrupt()));
    assert!(is_invalid_state(&mock.threads()));
    assert!(is_invalid_state(&mock.read_registers(T1)));
    assert!(is_invalid_state(&mock.write_registers(T1, &arm64_registers())));
    assert!(is_invalid_state(&mock.read_memory(a, 1)));
    assert!(is_invalid_state(&mock.write_memory(a, &[0])));
    assert!(is_invalid_state(&mock.memory_regions()));
    assert!(is_invalid_state(&mock.images()));
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.architecture(), Architecture::Arm64);
    assert_eq!(mock.take_calls().len(), 12);

    // Stopped.
    mock.launch(&spec()).expect("launch");
    assert!(is_invalid_state(&mock.launch(&spec())));
    assert!(is_invalid_state(&mock.attach(ProcessId::new(7))));
    assert!(is_invalid_state(&mock.wait(None)));
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(
        mock.take_calls(),
        [
            MockCall::Launch(spec()),
            MockCall::Launch(spec()),
            MockCall::Attach(ProcessId::new(7)),
            MockCall::Wait(None)
        ]
    );

    // Running.
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert!(is_invalid_state(&mock.launch(&spec())));
    assert!(is_invalid_state(&mock.attach(ProcessId::new(7))));
    assert!(is_invalid_state(&mock.resume(&ResumeRequest::continue_all())));
    assert!(is_invalid_state(&mock.detach(DetachMode::Resume)));
    assert!(is_invalid_state(&mock.threads()));
    assert!(is_invalid_state(&mock.read_registers(T1)));
    assert!(is_invalid_state(&mock.write_registers(T1, &arm64_registers())));
    assert!(is_invalid_state(&mock.read_memory(a, 1)));
    assert!(is_invalid_state(&mock.write_memory(a, &[0])));
    assert!(is_invalid_state(&mock.memory_regions()));
    assert!(is_invalid_state(&mock.images()));
    assert_eq!(mock.state(), MockState::Running);
    assert_eq!(mock.take_calls().len(), 12);
    assert_eq!(mock.peek_memory(a, 1), Ok(vec![0]));
}

#[test]
fn attach_detach_and_kill_return_end_process()
{
    let mut mock = process();
    mock.attach(ProcessId::new(99)).expect("attach");
    assert_eq!(mock.state(), MockState::Stopped);
    mock.detach(DetachMode::Resume).expect("detach");
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.launch(&spec()), Ok(ProcessId::new(99)));
    mock.kill().expect("kill while stopped");
    assert_eq!(mock.state(), MockState::NoProcess);
}

#[test]
fn memory_map_cross_region_unmapped_and_code_writes()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");

    // Read and write across the r-x / rw- boundary at CODE + 32.
    let across = Address::new(CODE + 30);
    assert_eq!(mock.read_memory(across, 4), Ok(vec![30, 31, 0xAA, 0xAA]));
    mock.write_memory(across, &[1, 2, 3, 4]).expect("cross-region write");
    assert_eq!(mock.read_memory(across, 4), Ok(vec![1, 2, 3, 4]));

    // Any unmapped byte fails the whole access, and a failed write changes nothing.
    let tail = Address::new(CODE + 46);
    assert!(matches!(mock.read_memory(tail, 4), Err(BackendError::NotFound(_))));
    assert!(matches!(mock.write_memory(tail, &[9; 4]), Err(BackendError::NotFound(_))));
    assert_eq!(mock.read_memory(tail, 2), Ok(vec![0xAA, 0xAA]));
    assert!(matches!(
        mock.read_memory(Address::new(0x10), 1),
        Err(BackendError::NotFound(_))
    ));
    assert!(matches!(
        mock.read_memory(Address::new(0x8008), 1),
        Err(BackendError::NotFound(_))
    ));

    // Writing into read-only code succeeds (the engine plants traps there).
    mock.write_memory(Address::new(0x8000), &[7]).expect("write r--");
    mock.write_memory(Address::new(CODE), &arch::Arm64::TRAP_INSTRUCTION)
        .expect("write r-x");
    assert_eq!(
        mock.read_memory(Address::new(CODE), 4),
        Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec())
    );
    assert_eq!(mock.read_memory(Address::new(CODE), 0), Ok(Vec::new()));

    let regions = mock.memory_regions().expect("regions");
    let summary: Vec<_> = regions
        .iter()
        .map(|r| (r.id, r.start.value(), r.end.value(), r.permissions.to_string()))
        .collect();
    assert_eq!(
        summary,
        [
            (MemoryRegionId::new(0), CODE, CODE + 32, "r-x".to_string()),
            (MemoryRegionId::new(1), CODE + 32, CODE + 48, "rw-".to_string()),
            (MemoryRegionId::new(2), 0x8000, 0x8008, "r--".to_string()),
        ]
    );
    assert_eq!(
        mock.images(),
        Ok(vec![LoadedImage {
            path: "/bin/prog".into(),
            load_address: Address::new(CODE),
            build_id: crate::types::BuildIdentity::Unknown,
            role: crate::backend::ImageRole::MainExecutable,
        }])
    );
}

#[test]
#[should_panic(expected = "overlaps")]
fn overlapping_regions_are_a_setup_error()
{
    let _ = MockBackend::new()
        .with_region(Address::new(0x1000), "r-x", vec![0; 16])
        .with_region(Address::new(0x100F), "rw-", vec![0; 1]);
}

#[test]
fn registers_round_trip_and_unknown_thread()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    let mut registers = mock.read_registers(T1).expect("read");
    assert_eq!(registers.pc, Address::new(CODE));
    registers.general[0] = 0x1234;
    registers.sp = Address::new(0x7000);
    mock.write_registers(T1, &registers).expect("write");
    assert_eq!(
        MockRegisters(mock.read_registers(T1).expect("read back")),
        MockRegisters(registers.clone())
    );

    let missing = ThreadId::new(9);
    assert!(matches!(mock.read_registers(missing), Err(BackendError::NotFound(_))));
    assert!(matches!(
        mock.write_registers(missing, &registers),
        Err(BackendError::NotFound(_))
    ));
    assert!(matches!(
        mock.resume(&ResumeRequest::step(missing)),
        Err(BackendError::NotFound(_))
    ));
    assert_eq!(mock.state(), MockState::Stopped);

    let x86 = Registers::new().with_arch(Architecture::X86_64);
    assert!(matches!(mock.write_registers(T1, &x86), Err(BackendError::Unsupported(_))));
}

#[test]
fn wait_without_script_never_blocks()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    let started = std::time::Instant::now();
    assert_eq!(mock.wait(Some(Duration::from_secs(3600))), Ok(None));
    assert!(started.elapsed() < Duration::from_secs(1));
    let Err(BackendError::InvalidState(message)) = mock.wait(None) else {
        panic!("wait(None) with an empty script must fail")
    };
    assert!(message.contains("exhausted"), "{message}");
    assert_eq!(mock.state(), MockState::Running);
}

#[test]
fn simultaneous_events_drain_in_order_and_block_resume()
{
    let t2 = ThreadId::new(2);
    let mut mock = process();
    mock.script_simultaneous([
        MockStop::new(StopEvent::Breakpoint {
            thread: T1,
            pc: Address::new(BP),
        })
        .set_pc(T1, Address::new(BP)),
        MockStop::new(StopEvent::Breakpoint {
            thread: t2,
            pc: Address::new(BP),
        })
        .add_thread(t2, regs_at(BP)),
    ]);
    assert_eq!(mock.script_len(), 2);
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");

    let first = mock.wait(Some(Duration::ZERO)).expect("wait");
    assert_eq!(first.and_then(|e| e.thread()), Some(T1));
    assert_eq!(mock.pending_len(), 1);
    // Effects of the whole group are visible as soon as the process stops.
    assert_eq!(mock.threads(), Ok(vec![T1, t2]));
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.state(), MockState::Stopped);

    let second = mock.wait(Some(Duration::ZERO)).expect("wait");
    assert_eq!(second.and_then(|e| e.thread()), Some(t2));
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
    mock.resume(&ResumeRequest::continue_all()).expect("resume after drain");
}

#[test]
fn interrupt_jumps_ahead_of_the_script()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    mock.launch(&spec()).expect("launch");
    mock.interrupt().expect("interrupt while stopped is a no-op");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));

    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.interrupt().expect("interrupt");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Interrupted { thread: None })));
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(mock.script_len(), 1);

    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Exited { code: 3 })));
    assert_eq!(mock.state(), MockState::NoProcess);
}

#[test]
fn a_scripted_stop_can_win_over_an_interrupt()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::Exited { code: 4 }));
    mock.script_wins_over_interrupt();
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None), "the stop stays queued");
    assert_eq!(mock.script_len(), 1);

    mock.interrupt().expect("interrupt");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Exited { code: 4 })));
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.script_len(), 0);
}

#[test]
fn a_second_interrupt_does_not_queue_another_stop_by_default()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.interrupt().expect("first");
    mock.interrupt().expect("second, still one flag");
    assert_eq!(
        mock.wait(Some(Duration::ZERO)),
        Ok(Some(StopEvent::Interrupted { thread: None }))
    );
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
    assert_eq!(mock.state(), MockState::Running);
}

#[test]
fn each_queued_interrupt_is_its_own_stop()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.queue_each_interrupt();
    mock.interrupt().expect("first");
    mock.interrupt().expect("second");
    assert_eq!(
        mock.wait(Some(Duration::ZERO)),
        Ok(Some(StopEvent::Interrupted { thread: None }))
    );
    assert_eq!(mock.state(), MockState::Stopped);
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(
        mock.wait(Some(Duration::ZERO)),
        Ok(Some(StopEvent::Interrupted { thread: None }))
    );
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
}

#[test]
fn held_scripted_stops_are_delivered_after_the_hold()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::Exited { code: 1 }));
    mock.hold_scripted_stops(1);
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
    assert_eq!(mock.state(), MockState::Running);
    assert_eq!(mock.script_len(), 1);
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(Some(StopEvent::Exited { code: 1 })));
}

#[test]
fn a_dropped_interrupt_queues_no_stop()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.drop_interrupts();
    mock.interrupt().expect("interrupt");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
    assert_eq!(mock.state(), MockState::Running);
    assert!(mock.calls().iter().any(|call| matches!(call, MockCall::Interrupt)));
}

#[test]
fn kill_while_running_and_terminal_signal()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::Killed { signal: 9 }));
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.kill().expect("kill while running");
    assert_eq!(mock.state(), MockState::NoProcess);
    assert!(is_invalid_state(&mock.wait(Some(Duration::ZERO))));

    mock.launch(&spec()).expect("relaunch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Killed { signal: 9 })));
    assert_eq!(mock.state(), MockState::NoProcess);
}

#[test]
fn expected_resume_mismatch_is_refused()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }).expect_resume(ResumeRequest::step(T1)));
    mock.launch(&spec()).expect("launch");
    let Err(BackendError::InvalidState(message)) = mock.resume(&ResumeRequest::continue_all()) else {
        panic!("mismatched resume must fail")
    };
    assert!(message.contains("expected"), "{message}");
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(mock.script_len(), 1);

    let step = ResumeRequest::all(ThreadAction::Suspend).with_thread(T1, ThreadAction::Step);
    mock.resume(&step).expect("equal request");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::SingleStep { thread: T1 })));
}

#[test]
fn script_errors_leave_the_stop_queued()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }).set_pc(ThreadId::new(5), Address::new(0)));
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert!(is_invalid_state(&mock.wait(None)));
    assert_eq!(mock.state(), MockState::Running);
    assert_eq!(mock.script_len(), 1);
}

#[test]
fn injected_failures_fire_once_and_keep_state()
{
    let mut mock = process();
    let denied = BackendError::PermissionDenied("no".into());
    mock.fail_next(MockCallKind::Launch, denied.clone());
    mock.fail_next(
        MockCallKind::ReadMemory,
        BackendError::Os {
            code: 5,
            message: "io".into(),
        },
    );
    assert_eq!(mock.launch(&spec()), Err(denied));
    assert_eq!(mock.state(), MockState::NoProcess);
    mock.launch(&spec()).expect("second launch");
    assert!(matches!(
        mock.read_memory(Address::new(CODE), 1),
        Err(BackendError::Os { code: 5, .. })
    ));
    assert_eq!(mock.read_memory(Address::new(CODE), 1), Ok(vec![0]));
    assert_eq!(mock.calls().len(), 4);
}

#[test]
fn nth_failure_counts_matching_calls_and_queues_by_kind()
{
    let mut mock = process();
    mock.launch(&spec()).unwrap();
    let first = BackendError::PermissionDenied("first".into());
    let second = BackendError::PermissionDenied("second".into());
    mock.fail_on_nth(MockCallKind::ReadMemory, 2, first.clone());
    mock.fail_next(MockCallKind::ReadMemory, second.clone());
    assert_eq!(mock.read_memory(Address::new(CODE), 1), Ok(vec![0]));
    assert!(mock.threads().is_ok()); // A different kind does not consume the countdown.
    assert_eq!(mock.read_memory(Address::new(CODE), 1), Err(first));
    assert_eq!(mock.read_memory(Address::new(CODE), 1), Err(second));
    assert_eq!(mock.read_memory(Address::new(CODE), 1), Ok(vec![0]));
}

#[test]
#[should_panic(expected = "failure index must be one-based")]
fn nth_failure_rejects_zero()
{
    process().fail_on_nth(MockCallKind::Wait, 0, BackendError::PermissionDenied("no".into()));
}

#[test]
fn boxed_mock_is_send_and_shares_state()
{
    let mock = process();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let mut backend: Box<dyn Backend> = Box::new(mock.clone());
    std::thread::spawn(move || {
        backend.launch(&spec())?;
        backend.resume(&ResumeRequest::continue_all())?;
        backend.wait(None)
    })
    .join()
    .expect("thread panicked")
    .expect("backend failed");
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.calls().len(), 3);
}

/// The engine steps one thread while another has a signal, then names that signal for
/// its own thread. The mock does not model held signals; it validates the request and
/// matches it against the script's expectation.
#[test]
fn signal_requests_are_validated_per_thread()
{
    let t2 = ThreadId::new(2);
    let mut mock = process().with_thread(t2, regs_at(CODE));
    mock.script_simultaneous([
        MockStop::new(StopEvent::Breakpoint {
            thread: T1,
            pc: Address::new(BP),
        }),
        MockStop::new(StopEvent::Signal { thread: t2, signal: 30 }),
    ]);
    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }).expect_resume(ResumeRequest::step(T1)));
    let pass_on = ResumeRequest::continue_all().with_signal(t2, 30);
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }).expect_resume(pass_on.clone()));

    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert_eq!(
        mock.wait(None),
        Ok(Some(StopEvent::Breakpoint {
            thread: T1,
            pc: Address::new(BP)
        }))
    );
    assert_eq!(
        mock.wait(Some(Duration::ZERO)),
        Ok(Some(StopEvent::Signal { thread: t2, signal: 30 }))
    );

    // A signal cannot be named for a thread that stays suspended, or for an unknown one.
    assert!(matches!(
        mock.resume(&ResumeRequest::step(T1).with_signal(t2, 30)),
        Err(BackendError::Unsupported(_))
    ));
    assert!(matches!(
        mock.resume(&ResumeRequest::continue_all().with_signal(ThreadId::new(9), 30)),
        Err(BackendError::NotFound(_))
    ));
    assert_eq!(mock.state(), MockState::Stopped);

    mock.resume(&ResumeRequest::step(T1)).expect("step with the signal held");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::SingleStep { thread: T1 })));
    // Continuing without the signal is not what the script expects.
    assert!(is_invalid_state(&mock.resume(&ResumeRequest::continue_all())));
    mock.resume(&pass_on).expect("continue, passing the signal on");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Exited { code: 0 })));
}

#[test]
fn detach_discards_pending_events()
{
    let mut mock = process();
    mock.script_simultaneous([
        MockStop::new(StopEvent::Interrupted { thread: Some(T1) }),
        MockStop::new(StopEvent::Other {
            thread: None,
            reason: "second".into(),
        }),
    ]);
    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.wait(None).expect("first event");
    assert_eq!(mock.pending_len(), 1);
    mock.detach(DetachMode::Resume).expect("detach");
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.pending_len(), 0);

    mock.launch(&spec()).expect("relaunch");
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None));
}

#[test]
fn script_effects_apply_together_or_not_at_all()
{
    let t2 = ThreadId::new(2);
    let mut replacement = regs_at(0x2000);
    replacement.general[5] = 55;
    let mut mock = process().with_thread(t2, regs_at(CODE));
    mock.script(
        MockStop::new(StopEvent::Other {
            thread: Some(T1),
            reason: "effects".into(),
        })
        .set_registers(T1, replacement.clone())
        .remove_thread(t2)
        .write_memory(Address::new(CODE + 32), vec![1, 2, 3]),
    );
    // The first effect is fine, the second names a thread that does not exist.
    mock.script(
        MockStop::new(StopEvent::Interrupted { thread: None })
            .set_pc(T1, Address::new(0x3000))
            .remove_thread(ThreadId::new(9)),
    );

    mock.launch(&spec()).expect("launch");
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    mock.wait(None).expect("stop with effects");
    assert_eq!(mock.peek_threads(), vec![T1]);
    assert_eq!(
        mock.peek_registers(T1).map(MockRegisters),
        Some(MockRegisters(replacement.clone()))
    );
    assert_eq!(mock.peek_memory(Address::new(CODE + 32), 4), Ok(vec![1, 2, 3, 0xAA]));

    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert!(is_invalid_state(&mock.wait(None)));
    // Nothing of the failed group was applied, and the stop is still queued.
    assert_eq!(mock.peek_registers(T1).map(MockRegisters), Some(MockRegisters(replacement)));
    assert_eq!(mock.state(), MockState::Running);
    assert_eq!(mock.script_len(), 1);
}

#[test]
fn absurd_read_length_is_an_error_not_a_panic()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    assert!(matches!(
        mock.read_memory(Address::new(CODE), usize::MAX),
        Err(BackendError::NotFound(_))
    ));
    assert!(matches!(
        mock.peek_memory(Address::new(CODE), usize::MAX),
        Err(BackendError::NotFound(_))
    ));
}

#[test]
fn stop_before_next_resume_refuses_that_resume_once()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    mock.launch(&spec()).expect("launch");
    mock.stop_before_next_resume([
        MockStop::new(StopEvent::Signal { thread: T1, signal: 30 }).set_pc(T1, Address::new(CODE + 4))
    ]);
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None), "nothing pending before the resume");
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(
        mock.peek_registers(T1).map(|registers| registers.pc),
        Some(Address::new(CODE + 4))
    );
    assert_eq!(
        mock.wait(Some(Duration::ZERO)),
        Ok(Some(StopEvent::Signal { thread: T1, signal: 30 }))
    );
    mock.resume(&ResumeRequest::continue_all()).expect("the race is used once");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Exited { code: 0 })));
}

#[test]
fn death_while_stopped_is_a_pending_terminal_event()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    mock.die(StopEvent::Killed { signal: 9 });
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(Some(StopEvent::Killed { signal: 9 })));
    assert_eq!(mock.state(), MockState::NoProcess);

    // `kill` is the other way out, and discards the terminal event.
    mock.launch(&spec()).expect("relaunch");
    mock.die(StopEvent::Exited { code: 1 });
    mock.kill().expect("kill a dead process");
    assert_eq!(mock.state(), MockState::NoProcess);
    assert_eq!(mock.pending_len(), 0);
}

#[test]
fn die_refusing_nth_resume_refuses_it_then_publishes_the_death_late()
{
    let mut mock = process();
    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }));
    mock.launch(&spec()).expect("launch");
    mock.die_refusing_nth_resume(2, StopEvent::Exited { code: 3 }, Duration::from_millis(200));
    mock.resume(&ResumeRequest::step(T1))
        .expect("the first resume is not counted down to");
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::SingleStep { thread: T1 })));
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.state(), MockState::Stopped);
    assert!(matches!(
        mock.write_memory(Address::new(CODE), &[0]),
        Err(BackendError::NotFound(_))
    ));
    assert!(is_invalid_state(&mock.resume(&ResumeRequest::continue_all())));
    let started = Instant::now();
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None), "not published yet");
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "a zero timeout does not sleep"
    );
    assert_eq!(mock.wait(None), Ok(Some(StopEvent::Exited { code: 3 })));
    assert!(started.elapsed() >= Duration::from_millis(150), "published after the delay");
    assert_eq!(mock.state(), MockState::NoProcess);

    // With no delay the next wait takes it, and `kill` is the other way out.
    mock.launch(&spec()).expect("relaunch");
    mock.die_refusing_nth_resume(1, StopEvent::Killed { signal: 9 }, Duration::ZERO);
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(Some(StopEvent::Killed { signal: 9 })));
    mock.launch(&spec()).expect("relaunch");
    mock.die_refusing_nth_resume(1, StopEvent::Killed { signal: 9 }, Duration::from_secs(60));
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    mock.kill().expect("kill a dying process");
    assert!(is_invalid_state(&mock.wait(Some(Duration::ZERO))));

    // `publish_death` ends the delay.
    mock.launch(&spec()).expect("relaunch");
    mock.die_refusing_nth_resume(1, StopEvent::Killed { signal: 9 }, Duration::from_secs(60));
    assert_eq!(mock.resume(&ResumeRequest::continue_all()), Err(BackendError::StopPending));
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(None), "not published yet");
    mock.publish_death();
    assert_eq!(mock.wait(Some(Duration::ZERO)), Ok(Some(StopEvent::Killed { signal: 9 })));
}

#[test]
fn write_registers_keeps_arm64_x29_in_step_with_fp()
{
    let mut mock = process();
    mock.launch(&spec()).expect("launch");
    let mut registers = mock.read_registers(T1).expect("read");
    registers.fp = Address::new(0x7FF0);
    registers.general[29] = 1;
    mock.write_registers(T1, &registers).expect("write");
    let stored = mock.read_registers(T1).expect("read back");
    assert_eq!(stored.fp, Address::new(0x7FF0));
    assert_eq!(stored.general[29], 0x7FF0);
}

#[test]
fn thread_name_reports_configured_names_for_live_threads()
{
    let t2 = ThreadId::new(2);
    let mut mock = process().with_thread_name(T1, "worker");
    assert!(is_invalid_state(&mock.thread_name(T1)));
    mock.launch(&spec()).expect("launch");
    assert_eq!(mock.thread_name(T1), Ok(Some("worker".to_owned())));
    assert!(matches!(mock.thread_name(t2), Err(BackendError::NotFound(_))));
    let named = mock
        .calls()
        .iter()
        .filter(|call| matches!(call, MockCall::ThreadName(_)))
        .count();
    assert_eq!(named, 3);
    assert_eq!(MockCall::ThreadName(T1).kind(), MockCallKind::ThreadName);
}

#[test]
fn pending_stops_lists_queued_stops_without_taking_them()
{
    let t2 = ThreadId::new(2);
    let mut mock = process().with_thread(t2, arm64_registers());
    assert!(is_invalid_state(&mock.pending_stops()));
    mock.launch(&spec()).expect("launch");
    assert_eq!(mock.pending_stops(), Ok(Vec::new()));
    let hit = |thread| StopEvent::Breakpoint {
        thread,
        pc: Address::new(BP),
    };
    mock.script_simultaneous([
        MockStop::new(hit(T1)),
        MockStop::new(hit(t2)),
        MockStop::new(StopEvent::Exited { code: 0 }),
    ]);
    mock.resume(&ResumeRequest::continue_all()).expect("resume");
    assert!(is_invalid_state(&mock.pending_stops()), "running");
    assert_eq!(mock.wait(None), Ok(Some(hit(T1))));
    assert_eq!(mock.pending_stops(), Ok(vec![hit(t2)]), "the terminal event is left out");
    assert_eq!(mock.wait(None), Ok(Some(hit(t2))));
    assert_eq!(MockCall::PendingStops.kind(), MockCallKind::PendingStops);
}
