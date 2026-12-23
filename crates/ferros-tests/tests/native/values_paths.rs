//! `print <path>`: field access, indexing and dereference from a stopped Rust program
//! (issue #391), fields of an enum's active variant (issue #413), and smart pointers, cells,
//! `VecDeque`, strings, raw slices and index literals (issue #414), and `LinkedList`,
//! `BinaryHeap`, `HashMap` and `BTreeMap` (issue #434), and the operands of a panicking
//! source line (issue #1270).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::StopEvent;
use ferros_core::values::FormatOptions;
use ferros_tests::fixture::fixture_rustc_at_least;
use ferros_tests::{fixture, harness, transcript};

#[test]
fn print_follows_fields_indexes_and_dereferences()
{
    const SAMPLES: &[(&str, &str)] = &[
        ("p.inner.x", "i32 = 5"),
        (
            "p.inner",
            "ferros_fixture_values_paths::Inner = ferros_fixture_values_paths::Inner { x: 5, y: -9 }",
        ),
        ("p.label", r#"&str = "origin""#),
        ("v[2]", "u32 = 30"),
        ("*boxed", "i64 = 77"),
        ("t.1", "u16 = 314"),
        ("t.0", "char = 'q'"),
        ("(*r).name", r#"alloc::string::String = "ferris""#),
        ("r.id", "u16 = 3"),
        ("(**rr).id", "u16 = 3"),
        ("rr.name", r#"alloc::string::String = "ferris""#),
        ("arr[1]", "i8 = -2"),
        ("slice[0]", "u32 = 20"),
        ("(*raw).y", "i32 = -9"),
        ("wrapper.0", "u8 = 4"),
        ("wrapper.1.y", "i32 = 16"),
        ("boxed_point.x", "i32 = -1"),
        ("(*boxed_point).y", "i32 = 2"),
        ("grid[1][0]", "u8 = 3"),
        ("( * r ) . id", "u16 = 3"),
        ("vr[3]", "u32 = 40"),
        ("(*vr)[0]", "u32 = 10"),
        ("boxed_slice[2]", "u16 = 13"),
        ("mut_slice[1]", "i16 = -6"),
    ];
    const FAILURES: &[(&str, &str)] = &[
        (
            "v[4]",
            "cannot evaluate 'v[4]': `v[4]`: index 4 is out of bounds for length 4",
        ),
        (
            "arr[3]",
            "cannot evaluate 'arr[3]': `arr[3]`: index 3 is out of bounds for length 3",
        ),
        (
            "empty[0]",
            "cannot evaluate 'empty[0]': `empty[0]`: index 0 is out of bounds for length 0",
        ),
        (
            "p.inner.z",
            "cannot evaluate 'p.inner.z': `p.inner.z`: no field `z` in ferros_fixture_values_paths::Inner",
        ),
        ("t.3", "cannot evaluate 't.3': `t.3`: no field `3` in (char, u16, bool)"),
        ("*null", "cannot evaluate '*null': `*null`: null pointer"),
        ("(*null).x", "cannot evaluate '(*null).x': `*null`: null pointer"),
        (
            "raw.x",
            "cannot evaluate 'raw.x': `raw.x`: *const ferros_fixture_values_paths::Inner has no fields; dereference the \
             raw pointer first, as in `(*raw).x`",
        ),
        (
            "boxed_slice[3]",
            "cannot evaluate 'boxed_slice[3]': `boxed_slice[3]`: index 3 is out of bounds for length 3",
        ),
        ("*count", "cannot evaluate '*count': `*count`: cannot dereference u32"),
        ("count[0]", "cannot evaluate 'count[0]': `count[0]`: cannot index u32"),
        ("missing.x", "no variable or static named 'missing' in the selected frame"),
        (
            "v.len()",
            "invalid path 'v.len()': unexpected `(` at column 6: function calls are not supported",
        ),
        (
            "v[1] + 1",
            "invalid path 'v[1] + 1': unexpected `+` at column 6: operators are not supported",
        ),
    ];
    print_paths("inspect", SAMPLES, FAILURES);
}

#[test]
fn print_follows_fields_of_the_active_enum_variant()
{
    const SAMPLES: &[(&str, &str)] = &[
        ("shape.r", "f64 = 2.5"),
        ("sq.0", "u32 = 7"),
        ("sq.1.y", "i32 = 71"),
        ("opt.0", "u32 = 42"),
        ("res_ok.0", "u16 = 61"),
        ("res_err.0", "i32 = -71"),
        ("opt_ref.0.name", r#"alloc::string::String = "ferris""#),
        ("opt_ref.0.id", "u16 = 3"),
        ("maybe_order.0", "core::cmp::Ordering = Greater"),
        ("opt_ptr.0", "u32 = 42"),
        ("(*opt_ptr).0", "u32 = 42"),
        ("single.0", "u16 = 51"),
        ("huge.0", "u8 = 5"),
    ];
    const FAILURES: &[(&str, &str)] = &[
        (
            "none.0",
            "cannot evaluate 'none.0': `none.0`: core::option::Option<u32> is None, not Some",
        ),
        (
            "shape.0",
            "cannot evaluate 'shape.0': `shape.0`: ferros_fixture_values_paths::Shape is Circle, not Square",
        ),
        (
            "empty_shape.r",
            "cannot evaluate 'empty_shape.r': `empty_shape.r`: ferros_fixture_values_paths::Shape is Empty, not Circle",
        ),
        (
            "res_ok.1",
            "cannot evaluate 'res_ok.1': `res_ok.1`: no field `1` in core::result::Result<u16, i32>::Ok",
        ),
        (
            "ordering.0",
            "cannot evaluate 'ordering.0': `ordering.0`: core::cmp::Ordering has no fields",
        ),
        (
            "single.1",
            "cannot evaluate 'single.1': `single.1`: no field `1` in ferros_fixture_values_paths::Single::Value",
        ),
    ];
    print_paths("inspect", SAMPLES, FAILURES);
}

/// `vd.head` of the fixture's `VecDeque`. Rust 1.97 wraps the index in a newtype.
fn vec_deque_head() -> &'static str
{
    if fixture_rustc_at_least(97) {
        "alloc::collections::vec_deque::index::WrappedIndex = alloc::collections::vec_deque::index::WrappedIndex(2)"
    } else {
        "usize = 2"
    }
}

/// The error for a field only `weak`'s payload has. Rust 1.101 moved `Weak` to `alloc::rcs`.
fn weak_field_error() -> &'static str
{
    if fixture_rustc_at_least(101) {
        "cannot evaluate 'weak.id': `weak.id`: no field `id` in alloc::rcs::rc::Weak<ferros_fixture_values_paths::Named, \
         alloc::alloc::Global>; dereference the Weak first, as in `(*weak).id`"
    } else {
        "cannot evaluate 'weak.id': `weak.id`: no field `id` in alloc::rc::Weak<ferros_fixture_values_paths::Named, \
         alloc::alloc::Global>; dereference the Weak first, as in `(*weak).id`"
    }
}

#[test]
fn print_follows_smart_pointers_and_indexes_more_containers()
{
    let failures = vec![
        ("*dangling", "cannot evaluate '*dangling': `*dangling`: dangling Weak"),
        ("*empty_weak", "cannot evaluate '*empty_weak': `*empty_weak`: dangling Weak"),
        (
            "vd[4]",
            "cannot evaluate 'vd[4]': `vd[4]`: index 4 is out of bounds for length 4",
        ),
        ("weak.id", weak_field_error()),
        (
            "raw_slice[1]",
            "cannot evaluate 'raw_slice[1]': `raw_slice[1]`: cannot index *const [u16]; dereference the raw pointer first, \
             as in `(*raw_slice)[1]`",
        ),
        (
            "rc_raw.x",
            "cannot evaluate 'rc_raw.x': `rc_raw.x`: *const ferros_fixture_values_paths::Inner has no fields; dereference \
             the raw pointer first, as in `(**rc_raw).x`",
        ),
        (
            "rc_raw_slice[1]",
            "cannot evaluate 'rc_raw_slice[1]': `rc_raw_slice[1]`: cannot index *const [u16]; dereference the raw pointer \
             first, as in `(**rc_raw_slice)[1]`",
        ),
        (
            "*raw_slice",
            "cannot evaluate '*raw_slice': `*raw_slice`: [u16] is unsized; print `raw_slice` whole or index it",
        ),
        (
            "text[3]",
            "cannot evaluate 'text[3]': `text[3]`: index 3 is out of bounds for length 3",
        ),
        ("v[0x]", "invalid path 'v[0x]': invalid index `0x` at column 3"),
    ];
    let samples = vec![
        (
            "*rc",
            r#"ferros_fixture_values_paths::Named = ferros_fixture_values_paths::Named { name: "shared", id: 9 }"#,
        ),
        ("rc.name", r#"alloc::string::String = "shared""#),
        ("rc.id", "u16 = 9"),
        ("arc[1]", "u32 = 200"),
        ("*pinned", "i64 = -88"),
        ("cell.x", "i32 = 21"),
        (
            "*cell",
            "ferros_fixture_values_paths::Inner = ferros_fixture_values_paths::Inner { x: 21, y: 22 }",
        ),
        ("cell_struct.x", "i32 = 31"),
        ("cell_struct.y", "i32 = 32"),
        ("(*weak).id", "u16 = 9"),
        // The buffer wraps: head 2 of capacity 4, so logical [3, 4, 5, 6] is stored [5, 6, 3, 4].
        ("vd.head", vec_deque_head()),
        (
            "vd",
            "alloc::collections::vec_deque::VecDeque<u32, alloc::alloc::Global> = [3, 4, 5, 6] (len: 4, capacity: 4)",
        ),
        ("vd[0]", "u32 = 3"),
        ("vd[1]", "u32 = 4"),
        ("vd[3]", "u32 = 6"),
        ("(*raw_slice)[1]", "u16 = 20"),
        ("(**rc_raw).x", "i32 = 5"),
        ("(**rc_raw_slice)[1]", "u16 = 20"),
        ("text[0]", "u8 = 104"),
        ("*cow_borrowed", r#"&str = "cow""#),
        ("cow_borrowed[1]", "u8 = 111"),
        ("cow_owned[1]", "u8 = 8"),
        ("v[0x1]", "u32 = 20"),
        ("v[0b11]", "u32 = 40"),
        ("v[0o2]", "u32 = 30"),
        ("v[0_0]", "u32 = 10"),
    ];
    print_paths("inspect", samples, failures);
}

#[test]
fn print_indexes_lists_heaps_and_maps()
{
    const SAMPLES: &[(&str, &str)] = &[
        ("list[1].0", "i32 = 3"),
        ("list[2].0", "i32 = 7"),
        ("heap[1].0", "i32 = 3"),
        ("heap[2].0", "i32 = 7"),
        ("hash[-0x80000000000000000000000000000000].y", "i32 = 22"),
        ("hash[4].x", "i32 = 41"),
        ("unsigned[340282366920938463463374607431768211455]", "u8 = 11"),
        ("tree[0].0", "u16 = 100"),
        ("tree[0x4f].0", "u16 = 179"),
        (r#"owned["a \"β\""][1]"#, "u8 = 2"),
        (r#"owned[""][0]"#, "u8 = 3"),
        (r#"borrowed["key]"]"#, "u8 = 31"),
        ("boolean[true]", "u8 = 42"),
        ("character['雪']", "u8 = 51"),
        (r"character['\n']", "u8 = 52"),
    ];
    const FAILURES: &[(&str, &str)] = &[
        (
            "empty_list[0]",
            "cannot evaluate 'empty_list[0]': `empty_list[0]`: index 0 is out of bounds for length 0",
        ),
        (
            "list[3]",
            "cannot evaluate 'list[3]': `list[3]`: index 3 is out of bounds for length 3",
        ),
        (
            "heap[4]",
            "cannot evaluate 'heap[4]': `heap[4]`: index 4 is out of bounds for length 4",
        ),
        (
            "heap[-1]",
            "cannot evaluate 'heap[-1]': `heap[-1]`: a positional index must be a non-negative integer",
        ),
        ("hash[0]", "cannot evaluate 'hash[0]': `hash[0]`: map key not found"),
        ("tree[100]", "cannot evaluate 'tree[100]': `tree[100]`: map key not found"),
        (
            "tree[65536]",
            "cannot evaluate 'tree[65536]': `tree[65536]`: integer map key is out of range for u16",
        ),
        (
            "boolean[1]",
            "cannot evaluate 'boolean[1]': `boolean[1]`: expected a key literal of type bool",
        ),
        (
            "unsupported[1]",
            "cannot evaluate 'unsupported[1]': `unsupported[1]`: unsupported map key type (u8, u8)",
        ),
        (
            "empty_hash[0]",
            "cannot evaluate 'empty_hash[0]': `empty_hash[0]`: map key not found",
        ),
        (
            r#"empty_tree["x"]"#,
            r#"cannot evaluate 'empty_tree["x"]': `empty_tree["x"]`: map key not found"#,
        ),
    ];
    print_paths("collections", SAMPLES, FAILURES);
}

#[test]
fn print_selects_fields_and_elements_in_roots_over_the_read_limit()
{
    const EXPECTED: &[&str] = &[
        "BIG[3] (static ferros_fixture_values_paths::BIG): u32 = 42",
        "BIG[1_048_575] (static ferros_fixture_values_paths::BIG): u32 = 99",
        "big_local.field: u32 = 73",
        concat!(
            "BIG (static ferros_fixture_values_paths::BIG): [u32; 1048576] = ",
            "[0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, ...]",
        ),
        concat!(
            "big_local: ferros_fixture_values_paths::BigLocal = ",
            "<unavailable: value exceeds the 1048576-byte read limit>",
        ),
    ];

    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let break_at = format!("break values_paths.rs:{}", fixture.marker_line("inspect_large_values"));
        let commands = vec![
            break_at.as_str(),
            "continue",
            "print BIG[3]",
            "print BIG[1_048_575]",
            "print big_local.field",
            "print BIG",
            "print big_local",
            "quit",
        ];
        let run = transcript::launch_batch(&t.tag(), &fixture, &["--large-values"], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        for &expected in EXPECTED {
            assert!(run.stdout.lines().any(|line| line == expected), "{expected}\n{}", run.stdout);
        }
    });
}

/// At the overflow panic on `a.b - c.d`, the line's operands are `a.b`, read from the
/// shadowing `a`, and `c.d` through the reference `c`, each with its value.
#[test]
fn source_line_operands_at_a_subtract_overflow_panic()
{
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        let line = fixture.marker_line("subtract_overflow");
        let mut d = t.launch_with_args(&fixture, &["--overflow"]);
        d.set_break_on_panic(true).expect("enable break_on_panic");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(10))).expect("wait").expect("panic stop");
        let StopEvent::Panic { thread, message, .. } = stop else {
            panic!("expected StopEvent::Panic, got {stop:?}");
        };
        assert_eq!(message.as_deref(), Some("attempt to subtract with overflow"));
        let (frame, origin) = d.panic_origin(thread).expect("panic_origin").expect("user frame");
        assert_eq!(origin.line, Some(line), "{origin:?}");

        let source = std::fs::read_to_string(fixture.source_path()).expect("read fixture source");
        let text = source.lines().nth(line as usize - 1).expect("marker line in source");
        let operands = d
            .source_line_operands(thread, frame, text, FormatOptions::default())
            .expect("source_line_operands");
        let rendered: Vec<_> = operands
            .iter()
            .map(|operand| {
                let value = operand.value.as_ref().expect("operand value");
                format!(
                    "{} = {}: {}",
                    operand.path,
                    value.text,
                    value.type_name.as_deref().unwrap_or("?")
                )
            })
            .collect();
        assert_eq!(rendered, ["a.b = 3: u32", "c.d = 5: u32"], "{text}");
    });
}

/// The stop line of `catch panic` shows a message the standard library formatted. The payload
/// is decoded through the debuggee's `String` type, so it follows the debuggee toolchain (#1387).
#[test]
fn catch_panic_shows_the_message_of_an_unwrap_and_a_failed_index()
{
    const COMMANDS: &[&str] = &["catch panic", "continue", "kill", "quit"];
    const CASES: &[(&str, &str)] = &[
        (
            "--unwrap-err",
            r#"called `Result::unwrap()` on an `Err` value: "no such job""#,
        ),
        ("--bad-index", "index out of bounds: the len is 3 but the index is 7"),
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_paths");
        for &(mode, message) in CASES {
            let run = transcript::launch_batch(&t.tag(), &fixture, &[mode], COMMANDS);
            assert!(run.stdout.contains(message), "{mode}\n{}\n{}", run.stdout, run.stderr);
        }
    });
}

/// Print every path at the given fixture marker. Each sample renders as
/// `<path>: <expected>`; the failures print exactly the expected errors, in order.
fn print_paths(
    marker: &'static str,
    samples: impl AsRef<[(&'static str, &'static str)]> + Send + 'static,
    failures: impl AsRef<[(&'static str, &'static str)]> + Send + 'static,
)
{
    let _ = transcript::ferros_bin();
    harness::run(move |t| {
        let fixture = fixture!("values_paths");
        let break_at = format!("break values_paths.rs:{}", fixture.marker_line(marker));
        let (samples, failures) = (samples.as_ref(), failures.as_ref());
        let prints: Vec<_> = samples
            .iter()
            .chain(failures)
            .map(|(path, _)| format!("print {path}"))
            .collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        for &(path, expected) in samples {
            let display = if path.contains(['\'', '"']) {
                path.to_owned()
            } else {
                path.replace(' ', "")
            };
            let prefix = format!("{display}: ");
            let rendered = run.stdout.lines().find_map(|line| line.strip_prefix(&prefix));
            assert_eq!(rendered, Some(expected), "{path}:\n{}\nstderr:\n{}", run.stdout, run.stderr);
        }
        let errors: Vec<_> = run.stderr.lines().filter_map(|line| line.strip_prefix("error: ")).collect();
        let expected: Vec<_> = failures.iter().map(|(_, message)| *message).collect();
        assert_eq!(errors, expected, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    });
}
