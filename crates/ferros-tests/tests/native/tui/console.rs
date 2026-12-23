//! Real-process pty tests for pane 7 (Console) and the `:` command line: a REPL command's
//! text reaches the Console, a resuming command's stop updates the panes, and `:frame 1`
//! selects the caller (`docs/design/tui.md`, "Command line and Console", T4).

use ferros_tests::fixture;
use ferros_tests::harness::Tag;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// Stop `loop_counter` in `tick` (its `tick_body` marker) and focus Console.
fn in_tick(tag: &Tag) -> TuiScreen
{
    let fixture = fixture!("loop_counter");
    let line = fixture.marker_line("tick_body");
    let mut tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break loop_counter.rs:{line}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui.send_keys(b"7");
    tui.wait_for(r"\[7 Console\]", TIMEOUT);
    tui
}

#[test]
fn print_shows_the_repl_line_in_console_and_continue_updates_the_panes()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = in_tick(&tag);

        tui.send_keys(b":print counter\r");
        tui.wait_for(r"\(ferros\) print counter", TIMEOUT);
        tui.wait_for(r"counter: u64 = 0", TIMEOUT);

        // `:c` answers at once; the next stop (the second call) reaches Console and the panes.
        tui.send_keys(b":c\r");
        tui.wait_for(r"\(ferros\) c\b", TIMEOUT);
        tui.wait_for(r"stopped: breakpoint 1 ", TIMEOUT);
        tui.send_keys(b":print counter\r");
        tui.wait_for(r"counter: u64 = 1", TIMEOUT);
        tui.send_keys(b"2");
        tui.wait_for(r"counter +1", TIMEOUT);

        tui.send_keys(b":quit\r");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
    });
}

/// A wait returns once the keys typed before it had their whole effect, engine reads
/// included, even when its pattern was on the screen all along.
#[test]
fn a_wait_sees_what_the_keys_before_it_did_even_if_its_row_already_matched()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = in_tick(&tag);

        tui.send_keys(b":print counter\r");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        assert!(tui.find("counter: u64 = 0").is_some(), "no answer yet\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn frame_1_selects_the_caller_in_the_stack_and_an_error_shows_on_the_message_line()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = in_tick(&tag);
        let call = fixture!("loop_counter").marker_line("loop_call");
        // Stack marks the selected frame with `▶`: frame 0 at the stop.
        tui.wait_for(r"▶ 0 ", TIMEOUT);

        tui.send_keys(b":frame 1\r");
        tui.wait_for(r"\(ferros\) frame 1", TIMEOUT);
        // Stack selects frame 1 and Source moves its `▶` to the call in `main`.
        tui.wait_for(&format!(r"▶ 1 .*loop_counter.rs:{call}"), TIMEOUT);
        tui.wait_for(&format!(r"▶ +{call} "), TIMEOUT);

        tui.send_keys(b":frame 999\r");
        tui.wait_for(r"^ error: ", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// A command line of multi-byte characters wider than the screen scrolls, moves and
/// deletes by character, and its error reaches the message line: nothing slices inside a
/// character (#930).
#[test]
fn non_ascii_command_line_edits_scroll_and_report_an_error()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = in_tick(&tag);

        // 150 two- and three-byte characters: wider than the 120-column screen.
        let wide = "éλ€".repeat(50);
        tui.send_keys(format!(":print {wide}").as_bytes());
        // Left arrow ten times, backspace twice, Home, End: each moves by whole characters.
        for _ in 0..10 {
            tui.send_keys(b"\x1b[D");
        }
        tui.send_keys(b"\x7f\x7f\x1b[H\x1b[F\r");
        tui.wait_for(r"\(ferros\) print éλ€", TIMEOUT);
        tui.wait_for(r"^ error: ", TIMEOUT);

        tui.send_keys(b":print counter\r");
        tui.wait_for(r"counter: u64 = 0", TIMEOUT);
        tui.send_keys(b":quit\r");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
