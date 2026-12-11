//! Real-process pty tests for pane 1 (Source): the current line `▶` on the stop's marker
//! line, the cursor `›` moving without moving `▶`, and `.` back to the stop
//! (`docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// The text of the `loop_call` marker line in `loop_counter.rs`, as the pane shows it.
const LOOP_CALL_TEXT: &str = "counter = tick(counter);";

#[test]
fn a_breakpoint_stop_shows_the_marker_line_as_the_current_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_call");
        let break_at = format!("break loop_counter.rs:{line}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);

        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        let pattern = format!(r"●▶ +{line}  .*{}", regex_escape(LOOP_CALL_TEXT));
        let (current, _) = tui.wait_for(&pattern, TIMEOUT);
        let (title, _) = tui.wait_for(r"\[1 Source\] \S*loop_counter\.rs", TIMEOUT);
        assert!(title < current, "the title names the file\n{}", tui.dump());

        // `j` twice moves the cursor; `▶` stays on the stop line.
        tui.send_keys(b"jj");
        let cursor = line + 2;
        let (cursor_row, _) = tui.wait_for(&format!(r"› +{cursor}  "), TIMEOUT);
        let (still, _) = tui.wait_for(&pattern, TIMEOUT);
        assert_eq!(still, current, "▶ moved with the cursor\n{}", tui.dump());
        assert_ne!(cursor_row, current);

        // `.` puts the cursor back on the stop line: no `›` row is left.
        tui.send_keys(b".");
        tui.wait_for(&pattern, TIMEOUT);
        let gone = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            tui.find("› ").is_none()
        });
        assert!(gone, "the cursor mark is still shown after `.`\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// `text` with regex metacharacters escaped.
fn regex_escape(text: &str) -> String
{
    text.chars()
        .flat_map(|ch| {
            let escape = "\\.+*?()|[]{}^$".contains(ch);
            escape.then_some('\\').into_iter().chain(std::iter::once(ch))
        })
        .collect()
}
