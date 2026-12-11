//! Real-process pty tests for Pane 2 (Variables): expanding a struct reads its fields from
//! the program, `:expand <path>` opens and selects a nested field, and an open struct stays
//! open across a step (`docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// Stop `values_basic` at its `format_locals` marker, where `nested` (a `Nested { ready:
/// true, inner: Inner { count: -4 } }`) is the frame's first local, and focus Variables.
fn at_format_locals(tag: &ferros_tests::harness::Tag) -> TuiScreen
{
    let fixture = fixture!("values_basic");
    let line = fixture.marker_line("format_locals");
    let mut tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break values_basic.rs:{line}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui.send_keys(b"2");
    tui.wait_for(r"\[2 Variables\]", TIMEOUT);
    tui.wait_for(r"▸ nested ", TIMEOUT);
    tui
}

#[test]
fn expanding_a_struct_shows_its_fields_and_a_nested_struct_opens_in_place()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_format_locals(&tag);

        // `nested` is selected: `l` opens it and its page arrives from the program.
        tui.send_keys(b"l");
        tui.wait_for(r"▾ nested", TIMEOUT);
        tui.wait_for(r"ready +true", TIMEOUT);
        let (inner_row, _) = tui.wait_for(r"▸ inner ", TIMEOUT);

        // Down twice to `inner`, open it: its field is read in place, one level deeper.
        tui.send_keys(b"jjl");
        let (count_row, _) = tui.wait_for(r"  count +-4", TIMEOUT);
        assert_eq!(count_row, inner_row + 1, "the field is under `inner`\n{}", tui.dump());
        assert!(tui.row(inner_row).contains("▾ inner"), "{}", tui.dump());

        // `h` on the field moves to `inner`; `h` again closes it.
        tui.send_keys(b"hh");
        tui.wait_for(r"▸ inner", TIMEOUT);
        assert!(tui.find("  count ").is_none(), "the field is still shown\n{}", tui.dump());
    });
}

#[test]
fn expand_a_path_opens_each_value_on_the_way_and_selects_it()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_format_locals(&tag);
        // Focus elsewhere: `:expand` focuses Variables.
        tui.send_keys(b"1");
        tui.wait_for(r"\[1 Source\]", TIMEOUT);

        tui.send_keys(b":expand nested.inner\r");
        tui.wait_for(r"\[2 Variables\]", TIMEOUT);
        tui.wait_for(r"▾ nested", TIMEOUT);
        let (inner_row, _) = tui.wait_for(r"▾ inner ", TIMEOUT);
        let (count_row, _) = tui.wait_for(r"  count +-4", TIMEOUT);
        assert_eq!(count_row, inner_row + 1, "the field is under `inner`\n{}", tui.dump());

        // `inner` is selected: `h` closes it.
        tui.send_keys(b"h");
        tui.wait_for(r"▸ inner", TIMEOUT);

        tui.send_keys(b":expand nested.nothing\r");
        tui.wait_for(r"error: no 'nested.nothing' under 'nested'", TIMEOUT);
    });
}

// `n` is a run-control key (#830); until it lands the TUI cannot step, so this test waits
// for it.
#[test]
#[ignore = "needs run-control keys (#830)"]
fn an_open_struct_stays_open_after_a_step()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_format_locals(&tag);
        tui.send_keys(b"l");
        tui.wait_for(r"ready +true", TIMEOUT);

        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.wait_for(r"▾ nested", TIMEOUT);
        tui.wait_for(r"ready +true", TIMEOUT);
    });
}
