//! Portable break-on-panic tests over `MockBackend`, `MockObjectFormat`, and `MockRuntime`.

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
use ferros_core::backend::{ImageRole, LaunchSpec, LoadedImage};
use ferros_core::objfile::mock::{MockObjectFormat, MockObjectImage};
use ferros_core::runtime::mock::MockRuntime;
use ferros_core::{Address, BuildIdentity, DebuggerError, Session, StopEvent, arch};

use crate::helpers::THREAD;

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
    let controller = Controller::spawn(session, ControllerOptions::default());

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
