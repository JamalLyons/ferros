//! The TUI as the default UI (`docs/design/tui.md`, decision 2; #862): `ferros launch` on an
//! interactive terminal opens the TUI without `--tui`; `--no-tui` or the config file's
//! `default_ui = "repl"` keep the line REPL on a terminal, and piped stdin keeps it with no
//! flag. The config file's `[tui]` table applies under the flags and the environment (#974).
//! Every pty here points `XDG_CONFIG_HOME` at a scratch directory, so the user's own
//! `config.toml` never decides.

use std::path::{Path, PathBuf};

use ferros_tests::harness::{Tag, TestContext};
use ferros_tests::transcript::Interactive;
use ferros_tests::tui_screen::{ROWS, TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness, scratch};

use super::run;

/// The line REPL's prompt as the pty screen shows it.
const PROMPT: &str = r"\(ferros\)";

/// A scratch config directory for `XDG_CONFIG_HOME`, with `ferros/config.toml` holding
/// `config` when given; the harness removes it.
fn config_home(t: &TestContext, config: Option<&str>) -> PathBuf
{
    let home = scratch::create_dir("ferros-default-ui");
    t.remove_on_cleanup(home.clone());
    if let Some(text) = config {
        std::fs::create_dir_all(home.join("ferros")).expect("create the config directory");
        std::fs::write(home.join("ferros/config.toml"), text).expect("write config.toml");
    }
    home
}

/// `ferros <args> hello -- <tag>` on a pty, configured from `home`.
fn start(tag: &Tag, args: &[&str], home: &Path) -> TuiScreen
{
    start_with_env(tag, args, home, &[])
}

/// [`start`] with the variables `env` set too.
fn start_with_env(tag: &Tag, args: &[&str], home: &Path, env: &[(&str, &str)]) -> TuiScreen
{
    let home = home.display().to_string();
    let mut all = vec![("XDG_CONFIG_HOME", home.as_str())];
    all.extend_from_slice(env);
    TuiScreen::launch_plain(tag, &fixture!("hello"), args, &all)
}

/// Whether every row of the screen is ASCII.
fn all_ascii(tui: &TuiScreen) -> bool
{
    (0..ROWS).all(|row| tui.row(row).is_ascii())
}

/// The line REPL is on the screen: its banner and prompt, and no TUI status bar. Ctrl-D at
/// the prompt ends it, killing the program.
fn assert_repl_and_end(tag: &Tag, mut ferros: TuiScreen)
{
    ferros.wait_for(r"launched process \d+", TIMEOUT);
    ferros.wait_for(PROMPT, TIMEOUT);
    assert!(
        ferros.find("STOPPED").is_none(),
        "the TUI status bar is on the screen\n{}",
        ferros.dump()
    );
    assert!(
        !ferros.raw_output().contains("\x1b[?1049h"),
        "the alternate screen was entered\n{}",
        ferros.dump()
    );
    ferros.send_keys(b"\x04");
    assert!(ferros.wait_exit().success(), "{}", ferros.dump());
    assert!(
        harness::tagged_pids(tag.as_str()).is_empty(),
        "the program outlived the session"
    );
}

#[test]
fn launch_on_a_terminal_opens_the_tui_without_the_flag()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, None);
        let mut tui = start(&tag, &["launch"], &home);

        let (row, _) = tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        assert_eq!(row, 0, "the TUI status bar is the top row\n{}", tui.dump());
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        assert!(harness::tagged_pids(tag.as_str()).is_empty(), "the program outlived the quit");
    });
}

#[test]
fn config_default_ui_tui_still_opens_the_tui()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"tui\"\n"));
        let mut tui = start(&tag, &["launch"], &home);

        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn no_tui_keeps_the_line_repl_on_a_terminal()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, None);
        let ferros = start(&tag, &["launch", "--no-tui"], &home);
        assert_repl_and_end(&tag, ferros);
    });
}

#[test]
fn config_default_ui_repl_keeps_the_line_repl_on_a_terminal()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"repl\"\n"));
        let ferros = start(&tag, &["launch"], &home);
        assert_repl_and_end(&tag, ferros);
    });
}

#[test]
fn tui_flag_wins_over_config_default_ui_repl()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"repl\"\n"));
        let mut tui = start(&tag, &["launch", "--tui"], &home);

        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// `-c` without `--tui` on a terminal stays a batch run: the commands run, the session ends,
/// and no screen opens.
#[test]
fn command_on_a_terminal_stays_a_batch_run()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, None);
        let mut ferros = start(&tag, &["launch", "-c", "continue"], &home);

        ferros.wait_for(r"process exited with status 0", TIMEOUT);
        assert!(ferros.wait_exit().success(), "{}", ferros.dump());
        assert!(
            !ferros.raw_output().contains("\x1b[?1049h"),
            "the alternate screen was entered\n{}",
            ferros.dump()
        );
    });
}

/// Piped stdin (no pty) keeps the line REPL with no flag: ferros prints its prompt and
/// answers commands on the pipe.
#[test]
fn piped_stdin_keeps_the_line_repl()
{
    run(|t| {
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture!("hello"), &[]);
        assert!(
            ferros.banner().starts_with("launched process "),
            "banner: {:?}",
            ferros.banner()
        );
        let reply = ferros.send("continue");
        assert!(reply.contains("process exited with status 0"), "reply: {reply:?}");
        let (status, _) = ferros.finish();
        assert!(status.success(), "{status:?}");
    });
}

/// `[tui] ascii = true` in `config.toml` draws the screen in ASCII with no flag or variable.
#[test]
fn config_tui_ascii_draws_an_ascii_screen()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"tui\"\n[tui]\nascii = true\n"));
        let mut tui = start(&tag, &["launch"], &home);

        tui.wait_for(r"STOPPED  at entry", TIMEOUT);
        assert!(all_ascii(&tui), "a row is not ASCII\n{}", tui.dump());
        assert!(tui.find("+=").is_some(), "no ASCII focus border\n{}", tui.dump());
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// `FERROS_ASCII=0` wins over `[tui] ascii = true`: the environment beats the file.
#[test]
fn ferros_ascii_zero_wins_over_config_tui_ascii()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("[tui]\nascii = true\n"));
        let mut tui = start_with_env(&tag, &["launch"], &home, &[("FERROS_ASCII", "0")]);

        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        assert!(!all_ascii(&tui), "the screen is ASCII\n{}", tui.dump());
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// An error in another table does not stop `default_ui` or `[tui]` from applying, and it is
/// printed on stderr (here the pty) naming its key path before the REPL opens.
#[test]
fn an_error_in_one_table_leaves_the_others_in_use()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"repl\"\n[log]\nlevel = 7\n"));
        let ferros = start(&tag, &["launch"], &home);
        ferros.wait_for(r"log\.level: expected a string", TIMEOUT);
        assert_repl_and_end(&tag, ferros);
    });
}

/// A bare `ferros` on a terminal opens the `ferros tui` launcher instead of failing with a
/// usage error (#1138); Esc quits it with status 0.
#[test]
fn bare_ferros_on_a_terminal_opens_the_launcher()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, None);
        let home = home.display().to_string();
        let mut tui = TuiScreen::bare(&tag, &[("XDG_CONFIG_HOME", home.as_str())]);

        tui.wait_for(r"\[1 Launch\]", TIMEOUT);
        tui.send_keys(b"\x1b");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
    });
}

/// With config `default_ui = "repl"`, a bare `ferros` on a terminal prints a quickstart and
/// the usage line and exits 0, opening no TUI (#1138).
#[test]
fn bare_ferros_with_default_ui_repl_prints_a_quickstart()
{
    run(|t| {
        let tag = t.tag();
        let home = config_home(t, Some("default_ui = \"repl\"\n"));
        let home = home.display().to_string();
        let mut ferros = TuiScreen::bare(&tag, &[("XDG_CONFIG_HOME", home.as_str())]);

        let status = ferros.wait_exit();
        let output = ferros.raw_output();
        assert!(status.success(), "ferros exited with {status:?}\n{}", ferros.dump());
        let needles = vec!["ferros launch ", "ferros attach <PID>", "ferros tui ", "Usage: ferros"];
        for needle in needles {
            assert!(output.contains(needle), "no {needle:?} in the output\n{output}");
        }
        assert!(
            !output.contains("\x1b[?1049h"),
            "the alternate screen was entered\n{}",
            ferros.dump()
        );
    });
}
