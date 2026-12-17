//! The errors an agent hits first carry a next step in `detail.remedy` (issue #1058), over
//! `--json`, `ferros rpc` and the plain REPL (as a `hint:` line on stderr).
//!
//! Each test drives the real signed `ferros` binary, so the remedy is checked where a
//! caller reads it, not only in [`ErrorObject`](ferros_protocol::ErrorObject).
#![cfg(target_os = "macos")]

use std::path::Path;

use ferros_protocol::ErrorCode;
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::transcript::{self, JsonSession};
use ferros_tests::{fixture, harness};
use serde_json::Value;

/// Iterations passed to `loop_counter` so it outlives the test (10 ms each).
const LONG_LOOP: &str = "100000";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed, so the build
/// does not count against the harness deadline.
fn run<F>(body: F)
where
    F: FnOnce(&harness::TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// `code`'s remedy; every code these tests use has one.
fn remedy(code: ErrorCode) -> &'static str
{
    code.remedy().unwrap_or_else(|| panic!("{code} has no remedy"))
}

/// The JSON lines of `stdout`.
fn json_lines(stdout: &str) -> Vec<Value>
{
    stdout
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}")))
        .collect()
}

/// The `error` object of the `--json` error line with `code`.
fn json_error(lines: &[Value], code: ErrorCode) -> &Value
{
    lines
        .iter()
        .find(|line| line["kind"] == "error" && line["error"]["code"] == code.as_str())
        .map_or_else(|| panic!("no {code} error line in {lines:#?}"), |line| &line["error"])
}

/// The plain REPL prints `hint: <remedy>` right after the `error:` line, `--json` puts
/// the remedy in `detail.remedy`, for an unknown command and a missing breakpoint id.
#[test]
fn unknown_command_and_missing_breakpoint_carry_their_remedy_in_repl_and_json()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("hello");
        let commands = ["frobnicate", "delete 99"];

        let text = transcript::launch_batch(&tag, &fixture, &[], &commands);
        for code in [ErrorCode::UnknownCommand, ErrorCode::BreakpointNotFound] {
            assert!(text.stderr.contains(&format!("hint: {}\n", remedy(code))), "{code}: {text:?}");
        }
        assert!(
            text.stderr.starts_with(&format!(
                "error: unknown command 'frobnicate' (try 'help')\nhint: {}\n",
                remedy(ErrorCode::UnknownCommand)
            )),
            "{text:?}"
        );

        let json = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[], &commands, None);
        let lines = json_lines(&json.stdout);
        for code in [ErrorCode::UnknownCommand, ErrorCode::BreakpointNotFound] {
            assert_eq!(json_error(&lines, code)["detail"]["remedy"], remedy(code), "{lines:#?}");
        }
        // The remedy joins the detail the error already had.
        assert_eq!(
            json_error(&lines, ErrorCode::BreakpointNotFound)["detail"]["breakpoint_id"],
            99,
            "{lines:#?}"
        );
    });
}

/// A line breakpoint in a stripped executable is `no_debug_info` with the rebuild hint,
/// next to the image's path, in the REPL and over `--json`.
#[test]
fn no_debug_info_carries_its_remedy_in_repl_and_json()
{
    run(|t| {
        let tag = t.tag();
        let stripped = StrippedFixture::new(&fixture!("frameless_stack"), Path::new(env!("CARGO_TARGET_TMPDIR")));
        let line = fixture!("frameless_stack").marker_line("frameless_done");
        let command = format!("break frameless_stack.rs:{line}");
        let hint = remedy(ErrorCode::NoDebugInfo);

        let text = transcript::launch_batch(&tag, &stripped.fixture, &[], &[command.as_str()]);
        assert!(text.stderr.contains(&format!("hint: {hint}\n")), "{text:?}");

        let json = transcript::launch_batch_with(&tag, &stripped.fixture, &["--json"], &[], &[command.as_str()], None);
        let lines = json_lines(&json.stdout);
        let error = json_error(&lines, ErrorCode::NoDebugInfo);
        assert_eq!(error["detail"]["remedy"], hint, "{error}");
        assert!(error["detail"]["path"].is_string(), "{error}");
    });
}

/// `locals` while the program runs is `not_stopped`; `ferros rpc` puts the remedy in
/// the JSON-RPC error's `data.detail.remedy`.
#[test]
fn not_stopped_carries_its_remedy_over_rpc()
{
    run(|t| {
        let tag = t.tag();
        let mut rpc = JsonSession::launch(tag, &fixture!("loop_counter"), &["rpc", "launch"], &[LONG_LOOP]);
        let launched: Value = serde_json::from_str(&rpc.next_line()).expect("launched event");
        assert_eq!(launched["method"], "event/launched", "{launched}");
        rpc.send(r#"{"jsonrpc":"2.0","id":1,"method":"continue"}"#);
        let continued: Value = serde_json::from_str(&rpc.next_line()).expect("continued event");
        assert_eq!(continued["method"], "event/continued", "{continued}");
        let reply: Value = serde_json::from_str(&rpc.next_line()).expect("continue reply");
        assert_eq!(reply["id"], 1, "{reply}");

        rpc.send(r#"{"jsonrpc":"2.0","id":2,"method":"locals"}"#);
        let reply: Value = serde_json::from_str(&rpc.next_line()).expect("locals reply");
        assert_eq!(reply["id"], 2, "{reply}");
        assert_eq!(reply["error"]["data"]["code"], "not_stopped", "{reply}");
        assert_eq!(
            reply["error"]["data"]["detail"]["remedy"],
            remedy(ErrorCode::NotStopped),
            "{reply}"
        );

        rpc.send(r#"{"jsonrpc":"2.0","id":3,"method":"quit"}"#);
        let (status, _) = rpc.finish();
        assert!(status.success(), "{status}");
    });
}

/// Attaching to launchd (pid 1) is refused by the OS: `permission_denied` with the
/// signing remedy in the REPL, over `--json` and over `ferros rpc`.
#[test]
fn permission_denied_carries_its_remedy_in_repl_json_and_rpc()
{
    run(|_| {
        let hint = remedy(ErrorCode::PermissionDenied);

        let text = transcript::ferros_command()
            .arg("attach")
            .args(["--batch", "/dev/null", "1"])
            .output()
            .expect("run ferros attach 1");
        let stderr = String::from_utf8_lossy(&text.stderr);
        assert!(!text.status.success(), "{stderr}");
        assert!(stderr.contains("error: Permission denied"), "{stderr}");
        assert!(stderr.contains(&format!("hint: {hint}\n")), "{stderr}");

        let json = transcript::ferros_command()
            .args(["attach", "--json", "1"])
            .output()
            .expect("run ferros attach --json 1");
        let lines = json_lines(&String::from_utf8_lossy(&json.stdout));
        assert_eq!(
            json_error(&lines, ErrorCode::PermissionDenied)["detail"]["remedy"],
            hint,
            "{lines:#?}"
        );

        let rpc = transcript::ferros_command()
            .args(["rpc", "attach", "1"])
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run ferros rpc attach 1");
        let lines = json_lines(&String::from_utf8_lossy(&rpc.stdout));
        let error = lines
            .iter()
            .find(|line| line["error"]["data"]["code"] == "permission_denied")
            .unwrap_or_else(|| panic!("no permission_denied reply in {lines:#?}"));
        assert_eq!(error["error"]["data"]["detail"]["remedy"], hint, "{error}");
    });
}
