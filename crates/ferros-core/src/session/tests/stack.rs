use super::*;

#[test]
fn stack_trace_without_images_returns_the_current_frame()
{
    let mock = process();
    let mut session = launched(&mock);
    let frames = session.stack_trace(16).expect("stack trace");
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!(frames[0].pc, Address::new(CODE));
    assert_eq!(frames[0].thread, T1);
    assert!(frames[0].symbol.is_none());
    assert_eq!(mock.take_calls(), [MockCall::ReadRegisters(T1), MockCall::Images]);

    assert!(session.stack_trace(0).expect("zero frames").is_empty());
    assert_eq!(
        session
            .symbolicate(Address::new(CODE))
            .expect("symbolicate")
            .map(|s| s.frames.len()),
        None
    );
}

#[test]
fn stack_trace_reads_memory_through_the_backend_and_skips_bad_images()
{
    // Thread 1 with a frame pointer at 0x2000: saved fp 0, saved lr 0x1010.
    let mut registers = regs_at(CODE);
    registers.fp = Address::new(0x2000);
    registers.sp = Address::new(0x2000);
    let mut stack = vec![0u8; 16];
    stack[8..].copy_from_slice(&0x1010u64.to_le_bytes());
    let mock = MockBackend::new()
        .with_thread(T1, registers)
        .with_region(Address::new(CODE), "r-x", vec![0; 32])
        .with_region(Address::new(0x2000), "rw-", stack)
        .with_image(LoadedImage {
            path: "/nonexistent/ferros-session-test-image".into(),
            load_address: Address::new(CODE),
            build_id: crate::types::BuildIdentity::Unknown,
            role: crate::backend::ImageRole::MainExecutable,
        });
    let mut session = launched(&mock);
    let frames = session.stack_trace(8).expect("stack trace");
    let pcs: Vec<u64> = frames.iter().map(|frame| frame.pc.value()).collect();
    assert_eq!(pcs[..2], [CODE, 0x1010], "{frames:?}");
    assert!(mock.calls().contains(&MockCall::ReadMemory {
        address: Address::new(0x2000),
        len: 8
    }));

    // Symbolication still works after an image failed to load: the backend is asked for
    // its image list and nothing else.
    let _ = mock.take_calls();
    session.symbolicate(Address::new(CODE)).expect("symbolicate");
    assert_eq!(mock.take_calls(), [MockCall::Images]);
}

#[test]
fn runtime_address_reports_the_original_header_failure_once_read()
{
    // Issue #78: an image whose mapped header cannot be parsed is an error naming the
    // cause, not `Ok(None)`, and the result is kept rather than read again.
    let image = LoadedImage {
        path: "/nonexistent/ferros-session-test-image".into(),
        load_address: Address::new(CODE),
        build_id: crate::types::BuildIdentity::Unknown,
        role: crate::backend::ImageRole::MainExecutable,
    };
    let mock = process().with_image(image.clone());
    let mut session = launched(&mock);
    let _ = mock.take_calls();
    for _ in 0..2 {
        let error = session
            .runtime_address(&image, 0x1_0000_0000)
            .expect_err("unparseable header");
        let DebuggerError::ImageMapping { path, detail } = &error else {
            panic!("unexpected error {error}");
        };
        assert_eq!(path, &image.path);
        assert!(detail.contains("mock header at"), "{detail}");
    }
    assert_eq!(
        mock.take_calls(),
        [
            MockCall::Images,
            MockCall::ReadMemory {
                address: Address::new(CODE),
                len: MockObjectFormat::HEADER_SIZE
            },
            MockCall::Images
        ]
    );
    let moved = LoadedImage {
        load_address: Address::new(CODE + 0x1000),
        ..image
    };
    assert_eq!(session.runtime_address(&moved, 0x1_0000_0000).expect("not loaded"), None);
}

#[test]
fn symbolicate_reports_an_unreadable_image_every_time_and_stack_traces_continue()
{
    // Issue #85: a mapped image whose file cannot be read is an error carrying the
    // original failure on every request, not a silent `Ok(None)` cached after the first.
    const IMAGE: u64 = 0x10_0000;
    let image = LoadedImage {
        path: "/nonexistent/ferros-session-test-image".into(),
        load_address: Address::new(IMAGE),
        build_id: crate::types::BuildIdentity::Unknown,
        role: crate::backend::ImageRole::MainExecutable,
    };
    let mock = MockBackend::new()
        .with_thread(T1, regs_at(IMAGE + 0x40))
        .with_region(Address::new(IMAGE), "r-x", mapped_text_header())
        .with_image(image.clone());
    let mut session = launched(&mock);
    for _ in 0..2 {
        let error = session.symbolicate(Address::new(IMAGE + 0x40)).expect_err("unreadable image");
        let DebuggerError::SymbolLoad { path, source } = &error else {
            panic!("unexpected error {error}");
        };
        assert_eq!(path, &image.path);
        assert!(
            matches!(&**source, DebuggerError::Io(io) if io.kind() == std::io::ErrorKind::NotFound),
            "{source}"
        );
        assert!(error.to_string().contains("ferros-session-test-image"), "{error}");
    }
    // Stack traces still return raw frames.
    let frames = session.stack_trace(4).expect("stack trace");
    assert_eq!(frames[0].pc, Address::new(IMAGE + 0x40));
    assert!(frames[0].symbol.is_none());
}

#[test]
fn stack_trace_ignores_unsupported_image_listing()
{
    let mock = process();
    mock.fail_next(MockCallKind::Images, BackendError::Unsupported("no images".into()));
    let mut session = launched(&mock);
    assert_eq!(session.stack_trace(4).expect("stack trace").len(), 1);

    mock.fail_next(
        MockCallKind::Images,
        BackendError::Os {
            code: 4,
            message: "image list".into(),
        },
    );
    assert!(matches!(
        session.stack_trace(4),
        Err(DebuggerError::Backend(BackendError::Os { code: 4, .. }))
    ));
}

fn two_frame_threads() -> MockBackend
{
    let mut r1 = regs_at(CODE);
    r1.fp = Address::new(0x2000);
    r1.sp = Address::new(0x2000);
    let mut stack1 = vec![0u8; 16];
    stack1[8..].copy_from_slice(&0x1010u64.to_le_bytes());

    let mut r2 = regs_at(CODE + 4);
    r2.fp = Address::new(0x2100);
    r2.sp = Address::new(0x2100);
    let mut stack2 = vec![0u8; 16];
    stack2[8..].copy_from_slice(&0x1014u64.to_le_bytes());

    MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(T1, r1)
        .with_thread(T2, r2)
        .with_region(Address::new(CODE), "r-x", vec![0; 32])
        .with_region(Address::new(0x2000), "rw-", stack1)
        .with_region(Address::new(0x2100), "rw-", stack2)
}

fn count_reg_reads(calls: &[MockCall], thread: ThreadId) -> usize
{
    calls.iter().filter(|call| *call == &MockCall::ReadRegisters(thread)).count()
}

fn count_mem_reads(calls: &[MockCall]) -> usize
{
    calls
        .iter()
        .filter(|call| matches!(call, MockCall::ReadMemory { .. }))
        .count()
}

#[test]
fn frame_variables_caches_unwind_within_one_stop_and_invalidates_on_resume()
{
    let mock = two_frame_threads();
    let mut session = launched(&mock);
    assert_eq!(session.selected_thread(), Some(T1));

    // First call unwinds T1 once.
    assert!(session.frame_variables(0).expect("vars 1").is_empty());
    let first = mock.take_calls();
    assert_eq!(count_reg_reads(&first, T1), 1);
    assert!(count_mem_reads(&first) > 0);

    // Second call in the same stop reuses the cached unwind.
    assert!(session.frame_variables(0).expect("vars 2").is_empty());
    let second = mock.take_calls();
    assert_eq!(count_reg_reads(&second, T1), 0);
    assert_eq!(count_mem_reads(&second), 0);

    // Querying another thread caches per thread and leaves the selected thread unchanged.
    assert!(session.frame_variables_for(T2, 0).expect("t2 vars 1").is_empty());
    assert_eq!(session.selected_thread(), Some(T1));
    let t2_first = mock.take_calls();
    assert_eq!(count_reg_reads(&t2_first, T2), 1);
    assert!(count_mem_reads(&t2_first) > 0);

    assert!(session.frame_variables_for(T2, 0).expect("t2 vars 2").is_empty());
    let t2_second = mock.take_calls();
    assert_eq!(count_reg_reads(&t2_second, T2), 0);
    assert_eq!(count_mem_reads(&t2_second), 0);

    // Resuming and stopping invalidates the cache.
    mock.script(MockStop::new(StopEvent::Interrupted { thread: None }));
    session.resume().expect("resume");
    session.wait(None).expect("wait");
    let _ = mock.take_calls();

    assert!(session.frame_variables(0).expect("vars after resume").is_empty());
    let after_resume = mock.take_calls();
    assert_eq!(count_reg_reads(&after_resume, T1), 1);
    assert!(count_mem_reads(&after_resume) > 0);
}

#[test]
fn stack_cache_respects_frame_budget_and_truncates_from_complete_traces()
{
    let mut r1 = regs_at(CODE);
    r1.fp = Address::new(0x2000);
    r1.sp = Address::new(0x2000);
    let mut stack = vec![0u8; 0x30];
    stack[0..8].copy_from_slice(&0x2010u64.to_le_bytes());
    stack[8..16].copy_from_slice(&0x1008u64.to_le_bytes());
    stack[16..24].copy_from_slice(&0u64.to_le_bytes());
    stack[24..32].copy_from_slice(&0x1010u64.to_le_bytes());

    let mock = MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(T1, r1)
        .with_region(Address::new(CODE), "r-x", vec![0; 32])
        .with_region(Address::new(0x2000), "rw-", stack);
    let mut session = launched(&mock);

    // Budget 1 yields 1 frame (truncated, not complete).
    assert!(session.frame_variables(0).expect("frame 0").is_empty());
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 1);

    // Budget 2 exceeds truncated budget 1, so it re-unwinds.
    assert!(session.frame_variables(1).expect("frame 1").is_empty());
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 1);

    // Smaller budget hits the cached trace.
    assert!(session.frame_variables(0).expect("frame 0 cached").is_empty());
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 0);

    // Unwinding up to 10 reaches the bottom (3 frames < 10 -> complete).
    let full = session.stack_trace_with_registers(10).expect("full trace");
    assert_eq!(full.frames().len(), 3);
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 1);

    // Larger budget still hits because the cached trace is complete.
    let wider = session.stack_trace_with_registers(20).expect("wider trace");
    assert_eq!(wider.frames().len(), 3);
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 0);

    // Smaller budget truncates frames, lookups, and frame_registers accurately.
    let shorter = session.stack_trace_with_registers(2).expect("shorter trace");
    assert_eq!(shorter.frames().len(), 2);
    assert!(shorter.frame_registers(1).is_some());
    assert!(shorter.frame_registers(2).is_none());
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 0);
}

#[test]
fn stack_cache_invalidates_on_mutations_steps_and_image_changes()
{
    let mock = two_frame_threads();
    let mut session = launched(&mock);

    let assert_reunwinds = |session: &mut Session, mock: &MockBackend, label: &str| {
        let _ = mock.take_calls();
        session.stack_trace(8).expect(label);
        assert_eq!(count_reg_reads(&mock.take_calls(), T1), 1, "{label} did not invalidate cache");
        // Second call hits again.
        session.stack_trace(8).expect(label);
        assert_eq!(count_reg_reads(&mock.take_calls(), T1), 0, "{label} did not re-cache");
    };

    session.stack_trace(8).expect("warm cache");
    assert_eq!(count_reg_reads(&mock.take_calls(), T1), 1);

    // Register write invalidates.
    let regs = regs_at(CODE);
    session.write_registers(&regs).expect("write registers");
    assert_reunwinds(&mut session, &mock, "write_registers");

    // Memory write invalidates.
    session.write_memory(Address::new(0x2000), &[0; 8]).expect("write memory");
    assert_reunwinds(&mut session, &mock, "write_memory");

    // Breakpoint insert/disable/enable/remove invalidate.
    let bp = session.add_address_breakpoint(software(BP)).expect("add breakpoint");
    assert_reunwinds(&mut session, &mock, "add_breakpoint");
    session.disable_address_breakpoint(bp).expect("disable breakpoint");
    assert_reunwinds(&mut session, &mock, "disable_breakpoint");
    session.enable_address_breakpoint(bp).expect("enable breakpoint");
    assert_reunwinds(&mut session, &mock, "enable_breakpoint");
    session.remove_address_breakpoint(bp).expect("remove breakpoint");
    assert_reunwinds(&mut session, &mock, "remove_breakpoint");

    // Step instruction invalidates.
    mock.script(MockStop::new(StopEvent::SingleStep { thread: T1 }));
    session.step_instruction(T1).expect("step");
    session.wait(None).expect("wait");
    assert_reunwinds(&mut session, &mock, "step_instruction");

    // Image-list change within the same stop invalidates (#244).
    mock.set_images(vec![LoadedImage {
        path: "/nonexistent/ferros-session-new-image".into(),
        load_address: Address::new(CODE),
        build_id: crate::types::BuildIdentity::Unknown,
        role: crate::backend::ImageRole::MainExecutable,
    }]);
    assert_reunwinds(&mut session, &mock, "set_images");
}
