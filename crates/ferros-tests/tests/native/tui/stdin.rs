//! Real-process pty tests for interactive program stdin in Pane 6 (Output): with
//! `--stdin tty` the program runs on a terminal of its own, and the Output pane's input
//! mode types into it (issue #870, `docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{Look, TIMEOUT, TuiScreen};

use super::run;

#[test]
fn a_line_typed_into_output_reaches_the_program()
{
    run(|t| {
        let tag = t.tag();
        let look = Look::default().arg("--stdin").arg("tty");
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("read_line"), &look);
        tui.wait_for(r"STOPPED", TIMEOUT);

        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"INPUT \(Esc leaves\) ━*┛", TIMEOUT);

        // In input mode `c` and `q` are typed to the program, not run as keys: leave it to
        // continue, then type the line while the program waits in `read_line`.
        tui.send_keys(b"\x1b");
        tui.wait_for(r"follow ━*┛", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"RUNNING", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"INPUT \(Esc leaves\)", TIMEOUT);
        tui.send_keys(b"quick brown\r");

        tui.wait_for(r"  read: quick brown", TIMEOUT);
        tui.wait_for(r"EXITED", TIMEOUT);

        tui.send_keys(b"\x1b");
        tui.wait_for(r"follow ━*┛", TIMEOUT);
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn without_stdin_tty_enter_in_output_starts_no_input_mode()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("read_line"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.send_keys(b"\r");
        // `c` is still the continue key: /dev/null gives the program end of file.
        tui.send_keys(b"c");
        tui.wait_for(r"  read: <eof>", TIMEOUT);
        tui.wait_for(r"EXITED", TIMEOUT);
        assert!(tui.find("INPUT").is_none(), "{}", tui.dump());

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn stdin_tty_without_the_tui_is_refused()
{
    run(|t| {
        let tag = t.tag();
        let args = vec!["launch", "--no-tui", "--stdin", "tty"];
        let mut tui = TuiScreen::launch_plain(&tag, &fixture!("read_line"), &args, &[]);
        tui.wait_for(r"--stdin tty needs --tui", TIMEOUT);
        assert!(!tui.wait_exit().success(), "{}", tui.dump());
    });
}
