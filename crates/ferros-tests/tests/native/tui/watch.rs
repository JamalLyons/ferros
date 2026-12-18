//! Real-process pty tests for watch expressions (`:display <path>`, a Watch section at the
//! top of Variables): a watch on a loop variable updates at each step, a watch that fails
//! shows its error without breaking the stop, and the list outlives a relaunch.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// A Variables value row for `name` showing `value` (the pane is focused: heavy border).
fn value_row(name: &str, value: &str) -> String
{
    format!(r"┃  {name} +{value} *┃")
}

/// Stop `loop_counter` at its `loop_call` marker (`counter` is 0), focus Variables and
/// watch `counter`. Returns the screen and the row of the `Watch` title.
fn watching_counter(tag: &ferros_tests::harness::Tag) -> (TuiScreen, u16)
{
    let fixture = fixture!("loop_counter");
    let call = fixture.marker_line("loop_call");
    let mut tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break loop_counter.rs:{call}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui.send_keys(b"2");
    tui.wait_for(r"\[2 Variables\]", TIMEOUT);
    tui.send_keys(b":display counter\r");
    let (title, _) = tui.wait_for(r"┃Watch +┃", TIMEOUT);
    (tui, title)
}

#[test]
fn a_watch_on_a_loop_variable_updates_at_each_step()
{
    run(|t| {
        let tag = t.tag();
        let (mut tui, title) = watching_counter(&tag);
        let (row, _) = tui.wait_for(&value_row("counter", "0"), TIMEOUT);
        assert_eq!(row, title + 1, "the watch is under its title\n{}", tui.dump());
        tui.wait_for(r"┃Locals +┃", TIMEOUT);

        // `n` runs `counter = tick(counter)`: the watch shows the new value.
        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        let (row, _) = tui.wait_for(&value_row("counter", "1"), TIMEOUT);
        assert_eq!(row, title + 1, "the watch row updated\n{}", tui.dump());

        // Back to the breakpoint, then one more `n`.
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        let (row, _) = tui.wait_for(&value_row("counter", "2"), TIMEOUT);
        assert_eq!(row, title + 1, "the watch row updated again\n{}", tui.dump());
    });
}

#[test]
fn a_failed_watch_shows_its_error_and_the_others_still_update()
{
    run(|t| {
        let tag = t.tag();
        let (mut tui, title) = watching_counter(&tag);
        tui.send_keys(b":display nothing\r");
        let (row, _) = tui.wait_for(r"nothing +no variable 'nothing' in this", TIMEOUT);
        assert_eq!(row, title + 2, "the second watch\n{}", tui.dump());

        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        let (row, _) = tui.wait_for(&value_row("counter", "1"), TIMEOUT);
        assert_eq!(row, title + 1, "{}", tui.dump());
        tui.wait_for(r"nothing +no variable 'nothing' in this", TIMEOUT);
        // The rest of the stop is read as usual: the local is under its title.
        tui.wait_for(r"┃Locals +┃", TIMEOUT);

        // `:undisplay 2` removes the failing one.
        tui.send_keys(b":undisplay 2\r");
        tui.wait_for(r"stopped displaying nothing", TIMEOUT);
        assert!(tui.find("no variable 'nothing'").is_none(), "{}", tui.dump());
    });
}

#[test]
fn watches_are_kept_across_a_relaunch()
{
    run(|t| {
        let tag = t.tag();
        let (mut tui, title) = watching_counter(&tag);
        tui.wait_for(&value_row("counter", "0"), TIMEOUT);
        tui.send_keys(b"n");
        tui.wait_for(&value_row("counter", "1"), TIMEOUT);

        tui.send_keys(b"r");
        tui.wait_for(r"relaunch\? .*y relaunches", TIMEOUT);
        tui.send_keys(b"y");
        tui.wait_for(r"relaunched process \d+ \(stopped at entry\)", TIMEOUT);
        // At entry `counter` is not in the frame: the watch stays, with why.
        tui.wait_for(r"counter +no variable 'counter' in this frame", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        let (row, _) = tui.wait_for(&value_row("counter", "0"), TIMEOUT);
        assert_eq!(row, title + 1, "{}", tui.dump());
    });
}
