//! Render ring buffers, linked lists, binary heaps and B-tree sets from a stopped Rust
//! program (issue #408).
#![cfg(target_os = "macos")]

use std::fmt::Write as _;

use ferros_tests::{fixture, golden, harness, transcript};

#[test]
fn print_shows_collection_elements_in_logical_order()
{
    const NAMES: &[&str] = &[
        "wrapped",
        "pushed_front",
        "empty_deque",
        "long_deque",
        "list",
        "empty_list",
        "long_list",
        "heap",
        "empty_heap",
        "set",
        "empty_set",
        "map",
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_collections");
        let break_at = format!("break values_collections.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = NAMES.iter().map(|name| format!("print {name}")).collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let mut rendered = String::new();
        for &name in NAMES {
            let prefix = format!("{name}: ");
            let value = run
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = ").map(|(_, value)| value))
                .unwrap_or_else(|| panic!("missing output for {name}:\n{}", run.stdout));
            let _ = writeln!(rendered, "{name} = {value}");
        }
        golden::assert_golden("values/collections.txt", &rendered);
    });
}
