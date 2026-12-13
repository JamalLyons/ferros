//! Real-process pty test for pane 4 (Threads) names and per-thread stop marks (#849): each
//! worker's row shows the name the program gave it, and each thread carries the mark of its
//! own stop (`docs/design/tui.md`, section 3). Two workers stopped together at once are
//! both marked; that timing is not reproducible here, so the unit tests in
//! `crates/ferros/src/tui/panes/threads/tests.rs` drive it with a mock backend, and this
//! test checks the marks follow each worker's own stop.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// The row for `name`, read from the screen.
fn name_row(tui: &TuiScreen, name: &str) -> String
{
    let (_, row) = tui.wait_for(&format!(r"\d+  tid \d+ +{name}  "), TIMEOUT);
    row
}

/// The thread number (1-based) the status bar names at a breakpoint 1 stop.
fn stopped_thread(tui: &TuiScreen) -> usize
{
    let (_, bar) = tui.wait_for(r"STOPPED +breakpoint 1 +thread \d+ ", TIMEOUT);
    bar.split("thread ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no thread number in {bar:?}\n{}", tui.dump()))
}

/// The row's thread index (as `thread <index>` takes it).
fn row_index(tui: &TuiScreen, row: &str) -> usize
{
    row.split("tid")
        .next()
        .and_then(|head| head.split_whitespace().last())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no index in {row:?}\n{}", tui.dump()))
}

#[test]
fn worker_rows_show_their_names_and_each_stopped_worker_its_mark()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let line = fixture.marker_line("worker_body");
        let break_at = format!("break threads.rs:{line}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        let first = stopped_thread(&tui);

        // Threads, zoomed so every row has the screen's width.
        tui.send_keys(b"4z");
        tui.wait_for(r"\[4 Threads\] \d+", TIMEOUT);
        let one = name_row(&tui, "fixture-worker-1");
        let two = name_row(&tui, "fixture-worker-2");
        let (one_index, two_index) = (row_index(&tui, &one), row_index(&tui, &two));
        assert_ne!(one_index, two_index, "{}", tui.dump());
        let (stopped, other) = if first == one_index + 1 {
            ("fixture-worker-1", "fixture-worker-2")
        } else {
            assert_eq!(first, two_index + 1, "the stop is on a worker\n{}", tui.dump());
            ("fixture-worker-2", "fixture-worker-1")
        };
        tui.wait_for(&format!(r"tid \d+ +{stopped}  +worker_body .*● bp 1 "), TIMEOUT);
        // The main thread, waiting in `join`, is only suspended. (The other worker may
        // have trapped at the same time: then it is marked too, its stop still queued.)
        let (_, main) = tui.wait_for(r" 0  tid \d+ ", TIMEOUT);
        assert!(!main.contains("bp 1"), "{main:?}\n{}", tui.dump());

        // The other worker stops next (at once, queued, or later): its row now carries the
        // mark, and the first worker's, past its stop, does not.
        tui.send_keys(b"zc");
        let second = stopped_thread(&tui);
        assert_ne!(second, first, "{}", tui.dump());
        tui.send_keys(b"4z");
        tui.wait_for(&format!(r"tid \d+ +{other}  +worker_body .*● bp 1 "), TIMEOUT);
        let row = name_row(&tui, stopped);
        assert!(!row.contains("bp 1"), "{row:?}\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
