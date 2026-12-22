//! Real-process pty test for the Threads pane's Async Tasks view (#1084): `a` lists the live
//! Tokio tasks with their id, state and await point, and `Enter` on a parked task moves
//! Stack, Source and Variables to its await chain; `u` moves along the chain and selecting a
//! thread goes back. `n` steps over a pending `.await`.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn inspecting_a_parked_task_shows_its_await_chain_source_and_locals()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("async_tokio");
        let running = fixture.marker_line("task_running");
        let leaf = fixture.marker_line("leaf_await");
        let outer = fixture.marker_line("outer_await");
        let mut tui = TuiScreen::launch_args(&tag, &fixture, &[&format!("break main.rs:{running}"), "continue"], &["multi"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // Threads, zoomed, switched to its Async Tasks view: the runtime's five tasks.
        tui.send_keys(b"4z");
        tui.wait_for(r"\[4 Threads\] \d+", TIMEOUT);
        tui.send_keys(b"a");
        tui.wait_for(r"\[4 Threads\] async tasks 5", TIMEOUT);
        tui.wait_for(r"task \d+ +running +running_task +tid \d+", TIMEOUT);
        let (parked_row, parked) = tui.wait_for(&format!(r"task (\d+) +idle +parked_leaf +main\.rs:{leaf}"), TIMEOUT);
        let id: u64 = parked
            .split("task ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("no task id in {parked:?}\n{}", tui.dump()));
        let (first_row, _) = tui.wait_for(r"task \d+ +\w+ ", TIMEOUT);

        // Move to the parked task and inspect it; back from zoom.
        let keys: Vec<u8> = std::iter::once(b'g')
            .chain(std::iter::repeat_n(b'j', usize::from(parked_row - first_row)))
            .chain(*b"\r")
            .collect();
        tui.send_keys(&keys);
        tui.wait_for(&format!(r"▶ task {id} +idle"), TIMEOUT);
        tui.send_keys(b"z");

        // Source shows the leaf's `.await`, Variables its locals.
        tui.wait_for(&format!(r"▶ +{leaf}  .*wake\.await"), TIMEOUT);
        tui.wait_for(r"scaled +(0|10|20)\b", TIMEOUT);
        // Stack (in a tab group with Threads at this size), zoomed: the await chain, titled
        // with the task.
        tui.send_keys(b"3z");
        tui.wait_for(&format!(r"\[3 Stack\] task {id}"), TIMEOUT);
        tui.wait_for(&format!(r"▶ 0  \S*::parked_leaf \[suspended #0\] +main\.rs:{leaf}"), TIMEOUT);
        tui.wait_for(
            &format!(r"  1  \S*::parked_outer \[suspended #\d\] +main\.rs:{outer}"),
            TIMEOUT,
        );

        // `u` moves to the outer frame: Source and Variables follow.
        tui.send_keys(b"u");
        tui.wait_for(r"▶ 1  \S*::parked_outer", TIMEOUT);
        tui.send_keys(b"z");
        tui.wait_for(&format!(r"▶ +{outer}  .*parked_leaf\(index, wake\)\.await"), TIMEOUT);
        tui.wait_for(r"index +[0-2]\b", TIMEOUT);

        // Back to the thread: `Enter` on the selected thread in the thread view.
        tui.send_keys(b"4a");
        tui.wait_for(r"\[4 Threads\] \d+", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(&format!(r"▶ +{running}  .*black_box\(tag\)"), TIMEOUT);
        tui.wait_for(r"  tag +7\b", TIMEOUT);
        tui.send_keys(b"3z");
        tui.wait_for(r"\[3 Stack\] zoomed", TIMEOUT);
        tui.wait_for(r"▶ 0 +\S*::task_running ", TIMEOUT);
        assert!(
            tui.find(&format!("task {id}")).is_none(),
            "Stack still names the task\n{}",
            tui.dump()
        );

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn n_steps_over_a_pending_await()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("async_stepping");
        let before = fixture.marker_line("next_before");
        let mut tui = TuiScreen::launch_args(&tag, &fixture, &[&format!("break main.rs:{before}"), "continue"], &["next"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        for marker in ["next_await", "next_after"] {
            tui.send_keys(b"n");
            tui.wait_for(&format!(r"▶ +{}  ", fixture.marker_line(marker)), TIMEOUT);
            tui.wait_for(r"STOPPED +step", TIMEOUT);
        }
        tui.wait_for(r"received +42\b", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
