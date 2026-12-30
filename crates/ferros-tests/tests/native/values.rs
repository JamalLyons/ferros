//! Argument and local values in physical and inline frames (issues #383 and #385).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::values::{FormatOptions, Unavailable, ValueLocation, Variable};
use ferros_core::{BreakpointLocation, FrameKind, NoVariableInfo, Session, StackFrame, StopEvent};
use ferros_tests::float_registers::FloatRegisters;
use ferros_tests::harness::TestContext;
use ferros_tests::newer_compiler::{Newer, NewerCompiler};
use ferros_tests::relative_paths::rustc;
use ferros_tests::transcript::Interactive;
use ferros_tests::variable_info::{self, VariableInfo};
use ferros_tests::{Fixture, fixture, golden, harness, scratch, transcript};

#[test]
fn reads_locals_and_arguments_in_the_callee_and_caller()
{
    const CALLEE_DECLARATIONS: &[&str] = &[
        "int_arg",
        "float_arg",
        "bool_arg",
        "char_arg",
        "int_local",
        "float_local",
        "bool_local",
        "char_local",
        "array_local",
    ];
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_basic.rs".to_owned(),
            line: fixture.marker_line("callee_locals"),
        })
        .expect("break at callee locals");
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_basic.rs".to_owned(),
            line: fixture.marker_line("later_local"),
        })
        .expect("break inside the later lexical block");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let current = d.selected_frame_variables().expect("callee locals");
        let array = current.iter().find(|var| var.name == "array_local").expect("array local");
        assert_eq!(array.value.bytes.as_deref(), Ok(&[0x10, 0x32, 0x54, 0x76][..]));
        let names = current.iter().map(|var| var.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names, CALLEE_DECLARATIONS);
        assert_value(&current, "int_arg", "i32", &37_i32.to_le_bytes());
        assert_value(&current, "float_arg", "f64", &6.5_f64.to_le_bytes());
        assert_value(&current, "bool_arg", "bool", &[1]);
        assert_value(&current, "char_arg", "char", &u32::from('Ƶ').to_le_bytes());
        assert_value(&current, "int_local", "i32", &(-17_i32).to_le_bytes());
        assert_value(&current, "float_local", "f64", &1.25_f64.to_le_bytes());
        assert_value(&current, "bool_local", "bool", &[0]);
        assert_value(&current, "char_local", "char", &u32::from('λ').to_le_bytes());
        assert!(!current.iter().any(|var| var.name == "later_local"), "{current:?}");

        let selected = d.select_frame(1).expect("select caller");
        assert_eq!(
            selected.location.and_then(|loc| loc.line),
            Some(fixture.marker_line("caller_call"))
        );
        let caller = d.selected_frame_variables().expect("caller locals");
        assert_value(&caller, "caller_int_arg", "i32", &(-82_i32).to_le_bytes());
        assert_value(&caller, "caller_float_arg", "f64", &(-0.75_f64).to_le_bytes());
        assert_value(&caller, "caller_bool_arg", "bool", &[0]);
        assert_value(&caller, "caller_char_arg", "char", &u32::from('雪').to_le_bytes());
        assert_value(&caller, "caller_int_local", "i32", &57_i32.to_le_bytes());
        assert_value(&caller, "caller_float_local", "f64", &(-2.5_f64).to_le_bytes());
        assert_value(&caller, "caller_bool_local", "bool", &[1]);
        assert_value(&caller, "caller_char_local", "char", &u32::from('🦀').to_le_bytes());
        assert!(!caller.iter().any(|var| var.name == "later_caller_local"), "{caller:?}");

        d.resume().expect("resume into the later block");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait for the later block");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let current = d.selected_frame_variables().expect("locals inside the later block");
        assert_value(&current, "later_local", "u32", &101_u32.to_le_bytes());
    });
}

#[test]
fn reads_only_the_selected_inline_or_physical_scope()
{
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_basic.rs".to_owned(),
            line: fixture.marker_line("in_inline"),
        })
        .expect("break in inline function");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        assert!(d.selected_stack_frame().expect("inline frame").kind.is_inlined());
        let inlined = d.selected_frame_variables().expect("inline locals");
        assert_value(&inlined, "inline_arg", "u32", &19_u32.to_le_bytes());
        assert_value(&inlined, "inline_local", "u32", &23_u32.to_le_bytes());
        assert!(!inlined.iter().any(|var| var.name == "owner_local"), "{inlined:?}");

        assert!(!d.select_frame(1).expect("physical frame").kind.is_inlined());
        let owner = d.selected_frame_variables().expect("owner locals");
        assert_value(&owner, "owner_local", "u32", &31_u32.to_le_bytes());
        assert!(!owner.iter().any(|var| var.name.starts_with("inline_")), "{owner:?}");
    });
}

/// The variables of the selected frame as `<name>: <type> = <value>` lines, as `locals` prints
/// them.
fn locals(d: &mut Session) -> Vec<String>
{
    let variables = d.selected_frame_variables().expect("locals");
    variables
        .iter()
        .map(|variable| {
            let formatted = d.format_variable(variable, FormatOptions::default());
            let ty = formatted.type_name.unwrap_or_else(|| "?".to_owned());
            format!("{}: {ty} = {}", variable.name, formatted.text)
        })
        .collect()
}

fn run_to_float_marker(d: &mut Session, program: &FloatRegisters, marker: &str)
{
    let (file, line) = program.location(marker);
    let id = d
        .set_breakpoint(BreakpointLocation::Line { file, line })
        .expect("break at the marker");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
    assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "{marker}: got {stop:?}");
    d.delete_breakpoint(id).expect("remove the breakpoint");
}

/// Issue #1407: in an optimized build `f32` and `f64` variables are in SIMD and floating-point
/// registers. LLDB prints the same values. `a` is gone by then in both.
#[test]
fn float_locals_in_registers_are_read()
{
    harness::run(|t| {
        let program = FloatRegisters::build(t);
        let mut d = t.launch(&program.fixture);
        run_to_float_marker(&mut d, &program, "mix");
        let mix = locals(&mut d);
        for expected in ["b: f32 = 2.0", "c: f64 = 3.125", "d: f32 = 1.0"] {
            assert!(mix.iter().any(|line| line == expected), "no `{expected}`: {mix:#?}");
        }

        run_to_float_marker(&mut d, &program, "special");
        let special = d.selected_frame_variables().expect("locals");
        // Not a constant in the debug information: a real register.
        let register = |name: &str| {
            let variable = special.iter().find(|variable| variable.name == name);
            matches!(
                variable.and_then(|variable| variable.value.location),
                Some(ValueLocation::Register(64..=95))
            )
        };
        assert!(
            ["not_a_number", "negative_zero", "positive_infinity"]
                .into_iter()
                .all(register),
            "{special:#?}"
        );
        let special = locals(&mut d);
        for expected in [
            "not_a_number: f64 = NaN",
            "negative_zero: f64 = -0.0",
            "positive_infinity: f32 = inf",
        ] {
            assert!(special.iter().any(|line| line == expected), "no `{expected}`: {special:#?}");
        }

        // One register for each field.
        run_to_float_marker(&mut d, &program, "point");
        let variables = d.selected_frame_variables().expect("locals");
        let q = variables.iter().find(|variable| variable.name == "q").expect("q");
        assert_eq!(q.value.location, Some(ValueLocation::Pieces));
        let bytes = [1.5_f32.to_le_bytes(), 3.5_f32.to_le_bytes()].concat();
        assert_eq!(q.value.bytes.as_deref(), Ok(&bytes[..]));
    });
}

/// Issue #1407: a call preserves the low half of V8-V15, so a caller's `f64` there is read from
/// where the callee saved it. One in V0 is gone, and says so instead of showing the callee's.
#[test]
fn float_locals_of_a_caller_are_read_only_from_preserved_registers()
{
    harness::run(|t| {
        let program = FloatRegisters::build(t);
        let mut d = t.launch(&program.fixture);
        run_to_float_marker(&mut d, &program, "busy");
        let busy = locals(&mut d);
        assert!(busy.iter().any(|line| line == "seed: f64 = 1.5"), "{busy:#?}");
        let (_, line) = program.location("outer_call");
        let caller = d.select_frame(1).expect("select the caller");
        assert_eq!(caller.location.and_then(|location| location.line), Some(line));

        let outer = d.selected_frame_variables().expect("locals");
        let location = |name: &str| {
            let variable = outer.iter().find(|variable| variable.name == name);
            let Some(ValueLocation::Register(number)) = variable.and_then(|variable| variable.value.location) else {
                panic!("`{name}` is not in a register: {outer:#?}");
            };
            number - 64
        };
        assert!((8..16).contains(&location("kept")), "{outer:#?}");
        assert!(!(8..16).contains(&location("lost")), "{outer:#?}");
        assert!(locals(&mut d).iter().any(|line| line == "kept: f64 = 3.0"), "{outer:#?}");
        let lost = outer.iter().find(|variable| variable.name == "lost").expect("lost");
        assert_eq!(lost.value.bytes, Err(Unavailable::RegisterUnknown(64 + location("lost"))));
        let registers = d.frame_registers(1).expect("unwind").expect("the caller's registers");
        assert_eq!(registers.dwarf_vector_register(64 + location("lost")), None);
        assert_eq!(
            registers.dwarf_vector_register(64 + location("kept")),
            Some(&3.0_f64.to_le_bytes()[..]),
            "the high half is not known"
        );
    });
}

/// Issue #1407: a signal can interrupt a function anywhere, so also the registers that a call
/// may change are the interrupted function's. They are read from what the kernel saved.
#[test]
fn float_locals_of_a_signal_interrupted_frame_are_read()
{
    /// `SIGUSR1` on macOS; the test harness uses no raw FFI.
    const SIGUSR1: i32 = 30;
    harness::run(|t| {
        let program = FloatRegisters::build(t);
        let mut d = t.launch_with_args(&program.fixture, &["spin"]);
        run_to_float_marker(&mut d, &program, "spin");
        let (file, line) = program.location("handler");
        d.set_breakpoint(BreakpointLocation::Line { file, line })
            .expect("break in the handler");
        // Sent while stopped; the spinning thread takes it once resumed.
        let status = std::process::Command::new("/bin/kill")
            .args(["-USR1", &d.pid().raw().to_string()])
            .status()
            .expect("run /bin/kill");
        assert!(status.success());
        d.resume().expect("resume into the signal");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait for the signal");
        assert!(
            matches!(stop, Some(StopEvent::Signal { signal: SIGUSR1, .. })),
            "got {stop:?}"
        );
        let interrupted = d.read_registers().expect("registers at the signal");
        let expected = locals(&mut d);
        d.resume_with_signal().expect("deliver SIGUSR1");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait for the handler");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let frames = d.stack_trace(8).expect("stack trace");
        let spin = frames
            .iter()
            .find(|frame| frame.pc == interrupted.pc && !frame.is_inlined())
            .unwrap_or_else(|| panic!("no interrupted frame: {frames:#?}"));
        let saved = d.frame_registers(spin.index).expect("unwind").expect("its registers");
        for (number, value) in (64..).zip(&interrupted.vector) {
            assert_eq!(
                saved.dwarf_vector_register(number),
                Some(&value.bytes()[..]),
                "v{}",
                number - 64
            );
        }
        d.select_frame(spin.index).expect("select the interrupted frame");
        let restored = locals(&mut d);
        assert_eq!(restored, expected);
        assert!(restored.iter().any(|line| line == "third: f64 = 3.0"), "{restored:#?}");
        d.kill().expect("kill");
    });
}

#[test]
fn caller_saved_location_is_unavailable_in_a_real_caller()
{
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let mut debuggee = t.launch(&fixture);
        debuggee
            .set_breakpoint(BreakpointLocation::Function("values_register_stop".to_owned()))
            .expect("break in the optimized callee");
        debuggee.resume().expect("resume");
        let stop = debuggee.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let caller = debuggee.select_frame(1).expect("select the optimized caller");
        assert!(
            caller
                .symbol
                .is_some_and(|symbol| symbol.raw().contains("values_register_caller"))
        );
        let variables = debuggee.selected_frame_variables().expect("optimized caller locals");
        let argument = variables
            .iter()
            .find(|var| var.name == "volatile_arg")
            .expect("argument described by the caller's location list");
        // ARM64 looks up return PC minus four. Clang's DW_OP_reg0 range includes
        // that whole call through call + 3 and ends at the return PC.
        // UnsupportedLocation indicates clang's DW_OP_entry_value range now covers
        // the lookup PC.
        assert_eq!(argument.value.location, Some(ValueLocation::Register(0)));
        let Err(reason) = &argument.value.bytes else {
            panic!("volatile_arg should be unavailable, got {:?}", argument.value.bytes);
        };
        assert_eq!(reason, &Unavailable::RegisterUnknown(0));
        assert_eq!(
            format!("<unavailable: {reason}>"),
            "<unavailable: register x0 not saved in this frame>"
        );
    });
}

#[test]
fn locals_command_formats_values_in_the_selected_frame()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let tag = t.tag();
        let break_at = format!("break values_basic.rs:{}", fixture.marker_line("callee_locals"));
        let commands = vec![
            break_at.as_str(),
            "continue",
            "locals",
            "up",
            "locals",
            "print caller_int_arg",
            "quit",
        ];
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let locals = command_output(&run.stdout, "locals");
        assert_eq!(locals.len(), 2, "{}", run.stdout);
        let transcript = format!("=== callee ===\n{}\n=== caller ===\n{}", locals[0], locals[1]);
        golden::assert_golden("values/locals_callee_and_caller.txt", &transcript);
        assert_eq!(
            command_output(&run.stdout, "print caller_int_arg"),
            ["caller_int_arg: i32 = -82\n"]
        );
        assert!(!run.stdout.contains("later_local") && !run.stdout.contains("later_caller_local"));
    });
}

#[test]
fn print_formats_aggregates_references_and_raw_pointers()
{
    const SAMPLES: &[(&str, &str)] = &[
        (
            "print nested",
            concat!(
                "nested: ferros_fixture_values_basic::Nested = ferros_fixture_values_basic::Nested ",
                "{ ready: true, inner: ferros_fixture_values_basic::Inner { count: -4 } }\n"
            ),
        ),
        ("print tuple_local", "tuple_local: (char, i16, bool) = ('λ', -3, false)\n"),
        (
            "print distance",
            "distance: ferros_fixture_values_basic::Meters = ferros_fixture_values_basic::Meters(5)\n",
        ),
        ("print array_local", "array_local: [i16; 3] = [-2, 0, 7]\n"),
        ("print number", "number: i32 = -17\n"),
        ("print reference", "reference: &i32 = 0x<hex> -> -17\n"),
        ("print double_reference", "double_reference: &&i32 = 0x<hex> -> 0x<hex>\n"),
        ("print null_raw", "null_raw: *const i32 = 0x<hex>\n"),
        (
            "print large_array",
            "large_array: [u8; 32] = [42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, 42, ...]\n",
        ),
        (
            "print large_reference",
            concat!(
                "large_reference: &[u8; 2000000] = 0x<hex> -> ",
                "[77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, ...]\n"
            ),
        ),
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_basic");
        let tag = t.tag();
        let break_at = format!("break values_basic.rs:{}", fixture.marker_line("format_locals"));
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(SAMPLES.iter().map(|&(command, _)| command));
        commands.extend(["locals", "quit"]);
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands).without_value_handles();
        assert!(
            run.status.success(),
            "status {:?}, stderr: {}\n{}",
            run.status,
            run.stderr,
            run.stdout
        );
        let normalized = transcript::normalize(&run.stdout);
        for &(command, expected) in SAMPLES {
            assert_eq!(command_output(&normalized, command), [expected], "{}", run.stdout);
        }
        let locals: String = SAMPLES.iter().map(|&(_, expected)| expected).collect();
        assert_eq!(command_output(&normalized, "locals"), [locals.as_str()]);
        assert_eq!(
            command_output(&run.stdout, "print null_raw"),
            ["null_raw: *const i32 = 0x0\n"]
        );
        assert!(command_output(&run.stdout, "locals")[0].contains("null_raw: *const i32 = 0x0\n"));
    });
}

fn command_output<'a>(stdout: &'a str, command: &str) -> Vec<&'a str>
{
    let prefix = format!("{command}\n");
    stdout
        .split("(ferros) ")
        .filter_map(|section| section.strip_prefix(&prefix))
        .collect()
}

fn assert_value(vars: &[Variable], name: &str, expected_type: &str, bytes: &[u8])
{
    let var = vars
        .iter()
        .find(|var| var.name == name)
        .unwrap_or_else(|| panic!("missing {name}: {vars:?}"));
    assert_eq!(var.type_name.as_deref(), Some(expected_type), "{var:?}");
    assert!(var.type_offset().is_some_and(|offset| offset > 0), "{var:?}");
    assert!(var.die_offset() > 0, "{var:?}");
    assert!(matches!(var.value.location, Some(ValueLocation::Memory(_))), "{var:?}");
    assert_eq!(var.value.bytes.as_deref(), Ok(bytes), "{name}");
}

/// Issue #1398: `locals` on a build that recorded no variables says so and names the Cargo
/// setting, and so does each command that looks a variable up by name.
#[test]
fn line_tables_only_build_explains_missing_locals()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        std::thread::scope(|scope| {
            for level in ["line-tables-only", "1"] {
                scope.spawn(move || check_explained(t, level));
            }
        });
    });
}

/// Names to look up, and how. Any name will do: the build recorded none.
const NAMES: &[(&str, &str)] = &[("y", "print y"), ("x", "query x | len"), ("z", "watch z")];

fn check_explained(t: &TestContext, level: &str)
{
    let built = VariableInfo::build(t, level, level, &[]);
    let in_work = built.location("main.rs", "in_work");
    let notice = built.notice();
    let tag = t.tag();
    let mut repl = Interactive::launch(&tag, &built.fixture, &[]);
    repl.send(&format!("break {in_work}"));
    repl.send("continue");
    assert_eq!(
        repl.send("locals"),
        format!("No variables in scope.\nnote: {notice}\n"),
        "{level}"
    );
    for (name, command) in NAMES {
        repl.send(command);
        let explained = format!("no variable or static named '{name}' in the selected frame: {notice}\n");
        assert!(
            repl.wait_for_stderr(&explained, Duration::from_secs(5)),
            "{level}: {command}: {}",
            repl.stderr()
        );
    }
    // The session fails for the commands that found nothing.
    let (status, _) = repl.finish();
    assert_eq!(status.code(), Some(1), "status {status}");
}

/// Issue #1398: a breakpoint condition on a variable the build did not record says why it
/// cannot be evaluated.
#[test]
fn a_condition_explains_missing_variable_information()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let built = VariableInfo::build(t, "1", "1", &[]);
        let location = built.location("main.rs", "in_work");
        let transcript = transcript::launch_batch(
            &t.tag(),
            &built.fixture,
            &[],
            &[&format!("break {location} if y == 1"), "continue"],
        );
        let explained = format!("no variable or static named `y` ({})", built.notice());
        assert!(transcript.stdout.contains(&explained), "{transcript:?}");
    });
}

/// Issue #1398: with variable information, a function that has no variables is only that,
/// and a variable the compiler optimized out is listed as such.
#[test]
fn full_debug_info_keeps_empty_and_optimized_out_apart()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let built = VariableInfo::build(t, "2", "2", &["-Copt-level=1"]);
        let tag = t.tag();
        let mut repl = Interactive::launch(&tag, &built.fixture, &[]);
        repl.send(&format!("break {}", built.location("main.rs", "in_nothing")));
        repl.send("continue");
        assert_eq!(repl.send("locals"), "No variables in scope.\n");
        repl.send("continue");
        repl.send("up");
        let caller = repl.send("locals");
        assert!(caller.contains("gone: i32 = <unavailable: optimized out>\n"), "{caller}");
        assert!(!caller.contains("note:"), "{caller}");
        let (status, _) = repl.finish();
        assert!(status.success(), "status {status}");
    });
}

/// The `debuginfo` settings of the program and of its library.
const MIXED: &[(&str, &str)] = &[("2", "1"), ("1", "2")];

/// Issue #1398: the answer is about the frame's crate, not the program, also when link-time
/// optimization inlined a function of one crate into a function of the other.
#[test]
fn missing_variable_information_follows_the_frames_crate()
{
    harness::run(|t| {
        std::thread::scope(|scope| {
            for (app, dep) in MIXED {
                for flags in [&[][..], &["-Copt-level=3", "-Clto=fat"]] {
                    scope.spawn(move || check_mixed(t, app, dep, flags));
                }
            }
            scope.spawn(|| check_mixed(t, "0", "2", &[]));
        });
    });
}

fn check_mixed(t: &TestContext, app: &str, dep: &str, flags: &[&str])
{
    let context = format!("app {app}, dep {dep}, {flags:?}");
    let built = VariableInfo::build(t, app, dep, flags);
    let mut d = t.launch(&built.fixture);
    let location = built.location("dep.rs", "in_dep");
    let (file, line) = location.split_once(':').expect("file:line");
    d.set_breakpoint(BreakpointLocation::Line {
        file: file.to_owned(),
        line: line.parse().expect("a line"),
    })
    .expect("break in dep");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
    let Some(StopEvent::Breakpoint { thread, .. }) = stop else {
        panic!("{context}: {stop:?}");
    };
    let frames = d.stack_trace_for(thread, 64).expect("stack");
    let find = |name: &str| {
        let frame = frames
            .iter()
            .find(|frame| frame.symbol.as_ref().is_some_and(|symbol| symbol.display_name() == name));
        frame.unwrap_or_else(|| panic!("{context}: no {name} in {frames:#?}"))
    };
    let inner = find("dep::double");
    assert_eq!(
        matches!(inner.kind, FrameKind::Inlined { .. }),
        !flags.is_empty(),
        "{context}"
    );
    let mut check = |crate_name: &str, level: &str, frame: &StackFrame| {
        let names: Vec<_> = d
            .frame_variables_for(thread, frame.index)
            .expect("variables")
            .into_iter()
            .map(|variable| variable.name)
            .collect();
        let missing = d.no_variable_info(thread, frame.index).expect("read the frame");
        if level == "2" {
            assert_eq!(missing, None, "{context}: {crate_name}");
            assert!(names.iter().any(|name| name == "x"), "{context}: {crate_name} {names:?}");
        } else {
            let expected = match level {
                "0" => NoVariableInfo::Image {
                    path: built.fixture.path().into(),
                },
                _ => NoVariableInfo::Crate {
                    name: Some(crate_name.to_owned()),
                    root: built.path(if crate_name == "app" { "main.rs" } else { "dep.rs" }).into(),
                },
            };
            assert_eq!(missing, Some(expected), "{context}");
            assert_eq!(names, Vec::<String>::new(), "{context}: {crate_name}");
        }
    };
    check("dep", dep, inner);
    check("app", app, find("app::caller"));
    if !flags.is_empty() {
        return;
    }
    // The standard library came compiled, with line tables (rustup's) or without them
    // (Homebrew's), and the linker's `main` has none. A setting is named only on a condition.
    for name in ["std::rt::lang_start_internal", "main"] {
        let missing = d.no_variable_info(thread, find(name).index).expect("read the frame");
        let missing = missing.unwrap_or_else(|| panic!("{context}: {name}"));
        let expected = match missing {
            NoVariableInfo::ToolchainCrate { .. } => {
                "crate std has no variable information: it came compiled with the Rust toolchain".to_owned()
            }
            _ => variable_info::image_notice(built.fixture.path()),
        };
        assert_eq!(missing.to_string(), expected, "{context}: {name}");
    }
}

/// Issue #1398: a C file compiled with line tables only is told from one with full debug
/// information though no function in either has a variable.
#[test]
fn a_c_file_without_variable_information_is_named()
{
    harness::run(|t| {
        let directory = scratch::create_dir("ferros-c-variable-info");
        t.remove_on_cleanup(directory.clone());
        let source = "static void quiet(void) { __asm__(\"nop\"); }\nint main(void) { quiet(); }\n";
        std::fs::write(directory.join("quiet.c"), source).expect("write the source");
        for (flag, recorded) in [("-gline-tables-only", false), ("-g", true)] {
            // Linked in a second step, so that the object file with the debug info stays.
            for arguments in [&[flag, "-c", "quiet.c"][..], &["quiet.o", "-o", "quiet"]] {
                let mut cc = std::process::Command::new("cc");
                let built = cc.current_dir(&directory).args(arguments).status().expect("run cc");
                assert!(built.success(), "cc {arguments:?}");
            }
            let program = directory.join("quiet").to_str().expect("UTF-8 path").to_owned();
            let mut d = t.launch(&Fixture::from_built("quiet", Box::leak(program.into_boxed_str())));
            d.set_breakpoint(BreakpointLocation::Function("quiet".to_owned()))
                .expect("break in quiet");
            d.resume().expect("resume");
            let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
            let Some(StopEvent::Breakpoint { thread, .. }) = stop else {
                panic!("{flag}: {stop:?}");
            };
            let missing = d.no_variable_info(thread, 0).expect("read the frame");
            let path = "quiet.c".to_owned();
            assert_eq!(missing, (!recorded).then_some(NoVariableInfo::File { path }), "{flag}");
            d.kill().expect("kill");
        }
    });
}

/// PR #1509: a launched program is first stopped in the dynamic loader, before any code of
/// its own ran, and says nothing there: the terminal UI would log it at every launch.
#[test]
fn the_entry_stop_has_no_note()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let built = VariableInfo::build(t, "2", "2", &[]);
        let transcript = transcript::launch_batch(&t.tag(), &built.fixture, &[], &["locals"]);
        assert!(transcript.stdout.contains("No variables in scope.\n"), "{transcript:?}");
        assert!(!transcript.stdout.contains("note:"), "{transcript:?}");
    });
}

/// PR #1509: in a program without debug information the note names the setting, whether the
/// toolchain's std has line tables (rustup's) or not (Homebrew's). The program may be named as
/// the dynamic loader is.
#[test]
fn a_program_without_debug_information_names_the_setting()
{
    harness::run(|t| {
        let directory = scratch::create_dir("ferros-no-debug");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let source = "fn main() { unsafe { std::arch::asm!(\"udf #0\") } }\n";
        std::fs::write(directory.join("main.rs"), source).expect("write the source");
        for name in ["app", "dyld"] {
            rustc(&directory, name, "main.rs", "bin", &["-Cdebuginfo=0"]);
            let program = directory.join(name).to_str().expect("UTF-8 path").to_owned();
            let program: &'static str = Box::leak(program.into_boxed_str());
            let mut d = t.launch(&Fixture::from_built("no_debug", program));
            d.resume().expect("resume");
            let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
            let thread = d.selected_thread().unwrap_or_else(|| panic!("no thread: {stop:?}"));
            let missing = d.no_variable_info(thread, 0).expect("read the frame");
            let text = missing.map(|missing| missing.to_string());
            assert_eq!(text, Some(variable_info::image_notice(program.as_ref())), "{name}: {stop:?}");
            d.kill().expect("kill");
        }
    });
}

/// Issue #1403: the REPL says once that the program comes from a Rust release newer than the
/// last verified one, with the first stop, and again with the message of a relaunch.
#[test]
fn unverified_compiler_is_announced()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        for newer in [Newer::Both, Newer::Library, Newer::Neither] {
            let built = NewerCompiler::build(t, newer);
            let tag = t.tag();
            let mut repl = Interactive::launch(&tag, &built.fixture, &[]);
            let note = |image: &str| format!("note: {}", built.notice_start(image));
            assert!(!repl.banner().contains("note:"), "nothing is read at the start");
            let set = repl.send(&format!("break {}", built.location("main.rs", "before_load")));
            assert!(!set.contains("note:"), "{set}");
            repl.send(&format!("break {}", built.location("plugin.rs", "in_plugin")));

            let first = repl.send("continue");
            assert!(first.contains("before_load"), "{first}");
            assert_eq!(first.matches("note:").count(), usize::from(newer == Newer::Both), "{first}");
            let locals = repl.send("locals");
            assert!(locals.contains("before") && !locals.contains("note:"), "{locals}");

            // The library has the same compiler; only the first image found is named.
            let second = repl.send("continue");
            assert!(second.contains("plugin_add"), "{second}");
            assert_eq!(
                second.matches("note:").count(),
                usize::from(newer == Newer::Library),
                "{second}"
            );
            let said = if newer == Newer::Both { &first } else { &second };
            let image = if newer == Newer::Both { "app" } else { "libplugin.dylib" };
            assert_eq!(said.contains(&note(image)), newer != Newer::Neither, "{said}");
            let locals = repl.send("locals");
            assert!(!locals.contains("note:"), "{locals}");
            let end = repl.send("continue");
            assert!(end.contains("process exited") && !end.contains("note:"), "{end}");

            // The breakpoint is resolved as the program starts, so the start says it.
            let again = repl.send("run");
            assert_eq!(again.contains(&note("app")), newer == Newer::Both, "{again}");
            let stop = repl.send("continue");
            assert!(stop.contains("before_load") && !stop.contains("note:"), "{stop}");
            let (status, _) = repl.finish();
            assert!(status.success(), "status {status}");
        }
    });
}
