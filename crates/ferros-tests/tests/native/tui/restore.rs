//! Every way out of the TUI leaves the terminal usable (`docs/design/tui.md`, "Terminal
//! restore"): a forced panic, `SIGTERM`, `SIGHUP`, and `Ctrl-Z` then `fg`, each followed by an
//! `stty -a` check on the pty.

use std::process::Command;
use std::time::{Duration, Instant};

use ferros_tests::tui_screen::{TIMEOUT, TerminalModes, TuiScreen};
use ferros_tests::{fixture, harness};

use super::{COOKED, RESTORE, run};

/// Ctrl-Z typed at the terminal (raw mode turns it into a key, not `SIGTSTP`).
const CTRL_Z: &[u8] = b"\x1a";

/// `kill -<signal> <target>`; `target` is a pid, or `-<pgid>` for a process group.
fn kill(signal: &str, target: &str)
{
    let status = Command::new("/bin/kill")
        .args([&format!("-{signal}"), "--", target])
        .status()
        .expect("run /bin/kill");
    assert!(status.success(), "kill -{signal} {target} failed: {status}");
}

/// Wait until `ps` reports `pid` in a state starting with `letter` (`T` stopped).
fn wait_for_state(pid: u32, letter: char, tui: &TuiScreen)
{
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let state = harness::process_state(pid);
        if state.starts_with(letter) {
            return;
        }
        if Instant::now() >= deadline {
            let what = format!("process {pid} is {state:?}, not {letter}");
            panic!("{what} after {TIMEOUT:?}\n{}", tui.dump());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Every flag of a cooked terminal with echo is set in `modes`.
fn assert_cooked(modes: &TerminalModes, when: &str, tui: &TuiScreen)
{
    for flag in COOKED {
        let what = format!("`{flag}` is off {when}");
        assert!(modes.has(flag), "{what}:\n{}\n{}", modes.text(), tui.dump());
    }
}

/// `ferros` exited and left the pty cooked, with echo, every restore sequence written.
fn assert_restored(tui: &TuiScreen)
{
    assert_cooked(&tui.terminal_modes(), "after ferros exited", tui);
    let raw = tui.raw_output();
    for (what, sequence) in RESTORE {
        assert!(
            raw.contains(sequence),
            "{what} ({sequence:?}) was never written\n{}",
            tui.dump()
        );
    }
}

#[test]
fn a_forced_panic_restores_the_terminal_and_kills_the_launch()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_env(&tag, &fixture!("loop_counter"), &[("FERROS_TUI_TEST_PANIC", "1")]);

        let status = tui.wait_exit();
        assert!(!status.success(), "a panic exited with success\n{}", tui.dump());
        // The default hook prints the message after the hooks left the alternate screen.
        let raw = tui.raw_output();
        let message = raw
            .find("FERROS_TUI_TEST_PANIC is set: forced panic")
            .unwrap_or_else(|| panic!("no panic message\n{raw}"));
        let left = raw.find("\x1b[?1049l").expect("the alternate screen was left");
        assert!(left < message, "the message was printed on the alternate screen\n{raw}");
        assert_restored(&tui);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "the launched program outlived the panic\n{}",
            tui.dump()
        );
    });
}

#[test]
fn sigterm_quits_restores_the_terminal_and_kills_the_launch()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        kill("TERM", &tui.ferros_pid().to_string());
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert_restored(&tui);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "the launched program outlived SIGTERM\n{}",
            tui.dump()
        );
    });
}

#[test]
fn sigterm_detaches_an_attached_program_and_leaves_it_running()
{
    run(|t| {
        let mut target = t.spawn(&fixture!("loop_counter"), &["1000000"]);
        let pid = target.pid().raw();
        let tag = t.tag();
        let mut tui = TuiScreen::attach(&tag, pid);
        tui.wait_for(r"STOPPED +attached", TIMEOUT);

        kill("TERM", &tui.ferros_pid().to_string());
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(&format!(r"^detached from process {pid}$"), TIMEOUT);
        assert_restored(&tui);

        // Detached and resumed: alive, and not stopped.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let state = harness::process_state(pid);
            assert!(!state.is_empty(), "the attached program died\n{}", tui.dump());
            if !state.starts_with('T') {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the attached program is still stopped ({state})\n{}",
                tui.dump()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            matches!(target.try_wait(), Ok(None)),
            "the attached program exited\n{}",
            tui.dump()
        );
    });
}

#[test]
fn sighup_quits_restores_the_terminal_and_kills_the_launch()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        kill("HUP", &tui.ferros_pid().to_string());
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert_restored(&tui);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "the launched program outlived SIGHUP\n{}",
            tui.dump()
        );
    });
}

/// `Ctrl-Z` while the startup `continue` runs the program: ferros interrupts it, gives the
/// terminal back cooked, and stops. `SIGCONT` to the wrapper's group stands in for the
/// shell's `fg` (the wrapper is not a job-control shell, so ferros shares its group). After
/// it the TUI takes raw mode back, redraws the interrupted stop, and `q` restores again.
#[test]
fn ctrl_z_interrupts_the_program_restores_the_terminal_and_fg_redraws()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_running(&tag, &fixture!("loop_counter"), &["continue"]);
        tui.wait_for(r"STARTING", TIMEOUT);
        let ferros = tui.ferros_pid();

        tui.send_keys(CTRL_Z);
        wait_for_state(ferros, 'T', &tui);
        assert_cooked(&tui.terminal_modes_now(), "while ferros is suspended", &tui);

        kill("CONT", &format!("-{}", tui.wrapper_pid()));
        let (row, _) = tui.wait_for(r"STOPPED +interrupted", TIMEOUT);
        assert_eq!(row, 0, "the stop is in the status bar\n{}", tui.dump());
        let modes = tui.terminal_modes_now();
        assert!(
            modes.has("-icanon") && modes.has("-echo"),
            "raw mode is not back after fg:\n{}\n{}",
            modes.text(),
            tui.dump()
        );

        tui.send_keys(b"qy");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert_restored(&tui);
    });
}
