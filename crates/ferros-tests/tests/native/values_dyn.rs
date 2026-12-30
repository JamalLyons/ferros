//! Render trait objects from a stopped Rust program (issue #390).
#![cfg(target_os = "macos")]

use ferros_tests::two_versions::TwoVersions;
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
        ("twin_int", "Arc(strong: 1, weak: 0) same_named_structs::Twin { int: 42 }"),
        (
            "twin_float",
            "Arc(strong: 1, weak: 0) same_named_structs::Twin { float: 3.5 }",
        ),
        // Its symbol leaves out the type parameter that has a default (issue #1502).
        (
            "ref_vec",
            "alloc::vec::Vec<i32, alloc::alloc::Global> = [1, 2] (len: 2, capacity: 2)",
        ),
        (
            "box_vec",
            "alloc::vec::Vec<i32, alloc::alloc::Global> = [3] (len: 1, capacity: 1)",
        ),
        (
            "rc_vec",
            "Rc(strong: 1, weak: 0) alloc::vec::Vec<i32, alloc::alloc::Global> = [4, 5] (len: 2, capacity: 2)",
        ),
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
            assert_eq!(inferred.is_some(), !expected.contains("dangling"), "{name}:\n{}", run.stdout);
            let value = inferred.unwrap_or(value).replace("ferros_fixture_values_dyn::", "");
            assert_eq!(value, expected, "{name}:\n{}", run.stdout);
        }
    });
}

/// Two versions of a crate have types of one name and size, and only the debug info of one
/// describes them (issue #1505): the other's values never print as this one's. The same goes
/// for two types of one function (`old_local`). The program has a function
/// that mentions the other crate, next to a type parameter that is this one's type, and the
/// crate can have a name of the standard library's.
#[test]
fn a_type_of_another_crate_version_is_not_taken()
{
    /// The name of the crate, and how much debug information `old` has.
    const BUILDS: &[(&str, &str)] = &[
        ("quiet", "1"),
        ("quiet", "line-tables-only"),
        ("quiet", "2"),
        ("alloc", "1"),
        ("core", "line-tables-only"),
        ("std", "1"),
    ];
    const OLD: &[(&str, &str)] = &[
        ("old_ref", "Q { int: 41 }"),
        ("old_box", "Q { int: 41 }"),
        ("old_rc", "Rc(strong: 1, weak: 0) Q { int: 42 }"),
        ("old_arc", "Arc(strong: 1, weak: 1) Q { int: 43 }"),
        ("old_weak", "Weak(strong: 1, weak: 1) Q { int: 43 }"),
        ("old_local", "locals::Local(48)"),
        ("old_other", "locals::Local(-1)"),
        ("old_debug", "Option<Q> = Some(Q { int: 49 })"),
        ("old_default", "D { int: 44 }"),
        ("old_future", "later::{async_fn_env#0} = Unresumed { int: 45 }"),
    ];
    const NEW: &[(&str, &str)] = &[
        ("new_ref", "Q { float: 1.5 }"),
        ("new_box", "Q { float: 1.5 }"),
        ("new_rc", "Rc(strong: 1, weak: 0) Q { float: 2.5 }"),
        ("new_arc", "Arc(strong: 1, weak: 1) Q { float: 3.5 }"),
        ("new_weak", "Weak(strong: 1, weak: 1) Q { float: 3.5 }"),
        ("new_debug", "Option<Q> = Some(Q { float: 7.5 })"),
        ("new_default", "D { float: 4.5 }"),
        ("new_future", "later::{async_fn_env#0} = Unresumed { float: 5.5 }"),
        // The program describes this type of `old`, and its `Box::new` names the crate.
        ("made_old", "Made { int: 46 }"),
        ("made_new", "Made { float: 6.5 }"),
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        for &(krate, level) in BUILDS {
            let which = format!("{krate} at debuginfo={level}");
            let built = TwoVersions::build_named(t, krate, level);
            let break_at = format!("break {}", built.location("main.rs", "made"));
            let prints: Vec<_> = OLD.iter().chain(NEW).map(|(name, _)| format!("print {name}")).collect();
            let mut commands = vec![break_at.as_str(), "continue"];
            commands.extend(prints.iter().map(String::as_str));
            commands.push("quit");
            let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands).without_value_handles();
            assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
            let printed = |name: &str| {
                let prefix = format!("{name}: ");
                run.stdout
                    .lines()
                    .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = ").map(|(_, value)| value))
                    .unwrap_or_else(|| panic!("missing {name} in:\n{}", run.stdout))
                    .replace("core::option::", "")
                    .replace(&format!("{krate}::"), "")
            };
            for &(name, expected) in OLD {
                let value = printed(name);
                if level == "2" {
                    assert_eq!(value, format!("{expected} (type inferred from vtable methods)"), "{name}");
                } else {
                    // The counts are known, the type is not.
                    let counts = expected.find(") ").map_or("", |end| &expected[..end + 2]);
                    let start = format!("{counts}dyn {{ data: 0x");
                    assert!(value.starts_with(&start), "{name} in {which}: {value}");
                }
            }
            for &(name, expected) in NEW {
                let expected = format!("{expected} (type inferred from vtable methods)");
                assert_eq!(printed(name), expected, "{name} in {which}");
            }
        }
    });
}
