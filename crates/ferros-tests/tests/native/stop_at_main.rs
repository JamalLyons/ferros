//! `ferros launch --stop-at-main` and the `start` command (#1139): both run the program from
//! its entry stop to the first line of `main` through a temporary breakpoint and leave no
//! breakpoint behind; without a `main` with debug information the program stays at its entry
//! stop with a warning. Covered for the line REPL, `--json` and the TUI.
#![cfg(target_os = "macos")]

use std::path::Path;

use ferros_tests::harness::{self, TestContext};
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::transcript::{self, Transcript};
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{Fixture, fixture};
use serde_json::Value;

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (the build can
/// outlast the harness deadline on a cold runner).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The reply to the `index`th run of `command` in a batch transcript (`0` is the first).
fn reply<'a>(run: &'a Transcript, command: &str, index: usize) -> &'a str
{
    run.stdout
        .split("(ferros) ")
        .filter(|reply| reply.starts_with(&format!("{command}\n")))
        .nth(index)
        .unwrap_or_else(|| panic!("no reply {index} to {command}: {run:?}"))
}

/// Assert `text` holds a breakpoint stop on the first line of `hello`'s `main`: the
/// `stopped: breakpoint` header, then `ferros_fixture_hello::main at <path>:<line>`.
fn assert_stopped_in_main(text: &str, hello: &Fixture)
{
    let line = hello.marker_line("hello_print");
    let mut lines = text.lines().skip_while(|line| !line.starts_with("stopped: "));
    let header = lines.next().unwrap_or_else(|| panic!("no stop in {text:?}"));
    assert!(header.starts_with("stopped: breakpoint "), "{header:?} in {text:?}");
    let location = lines.next().unwrap_or_default();
    assert!(
        location.starts_with("  ferros_fixture_hello::main at ")
            && location.ends_with(&format!("/fixtures/hello.rs:{line}")),
        "{location:?} in {text:?}"
    );
}

/// `ferros launch --stop-at-main` stops on the first line of `main` before the first command,
/// with no breakpoint left behind, and `continue` then runs the program to its end.
#[test]
fn launch_stop_at_main_stops_in_main_and_leaves_no_breakpoint()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let run = transcript::launch_batch_with(
            &tag,
            &hello,
            &["--stop-at-main"],
            &[],
            &["status", "breakpoints", "continue"],
            None,
        );
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        // The stop comes before the first command's echo.
        let before = run.stdout.split("(ferros) ").next().unwrap_or_default();
        assert_stopped_in_main(before, &hello);
        assert!(!reply(&run, "status", 0).contains("at entry"), "{run:?}");
        assert_eq!(reply(&run, "breakpoints", 0), "breakpoints\nno breakpoints\n", "{run:?}");
        let ended = reply(&run, "continue", 0);
        assert!(ended.contains("hello from ferros fixture\n"), "{run:?}");
        assert!(ended.contains("process exited with status 0\n"), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// `start` at the entry stop runs to `main` and prints the stop's source location, deleting
/// only its own breakpoint (a user breakpoint on the same line stays, and is the stop it
/// reports); past the entry stop it is refused; after the exit it relaunches and runs to
/// `main` again.
#[test]
fn repl_start_runs_to_main_and_again_after_the_exit()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let line = hello.marker_line("hello_print");
        let user_break = format!("break hello.rs:{line}");
        let commands = vec![
            "start",
            "breakpoints",
            "start",
            "continue",
            user_break.as_str(),
            "start",
            "breakpoints",
        ];
        let run = transcript::launch_batch_with(&tag, &hello, &[], &[], &commands, None);
        let first = reply(&run, "start", 0);
        assert_stopped_in_main(first, &hello);
        assert!(first.contains(&format!("  {line}  ")), "the source line is shown: {first:?}");
        assert_eq!(reply(&run, "breakpoints", 0), "breakpoints\nno breakpoints\n", "{run:?}");
        assert!(
            run.stderr.contains(
                "error: the program is already past its entry stop ('kill' it, then 'start' runs it again to main)"
            ),
            "{run:?}"
        );
        assert!(
            reply(&run, "continue", 0).contains("process exited with status 0\n"),
            "{run:?}"
        );
        let again = reply(&run, "start", 2);
        assert_stopped_in_main(again, &hello);
        assert!(
            again.contains("stopped: breakpoint 2 at "),
            "the user's breakpoint: {again:?}"
        );
        let listed = reply(&run, "breakpoints", 1);
        assert!(
            listed.starts_with(&format!("breakpoints\n2 hello.rs:{line} enabled hits=1\n")),
            "{run:?}"
        );
        assert_eq!(
            listed.lines().filter(|line| line.starts_with(char::is_numeric)).count(),
            1,
            "only the user's breakpoint: {run:?}"
        );
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// Without debug information there is no `main` to stop at: `--stop-at-main` warns and the
/// program stays at its entry stop for the commands; a typed `start` then fails the same way.
#[test]
fn stop_at_main_without_debug_info_stays_at_entry_with_a_warning()
{
    run(|t| {
        let tag = t.tag();
        let stripped = StrippedFixture::new(&fixture!("hello"), Path::new(env!("CARGO_TARGET_TMPDIR")));
        let run = transcript::launch_batch_with(
            &tag,
            &stripped.fixture,
            &["--stop-at-main"],
            &[],
            &["status", "start", "continue"],
            None,
        );
        assert!(
            run.stderr.contains("warning: --stop-at-main: no main function to stop at ("),
            "{run:?}"
        );
        assert!(
            run.stderr.contains("); the program is still stopped at its entry point"),
            "{run:?}"
        );
        assert!(reply(&run, "status", 0).contains("at entry"), "{run:?}");
        assert!(run.stderr.contains("error: no main function to stop at ("), "{run:?}");
        assert!(
            reply(&run, "continue", 0).contains("process exited with status 0\n"),
            "{run:?}"
        );
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// With `--json`, `--stop-at-main` answers as a `start` command would: a `stop` response at
/// `main`'s first line, before the first command's response, and no breakpoint is listed.
#[test]
fn json_stop_at_main_answers_with_a_start_stop()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let run = transcript::launch_batch_with(&tag, &hello, &["--json", "--stop-at-main"], &[], &["breakpoints"], None);
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        let lines: Vec<Value> = run
            .stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
            .collect();
        let responses: Vec<&Value> = lines.iter().filter(|line| line["kind"] == "response").collect();
        let [start, breakpoints, ..] = responses[..] else {
            panic!("expected the start and breakpoints responses: {run:?}");
        };
        assert_eq!(start["command"], "start", "{run:?}");
        assert_eq!(start["type"], "stop", "{run:?}");
        assert_eq!(start["data"]["reason"], "breakpoint", "{run:?}");
        assert_eq!(start["data"]["location"]["function"], "ferros_fixture_hello::main", "{run:?}");
        assert_eq!(
            start["data"]["location"]["line"],
            u64::from(hello.marker_line("hello_print")),
            "{run:?}"
        );
        assert_eq!(breakpoints["command"], "breakpoints", "{run:?}");
        assert_eq!(breakpoints["data"]["breakpoints"], Value::Array(Vec::new()), "{run:?}");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// `ferros launch --tui --stop-at-main` opens on the first line of `main`, and the status bar
/// names the breakpoint stop although the temporary breakpoint is gone from the gutter.
#[test]
fn tui_stop_at_main_opens_at_main()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let line = hello.marker_line("hello_print");
        let mut tui = TuiScreen::launch_plain(&tag, &hello, &["launch", "--tui", "--stop-at-main"], &[]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{line}  "), TIMEOUT);
        assert!(tui.find("●▶").is_none(), "no breakpoint is left\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// `:start` at the entry stop in the TUI runs to `main`, as the REPL command does.
#[test]
fn tui_start_command_runs_to_main()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let line = hello.marker_line("hello_print");
        let mut tui = TuiScreen::launch(&tag, &hello);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(b":start\r");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{line}  "), TIMEOUT);
        assert!(tui.find("●▶").is_none(), "no breakpoint is left\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
