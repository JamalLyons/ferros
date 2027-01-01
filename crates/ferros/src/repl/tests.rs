//! The command loop against the scripted `MockBackend`.

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use ferros_core::backend::LoadedImage;
use ferros_core::backend::mock::{MockBackend, MockCallKind, MockState, MockStop, arm64_registers};
use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat, MockObjectImage};
use ferros_core::{Address, LaunchSpec, ProcessId, Session, StopEvent, ThreadId};

use super::commands::{find, parse_address, parse_number};
use super::jobs::NoJobControl;
use super::{Debugger, Input, PROMPT, SessionDefaults, Target, TerminalSignals};

pub(crate) const THREAD: ThreadId = ThreadId::new(7);
const CODE: u64 = 0x1_0000;
pub(crate) const TEST_TERMINAL_SIGNALS: TerminalSignals = TerminalSignals {
    suppress_on_continue: &[2, 18],
    background_io: &[21, 22],
};

pub(crate) fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(CODE);
    MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(CODE), "r-x", (0u8..64).collect::<Vec<_>>())
        .with_image(LoadedImage {
            path: "/bin/prog".into(),
            load_address: Address::new(CODE),
            build_id: ferros_core::types::BuildIdentity::Unknown,
            role: ferros_core::backend::ImageRole::MainExecutable,
        })
}

fn session(mock: &MockBackend) -> Session
{
    Session::new(Box::new(mock.clone()), MockObjectFormat::shared())
}

pub(crate) struct Transcript
{
    pub(crate) ok: bool,
    pub(crate) out: String,
    pub(crate) err: String,
}

fn run_with(
    mock: &MockBackend,
    target: Target,
    input: Input<Cursor<Vec<u8>>>,
    terminal_signals: TerminalSignals,
) -> Transcript
{
    let (mut debugger, _) = Debugger::start(session(mock), target, terminal_signals, None).expect("start");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let ok = super::run(
        &mut debugger,
        input,
        &mut out,
        &mut err,
        &AtomicBool::new(false),
        &mut NoJobControl,
    );
    Transcript {
        ok,
        out: String::from_utf8(out).expect("utf-8"),
        err: String::from_utf8(err).expect("utf-8"),
    }
}

pub(crate) fn batch(mock: &MockBackend, commands: &[&str]) -> Transcript
{
    let lines = commands.iter().map(|line| (*line).to_owned()).collect();
    run_with(
        mock,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        Input::Lines(lines),
        TEST_TERMINAL_SIGNALS,
    )
}

#[test]
fn numbers_and_addresses_parse()
{
    assert_eq!(parse_number("0x10"), Ok(16));
    assert_eq!(parse_number("0XfF"), Ok(255));
    assert_eq!(parse_number("42"), Ok(42));
    assert_eq!(parse_number("1_000"), Ok(1000));
    assert!(parse_number("0x").is_err());
    assert!(parse_number("ten").is_err());
    assert!(parse_number("-1").is_err());
    assert_eq!(parse_address("*0x1000"), Ok(Address::new(0x1000)));
    assert_eq!(parse_address("* 0x1000"), Ok(Address::new(0x1000)));
    assert_eq!(parse_address("4096"), Ok(Address::new(4096)));
    assert!(parse_address("*").is_err());
}

#[test]
fn aliases_find_their_commands()
{
    assert_eq!(find("c").map(|command| command.names()[0]), Some("continue"));
    assert_eq!(find("q").map(|command| command.names()[0]), Some("quit"));
    assert_eq!(find("p").map(|command| command.names()[0]), Some("print"));
    assert_eq!(find("fin").map(|command| command.names()[0]), Some("finish"));
    assert_eq!(find("f").map(|command| command.names()[0]), Some("frame"));
    assert!(find("nope").is_none());
}

#[test]
fn every_command_name_is_unique()
{
    let mut names: Vec<&str> = super::commands::COMMANDS
        .iter()
        .flat_map(|command| command.names().iter().copied())
        .collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count, "a name or alias is registered twice");
}

#[test]
fn unknown_command_reports_an_error_and_the_next_command_runs()
{
    let mock = mock();
    let t = batch(&mock, &["frobnicate", "status"]);
    assert!(!t.ok);
    assert_eq!(
        t.err,
        "error: unknown command 'frobnicate' (try 'help')\nhint: Run `help` to list the commands.\n"
    );
    assert!(
        t.out
            .contains("(ferros) frobnicate\n(ferros) status\nstatus: stopped (pid 42, thread 7)\n"),
        "{}",
        t.out
    );
}

#[test]
fn successful_batch_succeeds_and_skips_blank_lines_and_comments()
{
    let mock = mock();
    let t = batch(&mock, &["", "# a comment", "help"]);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.starts_with("(ferros) help\n"), "{}", t.out);
    assert!(t.out.contains("continue "), "{}", t.out);
}

#[test]
fn continue_prints_the_exit()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    let t = batch(&mock, &["continue", "status"]);
    assert!(t.ok, "{}", t.err);
    assert!(
        t.out.contains("(ferros) continue\nprocess exited with status 3\n"),
        "{}",
        t.out
    );
    assert!(
        t.out.contains("status: exited\n  process exited with status 3\n"),
        "{}",
        t.out
    );
    // Nothing is left to kill at the end.
    assert!(!t.out.contains("killed process"), "{}", t.out);
}

#[test]
fn breakpoint_stop_names_the_breakpoint()
{
    let mock = mock();
    let address = CODE + 8;
    mock.script(MockStop::new(StopEvent::Breakpoint {
        thread: THREAD,
        pc: Address::new(address),
    }));
    let t = batch(&mock, &[&format!("break *{address:#x}"), "c", "breakpoints"]);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.contains(&format!("breakpoint 1 at {address:#x}\n")), "{}", t.out);
    assert!(
        t.out.contains(&format!("stopped: breakpoint 1 at {address:#x} (thread 7)\n")),
        "{}",
        t.out
    );
    assert!(t.out.contains(&format!("1 *{address:#x} enabled hits=1\n")), "{}", t.out);
}

#[test]
fn memory_prints_a_hexdump_of_64_bytes_by_default()
{
    let mock = mock();
    let t = batch(&mock, &[&format!("memory {CODE:#x}"), &format!("x *{CODE} 2")]);
    assert!(t.ok, "{}", t.err);
    let rows: Vec<&str> = t.out.lines().filter(|line| line.starts_with("0x000000000001")).collect();
    assert_eq!(rows.len(), 5, "{}", t.out);
    assert!(rows[0].starts_with("0x0000000000010000  00 01 02 03"), "{}", t.out);
    assert!(rows[3].starts_with("0x0000000000010030  30 31 32"), "{}", t.out);
    assert!(rows[4].starts_with("0x0000000000010000  00 01   "), "{}", t.out);
}

#[test]
fn disassemble_marks_the_pc_and_lists_from_an_address()
{
    let mock = mock();
    let t = batch(&mock, &["dis pc 4", &format!("disassemble *{:#x} 2", CODE + 4)]);
    assert!(t.ok, "{}", t.err);
    let lines: Vec<&str> = t.out.lines().filter(|line| line.contains(": ")).collect();
    assert_eq!(lines.len(), 6, "{}", t.out);
    assert!(lines[0].starts_with(&format!("=> {CODE:#x}")), "{}", t.out);
    assert!(lines[1].starts_with(&format!("   {:#x}", CODE + 4)), "{}", t.out);
    // A listing that does not start at the pc marks nothing.
    assert!(lines[4].starts_with(&format!("   {:#x}", CODE + 4)), "{}", t.out);
    assert!(!lines[4..].iter().any(|line| line.starts_with("=>")), "{}", t.out);
}

#[test]
fn disassemble_rejects_a_bad_count_and_extra_words()
{
    let mock = mock();
    let t = batch(&mock, &["dis pc 5000"]);
    assert!(t.err.contains("the count must be between 1 and 4096"), "{}", t.err);
    let t = batch(&mock, &["dis pc 1 2"]);
    assert!(t.err.contains("usage: disassemble"), "{}", t.err);
}

#[test]
fn memory_read_failure_is_an_error()
{
    let mock = mock();
    let t = batch(&mock, &["memory 0x10"]);
    assert!(!t.ok);
    assert!(t.err.starts_with("error: "), "{}", t.err);
}

#[test]
fn down_after_the_process_exits_reports_that_nothing_is_attached()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let commands = ["continue", "down"];
    let t = batch(&mock, &commands);
    assert!(t.err.contains("error: Not attached to a process\n"), "{}", t.err);
    assert!(!t.err.contains("newest frame"), "{}", t.err);
}

#[test]
fn frame_commands_print_the_only_frame_and_stop_at_the_ends()
{
    let mock = mock();
    let commands = vec!["frame", "up", "down", "frame 1", "help"];
    let t = batch(&mock, &commands);
    assert!(t.out.contains("#0 0x0000000000010000 * in ??\n"), "{}", t.out);
    assert!(t.err.contains("error: already at the oldest frame\n"), "{}", t.err);
    assert!(t.err.contains("error: already at the newest frame\n"), "{}", t.err);
    assert!(t.err.contains("error: no frame 1 (the stack has 1 frames)\n"), "{}", t.err);
    for name in ["frame", "up", "down"] {
        assert!(
            t.out.lines().any(|line| line.split_whitespace().next() == Some(name)),
            "help missing {name}:\n{}",
            t.out
        );
    }
}

#[test]
fn registers_show_the_selected_thread()
{
    let mock = mock();
    let t = batch(&mock, &["registers", "threads", "thread 0"]);
    assert!(t.out.contains(&format!("pc   {CODE:#018x}\n")), "{}", t.out);
    assert!(t.out.contains("* 0 thread 7\n"), "{}", t.out);
    assert!(t.out.contains("selected thread 0 (thread 7)\n"), "{}", t.out);
    assert!(t.ok, "{}", t.err);
    let t = batch(&self::mock(), &["thread 1"]);
    assert_eq!(t.err, "error: no thread with index 1 (the process has 1)\n");
}

#[test]
fn thread_selects_by_id_and_rejects_bad_ids()
{
    let other = ThreadId::new(19);
    let mut other_regs = arm64_registers();
    other_regs.pc = Address::new(CODE + 4);
    let mock = mock().with_thread(other, other_regs);
    let commands = vec!["thread --id 19", "thread", "thread --id=7", "thread"];
    let t = batch(&mock, &commands);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.contains("selected thread 1 (thread 19)\n"), "{}", t.out);
    assert!(t.out.contains("thread 1 (thread 19)\n"), "{}", t.out);
    assert!(t.out.contains("selected thread 0 (thread 7)\n"), "{}", t.out);
    assert!(t.out.contains("thread 0 (thread 7)\n"), "{}", t.out);

    let t = batch(&mock, &["thread --id 999"]);
    assert!(!t.ok);
    assert_eq!(
        t.err,
        "error: No thread with id 999\nhint: Run `threads` to list the live thread ids.\n"
    );

    let bad_commands = vec!["thread --id", "thread --id=", "thread --id 7 8", "thread --bogus"];
    for bad in bad_commands {
        let t = batch(&mock, &[bad]);
        assert!(!t.ok, "{bad}");
        assert_eq!(t.err, "error: usage: thread [index | --id <tid>]\n", "{bad}");
    }
}

#[test]
fn images_print_load_address_and_path()
{
    let mock = mock();
    let t = batch(&mock, &["images"]);
    assert!(t.out.contains(&format!("{CODE:#x} /bin/prog\n")), "{}", t.out);
}

#[test]
fn end_of_input_kills_a_launched_process()
{
    let mock = mock();
    let t = batch(&mock, &["status"]);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.ends_with("killed process 42\n"), "{}", t.out);
    assert_eq!(mock.state(), MockState::NoProcess);
    assert!(mock.calls().iter().any(|call| call.kind() == MockCallKind::Kill));
}

#[test]
fn quit_stops_reading_and_kills_a_launched_process()
{
    let mock = mock();
    let t = batch(&mock, &["quit", "frobnicate"]);
    assert!(t.ok, "{}", t.err);
    assert!(!t.out.contains("frobnicate"), "{}", t.out);
    assert!(t.out.ends_with("killed process 42\n"), "{}", t.out);
    assert_eq!(mock.state(), MockState::NoProcess);
}

#[test]
fn end_of_input_detaches_an_attached_process()
{
    let mock = mock();
    let t = run_with(
        &mock,
        Target::Attach(ProcessId::new(42)),
        Input::Lines(["status".to_owned()].into()),
        TEST_TERMINAL_SIGNALS,
    );
    assert!(t.ok, "{}", t.err);
    assert!(t.out.ends_with("detached from process 42\n"), "{}", t.out);
    let kinds: Vec<_> = mock.calls().iter().map(ferros_core::backend::mock::MockCall::kind).collect();
    assert!(kinds.contains(&MockCallKind::Detach), "{kinds:?}");
    assert!(!kinds.contains(&MockCallKind::Kill), "{kinds:?}");
}

/// #534: `detach --suspended` detaches with `DetachMode::LeaveSuspended` and ends the
/// session; nothing after it runs and the end of input releases nothing more.
#[test]
fn detach_suspended_leaves_an_attached_process_stopped()
{
    use ferros_core::DetachMode;
    use ferros_core::backend::mock::MockCall;

    let mock = mock();
    let t = run_with(
        &mock,
        Target::Attach(ProcessId::new(42)),
        Input::Lines(["detach --suspended".to_owned(), "status".to_owned()].into()),
        TEST_TERMINAL_SIGNALS,
    );
    assert!(t.ok, "{}", t.err);
    assert!(
        t.out
            .ends_with("detached from process 42; it stays stopped until it gets SIGCONT\n"),
        "{}",
        t.out
    );
    assert!(!t.out.contains("status:"), "{}", t.out);
    let detaches: Vec<_> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Detach(mode) => Some(mode),
            _ => None,
        })
        .collect();
    assert_eq!(detaches, [DetachMode::LeaveSuspended]);
}

/// #534: plain `detach` resumes the process, as `quit` does for an attached one.
#[test]
fn detach_without_arguments_resumes_an_attached_process()
{
    use ferros_core::DetachMode;
    use ferros_core::backend::mock::MockCall;

    let mock = mock();
    let t = run_with(
        &mock,
        Target::Attach(ProcessId::new(42)),
        Input::Lines(["detach".to_owned()].into()),
        TEST_TERMINAL_SIGNALS,
    );
    assert!(t.ok, "{}", t.err);
    assert!(t.out.ends_with("detached from process 42\n"), "{}", t.out);
    let detaches: Vec<_> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Detach(mode) => Some(mode),
            _ => None,
        })
        .collect();
    assert_eq!(detaches, [DetachMode::Resume]);
}

/// #669: a launched process can be detached, as DAP's `disconnect` does; it keeps
/// running. `--suspended` is refused for a launch sharing ferros's session (its stopped
/// group would be sent `SIGHUP` once ferros exits), and so is a bad argument; the
/// session goes on after both.
#[test]
fn detach_releases_a_launched_process_but_not_suspended()
{
    use ferros_core::DetachMode;
    use ferros_core::backend::mock::MockCall;

    let mock = mock();
    let commands = vec!["detach --suspended", "detach --frozen", "status", "detach", "status"];
    let t = batch(&mock, &commands);
    assert!(!t.ok);
    assert!(
        t.err
            .contains("error: 'detach --suspended' cannot leave this launched program stopped"),
        "{}",
        t.err
    );
    assert!(
        t.err.contains("error: 'detach' takes no argument but '--suspended'"),
        "{}",
        t.err
    );
    assert!(t.out.contains("status: stopped"), "{}", t.out);
    assert!(t.out.ends_with("detached from process 42\n"), "{}", t.out);
    let calls = mock.calls();
    let detaches: Vec<_> = calls
        .iter()
        .filter_map(|call| match call {
            MockCall::Detach(mode) => Some(*mode),
            _ => None,
        })
        .collect();
    assert_eq!(detaches, [DetachMode::Resume], "{calls:?}");
    assert!(!calls.iter().any(|call| call.kind() == MockCallKind::Kill), "{calls:?}");
}

#[test]
fn piped_input_prints_prompts_and_echoes()
{
    let mock = mock();
    let input = Input::Reader(Cursor::new(b"status\nbogus\n".to_vec()));
    let t = run_with(
        &mock,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        input,
        TEST_TERMINAL_SIGNALS,
    );
    assert!(!t.ok);
    assert!(
        t.out.starts_with(&format!(
            "{PROMPT}status\nstatus: stopped (pid 42, thread 7)\n  at entry\n{PROMPT}bogus\n{PROMPT}\n"
        )),
        "{}",
        t.out
    );
}

#[test]
fn run_relaunches_after_exit_stopped_at_entry()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let t = batch(&mock, &["run", "run", "status"]);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.contains("(ferros) run\nprocess exited with status 0\n"), "{}", t.out);
    assert!(
        t.out
            .contains("launched process 42 (stopped at entry; address breakpoints were cleared)\n"),
        "{}",
        t.out
    );
    assert!(
        t.out.contains("status: stopped (pid 42, thread 7)\n  at entry\n"),
        "{}",
        t.out
    );
    let launches = mock.calls().iter().filter(|call| call.kind() == MockCallKind::Launch).count();
    assert_eq!(launches, 2);
}

#[test]
fn run_after_start_is_an_error()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 11,
    }));
    let t = batch(&mock, &["continue", "run"]);
    assert!(t.out.contains("stopped: signal 11 (SIGSEGV) (thread 7)\n"), "{}", t.out);
    assert_eq!(t.err, "error: the program has already started (use 'continue')\n");
}

#[test]
fn continue_does_not_pass_sigint_on()
{
    use ferros_core::ResumeRequest;
    use ferros_core::backend::mock::MockCall;

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 2,
    }));
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 15,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let t = batch(&mock, &["c", "c", "c"]);
    assert!(t.ok, "{}", t.err);
    let resumes: Vec<ResumeRequest> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Resume(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(
        resumes,
        vec![
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all().with_signal(THREAD, 15),
        ]
    );
}

#[test]
fn suspend_signal_follows_the_injected_map()
{
    use ferros_core::ResumeRequest;
    use ferros_core::backend::mock::MockCall;

    const SUSPEND: i32 = 20;

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: SUSPEND,
    }));
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 18,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let t = run_with(
        &mock,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        Input::Lines(["c"; 3].into_iter().map(str::to_owned).collect()),
        TerminalSignals {
            suppress_on_continue: &[2, SUSPEND],
            ..TEST_TERMINAL_SIGNALS
        },
    );
    assert!(t.ok, "{}", t.err);
    let resumes: Vec<_> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Resume(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(
        resumes,
        vec![
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all(),
            ResumeRequest::continue_all().with_signal(THREAD, 18),
        ]
    );
}

#[test]
fn continue_after_a_fault_prints_its_kind_and_passes_no_signal()
{
    use ferros_core::backend::mock::MockCall;
    use ferros_core::{FaultKind, ResumeRequest};

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Fault {
        thread: THREAD,
        kind: FaultKind::MemoryAccess,
        detail: "native reason".into(),
        address: None,
        cause: None,
        stack_overflow: false,
    }));
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let t = batch(&mock, &["c", "c"]);
    assert!(t.ok, "{}", t.err);
    assert!(t.out.contains("stopped: memory access fault in the code at 0x"), "{}", t.out);
    assert!(t.out.contains("(thread 7)\n"), "{}", t.out);
    assert!(!t.out.contains("native reason"), "{}", t.out);
    assert!(!t.out.contains("signal"), "{}", t.out);
    let resumes: Vec<ResumeRequest> = mock
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Resume(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(resumes, vec![ResumeRequest::continue_all(), ResumeRequest::continue_all()]);
}

#[test]
fn interrupt_flag_interrupts_a_running_process()
{
    let mock = mock();
    let (debugger, _) = Debugger::start(
        session(&mock),
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    debugger
        .controller
        .resume(ferros_controller::ResumeMode::Continue)
        .expect("resume");
    let flag = AtomicBool::new(true);
    let event =
        super::interrupt::wait_for_stop_with_events(&debugger.controller, &flag, &NoJobControl, &mut |_| {}).expect("wait");
    assert_eq!(event, StopEvent::Interrupted { thread: Some(THREAD) });
}

#[test]
fn stepi_reports_the_new_pc()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, Address::new(CODE + 4)));
    let t = batch(&mock, &["stepi"]);
    assert!(t.ok, "{}", t.err);
    assert!(
        t.out.contains(&format!("stopped: step at {:#x} (thread 7)\n", CODE + 4)),
        "{}",
        t.out
    );
}

#[test]
fn run_reports_a_breakpoint_that_stays_pending()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    // The mock image has no debug info, so the function cannot be resolved.
    let t = batch(&mock, &["c", "break main", "run"]);
    assert!(
        t.out.contains("breakpoint 1 at main (pending: the program is not running)\n"),
        "{}",
        t.out
    );
    assert!(t.out.contains("breakpoint 1 at main is pending: "), "{}", t.out);
}

/// A session whose main executable has DWARF: a function `function` over `PC`, a `u8`
/// local `x` in `x0` (7), and a static `app::LIMIT` (42). Returns the backend and the
/// image file, removed on drop.
pub(crate) fn dwarf_session() -> (Session, MockBackend, RemoveOnDrop)
{
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, DwarfUnit, EndianVec, Expression, Sections};
    use gimli::{Encoding, Format, LittleEndian};

    let mut dwarf = DwarfUnit::new(Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    });
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(root)
        .set(gimli::DW_AT_language, Attr::Language(gimli::DW_LANG_Rust));
    unit.get_mut(root)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(IMAGE + 0x100)));
    unit.get_mut(root).set(gimli::DW_AT_high_pc, Attr::Udata(0x30));
    let function = unit.add(root, gimli::DW_TAG_subprogram);
    unit.get_mut(function)
        .set(gimli::DW_AT_name, Attr::String(b"function".to_vec()));
    unit.get_mut(function)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(IMAGE + 0x100)));
    unit.get_mut(function).set(gimli::DW_AT_high_pc, Attr::Udata(0x20));
    let byte = unit.add(root, gimli::DW_TAG_base_type);
    unit.get_mut(byte).set(gimli::DW_AT_name, Attr::String(b"u8".to_vec()));
    unit.get_mut(byte).set(gimli::DW_AT_byte_size, Attr::Udata(1));
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let variable = |unit: &mut gimli::write::Unit, parent, name: &[u8], location: Expression| {
        let id = unit.add(parent, gimli::DW_TAG_variable);
        unit.get_mut(id).set(gimli::DW_AT_name, Attr::String(name.to_vec()));
        unit.get_mut(id).set(gimli::DW_AT_type, Attr::UnitRef(byte));
        unit.get_mut(id).set(gimli::DW_AT_location, Attr::Exprloc(location));
    };
    let mut register = Expression::new();
    register.op_reg(gimli::Register(0));
    variable(unit, function, b"x", register);
    let krate = unit.add(root, gimli::DW_TAG_namespace);
    unit.get_mut(krate).set(gimli::DW_AT_name, Attr::String(b"app".to_vec()));
    let mut fixed = Expression::new();
    fixed.op_addr(DwarfAddress::Constant(LIMIT));
    variable(unit, krate, b"LIMIT", fixed);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let mut file = MockObjectFile::new(IMAGE, IMAGE_SIZE);
    sections
        .for_each(|id, data| {
            if let Some(section) = ferros_core::objfile::DwarfSection::from_name(id.name())
                && !data.slice().is_empty()
            {
                file = std::mem::replace(&mut file, MockObjectFile::new(0, 0)).with_dwarf(section, data.slice());
            }
            Ok::<_, ()>(())
        })
        .expect("collect DWARF");
    let path = std::env::temp_dir().join(format!("ferros-repl-payloads-{}.mock", std::process::id()));
    std::fs::write(&path, file.to_bytes()).expect("write mock image");
    let cleanup = RemoveOnDrop(path.clone());

    let mut bytes = MockObjectImage::new(0..1, 0, 0)
        .with_mapping(IMAGE, IMAGE_SIZE)
        .header_bytes();
    bytes.resize(usize::try_from(IMAGE_SIZE).expect("size"), 0);
    bytes[usize::try_from(LIMIT - IMAGE).expect("offset")] = 42;
    let mut registers = arm64_registers();
    registers.pc = Address::new(PC);
    registers.general[0] = 7;
    // One frame record: the caller's frame pointer (none) and its return address.
    registers.fp = Address::new(STACK);
    registers.sp = Address::new(STACK);
    let mut stack = vec![0u8; 64];
    stack[8..16].copy_from_slice(&(PC + 0xc).to_le_bytes());
    let mock = MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(THREAD, registers)
        .with_region(Address::new(IMAGE), "r-x", bytes)
        .with_region(Address::new(STACK), "rw-", stack)
        .with_image(LoadedImage {
            path,
            load_address: Address::new(IMAGE),
            build_id: ferros_core::types::BuildIdentity::Unknown,
            role: ferros_core::backend::ImageRole::MainExecutable,
        });
    (session(&mock), mock, cleanup)
}

const IMAGE: u64 = 0x1_0000_0000;
const IMAGE_SIZE: u64 = 0x1000;
const PC: u64 = IMAGE + 0x108;
const LIMIT: u64 = IMAGE + 0x300;
const STACK: u64 = 0x8000;

/// Removes a file when dropped.
pub(crate) struct RemoveOnDrop(std::path::PathBuf);

impl RemoveOnDrop
{
    /// Remove `path` when the value is dropped.
    pub(crate) fn new(path: std::path::PathBuf) -> Self
    {
        Self(path)
    }
}

impl Drop for RemoveOnDrop
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Issue #455: every command in the registry answers with its own protocol payload type,
/// and fails with a typed error code.
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through every command of the registry")]
fn every_command_returns_its_structured_payload()
{
    use ferros_protocol::payloads::{ErrorCatch, ErrorRecording};
    use ferros_protocol::{ErrorCode, ResponseData as Data, StopReason};

    let (session, mock, _image) = dwarf_session();
    let (mut debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let flag = AtomicBool::new(false);
    let mut jobs = NoJobControl;
    let mut seen = std::collections::BTreeSet::new();
    let mut run = |line: &str| {
        let mut ctx = super::Ctx {
            debugger: &mut debugger,
            out: &mut out,
            err: &mut err,
            interrupt: &flag,
            jobs: &mut jobs,
            suspend: None,
            quit: false,
            format: super::OutputFormat::Text,
        };
        let ran = super::run_line(&mut ctx, line).expect("a command");
        if let Some(command) = ran.command {
            seen.insert(command);
        }
        ran.result
    };
    let ok = |result: Result<Data, super::commands::CommandError>| result.expect("command succeeds");
    let stop = |data: Data| match data {
        Data::Stop(stop) => stop,
        other => panic!("expected a stop, got {other:?}"),
    };

    assert!(matches!(ok(run("help")), Data::Help(help) if help.commands.len() == super::commands::COMMANDS.len()));
    assert!(matches!(ok(run("help break")), Data::Help(help) if help.commands[0].help.is_some()));
    assert!(matches!(ok(run("status")), Data::Status(status) if status.at_entry && status.pid == Some(42)));
    assert!(matches!(ok(run("interrupt")), Data::Status(_)));
    assert!(matches!(ok(run("registers")), Data::Registers(registers) if registers.pc.0 == PC && registers.thread_id == 7));
    assert!(matches!(ok(run(&format!("memory {LIMIT:#x} 2"))), Data::Memory(memory) if memory.hex == "2a00"));
    assert!(matches!(
        ok(run("dis")),
        Data::Disassembly(listing) if listing.pc.map(|pc| pc.0) == Some(PC)
            && listing.instructions.len() == 16
            && listing.instructions[0].address.0 == PC
    ));
    assert!(matches!(
        ok(run(&format!("disassemble {LIMIT:#x} 1"))),
        Data::Disassembly(listing) if listing.instructions.len() == 1 && listing.instructions[0].bytes == "2a000000"
    ));
    assert_eq!(run("dis pc 0").map_err(|error| error.0.code), Err(ErrorCode::InvalidArgument));
    assert!(matches!(ok(run("threads")), Data::ThreadsList(list) if list.threads.len() == 1));
    assert!(matches!(ok(run("thread")), Data::ThreadSelected(selected) if selected.thread_id == Some(7)));
    assert!(matches!(ok(run("thread 0")), Data::ThreadSelected(selected) if selected.index == Some(0)));
    assert!(matches!(ok(run("tasks")), Data::AsyncTasksList(list) if list.tasks.is_empty()));
    assert!(matches!(ok(run("task")), Data::AsyncBacktrace(bt) if bt.frames.is_empty()));
    assert!(
        matches!(ok(run("backtrace")), Data::Backtrace(trace) if trace.frames[0].function.as_deref() == Some("function"))
    );
    assert!(matches!(ok(run("frame")), Data::FrameSelected(selected) if selected.frame.index == 0));
    assert!(matches!(ok(run("frame 0")), Data::FrameSelected(_)));
    assert!(matches!(ok(run("up")), Data::FrameSelected(selected) if selected.frame.index == 1));
    assert!(matches!(ok(run("down")), Data::FrameSelected(selected) if selected.frame.index == 0));
    assert_eq!(run("down").map_err(|error| error.0.code), Err(ErrorCode::InvalidArgument));
    assert!(matches!(ok(run("images")), Data::ImagesList(list) if list.images.len() == 1));
    assert!(matches!(ok(run("locals")), Data::Locals(locals) if locals.variables[0].value == "7"));
    // A query with no stage is the value itself; a stage on a scalar has no elements to walk.
    assert!(matches!(
        ok(run("query x")),
        Data::Query(query) if matches!(query.answer, ferros_protocol::payloads::QueryAnswer::Node { .. })
    ));
    assert_eq!(
        run("query x | len").map_err(|error| error.0.code),
        Err(ErrorCode::InvalidArgument)
    );

    assert!(matches!(ok(run("print x")), Data::Print(print) if !print.is_static && print.variable.value == "7"));
    assert!(matches!(
        ok(run("print LIMIT")),
        Data::Print(print) if print.static_name.as_deref() == Some("app::LIMIT")
    ));
    assert!(matches!(
        ok(run("globals")),
        Data::Globals(globals) if globals.statics[0].file_address.0 == LIMIT && globals.statics[0].variable.value == "42"
    ));

    let site = IMAGE + 0x110;
    assert!(matches!(ok(run(&format!("break *{site:#x}"))), Data::Breakpoint(breakpoint) if breakpoint.id == 1));
    assert!(matches!(
        ok(run("condition 1 hit == 5")),
        Data::Breakpoint(breakpoint) if breakpoint.id == 1 && breakpoint.hit_condition == Some(ferros_protocol::HitCondition::Equal { count: 5 })
    ));
    assert!(matches!(
        ok(run("condition 1 clear")),
        Data::Breakpoint(breakpoint) if breakpoint.id == 1 && breakpoint.hit_condition.is_none()
    ));
    assert!(matches!(ok(run("disable 1")), Data::BreakpointToggled(toggled) if !toggled.enabled));
    assert!(matches!(ok(run("enable 1")), Data::BreakpointToggled(toggled) if toggled.enabled));
    assert!(matches!(ok(run("breakpoints")), Data::BreakpointsList(list) if list.breakpoints.len() == 1));
    assert!(matches!(ok(run("delete 1")), Data::BreakpointDeleted(deleted) if deleted.id == 1));
    // The mock backend has no hardware watchpoints: `watch` is refused, and there are none.
    assert!(run("watch x").is_err());
    assert!(matches!(ok(run("watchpoints")), Data::WatchpointsList(list) if list.watchpoints.is_empty()));
    assert_eq!(
        run("unwatch 1").map_err(|error| error.0.code),
        Err(ErrorCode::InvalidArgument)
    );
    assert!(matches!(ok(run("catch")), Data::Catch(catch) if !catch.panic));
    assert!(matches!(ok(run("catch panic")), Data::Catch(catch) if catch.panic));
    assert!(matches!(ok(run("catch panic off")), Data::Catch(catch) if !catch.panic));
    let err = |data| match data {
        Data::Catch(catch) => catch.err,
        other => panic!("not the catch settings: {other:?}"),
    };
    assert_eq!(err(ok(run("catch err"))), Some(ErrorCatch::On));
    assert_eq!(err(ok(run("catch err record"))), Some(ErrorCatch::Record));
    assert_eq!(err(ok(run("catch err off"))), Some(ErrorCatch::Off));
    assert!(run("catch err stop").is_err());
    assert!(matches!(
        ok(run("catch err chains")),
        Data::ErrorChains(list) if list.total == 0 && list.recording == ErrorRecording::Off && list.empty_reason.is_some()
    ));
    let level = |data| match data {
        Data::StepFilter(filter) => filter.step_filter,
        other => panic!("not a step filter: {other:?}"),
    };
    assert_eq!(level(ok(run("step-filter"))), ferros_protocol::payloads::StepFilterLevel::Std);
    assert_eq!(
        level(ok(run("step-filter deps"))),
        ferros_protocol::payloads::StepFilterLevel::Deps
    );
    assert_eq!(
        run("step-filter all").map_err(|error| error.0.code),
        Err(ErrorCode::InvalidArgument)
    );
    let signals = |data| match data {
        Data::Signals(list) => list.signals,
        other => panic!("not signals: {other:?}"),
    };
    assert_eq!(signals(ok(run("handle"))), []);
    let rule = signals(ok(run("handle 20 pass"))).remove(0);
    assert_eq!(
        (rule.signal, rule.action.clone()),
        (20, ferros_protocol::payloads::SignalAction::Pass)
    );
    assert_eq!(signals(ok(run("handle"))), vec![rule]);
    assert_eq!(
        run("handle 20 ignore").map_err(|error| error.0.code),
        Err(ErrorCode::InvalidArgument)
    );
    assert_eq!(
        run("delete 1").map_err(|error| error.0.code),
        Err(ErrorCode::BreakpointNotFound)
    );
    assert_eq!(
        run("frobnicate").map_err(|error| error.0.code),
        Err(ErrorCode::UnknownCommand)
    );
    assert_eq!(
        run("expand_value 99").map_err(|error| error.0.code),
        Err(ErrorCode::StaleHandle)
    );
    assert!(matches!(ok(run("pin acc")), Data::Pin(pin) if pin.id == 1 && pin.path == "acc"));
    assert!(matches!(ok(run("pins")), Data::PinsList(list) if list.pins.len() == 1));
    assert!(matches!(ok(run("unpin 1")), Data::PinDeleted(deleted) if deleted.id == 1 && deleted.path == "acc"));

    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, Address::new(PC + 4)));
    assert_eq!(stop(ok(run("stepi"))).reason, StopReason::SingleStep);
    for command in ["next", "step", "finish"] {
        mock.script(MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 15,
        }));
        assert_eq!(stop(ok(run(command))).signal, Some(15), "{command}");
    }
    // `run` from the entry stop resumes; this program is no longer at entry.
    assert_eq!(run("run").map_err(|error| error.0.code), Err(ErrorCode::InvalidArgument));
    // `start` runs only from the entry stop (or relaunches after an exit).
    assert_eq!(run("start").map_err(|error| error.0.code), Err(ErrorCode::InvalidArgument));
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 2,
    }));
    let interrupted = stop(ok(run("continue")));
    assert_eq!((interrupted.signal, interrupted.suppressed), (Some(2), Some(true)));
    assert_eq!(stop(ok(run("kill"))).reason, StopReason::Killed);
    assert!(matches!(ok(run("run")), Data::Launched(started) if started.pid == 42));
    // A CLI launch cannot be left stopped (its `Quit` payloads are in the detach tests).
    assert_eq!(
        run("detach --suspended").map_err(|error| error.0.code),
        Err(ErrorCode::InvalidArgument)
    );
    assert!(matches!(
        ok(run("quit")),
        Data::Quit(quit) if quit.action == ferros_protocol::payloads::QuitAction::Killed
    ));

    let all: std::collections::BTreeSet<_> = super::commands::COMMANDS.iter().map(|command| command.names()[0]).collect();
    assert_eq!(seen, all, "every registered command is exercised");
    assert!(
        out.is_empty(),
        "commands print nothing themselves: {}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn wait_for_stop_prints_output_dropped_notice()
{
    use ferros_controller::{
        CaptureEndpoints, CapturedStream, Controller, ControllerOptions, OUTPUT_EVENT_OVERHEAD, ResumeMode, StdioCapture,
    };
    use ferros_core::backend::StdioSpec;

    struct CursorCapture;
    impl StdioCapture for CursorCapture
    {
        fn open(&mut self) -> std::io::Result<CaptureEndpoints>
        {
            Ok(CaptureEndpoints {
                stdout: CapturedStream {
                    spec: StdioSpec::Path("/dev/null".into()),
                    reader: Box::new(Cursor::new(b"0123456789abcdefTAIL".to_vec())),
                    probe: None,
                },
                stderr: CapturedStream {
                    spec: StdioSpec::Path("/dev/null".into()),
                    reader: Box::new(Cursor::new(Vec::<u8>::new())),
                    probe: None,
                },
                stdin: None,
                launch_guard: Box::new(()),
                handoff: None,
            })
        }
    }

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let controller = Controller::spawn_capturing(
        session(&mock),
        ControllerOptions::new().max_queued_output_bytes(OUTPUT_EVENT_OVERHEAD + 4),
        Box::new(CursorCapture),
    )
    .expect("spawn");
    controller.start(Target::Launch(LaunchSpec::new("/bin/prog"))).expect("start");
    controller.resume(ResumeMode::Continue).expect("resume");

    let flag = AtomicBool::new(false);
    let mut err = Vec::new();
    let event = super::interrupt::wait_for_stop_with_events(&controller, &flag, &NoJobControl, &mut |event| {
        super::print_text_event(&event, &mut err);
    })
    .expect("wait");
    assert_eq!(event, StopEvent::Exited { code: 0 });
    let printed = String::from_utf8(err).expect("utf8");
    assert!(
        printed.contains("[ferros: 16 bytes of program output dropped]\n"),
        "expected drop notice on stderr, got {printed:?}"
    );
}

#[test]
fn start_with_sets_the_configured_step_filter_and_break_on_panic()
{
    let mock = mock();
    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let defaults = SessionDefaults {
        step_filter: ferros_controller::StepFilter::Deps,
        catch_panic: true,
        signals: vec![(20, true), (16, true), (16, false)],
        format: ferros_controller::FormatOptions::default(),
        ..SessionDefaults::default()
    };
    let (debugger, _) = Debugger::start_with(session(&mock), target, TEST_TERMINAL_SIGNALS, None, defaults).expect("start");
    assert_eq!(
        debugger.controller.step_filter().expect("step filter"),
        ferros_controller::StepFilter::Deps
    );
    assert_eq!(debugger.controller.passed_signals().expect("signals"), [20]);
    assert!(debugger.controller.break_on_panic().expect("break on panic"));

    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let (debugger, _) = Debugger::start(session(&self::mock()), target, TEST_TERMINAL_SIGNALS, None).expect("start");
    assert_eq!(
        debugger.controller.step_filter().expect("step filter"),
        ferros_controller::StepFilter::Std
    );
    assert!(!debugger.controller.break_on_panic().expect("break on panic"));
}

#[test]
fn tasks_task_and_bt_async_handle_help_completion_and_no_runtime()
{
    const OK_COMMANDS: &[&str] = &["help tasks", "help task", "help bt", "tasks", "tasks --chains", "task"];
    const BAD_COMMANDS: &[&str] = &[
        "tasks extra",
        "task 7",
        "task nope",
        "bt --async",
        "bt --async 7",
        "bt --nope",
    ];
    assert_eq!(find("tasks").map(|command| command.names()[0]), Some("tasks"));
    assert_eq!(find("task").map(|command| command.names()[0]), Some("task"));
    let tas_names: Vec<&str> = super::commands::COMMANDS
        .iter()
        .flat_map(|command| command.names().iter().copied())
        .filter(|name| name.starts_with("tas"))
        .collect();
    assert_eq!(tas_names, vec!["tasks", "task"]);

    let t = batch(&mock(), OK_COMMANDS);
    assert!(t.ok, "err: {}", t.err);
    assert!(t.out.contains("List the live tasks"), "{}", t.out);
    assert!(t.out.contains("Select the async task"), "{}", t.out);
    assert!(t.out.contains("backtrace --async"), "{}", t.out);
    assert!(t.out.contains("tokio"), "diagnostic for missing runtime:\n{}", t.out);
    assert!(t.out.contains("no async task is selected"), "{}", t.out);

    let bad = batch(&mock(), BAD_COMMANDS);
    assert!(!bad.ok);
    assert!(bad.err.contains("usage: tasks [--chains]"), "{}", bad.err);
    assert!(bad.err.contains("no async task 7"), "{}", bad.err);
    assert!(bad.err.contains("invalid number 'nope'"), "{}", bad.err);
    assert!(bad.err.contains("tokio"), "{}", bad.err);
    assert!(
        bad.err.contains("usage: backtrace [n] [--user] | --async [task_id]"),
        "{}",
        bad.err
    );
}

fn batch_json(mock: &MockBackend, commands: &[&str]) -> (bool, Vec<ferros_protocol::Message>)
{
    let lines = commands.iter().map(|line| (*line).to_owned()).collect();
    let (mut debugger, _) = Debugger::start(
        session(mock),
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let ok = super::run_json(
        &mut debugger,
        Input::<Cursor<Vec<u8>>>::Lines(lines),
        &mut out,
        &mut err,
        &AtomicBool::new(false),
        &mut NoJobControl,
    );
    assert!(err.is_empty(), "json batch wrote stderr: {:?}", String::from_utf8_lossy(&err));
    let stdout = String::from_utf8(out).expect("utf-8");
    let messages = stdout
        .lines()
        .map(|line| ferros_protocol::Message::from_line(line).unwrap_or_else(|e| panic!("bad JSON {e}: {line}")))
        .collect();
    (ok, messages)
}

#[test]
fn json_batch_skips_commands_after_exit_with_one_error()
{
    use ferros_protocol::{ErrorCode, Message, ResponseData, StopReason};

    const COMMANDS: &[&str] = &["run", "backtrace", "locals", "print x"];
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (ok, messages) = batch_json(&mock, COMMANDS);
    assert!(!ok);

    let errors: Vec<_> = messages
        .iter()
        .filter_map(|msg| match msg {
            Message::Error(err) => Some(err),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), 1, "expected 1 skipped error, got {messages:#?}");
    assert_eq!(errors[0].command, None);
    assert_eq!(errors[0].error.code, ErrorCode::NotAttached);
    let detail = errors[0].error.detail.as_deref().expect("detail");
    let expected_skipped = vec!["backtrace".to_owned(), "locals".to_owned(), "print x".to_owned()];
    assert_eq!(detail.skipped.as_deref(), Some(expected_skipped.as_slice()));
    assert_eq!(detail.reason, Some(StopReason::Exited));

    assert!(messages.iter().any(|msg| matches!(
        msg,
        Message::Response(resp)
            if resp.command == "run"
                && matches!(&resp.data, ResponseData::Stop(stop) if stop.reason == StopReason::Exited)
    )));
}

#[test]
fn json_batch_runs_lifecycle_commands_and_relaunch_after_exit()
{
    use ferros_protocol::{ErrorCode, Message, ResponseData, StopReason};

    const COMMANDS: &[&str] = &["run", "backtrace", "locals", "help quit", "run", "status", "quit"];
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (ok, messages) = batch_json(&mock, COMMANDS);
    assert!(!ok);

    // Order: run(stop exited), error(skipped backtrace & locals), help, run(launched), status, quit.
    let summary: Vec<String> = messages
        .iter()
        .filter_map(|msg| match msg {
            Message::Response(resp) => Some(format!("resp:{}", resp.command)),
            Message::Error(err) => Some(format!(
                "err:{}:{:?}:{:?}",
                err.error.code,
                err.error.detail.as_deref().and_then(|d| d.reason.clone()),
                err.error.detail.as_deref().and_then(|d| d.skipped.as_deref())
            )),
            Message::Event(_) => None,
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "resp:run".to_owned(),
            format!(
                "err:{}:{:?}:{:?}",
                ErrorCode::NotAttached,
                Some(StopReason::Exited),
                Some(&["backtrace".to_owned(), "locals".to_owned()][..])
            ),
            "resp:help".to_owned(),
            "resp:run".to_owned(),
            "resp:status".to_owned(),
            "resp:quit".to_owned(),
        ]
    );
    assert!(messages.iter().any(|msg| matches!(
        msg,
        Message::Response(resp) if resp.command == "run" && matches!(&resp.data, ResponseData::Launched(_))
    )));
}

#[test]
fn json_batch_skips_commands_after_kill_with_killed_reason()
{
    use ferros_protocol::{ErrorCode, Message, StopReason};

    let mock = mock();
    let (ok, messages) = batch_json(&mock, &["kill", "backtrace", "locals"]);
    assert!(!ok);

    let errors: Vec<_> = messages
        .iter()
        .filter_map(|msg| match msg {
            Message::Error(err) => Some(err),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), 1, "{messages:#?}");
    assert_eq!(errors[0].error.code, ErrorCode::NotAttached);
    let detail = errors[0].error.detail.as_deref().expect("detail");
    assert_eq!(
        detail.skipped.as_deref(),
        Some(&["backtrace".to_owned(), "locals".to_owned()][..])
    );
    assert_eq!(detail.reason, Some(StopReason::Killed));
}

#[test]
fn json_batch_no_error_when_only_quit_follows_exit()
{
    use ferros_protocol::Message;

    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (ok, messages) = batch_json(&mock, &["run", "quit"]);
    assert!(ok, "{messages:#?}");
    assert!(!messages.iter().any(|msg| matches!(msg, Message::Error(_))), "{messages:#?}");
}

#[test]
fn wait_for_stop_recovers_from_transient_wait_error()
{
    use std::time::Duration;

    use ferros_controller::{Controller, ControllerOptions, ResumeMode};

    let mock = mock();
    let controller =
        Controller::spawn(session(&mock), ControllerOptions::new().wait_slice(Duration::from_millis(5))).expect("spawn");
    controller.start(Target::Launch(LaunchSpec::new("/bin/prog"))).expect("start");
    controller.resume(ResumeMode::Continue).expect("resume");
    mock.fail_next(
        ferros_core::backend::mock::MockCallKind::Wait,
        ferros_core::BackendError::Os {
            code: 1,
            message: "transient reply failure".into(),
        },
    );
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));

    let flag = AtomicBool::new(false);
    let event = super::interrupt::wait_for_stop_with_events(&controller, &flag, &NoJobControl, &mut |_| {})
        .expect("wait recovers past one transient wait error");
    assert_eq!(event, StopEvent::Exited { code: 0 });
}
