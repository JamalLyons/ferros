//! JSON-lines output (`--json`) for `--batch` and `--command` (issue #456).
#![cfg(target_os = "macos")]

use std::io::Write as _;
use std::process::Stdio;

use ferros_protocol::payloads::OutputStream;
use ferros_protocol::{
    ErrorCode, EventData, FaultKind, Frame, HexAddress, Message, Notice, NoticeCode, ResponseData, Stop, StopReason,
};
use ferros_tests::bad_call::BadCall;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::missed_caller::MissedCaller;
use ferros_tests::relative_paths::{Member, RelativePaths};
use ferros_tests::stale_source::StaleSource;
use ferros_tests::variable_info::VariableInfo;
use ferros_tests::{Fixture, fixture, golden, transcript};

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

        let normalized = golden::normalize_json(&out.stdout)
            .replace(&format!("values_basic.rs:{line}"), "values_basic.rs:<line:callee_locals>")
            .replace(&format!("\"line\":{line}"), "\"line\":<line:callee_locals>")
            .replace(&format!("\"line\":{caller_line}"), "\"line\":<line:caller_call>");
        golden::assert_golden("cli_json/break_continue_backtrace_print.jsonl", &normalized);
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
                        match &chunk.stream {
                            OutputStream::Stdout => captured_stdout.push_str(&chunk.text),
                            OutputStream::Stderr => captured_stderr.push_str(&chunk.text),
                            OutputStream::Unrecognized(stream) => panic!("unknown stream {stream:?}"),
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
        let output = transcript::ferros_command()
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

/// `ferros launch --json <fixture> -- <args>...` reading requests from a pipe, driven
/// directly so the launched program can outlive it: the program carries the caller's
/// [`Tag`](ferros_tests::harness::Tag), which outlives this client.
struct JsonLines
{
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<String>,
    next_id: u64,
    log: Vec<String>,
}

impl JsonLines
{
    fn launch(t: &TestContext, fixture: &ferros_tests::Fixture, args: &[&str]) -> Self
    {
        use std::io::BufRead as _;

        let log_path = ferros_tests::scratch::unique_path("ferros-cli-json-log", ".log");
        t.remove_on_cleanup(log_path.clone());
        let mut command_line = vec!["launch".to_owned(), "--json".to_owned(), fixture.path().display().to_string()];
        command_line.push("--".to_owned());
        command_line.extend(args.iter().map(|arg| (*arg).to_owned()));
        let mut child = transcript::ferros_command()
            .env("FERROS_LOG_FILE", &log_path)
            .args(&command_line)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start ferros");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next_id: 1,
            log: Vec::new(),
        }
    }

    /// The next line as a contract v1 message.
    fn next(&mut self) -> Message
    {
        let line = self
            .lines
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("no line from ferros; so far:\n{}", self.log.join("\n")));
        self.log.push(line.clone());
        Message::from_line(&line).unwrap_or_else(|err| panic!("invalid JSON line: {err}: {line}"))
    }

    /// Send `command` with `args`; returns its id.
    fn send(&mut self, command: &str, args: &str) -> u64
    {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::json!({"version": 1, "id": id, "command": command, "args": args});
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write request");
        stdin.flush().expect("flush request");
        id
    }

    /// Messages up to and including the answer (response or error) to request `id`.
    fn until_answer(&mut self, id: u64) -> Vec<Message>
    {
        let mut messages = Vec::new();
        loop {
            let message = self.next();
            let answered = match &message {
                Message::Response(response) => response.id == Some(id.into()),
                Message::Error(error) => error.id == Some(id.into()),
                Message::Event(_) => false,
            };
            messages.push(message);
            if answered {
                return messages;
            }
        }
    }

    /// Close stdin and wait for ferros to exit; returns its status and the lines it wrote
    /// after the last one read.
    fn finish(mut self) -> (std::process::ExitStatus, Vec<String>)
    {
        drop(self.stdin.take());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("check ferros") {
                break status;
            }
            assert!(std::time::Instant::now() < deadline, "ferros did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let rest = self.lines.try_iter().collect();
        (status, rest)
    }
}

impl Drop for JsonLines
{
    fn drop(&mut self)
    {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// #669: the detach policy is one across surfaces. `detach` releases a *launched*
/// program too (as DAP's `disconnect` with `terminateDebuggee: false` does): the answer is
/// `quit` with `action: "detached"`, ferros exits 0, and the program runs on past its
/// exit gate on its own. `detach --suspended` is refused for a CLI launch (it shares
/// ferros's session, so its stopped group would get `SIGHUP` once ferros exits) and the
/// session goes on. Before #669 both were refused with "only an attached process can be
/// detached".
#[test]
fn detach_releases_a_launched_program_which_runs_on()
{
    use std::time::Duration;

    use ferros_protocol::payloads::QuitAction;

    run(|t| {
        let tag = t.tag();
        let (_, gate) = t.scratch_file("ferros-json-detach", ".gate");
        let gate_path = gate.to_str().expect("UTF-8 gate path").to_owned();
        let args = vec!["0", "--exit-gate", &gate_path, tag.as_str()];
        let mut client = JsonLines::launch(t, &fixture!("loop_counter"), &args);
        let pid = match client.next() {
            Message::Event(event) => match event.data {
                EventData::Launched(started) => started.pid,
                other => panic!("expected launched, got {other:?}"),
            },
            other => panic!("expected the launched event, got {other:?}"),
        };

        let id = client.send("detach", "--suspended");
        match client.until_answer(id).pop() {
            Some(Message::Error(error)) => {
                assert_eq!(error.error.code, ErrorCode::InvalidArgument, "{error:?}");
                assert!(error.error.message.contains("--suspended"), "{error:?}");
            }
            other => panic!("expected an error, got {other:?}"),
        }

        let id = client.send("detach", "");
        match client.until_answer(id).pop() {
            Some(Message::Response(response)) => match response.data {
                ResponseData::Quit(quit) => {
                    assert_eq!((&quit.action, quit.pid), (&QuitAction::Detached, Some(pid)), "{quit:?}");
                }
                other => panic!("expected quit, got {other:?}"),
            },
            other => panic!("expected the detach response, got {other:?}"),
        }
        let (status, rest) = client.finish();
        assert!(status.success(), "ferros exited with {status}");
        assert!(rest.is_empty(), "lines after detach: {rest:?}");

        // Released running: still there (not killed) and not stopped.
        for sample in 0..6 {
            if sample != 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            let state = harness::process_state(pid);
            assert!(
                !state.is_empty() && !state.starts_with('T') && !state.starts_with('Z'),
                "the detached program is not running (state {state:?})"
            );
        }
        std::fs::write(&gate, b"exit\n").expect("open exit gate");
        assert!(
            harness::wait_until_gone(pid, Duration::from_secs(5)),
            "the detached program did not run on to its end (state {})",
            harness::process_state(pid)
        );
    });
}

/// #749: a detached launch whose output ferros captured keeps running after ferros
/// exits. `loop_counter --progress` prints a line every 10 ms; before #749 its first write
/// after ferros closed the pipe's read end failed (Rust ignores `SIGPIPE`, so `println!`
/// panics) and the program died. Now the platform hands each pipe to a reader that
/// outlives ferros.
#[test]
fn a_detached_captured_launch_keeps_writing_after_ferros_exits()
{
    use std::time::Duration;

    use ferros_protocol::payloads::QuitAction;

    run(|t| {
        let tag = t.tag();
        let args = vec!["3000", "--progress", tag.as_str()];
        let mut client = JsonLines::launch(t, &fixture!("loop_counter"), &args);
        let pid = match client.next() {
            Message::Event(event) => match event.data {
                EventData::Launched(started) => started.pid,
                other => panic!("expected launched, got {other:?}"),
            },
            other => panic!("expected the launched event, got {other:?}"),
        };
        let id = client.send("detach", "");
        match client.until_answer(id).pop() {
            Some(Message::Response(response)) => match response.data {
                ResponseData::Quit(quit) => {
                    assert_eq!((&quit.action, quit.pid), (&QuitAction::Detached, Some(pid)), "{quit:?}");
                }
                other => panic!("expected quit, got {other:?}"),
            },
            other => panic!("expected the detach response, got {other:?}"),
        }
        let (status, _) = client.finish();
        assert!(status.success(), "ferros exited with {status}");

        // Dozens of lines are written in this time; the first with no reader would end
        // the program (it then is gone, reaped by launchd, or a zombie).
        for sample in 0..10 {
            if sample != 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            let state = harness::process_state(pid);
            assert!(
                !state.is_empty() && !state.starts_with('T') && !state.starts_with('Z'),
                "the detached program died writing to its captured stdout after ferros exited (state {state:?})"
            );
        }
    });
}

/// #669: the continue response, one rule per execution model. Batch `--json` waits for
/// the stop and answers `continue` with `type: "stop"`; the interactive request loop
/// (JSON lines here, `ferros rpc` alike) answers at once with `type: "status"`
/// (`state: "running"`) and reports the same stop as a `stopped` event after it. Both
/// write addresses unpadded (`"0x1000..."`, never `"0x0000..."`), JSON's one address
/// format.
#[test]
fn continue_answers_stop_in_batch_and_status_then_stopped_interactively()
{
    use ferros_protocol::payloads::State;

    fn assert_json_address(pc: &str)
    {
        let digits = pc.strip_prefix("0x").unwrap_or_else(|| panic!("not 0x-prefixed: {pc}"));
        assert!(!digits.is_empty() && !digits.starts_with('0'), "JSON pads no address: {pc}");
        assert_eq!(digits, digits.to_lowercase(), "{pc}");
    }

    run(|t| {
        let fixture = fixture!("loop_counter");
        let break_cmd = format!("break loop_counter.rs:{}", fixture.marker_line("tick_body"));

        let batch_tag = t.tag();
        let out = transcript::launch_batch_with(&batch_tag, &fixture, &["--json"], &["1"], &[&break_cmd, "continue"], None);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        let messages = parse_messages(&out.stdout);
        let batch_stop = messages
            .iter()
            .find_map(|message| match message {
                Message::Response(response) if response.command == "continue" => Some(response.data.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no continue response: {messages:#?}"));
        let ResponseData::Stop(batch_stop) = batch_stop else {
            panic!("batch continue answers stop, not {batch_stop:?}");
        };
        assert_eq!(batch_stop.reason, StopReason::Breakpoint, "{batch_stop:?}");
        assert_json_address(&batch_stop.pc.expect("a pc").to_string());
        drop(batch_tag);

        let tag = t.tag();
        let mut client = JsonLines::launch(t, &fixture, &["1", tag.as_str()]);
        client.next();
        let id = client.send("break", &break_cmd["break ".len()..]);
        client.until_answer(id);
        let id = client.send("continue", "");
        let answer = client.until_answer(id).pop();
        match answer {
            Some(Message::Response(response)) => match response.data {
                ResponseData::Status(status) => {
                    assert_eq!(status.state, State::Running, "{status:?}");
                    assert!(!status.at_entry, "{status:?}");
                }
                other => panic!("interactive continue answers status, not {other:?}"),
            },
            other => panic!("expected the continue response, got {other:?}"),
        }
        let stop = loop {
            match client.next() {
                Message::Event(event) => match event.data {
                    EventData::Stopped(stop) => break stop,
                    EventData::Output(_) | EventData::Continued(_) => {}
                    other => panic!("unexpected event: {other:?}"),
                },
                other => panic!("expected the stopped event, got {other:?}"),
            }
        };
        assert_eq!(stop.reason, StopReason::Breakpoint, "{stop:?}");
        assert_json_address(&stop.pc.expect("a pc").to_string());
    });
}

/// #1261: in `--json` batch mode, commands after a terminal stop (`exited`) are skipped
/// with one `not_attached` error listing every skipped command and the stop reason,
/// rather than one error per command. Commands that work without a process (`quit`,
/// `help`, `status`, `run`, `start`) still run.
#[test]
fn batch_after_exit_emits_one_skipped_error_record()
{
    run(|t| {
        const COMMANDS: &[&str] = &["run", "backtrace", "locals", "print x", "quit"];
        let tag = t.tag();
        let out = transcript::launch_batch_with(&tag, &fixture!("hello"), &["--json"], &[], COMMANDS, None);
        assert!(!out.status.success(), "expected non-zero exit: {out:?}");
        assert_eq!(out.stderr, "", "{out:?}");

        let messages = parse_messages(&out.stdout);
        let errors: Vec<_> = messages
            .iter()
            .filter_map(|msg| match msg {
                Message::Error(err) => Some(err),
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 1, "expected 1 skipped error record, got {messages:#?}");
        assert_eq!(errors[0].command, None, "{errors:#?}");
        assert_eq!(errors[0].error.code, ErrorCode::NotAttached, "{errors:#?}");
        let detail = errors[0].error.detail.as_deref().expect("error detail");
        let expected_skipped = vec!["backtrace".to_owned(), "locals".to_owned(), "print x".to_owned()];
        assert_eq!(detail.skipped.as_deref(), Some(expected_skipped.as_slice()), "{detail:?}");
        assert_eq!(detail.reason, Some(StopReason::Exited), "{detail:?}");

        // `run` produced the terminal exit stop and `quit` still ran after the skipped record.
        assert!(
            messages.iter().any(|msg| matches!(
                msg,
                Message::Response(resp)
                    if resp.command == "run"
                        && matches!(&resp.data, ResponseData::Stop(stop) if stop.reason == StopReason::Exited)
            )),
            "{messages:#?}"
        );
        assert!(
            messages
                .iter()
                .any(|msg| matches!(msg, Message::Response(resp) if resp.command == "quit")),
            "expected quit to still run: {messages:#?}"
        );
    });
}

/// #1261: a `--json` batch that relaunches with `run` after the program exits still runs
/// the relaunch and all commands after it on the new process.
#[test]
fn batch_relaunches_after_exit_and_runs_later_commands()
{
    run(|t| {
        let fixture = fixture!("values_basic");
        let line = fixture.marker_line("callee_locals");
        let break_cmd = format!("break values_basic.rs:{line}");
        let tag = t.tag();
        let commands = vec!["run", "run", break_cmd.as_str(), "continue", "print int_local", "quit"];
        let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[], &commands, None);
        assert!(out.status.success(), "status {}: {out:?}", out.status);
        assert_eq!(out.stderr, "", "{out:?}");

        let messages = parse_messages(&out.stdout);
        assert!(
            !messages.iter().any(|msg| matches!(msg, Message::Error(_))),
            "unexpected error in relaunch batch: {messages:#?}"
        );
        let responses: Vec<&str> = messages
            .iter()
            .filter_map(|msg| match msg {
                Message::Response(resp) => Some(resp.command.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(responses, vec!["run", "run", "break", "continue", "print", "quit"]);
    });
}

/// The stops of a `--json` batch that ran `commands` on `built`.
fn stops(t: &TestContext, built: &StaleSource, commands: &[&str]) -> Vec<Stop>
{
    fixture_stops(t, &built.fixture, &[], commands)
}

/// The stops of a `--json` batch that ran `commands` on `fixture` with `args`.
fn fixture_stops(t: &TestContext, fixture: &Fixture, args: &[&str], commands: &[&str]) -> Vec<Stop>
{
    let out = transcript::launch_batch_with(&t.tag(), fixture, &["--json"], args, commands, None);
    assert!(out.status.success(), "status {}: {out:?}", out.status);
    parse_messages(&out.stdout)
        .into_iter()
        .filter_map(|message| match message {
            Message::Response(response) => match response.data {
                ResponseData::Stop(stop) => Some(stop),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Issue #1397: a stop in a source file edited after the build carries a `source_stale`
/// notice, in the v1 and the agent view, because `source_line` is then the text of another
/// line. An unchanged file gets none.
#[test]
fn edited_source_is_marked_stale()
{
    run(|t| {
        let built = StaleSource::build(t);
        let breakpoint = format!("break {}", built.location("main.rs", "in_main"));
        let commands = [breakpoint.as_str(), "continue"];
        let fresh = stops(t, &built, &commands);
        assert_eq!(fresh.len(), 1, "{fresh:#?}");
        assert_eq!(fresh[0].notices, [], "an unchanged source");
        assert!(
            fresh[0].source_line.as_deref().is_some_and(|text| text.contains("println!")),
            "{fresh:#?}"
        );

        built.edit("main.rs", "app");
        let stale = Notice::new(NoticeCode::SourceStale, built.notice("main.rs", "app"));
        let edited = stops(t, &built, &commands);
        assert_eq!(edited[0].notices, std::slice::from_ref(&stale));
        assert_eq!(
            edited[0].source_line.as_deref(),
            Some("    let sum = plugin_add(2);"),
            "the wrong line"
        );
        let agent = stops(t, &built, &[breakpoint.as_str(), "continue --view agent"]);
        assert_eq!(agent[0].notices, [stale]);
    });
}

/// Issue #1406: with the map Cargo writes for `trim-paths`, a stop has the local file and its
/// `source_line`, and a `source_stale` notice after an edit. Without it the first stop in the
/// file says why there is no line, in the v1 and the agent view, and so does `status` there.
#[test]
fn trimmed_paths_have_their_source_line()
{
    run(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        let (main, line) = built.location("src/main.rs", "in_main");
        let breakpoint = format!("break {main}:{line}");
        let place = |stop: &Stop| {
            let location = stop.location.clone().expect("a source position");
            (location.file.expect("a file"), location.line)
        };
        for resume in ["continue", "continue --view agent"] {
            let commands = [breakpoint.as_str(), resume, "next"];
            let stops = fixture_stops(t, &built.fixture, &[], &commands);
            assert_eq!(stops[0].source_line, None, "{stops:#?}");
            let [notice] = &stops[0].notices[..] else {
                panic!("expected one notice: {stops:#?}");
            };
            assert_eq!(notice.code, NoticeCode::SourceNotFound, "{notice:?}");
            assert!(notice.message.starts_with("no source for src/main.rs: "), "{notice:?}");
            assert_eq!(stops[1].notices, [], "said once: {stops:#?}");
        }

        built.write_map("app", &built.directory, std::path::Path::new("/no/rust-src"));
        let stop = fixture_stops(t, &built.fixture, &[], &[&breakpoint, "continue"]).remove(0);
        assert_eq!(place(&stop), (main.clone(), Some(line)));
        assert!(
            stop.source_line.as_deref().is_some_and(|text| text.contains("println!")),
            "{stop:#?}"
        );
        assert_eq!(stop.notices, [], "{stop:#?}");

        std::fs::File::options()
            .write(true)
            .open(&main)
            .and_then(|file| file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)))
            .expect("an edit");
        let stop = fixture_stops(t, &built.fixture, &[], &[&breakpoint, "continue"]).remove(0);
        let [notice] = &stop.notices[..] else {
            panic!("expected one notice: {stop:#?}");
        };
        assert_eq!(notice.code, NoticeCode::SourceStale, "{notice:?}");
        assert!(notice.message.starts_with(&format!("{main} changed after ")), "{notice:?}");
    });
}

/// Issue #1401: a crash stop has the source line of the program's own code, so it carries the
/// `source_stale` notice too when that source changed after the build.
#[test]
fn a_crash_in_an_edited_source_is_marked_stale()
{
    run(|t| {
        let built = StaleSource::build(t);
        let place = built.location("main.rs", "crash");
        let crash = |commands| fixture_stops(t, &built.fixture, &["crash"], commands).remove(0);
        let fresh = crash(&["continue"]);
        assert_eq!(
            (&fresh.reason, fresh.fault_address),
            (&StopReason::Fault, Some(HexAddress(8)))
        );
        assert_eq!(fresh.notices, [], "an unchanged source");
        // The store is in `write_volatile`; the line is the caller's.
        let location = fresh.location.as_ref().expect("a source position");
        let at = format!("{}:{}", location.file.as_deref().unwrap_or("?"), location.line.unwrap_or(0));
        assert_eq!(at, place, "{fresh:#?}");
        assert!(
            fresh
                .source_line
                .as_deref()
                .is_some_and(|text| text.contains("write_volatile")),
            "{fresh:#?}"
        );

        built.edit("main.rs", "app");
        let stale = Notice::new(NoticeCode::SourceStale, built.notice("main.rs", "app"));
        assert_eq!(crash(&["continue"]).notices, std::slice::from_ref(&stale));
        assert_eq!(crash(&["continue --view agent"]).notices, [stale]);
    });
}

/// Issue #1401: JSON names signals and says which address a crash could not access, in new
/// fields; the fields a client of the first release reads are as they were.
#[test]
fn a_crash_names_its_signal_address_and_stack_overflow()
{
    run(|t| {
        let abort = fixture_stops(t, &fixture!("crashes"), &["--abort"], &["continue", "status", "continue"]);
        assert_eq!(
            (&abort[0].reason, abort[0].signal),
            (&StopReason::Signal, Some(6)),
            "{abort:#?}"
        );
        assert_eq!(abort[0].signal_name.as_deref(), Some("SIGABRT"), "{abort:#?}");
        assert_eq!(
            (&abort[1].reason, abort[1].signal),
            (&StopReason::Killed, Some(6)),
            "{abort:#?}"
        );
        assert_eq!(abort[1].signal_name.as_deref(), Some("SIGABRT"), "{abort:#?}");

        for view in ["continue", "continue --view agent"] {
            let stops = fixture_stops(t, &fixture!("soft_faults"), &["--write-low"], &[view]);
            let low = &stops[0];
            assert_eq!(low.fault_kind, Some(FaultKind::MemoryAccess), "{low:#?}");
            assert_eq!(
                (low.fault_address, low.stack_overflow),
                (Some(HexAddress(8)), false),
                "{low:#?}"
            );
            assert_eq!((low.signal, &low.signal_name), (None, &None), "{low:#?}");

            let stops = fixture_stops(t, &fixture!("crashes"), &["--overflow"], &[view]);
            let overflow = &stops[0];
            assert_eq!(overflow.reason, StopReason::Fault, "{overflow:#?}");
            assert_eq!(overflow.fault_kind, Some(FaultKind::MemoryAccess), "{overflow:#?}");
            assert!(overflow.stack_overflow && overflow.fault_address.is_some(), "{overflow:#?}");
            assert_ne!(overflow.fault_address, overflow.pc, "{overflow:#?}");
        }
    });
}

/// Issue #1397: the file is compared with the image that holds the code, so an edited
/// library source is stale though the program is newer, and is not once the library is
/// rebuilt after the edit.
#[test]
fn edited_library_source_is_compared_with_the_library()
{
    run(|t| {
        let built = StaleSource::build(t);
        let in_plugin = format!("break {}", built.location("plugin.rs", "in_plugin"));
        let in_main = format!("break {}", built.location("main.rs", "in_main"));
        let commands = vec![in_plugin.as_str(), in_main.as_str(), "continue", "continue"];
        built.edit("plugin.rs", "libplugin.dylib");
        let set_modified = |name: &str, seconds: u64| {
            let library = std::fs::metadata(built.path("plugin.rs")).and_then(|file| file.modified());
            let time = library.expect("mtime") + std::time::Duration::from_secs(seconds);
            std::fs::File::open(built.path(name))
                .and_then(|file| file.set_modified(time))
                .expect("set the modification time");
        };
        set_modified("app", 60);
        let edited = stops(t, &built, &commands);
        let stale = Notice::new(NoticeCode::SourceStale, built.notice("plugin.rs", "libplugin.dylib"));
        assert_eq!(edited.len(), 2, "{edited:#?}");
        assert_eq!(edited[0].notices, [stale]);
        assert_eq!(edited[1].notices, [], "the program's own source did not change");

        set_modified("libplugin.dylib", 60);
        assert_eq!(stops(t, &built, &commands)[0].notices, [], "built after the edit");
    });
}

/// Issue #1398: a client tells a build without variable information from a function without
/// variables by the `no_variable_info` notice, on the `locals` reply and on a stop that
/// brings the locals.
#[test]
fn missing_variable_information_is_a_notice()
{
    run(|t| {
        for (level, noted) in [("1", true), ("2", false)] {
            let built = VariableInfo::build(t, level, "2", &[]);
            let notice = Notice::new(NoticeCode::NoVariableInfo, built.notice());
            let notices = if noted { vec![notice] } else { Vec::new() };
            let breakpoint = format!("break {}", built.location("main.rs", "in_nothing"));
            let commands = [breakpoint.as_str(), "continue --show locals", "locals"];
            let out = transcript::launch_batch_with(&t.tag(), &built.fixture, &["--json"], &[], &commands, None);
            let mut answers = parse_messages(&out.stdout).into_iter().filter_map(|message| match message {
                Message::Response(response) => Some(response.data),
                _ => None,
            });
            let (stop, locals) = (answers.nth(1), answers.next());
            let Some(ResponseData::Stop(stop)) = stop else {
                panic!("no stop: {out:?}");
            };
            assert_eq!(stop.notices, notices, "debug = {level}");
            let Some(ResponseData::Locals(locals)) = locals else {
                panic!("no locals: {out:?}");
            };
            assert_eq!(locals.variables, [], "debug = {level}");
            assert_eq!(locals.notices, notices, "debug = {level}");
        }
    });
}

/// The stop of `built` run with `args`, and its backtrace.
fn stop_and_backtrace(t: &TestContext, built: &BadCall, args: &[&str]) -> (Stop, Vec<Frame>)
{
    let commands = ["continue", "backtrace"];
    stop_and_frames(&transcript::launch_batch_with(
        &t.tag(),
        &built.fixture,
        &["--json"],
        args,
        &commands,
        None,
    ))
}

/// The stop and the backtrace that a batch of `continue` and `backtrace` printed.
fn stop_and_frames(out: &transcript::Transcript) -> (Stop, Vec<Frame>)
{
    let (mut stop, mut frames) = (None, None);
    for message in parse_messages(&out.stdout) {
        if let Message::Response(response) = message {
            match response.data {
                ResponseData::Stop(data) => stop = Some(data),
                ResponseData::Backtrace(data) => frames = Some(data.frames),
                _ => {}
            }
        }
    }
    (stop.expect("a stop"), frames.expect("a backtrace"))
}

/// `stop` and `frames`, one line each, for a failed assertion.
fn describe(stop: &Stop, frames: &[Frame]) -> String
{
    let mut text = format!("{stop:?}\n");
    for frame in frames {
        let place = place(
            frame.function.as_deref(),
            frame.location.as_ref().and_then(|location| location.line),
        );
        std::fmt::Write::write_fmt(&mut text, format_args!("{} {place:?}\n", frame.pc)).expect("write to a string");
    }
    text
}

/// Addresses that hold no code: unmapped, null, and three kinds of data. A constant (`data`) is
/// next to the code, in memory that may be run; its bytes are no instruction.
const NOT_CODE: &[&str] = &["21474836480", "0", "heap", "data", "writable"];

/// Where a tail call of a bad pointer is reported, by optimization level: function and marker.
const TAIL_CALLS: &[(&str, &str, &str)] = &[("0", "app::tail_start", "tail"), ("3", "app::load", "load_tail")];

/// `app::call_start` and its line, from a stop's or a frame's names.
fn place(function: Option<&str>, line: Option<u32>) -> (String, u32)
{
    (function.unwrap_or("?").to_owned(), line.unwrap_or(0))
}

/// Issue #1401: a call through a bad function pointer is reported at the function that made
/// it, in the stop, the backtrace and the selected frame. Its frame is not on the frame-pointer
/// chain, which names its caller instead.
#[test]
fn a_call_through_a_bad_pointer_is_reported_where_it_was_made()
{
    run(|t| {
        for opt_level in ["0", "3"] {
            let built = BadCall::build(t, opt_level);
            for &address in NOT_CODE {
                let args = ["call", address];
                let (stop, frames) = stop_and_backtrace(t, &built, &args);
                let context = describe(&stop, &frames);
                assert_eq!(stop.reason, StopReason::Fault, "{context}");
                let expected = if address == "data" { None } else { stop.pc };
                assert_eq!(stop.fault_address, expected, "{context}");
                let location = stop.location.as_ref().expect(&context);
                let made = ("app::call_start".to_owned(), built.line("call"));
                assert_eq!(place(location.function.as_deref(), location.line), made, "{context}");

                assert_eq!((Some(frames[0].pc), &frames[0].function), (stop.pc, &None), "{context}");
                let shown: Vec<_> = frames[1..]
                    .iter()
                    .map(|frame| {
                        let line = frame.location.as_ref().and_then(|location| location.line);
                        place(frame.function.as_deref(), line)
                    })
                    .collect();
                assert_eq!(shown[0], made, "{context}");
                assert_eq!(shown[1], ("app::load".to_owned(), built.line("load_call")), "{context}");
                assert_eq!(shown[2].0, "app::main", "{context}");
                assert!(frames[1].selected, "{context}");
            }
        }
    });
}

/// Issue #1401: a tail call leaves no frame, so the stop is where the function that made it
/// was called; a jump that is no call has no known origin, and the stop names no place rather
/// than a wrong one.
#[test]
fn a_jump_to_a_bad_address_names_no_wrong_place()
{
    run(|t| {
        for (opt_level, function, marker) in TAIL_CALLS {
            let built = BadCall::build(t, opt_level);
            for address in ["21474836480", "0"] {
                let (stop, frames) = stop_and_backtrace(t, &built, &["tail", address]);
                let context = describe(&stop, &frames);
                let location = stop.location.as_ref().expect(&context);
                assert_eq!(
                    place(location.function.as_deref(), location.line),
                    ((*function).to_owned(), built.line(marker)),
                    "{context}"
                );
                assert_eq!(frames[1].function.as_deref(), Some(*function), "{context}");
            }
            for address in ["21474836480", "0", "data"] {
                let (stop, frames) = stop_and_backtrace(t, &built, &["jump", address]);
                let context = describe(&stop, &frames);
                assert_eq!(stop.location, None, "{context}");
                assert!(frames[0].selected, "{context}");
            }
        }
    });
}

/// The places of the program's own frames among `frames`.
fn own_places(frames: &[Frame]) -> Vec<(String, u32)>
{
    frames
        .iter()
        .filter(|frame| frame.function.as_deref().is_some_and(|name| name.starts_with("app::")))
        .map(|frame| {
            let line = frame.location.as_ref().and_then(|location| location.line);
            place(frame.function.as_deref(), line)
        })
        .collect()
}

/// What the program passes a bad pointer to, which is the marker of its line, and the sizes.
const LIBRARY_CALLS: &[(&str, &[&str])] = &[
    ("copy_to", &["8", "100", "1000"]),
    ("copy_from", &["8", "100", "1000"]),
    ("fill", &["8", "100", "1000"]),
    ("zero", &["8", "100", "1000"]),
    ("memcmp_first", &["8", "1000"]),
    ("memcmp_second", &["8", "1000"]),
    ("strcmp_first", &["8"]),
    ("strcmp_second", &["8"]),
    ("strlen", &["8"]),
    ("snprintf", &["100"]),
];

/// Issue #1401: a crash inside a library function is reported at the line of the program that
/// called it. Functions such as `memcpy` have no frame and branch before they touch memory, so
/// the frame-pointer chain leaves their caller out.
#[test]
fn a_bad_pointer_in_a_library_call_is_reported_at_the_call()
{
    run(|t| {
        for opt_level in ["0", "3"] {
            let built = BadCall::build_memory(t, opt_level);
            for (what, sizes) in LIBRARY_CALLS {
                for size in *sizes {
                    let (stop, frames) = stop_and_backtrace(t, &built, &[what, size]);
                    let context = describe(&stop, &frames);
                    let location = stop.location.as_ref().expect(&context);
                    let call = ("app::work".to_owned(), built.line(what));
                    assert_eq!(place(location.function.as_deref(), location.line), call, "{context}");
                    let own = own_places(&frames);
                    let main = ("app::main".to_owned(), built.line("call_work"));
                    assert_eq!((&own[0], &own[1..]), (&call, std::slice::from_ref(&main)), "{context}");
                    let selected = frames.iter().find(|frame| frame.selected).expect(&context);
                    assert_eq!(selected.function.as_deref(), Some("app::work"), "{context}");
                }
            }
            let (stop, frames) = stop_and_backtrace(t, &built, &["in_main", "100"]);
            let context = describe(&stop, &frames);
            assert_eq!(
                own_places(&frames),
                [("app::main".to_owned(), built.line("in_main"))],
                "{context}"
            );
            assert_eq!(
                stop.location.and_then(|location| location.line),
                Some(built.line("in_main")),
                "{context}"
            );
        }
    });
}

/// The program's frames in a crash in its leaf: function and marker.
const LEAF_CRASH: &[(&str, &str)] = &[("app::sum", "sum"), ("app::work", "call_sum"), ("app::main", "call_work")];

/// Issue #1401: a crash in a leaf of the program keeps its callers; one in generated code,
/// where nothing says who called, names no place rather than a wrong one.
#[test]
fn a_crash_states_no_place_that_is_not_certain()
{
    run(|t| {
        for opt_level in ["0", "3"] {
            let built = BadCall::build_memory(t, opt_level);
            let (stop, frames) = stop_and_backtrace(t, &built, &["sum", "100"]);
            let context = describe(&stop, &frames);
            let expected: Vec<_> = LEAF_CRASH
                .iter()
                .map(|(function, marker)| ((*function).to_owned(), built.line(marker)))
                .collect();
            assert_eq!(own_places(&frames), expected, "{context}");
            assert_eq!(
                stop.location.and_then(|location| location.line),
                Some(built.line("sum")),
                "{context}"
            );

            let (stop, frames) = stop_and_backtrace(t, &built, &["generated", "8"]);
            let context = describe(&stop, &frames);
            assert_eq!(stop.fault_address, Some(HexAddress(0x1000)), "{context}");
            assert_eq!(stop.location, None, "{context}");
            assert!(frames[0].selected && frames.len() > 1, "{context}");
        }
    });
}

/// Issue #1401: a call to a weak function that no library has goes through a stub and is
/// reported at the call. A jump out of a function that still has its frame is no tail call:
/// the frame is listed once, and the stop names no place.
#[test]
fn a_stub_is_seen_through_and_a_jump_is_no_call()
{
    run(|t| {
        let fixture = fixture!("soft_faults");
        let crash = |mode: &str| {
            let commands = ["continue", "backtrace"];
            stop_and_frames(&transcript::launch_batch_with(
                &t.tag(),
                &fixture,
                &["--json"],
                &[mode],
                &commands,
                None,
            ))
        };
        let (stop, frames) = crash("--missing-function");
        let line = fixture.marker_line("call_missing");
        assert_eq!(stop.location.and_then(|location| location.line), Some(line), "{frames:?}");
        assert_eq!(frames[1].function.as_deref(), Some("crash"), "{frames:?}");

        let (stop, frames) = crash("--bad-goto");
        assert_eq!(stop.location, None, "{frames:?}");
        let functions: Vec<_> = frames[..3].iter().map(|frame| frame.function.as_deref()).collect();
        assert_eq!(functions, [None, Some("crash"), Some("main")], "{frames:?}");
    });
}

/// Issue #1401: `__dynamic_cast` makes calls without a frame record, so the caller of the function
/// with the bad cast is the next frame that is found. The stop does not name it.
#[test]
fn a_bad_dynamic_cast_names_no_wrong_caller()
{
    run(|t| {
        let built = MissedCaller::dynamic_cast(t);
        let out =
            transcript::launch_batch_with(&t.tag(), &built.fixture, &["--json"], &[], &["continue", "backtrace"], None);
        let (stop, frames) = stop_and_frames(&out);
        assert_eq!(stop.fault_address, Some(HexAddress(0x1000)), "{stop:?}");
        assert!(
            frames.iter().any(|frame| frame.location.is_some()),
            "{}",
            describe(&stop, &frames)
        );
        let line = stop.location.as_ref().and_then(|location| location.line);
        assert!(
            line.is_none() || line == Some(built.call_line()),
            "{}",
            describe(&stop, &frames)
        );
    });
}

/// Issue #1401: in a stripped library one unwind entry can stand for several functions without
/// names. The function that crashed is told from the one before it by the function starts.
#[test]
fn a_crash_in_a_stripped_static_function_names_its_caller()
{
    run(|t| {
        for opt_level in ["1", "2", "s"] {
            let built = MissedCaller::stripped_library(t, opt_level);
            let out =
                transcript::launch_batch_with(&t.tag(), &built.fixture, &["--json"], &[], &["continue", "backtrace"], None);
            let (stop, frames) = stop_and_frames(&out);
            let context = describe(&stop, &frames);
            let location = stop.location.as_ref().expect(&context);
            let place = place(location.function.as_deref(), location.line);
            assert_eq!(place, ("user_call".to_owned(), built.call_line()), "-O{opt_level}: {context}");
        }
    });
}

/// Issue #1401: a panic is placed like a crash: when a frame before the program's own may be
/// missing, the stop names no place.
#[test]
fn a_panic_below_a_missed_caller_names_no_place()
{
    run(|t| {
        let built = MissedCaller::panic(t);
        let commands = ["catch panic", "continue", "backtrace"];
        let out = transcript::launch_batch_with(&t.tag(), &built.fixture, &["--json"], &[], &commands, None);
        let (stop, frames) = stop_and_frames(&out);
        let context = describe(&stop, &frames);
        assert_eq!(stop.reason, StopReason::Panic, "{context}");
        assert_eq!(stop.location, None, "{context}");
        // `main` is on the stack, but it did not call the code that panicked.
        assert!(
            frames.iter().any(|frame| frame.function.as_deref() == Some("app::main")),
            "{context}"
        );
    });
}

/// Issue #1401: a function that keeps another address in `x30` does not make the stop name the
/// function at that address, neither with an unwind entry that calls it a leaf, nor when it is
/// entered with the frame of the function before it.
#[test]
fn a_changed_link_register_names_no_uncalled_function()
{
    run(|t| {
        let (built, scratch, parts) = MissedCaller::link_register(t);
        for (function, library) in [("scratch", &scratch), ("outer_part", &parts)] {
            let out = transcript::launch_batch_with(
                &t.tag(),
                &built.fixture,
                &["--json"],
                &[function, library.as_str()],
                &["continue", "backtrace"],
                None,
            );
            let (stop, frames) = stop_and_frames(&out);
            let context = describe(&stop, &frames);
            assert_eq!(stop.fault_address, Some(HexAddress(0x1000)), "{context}");
            let named = stop.location.as_ref().and_then(|location| location.function.as_deref());
            // The function that crashed, `caller` or none would all be right.
            assert_ne!(named, Some("never_called"), "{function}: {context}");
        }
    });
}
