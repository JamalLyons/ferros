//! Portable break-on-panic tests over `MockBackend`, `MockObjectFormat`, and `MockRuntime`.

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, ImageRole, LaunchSpec, LoadedImage};
use ferros_core::objfile::mock::{MockObjectFormat, MockObjectImage};
use ferros_core::runtime::mock::MockRuntime;
use ferros_core::{Address, BreakpointLocation, BuildIdentity, DebuggerError, Session, StopEvent, arch};

use crate::backend_mock::helpers::{BREAKPOINT, IMAGE_BASE, MultiSiteImage, SECOND_SITE, THREAD};

const BASE: u64 = 0x5_0000_0000;
const PANIC_ENTRY: u64 = BASE + 0x1040;
const OTHER_PC: u64 = BASE + 0x1000;
const PANIC_SYMBOL: &str = "mock_panic_entry";
const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5];

fn panic_mock() -> MockBackend
{
    let symbols = MockObjectImage::new(BASE + 0x1000..BASE + 0x1100, BASE + 0x4000, BASE + 0x5000)
        .with_symbol(OTHER_PC, "mock_main")
        .with_symbol(PANIC_ENTRY, PANIC_SYMBOL);
    let mut code = vec![0u8; 0x100];
    for chunk in code.as_chunks_mut::<4>().0 {
        *chunk = NOP;
    }
    let mut registers = arm64_registers();
    registers.pc = Address::new(OTHER_PC);
    MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", symbols.header_bytes())
        .with_region(Address::new(BASE + 0x1000), "r-x", code)
        .with_region(Address::new(BASE + 0x4000), "r--", symbols.table_bytes())
        .with_region(Address::new(BASE + 0x5000), "r--", symbols.name_bytes())
        .with_image(LoadedImage {
            path: "/mock/prog".into(),
            load_address: Address::new(BASE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        })
}

#[test]
fn break_on_panic_arms_traps_classifies_stop_and_disarms_cleanly()
{
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);

    // Enabling before launch records the setting and arms at launch.
    assert!(!session.break_on_panic());
    session.set_break_on_panic(true).expect("enable before launch");
    assert!(session.break_on_panic());

    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    let trap = arch::Arm64::TRAP_INSTRUCTION;
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        trap,
        "panic entry must be trapped on launch"
    );

    // Hitting the trap classifies as StopEvent::Panic (with message None without DWARF).
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: Address::new(PANIC_ENTRY),
        })
        .set_pc(THREAD, Address::new(PANIC_ENTRY)),
    );
    session.resume().expect("resume");
    let stop = session.wait(None).expect("wait").expect("stop");
    assert_eq!(
        stop,
        StopEvent::Panic {
            thread: THREAD,
            pc: Address::new(PANIC_ENTRY),
            message: None,
        }
    );

    // Disabling restores original bytes.
    session.set_break_on_panic(false).expect("disable");
    assert!(!session.break_on_panic());
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        NOP,
        "original instruction must be restored on disarm"
    );
}

#[test]
fn break_on_panic_requires_stopped_session_and_persists_across_relaunch()
{
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");

    session.set_break_on_panic(true).expect("enable");
    session.resume().expect("resume");
    assert!(
        matches!(session.set_break_on_panic(false), Err(DebuggerError::NotStopped)),
        "must reject changes while running"
    );

    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 0 }));
    assert!(session.break_on_panic(), "setting survives process exit");

    // Relaunch re-arms automatically.
    session.launch(&LaunchSpec::new("/mock/prog")).expect("relaunch");
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );
}

#[test]
fn no_runtime_traps_nothing_when_break_on_panic_is_enabled()
{
    let mock = panic_mock();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    session.set_break_on_panic(true).expect("enable with NoRuntime");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
}

#[test]
fn controller_can_toggle_break_on_panic_while_running()
{
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");

    controller
        .start(Target::Launch(LaunchSpec::new("/mock/prog")))
        .expect("start");
    assert!(!controller.break_on_panic().expect("query initial"));
    controller.resume(ResumeMode::Continue).expect("resume");
    assert!(matches!(
        controller.next_event(Some(Duration::from_secs(2))),
        Ok(Some(ControllerEvent::Continued { .. }))
    ));

    // Toggling while running interrupts internally, plants the trap, and resumes quietly.
    controller.set_break_on_panic(true).expect("enable while running");
    assert!(controller.break_on_panic().expect("query enabled"));
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );
    // No spurious Interrupted event was published.
    assert!(
        controller
            .next_event(Some(Duration::from_millis(20)))
            .expect("poll")
            .is_none()
    );
}

#[test]
fn user_breakpoint_on_panic_entry_delete_and_disarm_leaves_no_leak()
{
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");

    let first = session
        .set_breakpoint(BreakpointLocation::Address(Address::new(PANIC_ENTRY)))
        .expect("first logical bp");
    let second = session
        .set_breakpoint(BreakpointLocation::Address(Address::new(PANIC_ENTRY)))
        .expect("second logical bp");
    session.set_break_on_panic(true).expect("arm panic hooks");

    // Hitting the shared site classifies as Panic and does not bump user hit counts.
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: Address::new(PANIC_ENTRY),
        })
        .set_pc(THREAD, Address::new(PANIC_ENTRY)),
    );
    session.resume().expect("resume");
    let stop = session.wait(None).expect("wait").expect("stop");
    assert!(matches!(stop, StopEvent::Panic { .. }));
    assert!(
        session.breakpoints().iter().all(|bp| bp.hit_count == 0),
        "panic stop must not record a user breakpoint hit"
    );
    assert!(
        session.address_traps().iter().all(|bp| bp.hit_count == 0),
        "panic stop must not record a low-level breakpoint hit"
    );

    // Disable both user breakpoints -> owner transitions User -> Disabled while trap stays armed.
    session.disable_breakpoint(first).expect("disable first");
    session.disable_breakpoint(second).expect("disable second");
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );

    // Delete both disabled breakpoints -> owner must demote Disabled -> Private.
    session.delete_breakpoint(first).expect("delete first");
    session.delete_breakpoint(second).expect("delete second");
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION,
        "panic hook keeps trap armed while enabled"
    );

    // Disarming restores original bytes and leaves no leaked entry in the breakpoint table.
    session.set_break_on_panic(false).expect("disarm");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
    assert!(
        session.address_traps().is_empty(),
        "no leaked breakpoint entry after disarming: {:?}",
        session.address_traps()
    );
}

#[test]
fn remove_breakpoint_on_panic_hook_id_rearms_on_sync()
{
    use ferros_core::backend::BackendError;
    use ferros_core::backend::mock::MockCallKind;

    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    session.set_break_on_panic(true).expect("arm");

    let initial = session.address_traps();
    assert_eq!(initial.len(), 1);
    assert!(initial[0].enabled);

    // A failed detach restores traps and marks them disabled without ending the session.
    mock.fail_next(MockCallKind::Detach, BackendError::PermissionDenied("detach refused".into()));
    session.detach().expect_err("detach fails");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
    assert!(!session.address_traps()[0].enabled);

    // Re-arming notices the disabled trap and plants it again.
    session.set_break_on_panic(true).expect("re-arm");
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );
    let rearmed = session.address_traps();
    assert_eq!(rearmed.len(), 1);
    assert!(rearmed[0].enabled);

    // Disarm cleans up completely.
    session.set_break_on_panic(false).expect("disarm");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
    assert!(session.address_traps().is_empty());
}

#[test]
fn failed_detach_rearm_recomputes_owner_so_disarm_restores_trap()
{
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");

    let _user_bp = session
        .set_breakpoint(BreakpointLocation::Address(Address::new(PANIC_ENTRY)))
        .expect("logical bp");
    session.set_break_on_panic(true).expect("arm");

    // Failed detach disables all traps and marks the logical breakpoint disabled while keeping
    // the session attached and stopped.
    mock.fail_next(
        MockCallKind::Detach,
        BackendError::Os {
            code: 1,
            message: "detach refused".into(),
        },
    );
    assert!(session.detach().is_err());
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);

    // Re-arming re-enables the trap and recomputes ownership from the now-disabled logical bp.
    session.set_break_on_panic(true).expect("re-arm after failed detach");
    assert_eq!(
        mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );

    // Disarming must restore the trap instead of leaving it armed for a disabled user bp.
    session.set_break_on_panic(false).expect("disarm");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
}

#[test]
fn failed_delete_rollback_keeps_panic_hook_owner_intact()
{
    // A logical breakpoint resolved to two sites (BREAKPOINT and SECOND_SITE), where
    // BREAKPOINT is also a panic entry: if restoring SECOND_SITE fails during
    // delete_breakpoint, rollback must not have demoted the panic hook owner on BREAKPOINT.
    let (multi_image, _) = MultiSiteImage::new();
    let symbols = MockObjectImage::new(
        IMAGE_BASE.value()..IMAGE_BASE.value() + 0x2000,
        IMAGE_BASE.value() + 0x4000,
        IMAGE_BASE.value() + 0x5000,
    )
    .with_mapping(IMAGE_BASE.value(), 0x2000)
    .with_symbol(BREAKPOINT.value(), PANIC_SYMBOL);
    let mut mapped = symbols.header_bytes();
    mapped.resize(0x2000, 0x1F);
    let mut registers = arm64_registers();
    registers.pc = IMAGE_BASE;
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(IMAGE_BASE, "r-x", mapped)
        .with_region(Address::new(IMAGE_BASE.value() + 0x4000), "r--", symbols.table_bytes())
        .with_region(Address::new(IMAGE_BASE.value() + 0x5000), "r--", symbols.name_bytes())
        .with_image(LoadedImage {
            path: multi_image.0.clone(),
            load_address: IMAGE_BASE,
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        });
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new(&multi_image.0)).expect("launch");

    let bp = session
        .set_breakpoint(BreakpointLocation::Function("multi".into()))
        .expect("two-site logical bp");
    assert_eq!(
        session.breakpoints()[0]
            .sites
            .iter()
            .map(|site| site.address)
            .collect::<Vec<_>>(),
        vec![BREAKPOINT, SECOND_SITE]
    );
    session.set_break_on_panic(true).expect("arm panic hook");

    // Fail the memory write that restores SECOND_SITE during delete_breakpoint.
    mock.fail_next(
        MockCallKind::WriteMemory,
        BackendError::Os {
            code: 1,
            message: "write fault".into(),
        },
    );
    assert!(session.delete_breakpoint(bp).is_err());

    // Because delete_breakpoint rolled back, the logical breakpoint still owns BREAKPOINT,
    // so disarming break-on-panic must keep the trap at BREAKPOINT armed.
    session.set_break_on_panic(false).expect("disarm panic hook");
    assert_eq!(
        mock.peek_memory(BREAKPOINT, 4).expect("entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION,
        "rolled-back delete must not have demoted panic hook ownership"
    );
}

#[test]
fn unloaded_library_drops_stale_panic_hook()
{
    const LIB_BASE: u64 = 0x6_0000_0000;
    const LIB_PANIC: u64 = LIB_BASE + 0x1020;

    let lib_symbols = MockObjectImage::new(LIB_BASE + 0x1000..LIB_BASE + 0x1100, LIB_BASE + 0x4000, LIB_BASE + 0x5000)
        .with_mapping(LIB_BASE, 0x2000)
        .with_symbol(LIB_PANIC, PANIC_SYMBOL);
    let mut lib_mapped = lib_symbols.header_bytes();
    lib_mapped.resize(0x1000, 0);
    for _ in 0..(0x100 / 4) {
        lib_mapped.extend_from_slice(&NOP);
    }

    let main_image = LoadedImage {
        path: "/mock/prog".into(),
        load_address: Address::new(BASE),
        build_id: BuildIdentity::Unknown,
        role: ImageRole::MainExecutable,
    };
    let lib_image = LoadedImage {
        path: "/mock/libplugin.so".into(),
        load_address: Address::new(LIB_BASE),
        build_id: BuildIdentity::Unknown,
        role: ImageRole::Library,
    };
    let mock = panic_mock()
        .with_region(Address::new(LIB_BASE), "r-x", lib_mapped)
        .with_region(Address::new(LIB_BASE + 0x4000), "r--", lib_symbols.table_bytes())
        .with_region(Address::new(LIB_BASE + 0x5000), "r--", lib_symbols.name_bytes())
        .with_image(lib_image);

    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    session.set_break_on_panic(true).expect("arm both images");
    assert_eq!(
        mock.peek_memory(Address::new(LIB_PANIC), 4).expect("lib entry bytes"),
        arch::Arm64::TRAP_INSTRUCTION
    );
    assert_eq!(session.address_traps().len(), 2);

    // Simulate dlclose: remove the library from the image list, then take a stop so
    // sync_panic_hooks runs and prunes the unloaded hook.
    mock.set_images(vec![main_image]);
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 5,
    }));
    session.resume().expect("resume");
    let _ = session.wait(None).expect("wait");

    assert_eq!(
        session.address_traps().len(),
        1,
        "stale hook from unloaded library must be dropped"
    );
    session.set_break_on_panic(false).expect("disarm remaining");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("main entry"), NOP);
    assert!(session.address_traps().is_empty());
}

#[test]
fn failed_image_listing_at_a_stop_keeps_panic_hooks_and_restores_on_disarm()
{
    // A stop while the loader is changing the image list makes `images()` fail. That is
    // no evidence any image was unloaded: dropping the hook would orphan its trap in the
    // code, and the next arm would record the trap as the "original" instruction.
    let mock = panic_mock();
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    session.set_break_on_panic(true).expect("arm");
    assert_eq!(session.address_traps().len(), 1);

    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 5,
    }));
    session.resume().expect("resume");
    mock.fail_next(
        MockCallKind::Images,
        BackendError::Os {
            code: 5,
            message: "loader is modifying the image list".into(),
        },
    );
    let _ = session.wait(None).expect("wait");
    assert!(
        session.address_traps().len() == 1,
        "a failed image listing must not drop the panic hook"
    );

    // The next stop lists images normally; the hook is still owned and disarm restores
    // the original instruction instead of writing the trap back.
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 5,
    }));
    session.resume().expect("resume");
    let _ = session.wait(None).expect("wait");
    session.set_break_on_panic(false).expect("disarm");
    assert_eq!(mock.peek_memory(Address::new(PANIC_ENTRY), 4).expect("entry bytes"), NOP);
    assert!(session.address_traps().is_empty());
}

#[test]
fn no_runtime_skips_scanning_and_absent_or_failed_images_cache_across_stops()
{
    const UNREADABLE_BASE: u64 = 0x7_0000_0000;

    // 1. NoRuntime: enabling break-on-panic must not list images or read headers.
    let mock = panic_mock();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
    let calls_before = mock.calls().len();
    session.set_break_on_panic(true).expect("enable with NoRuntime");
    let calls_after = &mock.calls()[calls_before..];
    assert!(
        calls_after.is_empty(),
        "NoRuntime should make zero backend calls when arming, got: {calls_after:?}"
    );

    // 2. Absent-build and unreadable-symtab images are cached after their first scan and
    // not rescanned on subsequent stops.
    let empty_symbols =
        MockObjectImage::new(BASE + 0x1000..BASE + 0x1100, BASE + 0x4000, BASE + 0x5000).with_symbol(OTHER_PC, "mock_main");
    let broken_lib = MockObjectImage::new(
        UNREADABLE_BASE + 0x1000..UNREADABLE_BASE + 0x1100,
        UNREADABLE_BASE + 0x4000,
        UNREADABLE_BASE + 0x5000,
    )
    .with_mapping(UNREADABLE_BASE, 0x2000)
    .with_symbol(UNREADABLE_BASE + 0x1000, "broken_sym");
    let mut code = vec![0u8; 0x100];
    for chunk in code.as_chunks_mut::<4>().0 {
        *chunk = NOP;
    }
    let mut registers = arm64_registers();
    registers.pc = Address::new(OTHER_PC);
    let mock = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(Address::new(BASE), "r-x", empty_symbols.header_bytes())
        .with_region(Address::new(BASE + 0x1000), "r-x", code)
        .with_region(Address::new(BASE + 0x4000), "r--", empty_symbols.table_bytes())
        .with_region(Address::new(BASE + 0x5000), "r--", empty_symbols.name_bytes())
        // Header is mapped so `has_mapping()` is true, but the symbol table at +0x4000 is
        // intentionally unmapped so `scan_panic_entries` fails and caches the failure.
        .with_region(Address::new(UNREADABLE_BASE), "r-x", broken_lib.header_bytes())
        .with_image(LoadedImage {
            path: "/mock/absent_prog".into(),
            load_address: Address::new(BASE),
            build_id: BuildIdentity::Absent,
            role: ImageRole::MainExecutable,
        })
        .with_image(LoadedImage {
            path: "/mock/unreadable.so".into(),
            load_address: Address::new(UNREADABLE_BASE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::Library,
        });
    let runtime = MockRuntime::new().with_panic_entry(PANIC_SYMBOL).into_shared();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared()).with_runtime(runtime);
    session.launch(&LaunchSpec::new("/mock/absent_prog")).expect("launch");
    session.set_break_on_panic(true).expect("initial scan");

    let calls_before = mock.calls().len();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 5,
    }));
    session.resume().expect("resume");
    let _ = session.wait(None).expect("wait");
    let rescan_reads: Vec<_> = mock.calls()[calls_before..]
        .iter()
        .filter(|call| {
            matches!(
                call,
                MockCall::ReadMemory { address, .. }
                    if (address.value() >= BASE + 0x4000 && address.value() < BASE + 0x6000)
                        || (address.value() >= UNREADABLE_BASE && address.value() < UNREADABLE_BASE + 0x6000)
            )
        })
        .cloned()
        .collect();
    assert!(
        rescan_reads.is_empty(),
        "cached Absent-build and failed images must not be rescanned on subsequent stops: {rescan_reads:?}"
    );
}
