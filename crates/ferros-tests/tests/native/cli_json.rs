//! JSON-lines output (`--json`) for `--batch` and `--command` (issue #456).
#![cfg(target_os = "macos")]

use std::io::Write as _;
use std::process::{Command, Stdio};

use ferros_protocol::payloads::OutputStream;
use ferros_protocol::{ErrorCode, EventData, Message, ResponseData, StopReason};
use ferros_tests::fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::transcript::{self, normalize_json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// Parse every non-empty line of `stdout` as a contract v1 [`Message`].
fn parse_messages(stdout: &str) -> Vec<Message>
{
    stdout
        .lines()
        .map(|line| {
            Message::from_line(line)
                .unwrap_or_else(|err| panic!("invalid contract v1 JSON line: {err}\nline: {line}\nall:\n{stdout}"))
        })
        .collect()
}

/// Golden JSON-lines test: `ferros launch --json -c 'break <marker>' -c continue -c 'backtrace 2' -c 'print int_local'`.
#[test]
fn golden_break_continue_backtrace_and_print()
{
    run(|t| {
        let fixture = fixture!("values_basic");
        let line = fixture.marker_line("callee_locals");
        let caller_line = fixture.marker_line("caller_call");
        let break_cmd = format!("break values_basic.rs:{line}");
        let tag = t.tag();
        let commands = vec![break_cmd.as_str(), "continue", "backtrace 2", "print int_local"];
        let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[], &commands, None);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert_eq!(out.stderr, "", "{out:?}");

        let messages = parse_messages(&out.stdout);
        assert_eq!(messages.len(), 6, "expected 6 JSON lines, got {messages:#?}");

        let expected = format!(
            concat!(
                r#"{{"version":1,"kind":"event","event":"launched","data":{{"pid":<pid>,"pending_breakpoints":[]}}}}"#,
                "\n",
                r#"{{"version":1,"kind":"response","id":null,"command":"break","type":"breakpoint","data":{{"id":1,"location":{{"kind":"line","file":"values_basic.rs","line":{line}}},"enabled":true,"hit_count":0,"pending":null,"sites":[{{"address":"0x<hex>","function":"ferros_fixture_values_basic::callee","file":"<repo>/crates/ferros-tests/fixtures/values_basic.rs","line":{line}}}]}}}}"#,
                "\n",
                r#"{{"version":1,"kind":"event","event":"continued","data":{{"all_threads":true,"thread_id":null}}}}"#,
                "\n",
                r#"{{"version":1,"kind":"response","id":null,"command":"continue","type":"stop","data":{{"reason":"breakpoint","terminal":false,"thread_id":<tid>,"pc":"0x<hex>","breakpoint_id":1,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":{{"function":"ferros_fixture_values_basic::callee","file":"<repo>/crates/ferros-tests/fixtures/values_basic.rs","line":{line}}},"source_line":"    black_box((int_local, float_local, bool_local, char_local, array_local)); // BREAK: callee_locals"}}}}"#,
                "\n",
                r#"{{"version":1,"kind":"response","id":null,"command":"backtrace","type":"backtrace","data":{{"thread_id":<tid>,"frames":[{{"id":"0x<hex>","index":0,"thread_id":<tid>,"kind":"physical","physical_frame_id":null,"inline_depth":null,"pc":"0x<hex>","sp":"0x<hex>","fp":"0x<hex>","return_address":"0x<hex>","function":"ferros_fixture_values_basic::callee","symbol_source":"debug_info","language":"rust","location":{{"file":"<repo>/crates/ferros-tests/fixtures/values_basic.rs","line":{line},"column":15}},"status":"complete","selected":true}},{{"id":"0x<hex>","index":1,"thread_id":<tid>,"kind":"physical","physical_frame_id":null,"inline_depth":null,"pc":"0x<hex>","sp":"0x<hex>","fp":"0x<hex>","return_address":"0x<hex>","function":"ferros_fixture_values_basic::caller","symbol_source":"debug_info","language":"rust","location":{{"file":"<repo>/crates/ferros-tests/fixtures/values_basic.rs","line":{caller_line},"column":5}},"status":"complete","selected":false}}]}}}}"#,
                "\n",
                r#"{{"version":1,"kind":"response","id":null,"command":"print","type":"print","data":{{"path":"int_local","is_static":false,"static_name":null,"variable":{{"name":"int_local","type_name":"i32","value":"-17","available":true,"unavailable_reason":null,"address":"0x<hex>","scope":"local","children_handle":null,"has_children":false,"older_release_note":null}}}}}}"#,
                "\n",
            ),
            line = line,
            caller_line = caller_line,
        );
        assert_eq!(normalize_json(&out.stdout), expected);
    });
}

/// An unknown command emits a structured `error` envelope and exits non-zero.
#[test]
fn unknown_command_emits_error_and_exits_nonzero()
{
    run(|t| {
        let tag = t.tag();
        let out = transcript::launch_batch_with(
            &tag,
            &fixture!("hello"),
            &["--json"],
            &[],
            &["definitely_not_a_command"],
            None,
        );
        assert!(!out.status.success(), "expected non-zero exit: {out:?}");
        assert_eq!(out.stderr, "", "{out:?}");

        let messages = parse_messages(&out.stdout);
        assert_eq!(messages.len(), 2, "{messages:#?}");
        assert!(matches!(messages[0], Message::Event(_)), "{messages:#?}");
        match &messages[1] {
            Message::Error(err) => {
                assert_eq!(err.command, None);
                assert_eq!(err.error.code, ErrorCode::UnknownCommand);
                assert!(err.error.message.contains("definitely_not_a_command"), "{err:?}");
            }
            other => panic!("expected error envelope, got {other:?}"),
        }
    });
}

/// Debuggee stdout and stderr appear only as `output` events on stdout; ferros's stderr
/// stays empty and raw debuggee bytes never appear outside JSON envelopes.
#[test]
fn debuggee_stdio_arrives_only_as_output_events()
{
    run(|t| {
        let tag = t.tag();
        let out = transcript::launch_batch_with(&tag, &fixture!("stdio_streams"), &["--json"], &[], &["continue"], None);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert_eq!(out.stderr, "", "{out:?}");

        let messages = parse_messages(&out.stdout);
        let mut captured_stdout = String::new();
        let mut captured_stderr = String::new();
        let mut saw_stop = false;
        for msg in &messages {
            match msg {
                Message::Event(ev) => match &ev.data {
                    EventData::Output(chunk) => {
                        assert!(!saw_stop, "output event arrived after continue stop response: {ev:?}");
                        match chunk.stream {
                            OutputStream::Stdout => captured_stdout.push_str(&chunk.text),
                            OutputStream::Stderr => captured_stderr.push_str(&chunk.text),
                        }
                    }
                    EventData::Launched(_) | EventData::Continued(_) => {}
                    other => panic!("unexpected event in batch json: {other:?}"),
                },
                Message::Response(resp) => {
                    assert_eq!(resp.command, "continue");
                    match &resp.data {
                        ResponseData::Stop(stop) => {
                            assert_eq!(stop.reason, StopReason::Exited);
                            assert_eq!(stop.exit_code, Some(3));
                            saw_stop = true;
                        }
                        other => panic!("unexpected response: {other:?}"),
                    }
                }
                Message::Error(err) => panic!("unexpected error: {err:?}"),
            }
        }
        assert!(saw_stop, "expected stop response in {messages:#?}");
        assert!(captured_stdout.starts_with("out: first line\n"), "{captured_stdout:?}");
        assert!(captured_stdout.ends_with("\nout: last line\n"), "{captured_stdout:?}");
        assert_eq!(captured_stderr, "err: first line\nerr: last line\n");
    });
}

/// `--batch` with `--json` skips comments/blank lines, never prompts, and emits JSON lines.
#[test]
fn batch_file_runs_with_json_without_prompts()
{
    run(|t| {
        let (mut script_file, script) = t.scratch_file("commands", "txt");
        script_file.write_all(b"# comment\n\ncontinue\n").expect("write batch file");
        drop(script_file);
        let script_arg = script.display().to_string();
        let tag = t.tag();
        let out =
            transcript::launch_batch_with(&tag, &fixture!("hello"), &["--json", "--batch", &script_arg], &[], &[], None);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert_eq!(out.stderr, "", "{out:?}");
        assert!(!out.stdout.contains("(ferros)"), "unexpected prompt in {}", out.stdout);

        let messages = parse_messages(&out.stdout);
        let mut saw_hello = false;
        let mut saw_exit = false;
        for msg in &messages {
            match msg {
                Message::Event(ev) => {
                    if let EventData::Output(chunk) = &ev.data
                        && chunk.stream == OutputStream::Stdout
                        && chunk.text.contains("hello from ferros fixture")
                    {
                        saw_hello = true;
                    }
                }
                Message::Response(resp) => {
                    if let ResponseData::Stop(stop) = &resp.data
                        && stop.reason == StopReason::Exited
                        && stop.exit_code == Some(0)
                    {
                        saw_exit = true;
                    }
                }
                Message::Error(err) => panic!("unexpected error: {err:?}"),
            }
        }
        assert!(saw_hello, "expected hello output event in {messages:#?}");
        assert!(saw_exit, "expected exit stop response in {messages:#?}");
    });
}

/// `--json` without `--batch` or `--command` reads requests from stdin (issue #457): with
/// stdin at its end at once, it writes the `launched` event, releases the program and
/// exits 0 with nothing else on stdout. (Before #457 this was an `invalid_argument` error.)
#[test]
fn json_without_batch_or_command_reads_requests_until_the_end_of_input()
{
    run(|t| {
        let tag = t.tag();
        let log_path = ferros_tests::scratch::unique_path("ferros-cli-json-log", ".log");
        t.remove_on_cleanup(log_path.clone());
        let hello_path = fixture!("hello").path().display().to_string();
        let args = vec!["launch", "--json", &hello_path, "--", tag.as_str()];
        let output = Command::new(transcript::ferros_bin())
            .env("FERROS_LOG_FILE", &log_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run ferros");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "status {}: {stdout}", output.status);
        assert_eq!(stderr, "", "stderr: {stderr}");
        let messages = parse_messages(&stdout);
        assert_eq!(messages.len(), 1, "{messages:#?}");
        match &messages[0] {
            Message::Event(event) => assert!(matches!(event.data, EventData::Launched(_)), "{event:?}"),
            other => panic!("expected the launched event, got {other:?}"),
        }
    });
}
