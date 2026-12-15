//! Real-process pty tests for the Source pane's disassembly (issue #868): a frame without
//! source shows its instructions with `▶` at the pc instead of the no-source message, `i`
//! moves `▶` one instruction, `D` switches a frame with source to its disassembly and back,
//! and `b` there sets a breakpoint at the cursor's instruction.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// The pc row of the disassembly: `▶`, the address, two spaces.
const PC_ROW: &str = r"▶ (0x[0-9a-f]+)  ";

/// The address on the row `pattern` matched (its first capture), and that row.
fn address_at(tui: &TuiScreen, pattern: &str) -> (u16, String)
{
    let (row, _) = tui.wait_for(pattern, TIMEOUT);
    let text = tui.row(row);
    let address = regex_capture(pattern, &text).unwrap_or_else(|| panic!("no address in {text:?}\n{}", tui.dump()));
    (row, address)
}

/// The first `0x...` address after the pointer column of row `row` (the next instruction).
fn next_address(tui: &TuiScreen, row: u16) -> String
{
    let text = tui.row(row + 1);
    let start = text
        .find("0x")
        .unwrap_or_else(|| panic!("no address on {text:?}\n{}", tui.dump()));
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit() || *c == 'x')
        .collect()
}

/// The first capture of `pattern` in `text`.
fn regex_capture(pattern: &str, text: &str) -> Option<String>
{
    regex::Regex::new(pattern)
        .ok()?
        .captures(text)?
        .get(1)
        .map(|found| found.as_str().to_owned())
}

#[test]
fn a_frame_without_source_shows_its_disassembly_and_i_moves_the_pc_one_instruction()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("nested_calls"));
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);
        // The loader's entry has no source: its instructions show instead.
        let (row, pc) = address_at(&tui, PC_ROW);
        assert!(tui.find("no source for this frame").is_none(), "{}", tui.dump());
        tui.wait_for(r"\(disassembly\)", TIMEOUT);
        let next = next_address(&tui, row);

        tui.send_keys(b"i");
        tui.wait_for(&format!(r"▶ {next}  "), TIMEOUT);
        assert!(tui.find(&format!("▶ {pc}  ")).is_none(), "{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn d_switches_a_source_frame_to_disassembly_where_b_sets_an_address_breakpoint()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let line = fixture.marker_line("in_b");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&format!("break nested_calls.rs:{line}"), "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{line}  "), TIMEOUT);

        tui.send_keys(b"D");
        tui.wait_for(r"level_b \(disassembly\)", TIMEOUT);
        // The breakpoint's site is the pc: its row carries both marks.
        let (row, _) = address_at(&tui, r"●▶ (0x[0-9a-f]+)  ");
        let next = next_address(&tui, row);
        tui.wait_for(&format!("nested_calls.rs:{line}"), TIMEOUT);

        tui.send_keys(b"jb");
        tui.wait_for(&format!(r"breakpoint 2 at {next}"), TIMEOUT);
        tui.wait_for(&format!(r"●› {next}  "), TIMEOUT);

        tui.send_keys(b"D");
        tui.wait_for(&format!(r"●▶ +{line}  "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
