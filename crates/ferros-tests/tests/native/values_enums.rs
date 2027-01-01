//! Render active enum variants from a stopped Rust program (issue #386).
#![cfg(target_os = "macos")]

use std::fmt::Write as _;
use std::time::Duration;

use ferros_core::values::{FormatOptions, ValueLocation};
use ferros_core::{BreakpointLocation, StopEvent};
use ferros_tests::residual::Residual;
use ferros_tests::{fixture, golden, harness, transcript};

#[test]
fn print_shows_active_variants_and_their_fields()
{
    const NAMES: &[&str] = &[
        "code_error",
        "code_ready",
        "point",
        "circle",
        "rect",
        "single",
        "tagged_some",
        "tagged_none",
        "ref_some",
        "ref_none",
        "box_some",
        "box_none",
        "nonzero_some",
        "nonzero_none",
        "offset_some",
        "offset_none",
        "success",
        "failure",
        "residual_code",
        "residual_code.0",
        "residual_enum",
        "residual_enum.0.0",
        "residual_text",
        "residual_unit",
        "infallible",
        "never_some",
        "partial",
        "flag_false",
        "flag_true",
        "niched_high",
        "lookalike",
        "residuals",
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_enums");
        let break_at = format!("break values_enums.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = NAMES.iter().map(|name| format!("print {name}")).collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.extend(["query residuals | variants", "query residuals | where is Err | count", "quit"]);
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let normalized = golden::normalize_transcript(&run.stdout);
        let mut rendered = String::new();
        for &name in NAMES {
            let prefix = format!("{name}: ");
            let value = normalized
                .lines()
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = ").map(|(_, value)| value))
                .unwrap_or_else(|| panic!("missing output for {name}:\n{}", run.stdout));
            let _ = writeln!(rendered, "{name} = {value}");
        }
        golden::assert_golden("values/enums.txt", &rendered);
        // A query decides an enum's variant on its own.
        assert!(run.stdout.contains("query residuals | variants\nErr: 2\n"), "{}", run.stdout);
        assert!(
            run.stdout.contains("query residuals | where is Err | count\n2\n"),
            "{}",
            run.stdout
        );
    });
}

#[test]
fn invalid_tags_report_the_raw_discriminant()
{
    const TAGS: &[(&str, &[u8], &str)] = &[
        ("circle", b"\xff", "<unknown variant: 0xff>"),
        ("code_error", b"\xfd\xff", "<unknown variant: 0xfffd>"),
    ];
    harness::run(|t| {
        let fixture = fixture!("values_enums");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_enums.rs".to_owned(),
            line: fixture.marker_line("inspect"),
        })
        .expect("break at the enum values");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

        let initial = d.selected_frame_variables().expect("fixture locals");
        for &(name, tag, _) in TAGS {
            let variable = initial.iter().find(|var| var.name == name).expect(name);
            let Some(ValueLocation::Memory(address)) = variable.value.location else {
                panic!("{name} should be stored in memory");
            };
            // Both explicit reprs put their discriminant first. The fixture stays stopped.
            d.write_memory(address, tag).expect("replace discriminant");
        }
        let corrupted = d.selected_frame_variables().expect("locals with invalid tags");
        for &(name, _, expected) in TAGS {
            let variable = corrupted.iter().find(|var| var.name == name).expect(name);
            assert_eq!(d.format_variable(variable, FormatOptions::default()).text, expected);
        }
    });
}

/// Issue #1528: `?` hands an error to `Result::from_residual` as a `Result<Infallible, E>`, which
/// has no discriminant. It reads as its `Err`, in that argument and behind a reference.
fn residuals_show_their_error(opt_level: &'static str)
{
    const LOOK: &[(&str, &str)] = &[
        ("*code", "Err(Code(7))"),
        ("code.0", "Code(7)"),
        ("*text", r#"Err(Text("no such file"))"#),
        ("text.0.0", r#""no such file""#),
        ("*gone", "Err(Gone)"),
        ("*number", "Err(9)"),
        ("*boxed", "Err(11)"),
        ("*nothing", "Err(app::Nothing {})"),
        ("*low", "Low"),
        ("*flag", "Flag(false)"),
    ];
    let _ = transcript::ferros_bin();
    harness::run(move |t| {
        let program = Residual::build(t, opt_level);
        let (file, line) = program.location("look");
        let break_look = format!("break {file}:{line}");
        let prints: Vec<_> = LOOK.iter().map(|(path, _)| format!("print {path}")).collect();
        let mut commands = vec![
            "break core::result::Result::from_residual",
            &break_look,
            "continue",
            "print residual",
            "print residual.0",
            "continue",
            "locals",
            "continue",
        ];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
        let run = transcript::launch_batch(&t.tag(), &program.fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let show = |path: &str, value: &str| {
            let (start, end) = (format!("{path}: "), format!(" = {value}"));
            let shown = run
                .stdout
                .lines()
                .any(|line| line.starts_with(&start) && line.ends_with(&end));
            assert!(shown, "no `{path}` = {value}:\n{}", run.stdout);
        };
        show("residual", "Err(5)");
        show("residual.0", "5");
        // At level 2 the debug information can leave out a part of the larger error.
        if opt_level != "2" {
            show("residual", "Err(Code(7))");
        }
        for &(path, value) in LOOK {
            show(path, value);
        }
    });
}

#[test]
fn residuals_show_their_error_without_optimization()
{
    residuals_show_their_error("0");
}

#[test]
fn residuals_show_their_error_at_opt_level_1()
{
    residuals_show_their_error("1");
}

#[test]
fn residuals_show_their_error_at_opt_level_2()
{
    residuals_show_their_error("2");
}
