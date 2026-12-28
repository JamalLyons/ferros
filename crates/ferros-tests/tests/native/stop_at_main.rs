//! Stopping at `main` instead of the entry point (#1139): `ferros launch --stop-at-main`
//! and the REPL's `start` run the program to the first line of `main` and leave no
//! breakpoint behind; a program without `main` stays at its entry with a warning.
#![cfg(target_os = "macos")]

use std::path::Path;

use ferros_tests::cargo_program::CargoProgram;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::transcript::{self, Interactive, JsonSession};
use ferros_tests::{Fixture, fixture};
use serde_json::Value;

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (see `cli.rs`).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The `<function> at <file>:<line>` text of a stop at the first line of `hello`'s `main`.
fn at_hello_main(hello: &Fixture) -> String
{
    format!(
        "ferros_fixture_hello::main at {}:{}",
        hello.source_path().display(),
        hello.marker_line("hello_print")
    )
}

/// `ferros launch --stop-at-main` stops at the first line of `main`, and the breakpoint
/// it used is gone: `breakpoints` lists none and `continue` runs the program to its end.
#[test]
fn launch_stop_at_main_stops_in_main_without_a_breakpoint_left()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let run = transcript::launch_batch_with(&tag, &hello, &["--stop-at-main"], &[], &["breakpoints", "continue"], None);
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        assert!(run.stdout.contains("stopped: breakpoint 1 at "), "{run:?}");
        assert!(run.stdout.contains(&at_hello_main(&hello)), "{run:?}");
        assert!(run.stdout.contains("no breakpoints\n"), "{run:?}");
        assert!(run.stdout.contains("hello from ferros fixture\n"), "{run:?}");
        assert!(run.stdout.contains("process exited with status 0"), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
    });
}

/// REPL `start` runs from the entry stop to `main` and prints the source stop; the
/// breakpoint is gone. After the program exited, `start` launches it again and stops
/// in `main` again.
#[test]
fn repl_start_runs_to_main_and_again_after_an_exit()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let mut ferros = Interactive::launch(&tag, &hello, &[]);

        let reply = ferros.send("start");
        assert!(reply.starts_with("stopped: breakpoint 1 at "), "{reply:?}");
        assert!(reply.contains(&at_hello_main(&hello)), "{reply:?}");
        assert_eq!(ferros.send("breakpoints"), "no breakpoints\n");
        assert_eq!(ferros.send("start"), "", "an error goes to stderr");
        assert!(
            ferros.wait_for_stderr("error: the program has already started", transcript::COMMAND_TIMEOUT),
            "{:?}",
            ferros.stderr()
        );

        let reply = ferros.send("continue");
        assert!(reply.contains("process exited with status 0"), "{reply:?}");

        let reply = ferros.send("start");
        assert!(reply.contains(&at_hello_main(&hello)), "{reply:?}");
        assert_eq!(ferros.send("breakpoints"), "no breakpoints\n");
        let reply = ferros.send("continue");
        assert!(reply.contains("process exited with status 0"), "{reply:?}");
        let _ = ferros.finish();
    });
}

/// `start` leaves a breakpoint the user set at `main` alone: only its own is deleted.
#[test]
fn start_keeps_a_user_breakpoint_at_main()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let mut ferros = Interactive::launch(&tag, &hello, &[]);

        let reply = ferros.send("break main");
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("start");
        assert!(reply.contains(&at_hello_main(&hello)), "{reply:?}");
        let list = ferros.send("breakpoints");
        assert!(list.starts_with("1 main enabled hits=1"), "{list:?}");
        assert_eq!(list.lines().filter(|line| !line.starts_with(' ')).count(), 1, "{list:?}");
        let _ = ferros.finish();
    });
}

/// Without a `main` to find (a stripped program), `--stop-at-main` leaves the program at
/// its entry with a warning and the session runs on; `start` says the same.
#[test]
fn without_main_the_program_stays_at_its_entry_with_a_warning()
{
    run(|t| {
        let tag = t.tag();
        let stripped = StrippedFixture::new(&fixture!("hello"), Path::new(env!("CARGO_TARGET_TMPDIR")));
        let run = transcript::launch_batch_with(
            &tag,
            &stripped.fixture,
            &["--stop-at-main"],
            &[],
            &["status", "start", "breakpoints"],
            None,
        );
        assert!(
            run.stderr
                .starts_with("warning: no function 'main' to stop at (No debug information for ")
                && run.stderr.contains("); the program stays stopped at its entry point\n"),
            "{run:?}"
        );
        assert!(run.stderr.contains("error: no function 'main' to stop at"), "{run:?}");
        assert!(run.stdout.contains("status: stopped"), "{run:?}");
        assert!(run.stdout.contains("no breakpoints\n"), "{run:?}");
    });
}

/// `--stop-at-main` over `--json` (a `start` response) and `ferros rpc launch` (a stop
/// event at a breakpoint in `main`); neither leaves a breakpoint.
#[test]
fn stop_at_main_in_json_and_rpc()
{
    run(|t| {
        let hello = fixture!("hello");
        let tag = t.tag();
        let run = transcript::launch_batch_with(&tag, &hello, &["--json", "--stop-at-main"], &[], &["breakpoints"], None);
        let lines: Vec<Value> = run
            .stdout
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON line"))
            .collect();
        let start = lines
            .iter()
            .find(|line| line["command"] == "start")
            .unwrap_or_else(|| panic!("no start response: {run:?}"));
        assert_eq!(start["data"]["reason"], "breakpoint", "{start}");
        assert_eq!(start["data"]["location"]["function"], "ferros_fixture_hello::main", "{start}");
        let list = lines
            .iter()
            .find(|line| line["command"] == "breakpoints")
            .unwrap_or_else(|| panic!("no breakpoints response: {run:?}"));
        assert_eq!(list["data"]["breakpoints"], serde_json::json!([]), "{list}");

        let tag = t.tag();
        let mut rpc = JsonSession::launch(tag, &hello, &["rpc", "launch", "--stop-at-main"], &[]);
        let launched: Value = serde_json::from_str(&rpc.next_line()).expect("launched event");
        assert_eq!(launched["method"], "event/launched", "{launched}");
        let stopped = loop {
            let event: Value = serde_json::from_str(&rpc.next_line()).expect("event");
            if event["method"] == "event/stopped" {
                break event;
            }
        };
        assert_eq!(stopped["params"]["reason"], "breakpoint", "{stopped}");
        assert_eq!(
            stopped["params"]["location"]["function"], "ferros_fixture_hello::main",
            "{stopped}"
        );
        rpc.send(r#"{"jsonrpc":"2.0","id":1,"method":"breakpoints"}"#);
        let reply: Value = serde_json::from_str(&rpc.next_line()).expect("breakpoints reply");
        assert_eq!(reply["result"]["data"]["breakpoints"], serde_json::json!([]), "{reply}");
        let _ = rpc.finish();
    });
}

/// Issue #1400: `--stop-at-main` and `start` find the one `main` of a program that Cargo built
/// with line tables only.
#[test]
fn a_program_with_line_tables_only_stops_at_main()
{
    run(|t| {
        let built = CargoProgram::build(t, &[], &["profile.dev.debug=\"line-tables-only\""]);
        let tag = t.tag();
        let run = transcript::launch_batch_with(&tag, &built.fixture, &["--stop-at-main"], &[], &["continue"], None);
        let (at_main, _) = run.stdout.split_once("(ferros) continue").expect("the command");
        assert!(
            at_main.contains("stopped: breakpoint 1 at ") && at_main.contains(" app::main at "),
            "{run:?}"
        );
        assert!(run.status.success() && run.stderr.is_empty(), "{run:?}");

        let mut ferros = Interactive::launch(&tag, &built.fixture, &[]);
        let reply = ferros.send("start");
        assert!(
            reply.starts_with("stopped: breakpoint 1 at ") && reply.contains(" app::main at "),
            "{reply:?}"
        );
        let _ = ferros.finish();
    });
}
