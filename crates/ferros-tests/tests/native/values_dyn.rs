//! Render trait objects from a stopped Rust program (issue #390).
#![cfg(target_os = "macos")]

use ferros_tests::{fixture, harness, transcript};

#[test]
fn print_resolves_concrete_types_through_vtables()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_dyn");
        let break_at = format!("break values_dyn.rs:{}", fixture.marker_line("inspect"));
        let commands = vec![
            break_at.as_str(),
            "continue",
            "print debug",
            "print rectangle",
            "print square",
            "quit",
        ];
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands);
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let rendered = |name: &str| {
            let value = run
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix(name)?.split_once(" = ").map(|(_, value)| value))
                .unwrap_or_else(|| panic!("missing {name} in:\n{}", run.stdout));
            // A trait object expands to its concrete value, so `print` names a handle.
            let value = value.rsplit_once(" #").map_or(value, |(value, _)| value);
            value.strip_suffix(" (type inferred from vtable methods)").unwrap_or(value)
        };
        assert_eq!(rendered("debug: "), "ferros_fixture_values_dyn::Reading { count: 11 }");
        assert_eq!(
            rendered("rectangle: "),
            "ferros_fixture_values_dyn::Rectangle { width: 3, height: 5 }"
        );
        assert_eq!(rendered("square: "), "ferros_fixture_values_dyn::Square { side: 7 }");
    });
}

/// Trait objects behind `Rc`, `Arc` and `Weak`, and with several bounds (issue #1399).
#[test]
fn shared_trait_objects_print()
{
    const SAMPLES: &[(&str, &str)] = &[
        ("box_multi", "Square { side: 9 }"),
        ("box_callback", "main::{closure_env#0} { base: 20 }"),
        ("box_once", "main::{closure_env#1} { base: 20 }"),
        ("box_plain", "main::{closure_env#2} {}"),
        ("box_mut", "main::{closure_env#3} { calls: 20 }"),
        ("method", "{impl#3}::on_resize::{closure_env#0} { width: 24 }"),
        (
            "trait_method",
            "Arc(strong: 1, weak: 0) {impl#4}::on_click::{closure_env#0} { height: 27 }",
        ),
        ("generic_u8", "constant::{closure_env#0}<u8> { value: 28 }"),
        ("generic_u16", "constant::{closure_env#0}<u16> { value: 29 }"),
        ("same_int", "same_named_closures::same::{closure_env#0} { int: 41 }"),
        ("same_float", "same_named_closures::same::{closure_env#0} { float: 2.5 }"),
        // The symbol of a named type's method does not say which type of that name it is.
        ("twin_int", "Arc(strong: 1, weak: 0) dyn { DATA }"),
        ("twin_float", "Arc(strong: 1, weak: 0) dyn { DATA }"),
        ("arc_single", "Arc(strong: 1, weak: 1) Square { side: 10 }"),
        ("arc_multi", "Arc(strong: 1, weak: 0) Square { side: 11 }"),
        ("arc_callback", "Arc(strong: 1, weak: 0) main::{closure_env#4} { base: 20 }"),
        ("arc_aligned", "Arc(strong: 1, weak: 0) Aligned { side: 12 }"),
        ("rc_single", "Rc(strong: 2, weak: 1) Rectangle { width: 13, height: 14 }"),
        ("rc_weak", "Weak(strong: 2, weak: 1) Rectangle { width: 13, height: 14 }"),
        ("arc_weak", "Weak(strong: 1, weak: 1) Square { side: 10 }"),
        ("dangling", "Weak(dangling)"),
        ("ref_multi", "Square { side: 15 }"),
        ("mut_multi", "Square { side: 8 }"),
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_dyn");
        let break_at = format!("break values_dyn.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = SAMPLES.iter().map(|(name, _)| format!("print {name}")).collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.extend(["query arc_single | len", "query arc_weak | len", "quit"]);
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        // A query looks through the pointer to the concrete value's one field.
        for name in ["arc_single", "arc_weak"] {
            let answer = format!("(ferros) query {name} | len\n1\n");
            assert!(run.stdout.contains(&answer), "{name}:\n{}", run.stdout);
        }
        for &(name, expected) in SAMPLES {
            let prefix = format!("{name}: ");
            let value = run
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = ").map(|(_, value)| value))
                .unwrap_or_else(|| panic!("missing {name} in:\n{}", run.stdout));
            let inferred = value.strip_suffix(" (type inferred from vtable methods)");
            let has_type = !expected.contains("dangling") && !expected.contains("DATA");
            assert_eq!(inferred.is_some(), has_type, "{name}:\n{}", run.stdout);
            let value = inferred.unwrap_or(value);
            let value = match value.split_once("dyn { data: 0x") {
                Some((counts, _)) => format!("{counts}dyn {{ DATA }}"),
                None => value.to_owned(),
            };
            let value = value.replace("ferros_fixture_values_dyn::", "");
            assert_eq!(value, expected, "{name}:\n{}", run.stdout);
        }
    });
}
