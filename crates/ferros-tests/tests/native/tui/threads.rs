//! Real-process pty test for pane 4 (Threads): every thread is listed with its top frames,
//! and `Enter` on a worker moves Source to the worker's line (`docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn selecting_the_stopped_worker_moves_source_to_its_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let line = fixture.marker_line("worker_body");
        let break_at = format!("break threads.rs:{line}");
        // A worker stops at `worker_body`; `thread 0` then selects the main thread, waiting
        // in `join` with no source of its own on top.
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue", "thread 0"]);
        tui.wait_for(r"STOPPED +breakpoint 1 +thread 1 ", TIMEOUT);

        // Threads, zoomed so every row has the screen's width; its title counts the threads.
        tui.send_keys(b"4z");
        tui.wait_for(r"\[4 Threads\] \d+", TIMEOUT);
        // The main thread's row: selected, its system top frame, then its first frame with
        // source.
        tui.wait_for(r"▶ 0  tid \d+ +(?:\S+  +)?\S+  ‹ \S+ .*\.rs:\d+", TIMEOUT);
        let (_, worker) = tui.wait_for(
            &format!(r"(\d+)  tid \d+ +(?:\S+  +)?worker_body .*● bp 1 .*threads\.rs:{line}"),
            TIMEOUT,
        );
        let index: usize = worker
            .split("tid")
            .next()
            .and_then(|head| head.split_whitespace().last())
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("no index in {worker:?}\n{}", tui.dump()));
        assert_ne!(index, 0, "the stopped worker is not the main thread\n{}", tui.dump());
        assert!(
            tui.find(&format!("▶ {line}")).is_none() && tui.find(&format!("▶  {line}")).is_none(),
            "Source shows the worker's line before it is selected\n{}",
            tui.dump()
        );

        // The cursor starts on the main thread: move to the worker and select it.
        let keys: Vec<u8> = std::iter::once(b'g')
            .chain(std::iter::repeat_n(b'j', index))
            .chain(*b"\r")
            .collect();
        tui.send_keys(&keys);
        tui.wait_for(&format!(r"▶ {index}  tid \d+ +(?:\S+  +)?worker_body"), TIMEOUT);
        // Back from zoom: Source shows the worker's stop line.
        tui.send_keys(b"z");
        tui.wait_for(&format!(r"STOPPED .* thread {} ", index + 1), TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{line}  .*black_box\(id\)"), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
