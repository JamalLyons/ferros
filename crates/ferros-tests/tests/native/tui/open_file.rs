//! Real-process pty tests for `o`, the open file / go to function picker
//! (`docs/design/tui.md`, Tier 2): at the entry stop, before the program runs, a function
//! found by typing part of its name is shown in Source, `b` puts a breakpoint on it, and `c`
//! stops there.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn at_entry_o_finds_a_function_b_breaks_on_it_and_c_stops_there()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        // A file first: its name is enough, and Enter shows it in Source.
        tui.send_keys(b"o");
        tui.wait_for(r"Open file or function", TIMEOUT);
        // The list is read: the footer counts it. Not a row of it: an empty query lists
        // files first, and where the program's debug info holds the standard library's
        // lines (CI) hundreds of files push every function off the screen (#1009).
        tui.wait_for(r" [1-9]\d* of [1-9]\d* \S+ Enter shows ", TIMEOUT);
        tui.send_keys(b"nested_calls.rs");
        tui.wait_for(r"> nested_calls\.rs", TIMEOUT);
        tui.wait_for(r"file +\S*nested_calls\.rs", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"\[1 Source\] \S*nested_calls\.rs", TIMEOUT);
        assert!(
            tui.find("Open file or function").is_none(),
            "Enter closes the picker\n{}",
            tui.dump()
        );

        // Then a function, by part of its name: the best match is selected.
        tui.send_keys(b"o");
        tui.wait_for(r"Open file or function", TIMEOUT);
        tui.send_keys(b"level_c");
        tui.wait_for(r"> level_c", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"› +\d+  fn level_c\(", TIMEOUT);

        // `b` on the function's signature advances past its prologue to its first body
        // line (`in_c`, issue #1019), and `c` stops there with the breakpoint and current
        // line marks on it.
        let in_c = fixture.marker_line("in_c");
        tui.send_keys(b"b");
        tui.wait_for(&format!(r"● +{in_c} +let input = "), TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{in_c} +let input = "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
