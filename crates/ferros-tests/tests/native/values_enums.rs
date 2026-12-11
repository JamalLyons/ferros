//! Render active enum variants from a stopped Rust program (issue #386).
#![cfg(target_os = "macos")]

use std::fmt::Write as _;
use std::time::Duration;

use ferros_core::values::{FormatOptions, ValueLocation};
use ferros_core::{BreakpointLocation, StopEvent};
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
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_enums");
        let break_at = format!("break values_enums.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = NAMES.iter().map(|name| format!("print {name}")).collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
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
