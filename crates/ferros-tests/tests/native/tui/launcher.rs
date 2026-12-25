//! Real-process pty tests for `ferros tui` launch dialog and attach process picker (#872).

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness, scratch};

use super::restore::{assert_restored, kill};
use super::{COOKED, run};
use crate::lifecycle::termination::{assert_runs_to_its_end, spawn_gated};

#[test]
fn ferros_tui_launch_dialog_picks_fixture_path_and_lands_at_entry()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let path = fixture.path().display().to_string();
        // Type all but the last few characters and rely on Tab path completion.
        let prefix = &path[..path.len().saturating_sub(4)];
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[]);

        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        tui.send_keys(prefix.as_bytes());
        tui.send_keys(b"\t");
        // The fixture sits next to its `.dSYM/` directory, so Tab opens Completions with
        // the binary selected first; Enter inserts it and closes the completion list.
        tui.wait_for(r"Completions \(", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"Recent", TIMEOUT);
        // Move to Args and pass the harness tag so cleanup tracks the launched fixture.
        tui.send_keys(b"\x1b[B");
        tui.send_keys(tag.as_str().as_bytes());
        tui.send_keys(b"\r");

        let (row, line) = tui.wait_for(r"STOPPED", TIMEOUT);
        assert_eq!(row, 0, "the state is in the status bar, the top row\n{}", tui.dump());
        assert!(
            line.contains("at entry"),
            "expected entry stop in status bar: {line:?}\n{}",
            tui.dump()
        );
        assert!(
            line.contains("ferros-fixture-loop_counter"),
            "expected fixture name in status bar: {line:?}\n{}",
            tui.dump()
        );

        tui.send_keys(b"qy");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

/// How long a 200-character burst of keys may take to reach the screen. At one key per
/// input poll slice (50 ms) it took ten seconds (issue #1297).
const BURST_DEADLINE: Duration = Duration::from_secs(1);

#[test]
fn a_200_character_burst_of_keys_reaches_a_text_field_within_a_second()
{
    // Asserts a wall-clock window: no other timing or spinner test on this Mac runs meanwhile.
    let _timing = harness::exclusive_timing();
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[]);
        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        // Args: a plain text field with no completion.
        tui.send_keys(b"\x1b[B");

        // `000|001|...|049|`: 200 characters in one write, as a paste without bracketed
        // paste (or a fast typist) delivers them. Keys are handled in order, so the last
        // groups on screen mean every earlier key arrived too.
        let burst = (0..50).fold(String::new(), |mut burst, n| {
            write!(burst, "{n:03}|").expect("write to a String");
            burst
        });
        assert_eq!(burst.len(), 200);
        tui.send_keys(burst.as_bytes());
        tui.wait_for(r"045\|046\|047\|048\|049\|", BURST_DEADLINE);

        tui.send_keys(b"\x1b");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// The pid on the attach picker's selected row (`▶  <pid>  <user>  <name> ...`).
fn selected_pid(tui: &TuiScreen) -> (u16, u32)
{
    let (row, line) = tui.wait_for(r"▶\s+\d+\s", TIMEOUT);
    let pid = line
        .split_whitespace()
        .skip_while(|word| *word != "▶")
        .nth(1)
        .and_then(|word| word.parse().ok())
        .unwrap_or_else(|| panic!("no pid on the selected row {line:?}\n{}", tui.dump()));
    (row, pid)
}

/// Move the attach picker's selection to `pid`, which is listed. Other worktrees' fixtures of
/// the same name match the same query and may be listed first; attaching to one would debug
/// another test run's process.
fn select_process(tui: &mut TuiScreen, pid: u32)
{
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (target, _) = tui.wait_for(&format!(r"\s{pid}\s.*ferros-fixture-"), TIMEOUT);
        let (row, selected) = selected_pid(tui);
        if selected == pid {
            return;
        }
        assert!(Instant::now() < deadline, "the selection did not reach {pid}\n{}", tui.dump());
        tui.send_keys(if row < target { b"\x1b[B" } else { b"\x1b[A" });
        while selected_pid(tui).1 == selected {
            assert!(
                Instant::now() < deadline,
                "the selection stayed on {selected}\n{}",
                tui.dump()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn ferros_tui_attach_picker_finds_running_loop_counter_by_name()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let target = t.spawn(&fixture, &["1000000"]);
        let pid = target.pid().raw();
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[]);

        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        // Switch to the Attach tab with Alt-2.
        tui.send_keys(b"\x1b2");
        tui.wait_for(r"\[2 Attach\]", TIMEOUT);
        tui.wait_for(r"Processes \(", TIMEOUT);

        // Fuzzy-search by process name.
        tui.send_keys(b"loop_counter");
        tui.wait_for(&format!(r"{pid}.*ferros-fixture-loop_counter"), TIMEOUT);
        select_process(&mut tui, pid);

        // Attach to the selected process.
        tui.send_keys(b"\r");
        let (row, _) = tui.wait_for(r"STOPPED  attached", TIMEOUT);
        assert_eq!(row, 0, "the state is in the status bar\n{}", tui.dump());

        // Detach cleanly and leave the target running for the harness to drop.
        tui.send_keys(b"qy");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(&format!(r"^detached from process {pid}$"), TIMEOUT);

        drop(target);
        assert!(
            harness::process_state(pid).is_empty(),
            "the attached program outlived the test's kill"
        );
    });
}

#[test]
fn ferros_tui_esc_quits_cleanly_and_restores_terminal()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[]);
        tui.wait_for(r"\[1 Launch\]", TIMEOUT);

        tui.send_keys(b"\x1b");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());

        let modes = tui.terminal_modes();
        for flag in COOKED {
            assert!(
                modes.has(flag),
                "`{flag}` is off after escaping launcher:\n{}\n{}",
                modes.text(),
                tui.dump()
            );
        }
    });
}

#[test]
fn the_interactive_stdin_toggle_launches_the_program_on_a_terminal_of_its_own()
{
    run(|t| {
        let fixture = fixture!("read_line");
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[]);

        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        tui.send_keys(fixture.path().display().to_string().as_bytes());
        // Args: the harness tag, so cleanup tracks the launched fixture.
        tui.send_keys(b"\x1b[B");
        tui.send_keys(tag.as_str().as_bytes());
        // Cwd, Env, Resign copy, then Interactive stdin; Space turns it on.
        tui.send_keys(b"\x1b[B\x1b[B\x1b[B\x1b[B");
        tui.wait_for(r"Space toggle", TIMEOUT);
        tui.send_keys(b" ");
        tui.wait_for(r"\[x\] Interactive stdin", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"STOPPED", TIMEOUT);

        // As with `--stdin tty`: the Output pane's input mode types into the program.
        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"RUNNING", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"INPUT \(Esc leaves\)", TIMEOUT);
        tui.send_keys(b"from the launcher\r");
        tui.wait_for(r"  read: from the launcher", TIMEOUT);
        tui.wait_for(r"EXITED", TIMEOUT);

        tui.send_keys(b"\x1b");
        tui.wait_for(r"follow ━*┛", TIMEOUT);
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn the_resign_copy_toggle_logs_the_copy_path_notice_in_the_console()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let cache = scratch::create_dir("ferros-tui-resign-cache");
        t.remove_on_cleanup(cache.clone());
        let cache_str = cache.display().to_string();
        let tag = t.tag();
        let mut tui = TuiScreen::tui_launcher(&tag, &[], &[("FERROS_RESIGN_DIR", &cache_str)]);

        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        tui.send_keys(fixture.path().display().to_string().as_bytes());
        // Args: the harness tag, so cleanup tracks the launched fixture.
        tui.send_keys(b"\x1b[B");
        tui.send_keys(tag.as_str().as_bytes());
        // Cwd, Env, then Resign copy; Space turns it on.
        tui.send_keys(b"\x1b[B\x1b[B\x1b[B");
        tui.wait_for(r"Space toggle", TIMEOUT);
        tui.send_keys(b" ");
        tui.wait_for(r"\[x\] Resign copy", TIMEOUT);
        tui.send_keys(b"\r");
        tui.wait_for(r"STOPPED", TIMEOUT);

        // Focus Console and check that the re-signed copy notice is logged there.
        tui.send_keys(b"7");
        tui.wait_for(r"\[7 Console\]", TIMEOUT);
        tui.wait_for(r"note: debugging a re-signed copy of ", TIMEOUT);
        let dump = tui.dump();
        assert!(
            dump.contains("ferros-tui-resign-cache"),
            "expected resign cache path in Console notice\n{dump}"
        );

        tui.send_keys(b"qy");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

/// Wait until ferros is between the launcher and the debugging TUI, send it `signal`, and let
/// it go on; it must end. `gate` is the file `FERROS_TUI_TEST_HANDOFF` names.
fn end_during_the_handoff(tui: &mut TuiScreen, gate: &Path, signal: &str)
{
    let deadline = Instant::now() + TIMEOUT;
    while !gate.exists() {
        assert!(Instant::now() < deadline, "no handoff began\n{}", tui.dump());
        std::thread::sleep(Duration::from_millis(5));
    }
    kill(signal, &tui.ferros_pid().to_string());
    std::fs::remove_file(gate).expect("let the handoff go on");
    let status = tui.wait_exit();
    assert!(status.success(), "{signal}: ferros exited with {status:?}\n{}", tui.dump());
    assert_restored(tui);
}

/// A signal between the launcher and the debugging TUI is not lost (issue #1438): ferros
/// ends, an attached program runs on, and a launched one is killed.
#[test]
fn sigterm_during_the_handoff_ends_ferros()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        for signal in ["TERM", "HUP"] {
            let (_, gate) = t.scratch_file("ferros-tui-handoff", ".gate");
            std::fs::remove_file(&gate).expect("ferros creates the gate");
            let env = [("FERROS_TUI_TEST_HANDOFF", gate.to_str().expect("UTF-8 gate path"))];

            let (mut target, exit_gate) = spawn_gated(t, &fixture);
            let pid = target.pid().raw();
            let mut tui = TuiScreen::tui_launcher(&t.tag(), &[], &env);
            tui.wait_for(r"\[1 Launch\]", TIMEOUT);
            tui.send_keys(b"\x1b2");
            tui.wait_for(r"Processes \(", TIMEOUT);
            tui.send_keys(b"loop_counter");
            select_process(&mut tui, pid);
            tui.send_keys(b"\r");
            end_during_the_handoff(&mut tui, &gate, signal);
            tui.wait_for(&format!(r"^detached from process {pid}$"), TIMEOUT);
            assert_runs_to_its_end(&mut target, &exit_gate, signal);

            let tag = t.tag();
            let mut tui = TuiScreen::tui_launcher(&tag, &[], &env);
            tui.wait_for(r"\[1 Launch\]", TIMEOUT);
            tui.send_keys(fixture.path().display().to_string().as_bytes());
            // Args: the harness tag, so cleanup tracks the launched fixture.
            tui.send_keys(b"\x1b[B");
            tui.send_keys(tag.as_str().as_bytes());
            tui.send_keys(b"\r");
            end_during_the_handoff(&mut tui, &gate, signal);
            tui.wait_for(r"^killed process \d+$", TIMEOUT);
            assert!(
                harness::tagged_pids(tag.as_str()).is_empty(),
                "{signal}: the launched program outlived ferros\n{}",
                tui.dump()
            );
        }
    });
}
