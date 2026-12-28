//! The `ferros` command-line front end, run as a real signed binary against fixtures
//! (issue #36).
//!
//! The binary is built and signed by `ferros_tests::transcript`. Batch runs pass commands
//! with `--command`; interactive runs drive `ferros` over pipes, one prompt at a time.
#![cfg(target_os = "macos")]

use std::process::{Command, Stdio};
use std::time::Duration;

use ferros_core::Address;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::stale_source::StaleSource;
use ferros_tests::symbols::{function_address, marker_address};
use ferros_tests::transcript::{self, Interactive, JsonSession, normalize};
use ferros_tests::{Fixture, fixture, golden, scratch};

/// Iterations passed to `loop_counter` so it outlives the test (10 ms each).
const LONG_LOOP: &str = "100000";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
///
/// The first [`transcript::ferros_bin`] call builds the `ferros` package, which
/// `cargo test -p ferros-tests` does not build. On a cold CI runner that takes longer
/// than the harness deadline, so it must happen before the deadline starts.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// Offset of an address from the load address of `fixture`'s main image, computed with a
/// short-lived harness session (the slide differs between launches, the offset does not).
fn offset_in_image(t: &TestContext, fixture: &Fixture, address: impl Fn(&mut ferros_core::Session) -> Address) -> u64
{
    let mut d = t.launch(fixture);
    let images = d.images().expect("images");
    let main = images
        .iter()
        .find(|image| image.path == fixture.path())
        .expect("the main executable image")
        .load_address;
    address(&mut d).value() - main.value()
}

/// The load address `ferros images` prints for `fixture`'s main executable.
fn load_address(images_output: &str, fixture: &Fixture) -> u64
{
    let path = fixture.path().display().to_string();
    let line = images_output
        .lines()
        .find(|line| line.split_once(' ').is_some_and(|(_, image)| image == path))
        .unwrap_or_else(|| panic!("no image line for {path} in:\n{images_output}"));
    let hex = line
        .split(' ')
        .next()
        .and_then(|text| text.strip_prefix("0x"))
        .expect("hex load address");
    u64::from_str_radix(hex, 16).expect("load address")
}

/// The pid in `launched process <pid>`.
fn launched_pid(banner: &str) -> u32
{
    banner
        .lines()
        .find_map(|line| line.strip_prefix("launched process "))
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(|| panic!("no 'launched process' line in {banner:?}"))
}

/// `ferros launch <hello> --command continue` shows the program's output and its exit,
/// and ferros exits 0.
#[test]
fn launch_and_continue_runs_hello_to_exit()
{
    run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture!("hello"), &[], &["continue"]);
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        golden::assert_golden(
            "cli/launch_and_continue_hello.txt",
            &golden::normalize_transcript(&run.stdout),
        );
        assert_eq!(run.stderr, "", "{run:?}");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// `ferros launch PROGRAM ARGS...` with no `--`, as Cargo calls a runner and nextest a
/// debugger (issue #1395): every word after PROGRAM reaches the program, even one that is
/// also a Ferros flag. The `--` form passes the same arguments.
#[test]
fn launch_accepts_program_arguments_without_separator()
{
    run(|t| {
        let fixture = fixture!("launch_env");
        for separator in [None, Some("--")] {
            let tag = t.tag();
            // `launch_env` prints one `env:<argument>=<unset>` line for each argument.
            let output = transcript::ferros_command()
                .args("launch --no-tui -c continue".split(' '))
                .arg(fixture.path())
                .args(separator)
                .args("--exact NAME --json".split(' '))
                .arg(tag.as_str())
                .stdin(Stdio::null())
                .output()
                .expect("run ferros launch");
            assert!(output.status.success(), "{separator:?}: {output:?}");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let printed: Vec<&str> = stdout.lines().filter(|line| line.starts_with("env:")).collect();
            assert_eq!(
                printed,
                ["env:--exact=<unset>", "env:NAME=<unset>", "env:--json=<unset>"],
                "{separator:?}\n{stdout}"
            );
            assert!(stdout.contains("process exited with status 0"), "{separator:?}\n{stdout}");
        }
    });
}

/// `break *<address>` at the `hello_print` marker, then `continue` stops there and
/// `registers` shows the pc at exactly that address.
#[test]
fn breakpoint_stop_shows_pc_at_the_breakpoint()
{
    run(|t| {
        let hello = fixture!("hello");
        let offset = offset_in_image(t, &hello, |d| marker_address(d, &hello, "hello_print"));

        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &hello, &[]);
        let base = load_address(&ferros.send("images"), &hello);
        let address = base + offset;

        let reply = ferros.send(&format!("break *{address:#x}"));
        // An address breakpoint also names its function and source line (issue #37).
        let line = hello.marker_line("hello_print");
        assert!(reply.starts_with(&format!("breakpoint 1 at {address:#x}: ")), "{reply:?}");
        assert!(reply.ends_with(&format!("/fixtures/hello.rs:{line}\n")), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(
            reply.starts_with(&format!("stopped: breakpoint 1 at {address:#x} (thread ")),
            "{reply:?}"
        );
        let registers = ferros.send("registers");
        let pc = registers.lines().next().unwrap_or_default();
        assert_eq!(pc, format!("pc   {address:#018x}"), "{registers}");

        let reply = ferros.send("continue");
        assert!(reply.contains("hello from ferros fixture\n"), "{reply:?}");
        assert!(reply.ends_with("process exited with status 0\n"), "{reply:?}");
        let (status, _) = ferros.finish();
        assert!(status.success(), "{status}");
    });
}

/// `step`, `finish` and `next` print where they stopped: the function and `file:line`
/// below the `stopped: step` line, as a breakpoint stop does (issue #39).
#[test]
fn source_steps_name_the_line_they_stop_on()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let file = |marker: &str| format!("/fixtures/nested_calls.rs:{}\n", fixture.marker_line(marker));
        let break_at = format!("break nested_calls.rs:{}", fixture.marker_line("call_a"));
        let commands = vec![break_at.as_str(), "continue", "step", "finish", "next"];
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        let replies: Vec<&str> = run.stdout.split("(ferros) ").collect();
        let reply = |command: &str| {
            replies
                .iter()
                .find(|reply| reply.starts_with(&format!("{command}\n")))
                .unwrap_or_else(|| panic!("no reply to {command}: {run:?}"))
        };
        // Each reply is `stopped: step at <pc> (thread <id>)`, the function and `file:line`,
        // and the source line itself. Check the whole location line and the whole source
        // line, not a substring of either.
        let check = |command: &str, function: &str, marker: &str, source: &str| {
            // The last reply is followed by ferros's `killed process` line.
            let lines: Vec<&str> = reply(command).lines().take(4).collect();
            let [_echo, header, location, text] = lines[..] else {
                panic!("expected the echo and three lines for `{command}`, got {lines:?}");
            };
            assert!(header.starts_with("stopped: step at 0x"), "{command}: {header:?}");
            let expected = format!("  ferros_fixture_nested_calls::{function} at ");
            assert!(
                location
                    .strip_prefix(expected.as_str())
                    .is_some_and(|path| path.ends_with(file(marker).trim_end())),
                "{command}: {location:?}"
            );
            let line = fixture.marker_line(marker).to_string();
            let shown = text
                .trim_start()
                .strip_prefix(line.as_str())
                .unwrap_or_else(|| panic!("{command}: source line is not line {line}: {text:?}"));
            assert_eq!(shown.trim(), source, "{command}: {text:?}");
        };
        check(
            "step",
            "level_a",
            "in_a",
            "let input = std::hint::black_box(val); // BREAK: in_a",
        );
        check("finish", "main", "call_a", "let res = level_a(40); // BREAK: call_a");
        check(
            "next",
            "main",
            "after_calls",
            "let final_res = std::hint::black_box(res); // BREAK: after_calls",
        );
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// `ferros --version` prints the workspace version (decision on #650: one lockstep version for
/// every crate), so it matches this test crate's own `CARGO_PKG_VERSION`.
#[test]
fn version_flag_prints_workspace_version()
{
    let out = transcript::ferros_command()
        .arg("--version")
        .output()
        .expect("run ferros --version");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        concat!("ferros ", env!("CARGO_PKG_VERSION"), "\n")
    );
}

/// An unknown command prints an error on stderr, the next command still runs, and ferros
/// exits 1.
#[test]
fn unknown_command_is_an_error_and_the_session_continues()
{
    run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture!("hello"), &[], &["frobnicate", "status"]);
        assert_eq!(run.status.code(), Some(1), "{run:?}");
        assert_eq!(
            run.stderr,
            format!(
                "error: unknown command 'frobnicate' (try 'help')\nhint: {}\n",
                ferros_protocol::ErrorCode::UnknownCommand.remedy().expect("a remedy")
            ),
            "{run:?}"
        );
        golden::assert_golden(
            "cli/unknown_command_continues.txt",
            &golden::normalize_transcript(&run.stdout),
        );
    });
}

/// End of input with `loop_counter` stopped at a breakpoint: ferros kills it and exits,
/// and no process carrying the test's tag remains.
#[test]
fn end_of_input_kills_the_launched_debuggee()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let offset = offset_in_image(t, &fixture, |d| function_address(d, &fixture, "tick"));

        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture, &[LONG_LOOP]);
        let pid = launched_pid(ferros.banner());
        let base = load_address(&ferros.send("images"), &fixture);
        let reply = ferros.send(&format!("break *{:#x}", base + offset));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at "), "{reply:?}");

        let (status, rest) = ferros.finish();
        assert!(status.success(), "{status}: {rest:?}");
        assert_eq!(normalize(&rest), "\nkilled process <pid>\n");
        assert!(
            harness::wait_until_gone(pid, Duration::from_secs(5)),
            "pid {pid} is still alive"
        );
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// SIGINT to ferros while the debuggee runs stops the debuggee (ferros survives), and
/// the session keeps answering.
#[test]
fn sigint_interrupts_the_running_debuggee()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture, &[LONG_LOOP, "--progress"]);
        let pid = launched_pid(ferros.banner());

        ferros.write_line("continue");
        assert!(
            ferros.wait_for_stdout("tick: ", Duration::from_secs(10)),
            "the debuggee never ran"
        );
        let killed = Command::new("/bin/kill")
            .args(["-INT", &ferros.pid().to_string()])
            .stdin(Stdio::null())
            .status()
            .expect("run /bin/kill");
        assert!(killed.success());
        let reply = ferros.read_reply();
        assert!(reply.contains("stopped: interrupted"), "{reply:?}");

        let reply = ferros.send("status");
        assert!(
            reply.starts_with(&format!("status: stopped (pid {pid}, thread ")),
            "{reply:?}"
        );
        assert_eq!(ferros.stderr(), "");
        let (status, rest) = ferros.finish();
        assert!(status.success(), "{status}: {rest:?}");
        assert!(
            harness::wait_until_gone(pid, Duration::from_secs(5)),
            "pid {pid} is still alive"
        );
    });
}

/// `--batch` runs the file's commands (skipping comments and blank lines), then the
/// `--command`s.
#[test]
fn batch_file_runs_before_commands()
{
    run(|t| {
        let dir = scratch::create_dir("ferros-cli-batch");
        t.remove_on_cleanup(dir.clone());
        let script = dir.join("script.ferros");
        let log_path = dir.join("ferros.log");
        std::fs::write(&script, "# set up\n\nstatus\ncontinue\n").expect("write script");

        let tag = t.tag();
        let mut child = transcript::ferros_command();
        child
            .env("FERROS_LOG_FILE", &log_path)
            .args(["launch", "--batch"])
            .arg(&script)
            .args(["--command", "status"])
            .arg(fixture!("hello").path())
            .args(["--", tag.as_str()])
            .stdin(Stdio::null());
        let output = child.output().expect("run ferros");
        let _ = std::fs::remove_dir_all(&dir);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        golden::assert_golden(
            "cli/batch_file_runs_before_commands.txt",
            &golden::normalize_transcript(&stdout),
        );
    });
}

/// A temporary directory removed when dropped.
struct TempDir(std::path::PathBuf);

impl TempDir
{
    fn new(name: &str) -> Self
    {
        Self(scratch::create_dir(&format!("ferros-cli-{name}")))
    }

    /// Write `contents` to `name` in the directory and return its path.
    fn file(&self, name: &str, contents: &str) -> std::path::PathBuf
    {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("write temp file");
        path
    }
}

impl Drop for TempDir
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Pipe mode (issue #95): the launched program reads `/dev/null`, not ferros's stdin. Both
/// commands are written before the first reply, so a program sharing the pipe would take
/// input meant for ferros or block reading it; instead ferros answers both and `read_line`
/// sees end of file.
#[test]
fn pipe_mode_gives_the_program_an_empty_stdin()
{
    run(|t| {
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture!("read_line"), &[]);
        ferros.write_line("continue");
        ferros.write_line("status");
        let reply = ferros.read_reply();
        assert_eq!(reply, "read: <eof>\nprocess exited with status 0\n", "{reply:?}");
        let reply = ferros.read_reply();
        assert_eq!(reply, "status: exited\n  process exited with status 0\n", "{reply:?}");
        assert_eq!(ferros.stderr(), "");
        let (status, rest) = ferros.finish();
        assert!(status.success(), "{status}: {rest:?}");
    });
}

/// `launch --stdin <file>` feeds the file to the program in pipe mode, while ferros keeps
/// reading its commands from the pipe.
#[test]
fn stdin_option_feeds_the_file_to_the_program_in_pipe_mode()
{
    run(|t| {
        let dir = TempDir::new("stdin-pipe");
        let input = dir.file("input.txt", "line from the file\nsecond line\n");
        let input = input.display().to_string();

        let tag = t.tag();
        let mut ferros = Interactive::launch_with_options(&tag, &fixture!("read_line"), &["--stdin", &input], &[]);
        let reply = ferros.send("continue");
        assert_eq!(reply, "read: line from the file\nprocess exited with status 0\n", "{reply:?}");
        assert_eq!(ferros.stderr(), "");
        let (status, rest) = ferros.finish();
        assert!(status.success(), "{status}: {rest:?}");
    });
}

/// `launch --stdin <file>` also overrides batch mode's inherited stdin, and `run`
/// relaunches the program with the file opened again from its start.
#[test]
fn stdin_option_overrides_batch_stdin_and_is_reopened_by_run()
{
    run(|t| {
        let dir = TempDir::new("stdin-batch");
        let input = dir.file("input.txt", "line from the file\n");
        let input = input.display().to_string();

        let tag = t.tag();
        let run = transcript::launch_batch_with(
            &tag,
            &fixture!("read_line"),
            &["--stdin", &input],
            &[],
            &["continue", "run", "continue"],
            Some(b"line from ferros stdin\n"),
        );
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        golden::assert_golden(
            "cli/stdin_option_reopened_by_run.txt",
            &golden::normalize_transcript(&run.stdout),
        );
        assert_eq!(run.stderr, "", "{run:?}");
    });
}

/// A `--stdin` file that cannot be opened is reported before anything is launched.
#[test]
fn stdin_option_with_a_missing_file_fails_before_launching()
{
    run(|t| {
        let dir = TempDir::new("stdin-missing");
        let missing = dir.0.join("missing.txt").display().to_string();

        let tag = t.tag();
        let run =
            transcript::launch_batch_with(&tag, &fixture!("read_line"), &["--stdin", &missing], &[], &["continue"], None);
        assert_eq!(run.status.code(), Some(1), "{run:?}");
        assert_eq!(run.stdout, "", "{run:?}");
        assert!(run.stderr.starts_with(&format!("error: {missing}: ")), "{run:?}");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// Batch mode is unchanged by issue #95: ferros does not read stdin, so the program
/// inherits it and reads what was piped into ferros.
#[test]
fn batch_mode_program_inherits_stdin()
{
    run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch_with(
            &tag,
            &fixture!("read_line"),
            &[],
            &[],
            &["continue"],
            Some(b"line from ferros stdin\n"),
        );
        assert!(run.status.success(), "status {}: {run:?}", run.status);
        golden::assert_golden(
            "cli/batch_mode_inherits_stdin.txt",
            &golden::normalize_transcript(&run.stdout),
        );
        assert_eq!(run.stderr, "", "{run:?}");
    });
}

/// `ferros --help` lists only the subcommands that work. Launches no fixture process, so
/// it does not need the harness.
#[test]
fn help_lists_no_stub_subcommands()
{
    let output = transcript::ferros_command()
        .arg("--help")
        .output()
        .expect("run ferros --help");
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    let commands: Vec<&str> = help
        .split("Commands:")
        .nth(1)
        .and_then(|rest| rest.split("Options:").next())
        .expect("a Commands section")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(
        commands.join(" "),
        "launch run test attach tui dap rpc find-logs clean config report setup help",
        "{help}"
    );
}

/// Issue #1055: the `ferros --help` footer names the Discord invite and the issue tracker.
/// Issue #1058: it also points scripts and coding agents at `--json`, the agents page and
/// the error-code page.
#[test]
fn help_footer_links_discord_and_bug_reports()
{
    let output = transcript::ferros_command()
        .arg("--help")
        .output()
        .expect("run ferros --help");
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    let footer = help.split("Options:").nth(1).expect("an Options section");
    assert!(footer.contains("Community: https://discord.gg/THJnqmUSuC"), "{help}");
    assert!(
        footer.contains("Bug reports: https://github.com/JamalLyons/ferros/issues"),
        "{help}"
    );
    assert!(footer.contains("Scripts and coding agents: add --json"), "{help}");
    assert!(
        footer.contains("Agents: https://ferros.jamallyons.com/docs/agents/"),
        "{help}"
    );
    assert!(
        footer.contains("Error codes: https://ferros.jamallyons.com/docs/error-codes/"),
        "{help}"
    );
}

/// Issue #451: the command loop's controller. A real running debuggee is interrupted from a
/// second thread through the controller handle while the client thread waits for the stop
/// event, and the session answers again afterwards; dropping the handle kills it.
#[test]
fn controller_interrupt_from_another_thread_stops_the_running_debuggee()
{
    use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
    use ferros_core::backend::StdioSpec;
    use ferros_core::{LaunchSpec, SessionState, StopEvent};

    run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let spec = LaunchSpec::new(fixture.path())
            .args([LONG_LOOP, tag.as_str()])
            .stdin(StdioSpec::Null)
            .stdout(StdioSpec::Null)
            .stderr(StdioSpec::Null);
        let session = ferros_macos::new_session().expect("session");
        let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");
        let pid = controller.start(Target::Launch(spec)).expect("launch");

        controller.resume(ResumeMode::Continue).expect("resume");
        assert!(matches!(
            controller.next_event(Some(Duration::from_secs(5))),
            Ok(Some(ControllerEvent::Continued { .. }))
        ));
        // Still running: no stop within a few wait slices.
        assert!(
            controller
                .next_event(Some(Duration::from_millis(300)))
                .expect("controller alive")
                .is_none(),
            "the debuggee stopped on its own"
        );

        let interrupter = controller.interrupter();
        let interrupting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            interrupter.interrupt()
        });
        // The client waits for the event while the other thread interrupts.
        let event = controller
            .next_event(Some(Duration::from_secs(10)))
            .expect("controller alive")
            .expect("a stop after the interrupt");
        interrupting.join().expect("interrupting thread").expect("interrupt");
        assert!(
            matches!(event, ControllerEvent::Stopped(StopEvent::Interrupted { .. })),
            "{event:?}"
        );

        let status = controller.status().expect("status");
        assert_eq!(status.state, SessionState::Stopped);
        assert!(!status.running);
        let (threads, _) = controller.threads().expect("threads");
        assert_ne!(threads, Vec::new());

        drop(controller);
        assert!(
            harness::wait_until_gone(pid.raw(), Duration::from_secs(5)),
            "pid {pid} is still alive"
        );
    });
}

/// A signed `ferros` (the entitled copy `transcript` runs) does not print the
/// missing-entitlement warning (#597): the self-check reads the granted entitlement, so it
/// stays quiet on a binary that can call `task_for_pid`. The unsigned case is tested in
/// `crates/ferros/tests/entitlement_warning.rs`.
#[test]
fn signed_ferros_prints_no_entitlement_warning()
{
    run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture!("hello"), &[], &["continue"]);
        assert!(run.status.success(), "ferros failed: {}\n{}", run.stdout, run.stderr);
        assert!(
            !run.stderr.contains("lacks com.apple.security.cs.debugger"),
            "a signed ferros warned about its entitlement:\n{}",
            run.stderr
        );
        assert!(run.stdout.contains("launched process "), "{}", run.stdout);
    });
}

/// REPL aliases `p` (`print`), `fin` (`finish`) and `f` (`frame`) work in the plain REPL,
/// `--json`, and `ferros rpc` (#668).
#[test]
fn aliases_p_fin_f_work_in_repl_json_and_rpc()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let location = format!("nested_calls.rs:{}", fixture.marker_line("in_b"));
        let break_cmd = format!("break {location}");

        // Plain REPL batch mode.
        let commands = vec![break_cmd.as_str(), "continue", "p val", "f 1", "f", "p val", "fin"];
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert!(run.status.success(), "repl failed: {run:?}");
        assert!(run.stdout.contains("val: u64 = 41\n"), "{}", run.stdout);
        assert!(run.stdout.contains("val: u64 = 40\n"), "{}", run.stdout);
        assert!(run.stdout.contains("#1 "), "{}", run.stdout);
        assert!(run.stdout.contains("ferros_fixture_nested_calls::level_a"), "{}", run.stdout);
        let fin_section = run
            .stdout
            .split("(ferros) fin\n")
            .nth(1)
            .unwrap_or_else(|| panic!("missing fin section:\n{}", run.stdout));
        assert!(fin_section.contains("stopped: step at "), "{fin_section}");
        // `f 1` selected `level_a`, so `fin` returns from it to `main` (issue #1440).
        assert!(
            fin_section.contains(&format!("/fixtures/nested_calls.rs:{}", fixture.marker_line("call_a"))),
            "{fin_section}"
        );

        // `--json` batch mode.
        let json_commands = vec![break_cmd.as_str(), "continue", "f 1", "p val", "fin"];
        let json_run = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[], &json_commands, None);
        assert!(json_run.status.success(), "json failed: {json_run:?}");
        let lines: Vec<serde_json::Value> = json_run
            .stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}")))
            .collect();
        assert!(
            lines
                .iter()
                .any(|v| v["kind"] == "response" && v["command"] == "frame" && v["data"]["frame"]["index"] == 1),
            "{lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|v| { v["kind"] == "response" && v["command"] == "print" && v["data"]["variable"]["value"] == "40" }),
            "{lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|v| v["kind"] == "response" && v["command"] == "finish" && v["type"] == "stop"),
            "{lines:#?}"
        );

        // `ferros rpc launch` mode.
        let mut rpc = JsonSession::launch(tag, &fixture, &["rpc", "launch"], &[]);
        let launched: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("launched event");
        assert_eq!(launched["method"], "event/launched", "{launched}");
        rpc.send(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"break","params":{{"args":{location:?}}}}}"#
        ));
        let brk: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("break reply");
        assert!(brk["result"]["data"]["id"].is_u64(), "{brk}");
        rpc.send(r#"{"jsonrpc":"2.0","id":2,"method":"continue"}"#);
        let cont: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("continued event");
        assert_eq!(cont["method"], "event/continued", "{cont}");
        let cont_reply: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("continue reply");
        assert_eq!(cont_reply["id"], 2, "{cont_reply}");
        let stopped: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("stopped event");
        assert_eq!(stopped["method"], "event/stopped", "{stopped}");

        rpc.send(r#"{"jsonrpc":"2.0","id":3,"method":"f","params":{"args":"1"}}"#);
        let frame_reply: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("f reply");
        assert_eq!(frame_reply["result"]["type"], "frame_selected", "{frame_reply}");
        assert_eq!(frame_reply["result"]["data"]["frame"]["index"], 1, "{frame_reply}");

        rpc.send(r#"{"jsonrpc":"2.0","id":4,"method":"p","params":{"args":"val"}}"#);
        let print_reply: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("p reply");
        assert_eq!(print_reply["result"]["type"], "print", "{print_reply}");
        assert_eq!(print_reply["result"]["data"]["variable"]["value"], "40", "{print_reply}");

        rpc.send(r#"{"jsonrpc":"2.0","id":5,"method":"fin"}"#);
        let fin_cont: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("fin continued");
        assert_eq!(fin_cont["method"], "event/continued", "{fin_cont}");
        let fin_reply: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("fin reply");
        assert_eq!(fin_reply["id"], 5, "{fin_reply}");
        assert_eq!(fin_reply["result"]["data"]["state"], "running", "{fin_reply}");
        let fin_stopped: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("fin stopped");
        assert_eq!(fin_stopped["method"], "event/stopped", "{fin_stopped}");

        rpc.send(r#"{"jsonrpc":"2.0","id":6,"method":"quit"}"#);
        let (status, _) = rpc.finish();
        assert!(status.success(), "{status}");
    });
}

/// `thread --id <tid>` selects a thread by the thread id reported by `threads` and stops,
/// while `thread <index>` keeps working (#668).
#[test]
fn thread_id_selects_by_thread_id_and_keeps_index_form()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let mut ferros = Interactive::launch(&tag, &fixture, &[]);

        let brk = ferros.send(&format!("break threads.rs:{}", fixture.marker_line("worker_body")));
        assert!(brk.starts_with("breakpoint 1 at "), "{brk:?}");
        let stop = ferros.send("continue");
        assert!(stop.starts_with("stopped: breakpoint 1 at "), "{stop:?}");

        let list = ferros.send("threads");
        let entries: Vec<(usize, u64, bool)> = list
            .lines()
            .filter_map(|line| {
                let selected = line.starts_with('*');
                let rest = line.strip_prefix('*').or_else(|| line.strip_prefix(' '))?.trim();
                let (index, after_index) = rest.split_once(" thread ")?;
                // A named thread's row ends with its quoted name (#846).
                let tid = after_index.split_whitespace().next()?;
                Some((index.parse().ok()?, tid.parse().ok()?, selected))
            })
            .collect();
        assert!(entries.len() >= 2, "expected at least 2 threads in:\n{list}");

        let (other_idx, other_tid, _) = entries
            .iter()
            .copied()
            .find(|&(_, _, selected)| !selected)
            .expect("non-selected thread");
        let (first_idx, first_tid, _) = entries[0];

        let reply = ferros.send(&format!("thread --id {other_tid}"));
        assert_eq!(reply, format!("selected thread {other_idx} (thread {other_tid})\n"));
        let shown = ferros.send("thread");
        assert_eq!(shown, format!("thread {other_idx} (thread {other_tid})\n"));

        let by_index = ferros.send(&format!("thread {first_idx}"));
        assert_eq!(by_index, format!("selected thread {first_idx} (thread {first_tid})\n"));

        let _ = ferros.send("thread --id 999999999");
        assert!(
            ferros.wait_for_stderr("error: No thread with id 999999999\n", transcript::COMMAND_TIMEOUT),
            "stderr: {:?}",
            ferros.stderr()
        );

        let (status, _) = ferros.finish();
        // `thread --id 999999999` returned an error so batch/interactive exit status is 1.
        assert_eq!(status.code(), Some(1), "{status}");
    });
}

/// `ferros launch` and `ferros rpc launch` honor `--cwd <dir>` and repeatable `--env KEY=VALUE`
/// (#668).
#[test]
fn launch_cwd_and_env_work_in_cli_and_rpc()
{
    run(|t| {
        let dir = TempDir::new("launch-cwd");
        let canonical_dir = std::fs::canonicalize(&dir.0).expect("canonicalize temp dir");
        let dir_str = dir.0.display().to_string();
        let fixture = fixture!("launch_env");
        let tag = t.tag();

        let cli_options = vec![
            "--cwd",
            &dir_str,
            "--env",
            "FERROS_TEST_A=alpha",
            "--env",
            "FERROS_TEST_B=x=y",
        ];
        let cli_run = transcript::launch_batch_with(
            &tag,
            &fixture,
            &cli_options,
            &["FERROS_TEST_A", "FERROS_TEST_B"],
            &["continue"],
            None,
        );
        assert!(cli_run.status.success(), "cli failed: {cli_run:?}");
        assert!(
            cli_run.stdout.contains(&format!("cwd={}\n", canonical_dir.display())),
            "{}",
            cli_run.stdout
        );
        assert!(cli_run.stdout.contains("env:FERROS_TEST_A=alpha\n"), "{}", cli_run.stdout);
        assert!(cli_run.stdout.contains("env:FERROS_TEST_B=x=y\n"), "{}", cli_run.stdout);

        let rpc_leading = vec!["rpc", "launch", "--cwd", &dir_str, "--env", "FERROS_RPC_VAR=from_rpc"];
        let mut rpc = JsonSession::launch(tag, &fixture, &rpc_leading, &["FERROS_RPC_VAR"]);
        let launched: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("launched");
        assert_eq!(launched["method"], "event/launched", "{launched}");
        rpc.send(r#"{"jsonrpc":"2.0","id":1,"method":"continue"}"#);

        let mut output_text = String::new();
        loop {
            let msg: serde_json::Value = serde_json::from_str(&rpc.next_line()).expect("rpc message");
            if msg["method"] == "event/output" && msg["params"]["stream"] == "stdout" {
                if let Some(text) = msg["params"]["text"].as_str() {
                    output_text.push_str(text);
                }
            } else if msg["method"] == "event/exited" {
                break;
            }
        }
        assert!(
            output_text.contains(&format!("cwd={}\n", canonical_dir.display())),
            "{output_text:?}"
        );
        assert!(output_text.contains("env:FERROS_RPC_VAR=from_rpc\n"), "{output_text:?}");

        let (status, _) = rpc.finish();
        assert!(status.success(), "{status}");
    });
}

/// Issue #779: text `locals`, `print` and `expand_value` end a value that has children
/// with ` #<handle>`, a leaf with nothing, and `expand_value <handle>` pages that value's
/// children, so a text user never needs `--json` to find a handle.
#[test]
fn text_values_show_the_handle_expand_value_takes()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let mut ferros = Interactive::launch(&tag, &fixture, &[]);
        let reply = ferros.send(&format!("break values_paths.rs:{}", fixture.marker_line("inspect")));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 "), "{reply:?}");

        // The handle after a value's text, or `None` for a leaf.
        let handle = |line: &str| -> Option<u64> {
            let (_, handle) = line.rsplit_once(" #")?;
            handle.parse().ok()
        };

        let locals = ferros.send("locals");
        let local = |name: &str| {
            locals
                .lines()
                .find(|line| line.starts_with(&format!("{name}: ")))
                .unwrap_or_else(|| panic!("no local {name} in:\n{locals}"))
        };
        let v = local("v");
        assert!(
            v.starts_with("v: alloc::vec::Vec<u32, alloc::alloc::Global> = [10, 20, 30, 40] "),
            "{v}"
        );
        let v_handle = handle(v).unwrap_or_else(|| panic!("no handle on {v:?}"));
        assert_eq!(local("count"), "count: u32 = 6", "a leaf has no handle");

        let page = ferros.send(&format!("expand_value {v_handle} 1 2"));
        assert_eq!(page, "[1]: u32 = 20\n[2]: u32 = 30\n", "{locals}");

        // `print` registers a new handle, and `expand_value` gives nested values theirs.
        let printed = ferros.send("print p");
        let p_handle = handle(printed.trim_end()).unwrap_or_else(|| panic!("no handle on {printed:?}"));
        assert_ne!(p_handle, v_handle, "{printed}");
        let fields = ferros.send(&format!("expand_value {p_handle}"));
        let inner = fields
            .lines()
            .find(|line| line.starts_with("inner: "))
            .unwrap_or_else(|| panic!("no inner field in:\n{fields}"));
        let inner_handle = handle(inner).unwrap_or_else(|| panic!("no handle on {inner:?}"));
        let inner_fields = ferros.send(&format!("expand_value {inner_handle}"));
        assert_eq!(inner_fields, "x: i32 = 5\ny: i32 = -9\n", "{fields}");

        let _ = ferros.send("kill");
        let (status, _) = ferros.finish();
        assert!(status.success(), "{status}");
    });
}

/// `ferros launch <fixture> -- <tag>` with `-c` for each of `commands` and `XDG_CONFIG_HOME`
/// at a scratch directory whose `ferros/config.toml` holds `config` (#974); its stdout and
/// stderr.
fn launch_configured(t: &TestContext, config: &str, flags: &[&str], commands: &[&str]) -> (String, String)
{
    let home = scratch::create_dir("ferros-config");
    t.remove_on_cleanup(home.clone());
    std::fs::create_dir_all(home.join("ferros")).expect("config dir");
    std::fs::write(home.join("ferros/config.toml"), config).expect("write config.toml");
    let tag = t.tag();
    let fixture = fixture!("hello");
    let mut command = transcript::ferros_command();
    command.env("XDG_CONFIG_HOME", &home).arg("launch").args(flags);
    for line in commands {
        command.args(["-c", line]);
    }
    let output = command
        .arg(fixture.path())
        .arg("--")
        .arg(tag.as_str())
        .stdin(Stdio::null())
        .output()
        .expect("run ferros launch");
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The commands that show the session settings and change one.
const SESSION_COMMANDS: &[&str] = &["step-filter", "catch", "step-filter off", "step-filter"];

/// `[session]` sets where `step-filter` and `catch panic` start; the commands still change
/// them for the session.
#[test]
fn config_session_sets_the_starting_step_filter_and_catch_panic()
{
    run(|t| {
        let config = "[session]\nstep_filter = \"deps\"\ncatch_panic = true\n";
        let (stdout, stderr) = launch_configured(t, config, &[], SESSION_COMMANDS);
        assert_eq!(stderr, "", "no config errors");
        let filters: Vec<&str> = stdout.lines().filter(|line| line.starts_with("step filter: ")).collect();
        assert_eq!(
            filters,
            ["step filter: deps", "step filter: off", "step filter: off"],
            "{stdout}"
        );
        assert!(stdout.contains("catch panic: on"), "{stdout}");

        let (stdout, _) = launch_configured(t, "", &[], &["step-filter", "catch"]);
        assert!(stdout.contains("step filter: std"), "the built-in default\n{stdout}");
        assert!(stdout.contains("catch panic: off"), "{stdout}");
    });
}

/// `[session.signals]` sets what a signal does at the start, and `handle` shows and changes
/// it (issue #1391).
#[test]
fn config_session_signals_and_the_handle_command_change_a_signal()
{
    run(|t| {
        let (stdout, stderr) = launch_configured(t, "", &[], &["handle", "handle USR1", "handle sigusr1 pass"]);
        assert_eq!(stderr, "", "no config errors");
        assert!(
            stdout.contains("SIGURG (16): pass\nSIGCHLD (20): pass\nSIGWINCH (28): pass\n"),
            "{stdout}"
        );
        assert!(stdout.contains("SIGUSR1 (30): stop\n"), "{stdout}");
        assert!(stdout.contains("SIGUSR1 (30): pass\n"), "{stdout}");

        let config = "[session.signals]\nSIGCHLD = \"stop\"\nSIGUSR1 = \"pass\"\n";
        let (stdout, _) = launch_configured(t, config, &[], &["handle"]);
        assert!(
            stdout.contains("SIGURG (16): pass\nSIGWINCH (28): pass\nSIGUSR1 (30): pass\n"),
            "{stdout}"
        );
    });
}

/// `[launch] capture_output = true` captures the program's output onto ferros's stderr, as
/// `--capture-output` does; `--no-capture-output` beats it.
#[test]
fn config_launch_capture_output_applies_and_the_flag_overrides_it()
{
    run(|t| {
        let config = "[launch]\ncapture_output = true\n";
        let (stdout, stderr) = launch_configured(t, config, &[], &["continue"]);
        assert!(
            !stdout.contains("hello from ferros fixture"),
            "captured output left ferros's stdout\n{stdout}"
        );
        assert!(
            stderr.contains("hello from ferros fixture"),
            "captured output goes to stderr\n{stderr}"
        );

        let (stdout, stderr) = launch_configured(t, config, &["--no-capture-output"], &["continue"]);
        assert!(
            stdout.contains("hello from ferros fixture"),
            "the program shares ferros's stdout\n{stdout}"
        );
        assert!(!stderr.contains("hello from ferros fixture"), "{stderr}");
    });
}

/// A bad value is reported on stderr with its full key path before the session, and the
/// session still runs on the defaults.
#[test]
fn a_config_error_names_its_key_path_and_the_session_still_runs()
{
    run(|t| {
        let (stdout, stderr) = launch_configured(t, "[session]\nstep_filter = \"all\"\n", &[], &["step-filter"]);
        assert!(
            stderr.contains("  session.step_filter: unknown value 'all': use off, std or deps"),
            "{stderr}"
        );
        assert!(stdout.contains("step filter: std"), "{stdout}");
    });
}

/// `dis` at a breakpoint stop lists instructions from the pc, marked `=>`, under the
/// stop's `file:line`; `dis level_b 64` lists the function from its entry and marks the
/// pc where it passes it (issue #867).
#[test]
fn disassemble_marks_the_pc_at_a_stop()
{
    run(|t| {
        let fixture = fixture!("nested_calls");
        let line = fixture.marker_line("in_b");
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture, &[]);
        let reply = ferros.send(&format!("break nested_calls.rs:{line}"));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at 0x"), "{reply:?}");

        let listing = ferros.send("dis");
        let mut lines = listing.lines();
        assert_eq!(
            lines
                .next()
                .map(|first| first.ends_with(&format!("/fixtures/nested_calls.rs:{line}"))),
            Some(true),
            "{listing}"
        );
        let pc_line = lines.next().unwrap_or_default();
        assert!(pc_line.starts_with("=> 0x"), "{listing}");
        assert!(pc_line.contains("::level_b+"), "{listing}");
        let instructions = listing.lines().filter(|text| text.contains(": ")).count();
        assert_eq!(instructions, 16, "{listing}");

        let whole = ferros.send("dis level_b 64");
        let first = whole.lines().find(|text| text.contains(": ")).unwrap_or_default();
        assert!(first.starts_with("   0x") && first.contains("::level_b+0>: "), "{whole}");
        let marked: Vec<&str> = whole.lines().filter(|text| text.starts_with("=> ")).collect();
        assert_eq!(marked, [pc_line], "{whole}");

        let reply = ferros.send("dis no_such_function");
        assert_eq!(reply, "");
        assert!(
            ferros.wait_for_stderr("error: no function named 'no_such_function'", transcript::COMMAND_TIMEOUT),
            "{}",
            ferros.stderr()
        );
        let _ = ferros.send("kill");
        let _ = ferros.finish();
    });
}

/// Verify `task <id>`, `bt`, `locals`, `print`, `up`/`down`, and returning to OS threads
/// via `thread 0` on a parked Tokio task.
fn inspect_selected_parked_task(ferros: &mut Interactive, fixture_crate: &str, parked_id: u64)
{
    let selected = ferros.send(&format!("task {parked_id}"));
    assert!(selected.starts_with(&format!("selected task {parked_id}\n")), "{selected}");
    assert!(
        selected.contains(&format!("#0 * in {fixture_crate}::parked_leaf")),
        "{selected}"
    );

    // `tasks` marks the selected task with `*`; `task` with no argument reports it.
    let list_after = ferros.send("tasks");
    assert!(
        list_after
            .lines()
            .any(|line| line.starts_with(&format!("* task {parked_id} "))),
        "expected '*' on selected task {parked_id}:\n{list_after}"
    );
    let current_task = ferros.send("task");
    assert!(current_task.starts_with(&format!("task {parked_id}\n")), "{current_task}");

    // `bt` inspects the selected task's await frames with `*` on frame 0.
    let task_bt = ferros.send("bt");
    assert!(
        task_bt.contains(&format!("#0 * in {fixture_crate}::parked_leaf")),
        "{task_bt}"
    );
    assert!(task_bt.contains(&format!("#1 in {fixture_crate}::parked_outer")), "{task_bt}");

    // `locals` and `print` inspect suspension-point locals of frame 0 (`parked_leaf`).
    let locals_leaf = ferros.send("locals");
    assert!(locals_leaf.contains("scaled: u32 = "), "{locals_leaf}");
    let printed_scaled = ferros.send("print scaled");
    let scaled_val: u32 = printed_scaled
        .trim()
        .strip_prefix("scaled: u32 = ")
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("expected `scaled: u32 = <n>`, got {printed_scaled:?}"));
    assert!(matches!(scaled_val, 0 | 10 | 20), "unexpected scaled={scaled_val}");

    // `up` moves to frame 1 (`parked_outer`), where `index` equals `scaled / 10`.
    let moved_up = ferros.send("up");
    assert!(
        moved_up.contains(&format!("#1 * in {fixture_crate}::parked_outer")),
        "{moved_up}"
    );
    let printed_index = ferros.send("print index");
    assert_eq!(
        printed_index.trim(),
        format!("index: u32 = {}", scaled_val / 10),
        "{printed_index:?}"
    );
    let moved_down = ferros.send("down");
    assert!(
        moved_down.contains(&format!("#0 * in {fixture_crate}::parked_leaf")),
        "{moved_down}"
    );

    // Selecting an OS thread clears the async task selection and restores OS `bt`.
    let switched = ferros.send("thread 0");
    assert!(switched.starts_with("selected thread 0 "), "{switched:?}");
    assert_eq!(ferros.send("task"), "no async task is selected\n");
    assert!(ferros.send("bt").starts_with("#0 0x"));
}

/// Issue #1083: `tasks` lists live Tokio tasks with ID, state, and current await point;
/// `bt --async` shows the logical async call chain while `bt` stays the OS backtrace;
/// `task <id>` selects a task so `bt`, `frame`/`up`/`down`, `locals`, and `print` inspect
/// its await frames and suspension-point locals; `thread 0` returns to OS thread inspection.
#[test]
fn async_tasks_task_selection_and_bt_async_on_tokio()
{
    const FIXTURE: &str = "ferros_fixture_async_tokio";
    run(|t| {
        let fixture = fixture!("async_tokio");
        let task_running = fixture.marker_line("task_running");
        let leaf_line = fixture.marker_line("leaf_await");
        let outer_line = fixture.marker_line("outer_await");
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture, &["multi"]);

        let reply = ferros.send(&format!("break {}:{task_running}", fixture.source_path().display()));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at 0x"), "{reply:?}");

        // `tasks` lists all 5 live tasks with ID, state, and current await point.
        let list = ferros.send("tasks");
        let task_lines: Vec<&str> = list.lines().collect();
        assert_eq!(task_lines.len(), 5, "expected 5 Tokio tasks:\n{list}");
        let parked_line = task_lines
            .iter()
            .copied()
            .find(|line| line.contains(" idle ") && line.contains(&format!("{FIXTURE}::parked_leaf")))
            .unwrap_or_else(|| panic!("expected idle parked_leaf task with await point:\n{list}"));
        assert!(
            parked_line.contains(&format!("main.rs:{leaf_line}")),
            "expected leaf await line {leaf_line} in:\n{parked_line}"
        );
        let running_line = task_lines
            .iter()
            .copied()
            .find(|line| line.contains(" running ") && line.contains(&format!("{FIXTURE}::running_task")))
            .unwrap_or_else(|| panic!("expected running task:\n{list}"));
        assert!(
            running_line.contains("(thread "),
            "expected polling thread in:\n{running_line}"
        );

        let parked_id: u64 = parked_line
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse().ok())
            .unwrap_or_else(|| panic!("failed to parse task id from {parked_line:?}"));

        // `bt` remains the OS thread backtrace when no async task is selected.
        let os_bt = ferros.send("bt");
        assert!(os_bt.starts_with("#0 0x"), "expected OS frames with PCs:\n{os_bt}");
        assert!(os_bt.contains(&format!("{FIXTURE}::task_running")), "{os_bt}");

        // `bt --async` without an argument shows the running task's logical async call chain.
        let running_async_bt = ferros.send("bt --async");
        assert!(
            running_async_bt.contains(&format!("{FIXTURE}::running_task")),
            "{running_async_bt}"
        );
        assert!(!running_async_bt.starts_with("#0 0x"), "{running_async_bt}");
        // Issue #1236: the task is mid first poll, so it reads running, not unresumed.
        assert!(
            running_async_bt.contains(&format!("#0 in {FIXTURE}::running_task [running]")),
            "{running_async_bt}"
        );
        assert!(!running_async_bt.contains("[unresumed]"), "{running_async_bt}");

        // `bt --async <id>` shows the named parked task's 2-frame await chain without selecting it.
        let parked_async_bt = ferros.send(&format!("bt --async {parked_id}"));
        assert!(
            parked_async_bt.contains(&format!("#0 in {FIXTURE}::parked_leaf"))
                && parked_async_bt.contains(&format!("main.rs:{leaf_line}"))
                && parked_async_bt.contains("[suspended #0]"),
            "{parked_async_bt}"
        );
        assert!(
            parked_async_bt.contains(&format!("#1 in {FIXTURE}::parked_outer"))
                && parked_async_bt.contains(&format!("main.rs:{outer_line}")),
            "{parked_async_bt}"
        );
        assert!(ferros.send("bt").starts_with("#0 0x"));

        inspect_selected_parked_task(&mut ferros, FIXTURE, parked_id);

        let _ = ferros.send("kill");
        let _ = ferros.finish();
    });
}

/// Issue #1140: `ferros config path` resolves the file from `XDG_CONFIG_HOME` (else `HOME`),
/// `init` writes a file `check` accepts and refuses to overwrite it, and `check` names each
/// bad key and exits non-zero. Launches no fixture, so it does not need the harness.
#[test]
fn config_path_init_and_check_use_the_environment()
{
    let dir = std::env::temp_dir().join(format!("ferros-config-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("ferros/config.toml");
    let run = |args: &[&str], xdg: Option<&std::path::Path>, home: &std::path::Path| {
        let mut command = transcript::ferros_command();
        command.args(args).env("HOME", home).env_remove("XDG_CONFIG_HOME");
        if let Some(xdg) = xdg {
            command.env("XDG_CONFIG_HOME", xdg);
        }
        command.output().expect("run ferros config")
    };

    let output = run(&["config", "path"], Some(&dir), std::path::Path::new("/nonexistent-home"));
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{}\n", file.display()));
    let output = run(&["config", "path"], None, &dir);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{}\n", dir.join(".config/ferros/config.toml").display())
    );

    let output = run(&["config", "init"], Some(&dir), &dir);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let output = run(&["config", "check"], Some(&dir), &dir);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let output = run(&["config", "init"], Some(&dir), &dir);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--force"));

    std::fs::write(&file, "[session]\nstep_filter = \"all\"\n").expect("write config");
    let output = run(&["config", "check"], Some(&dir), &dir);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("  session.step_filter: unknown value 'all'"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Issue #1272: `continue --show` in the text REPL prints the bundle under the stop:
/// the line's operands, the program's own frames with the rest counted, and the locals.
#[test]
fn continue_show_prints_the_bundle_under_the_stop()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let line = fixture.marker_line("vec_loop_hit");
        let tag = t.tag();
        let out = transcript::launch_batch_with(
            &tag,
            &fixture,
            &[],
            &["vec-invariant"],
            &[
                &format!("break token_budget/main.rs:{line}"),
                "continue --show operands,locals,bt:1",
                "continue",
            ],
            None,
        );
        assert!(out.status.success(), "{out:?}");
        let text = &out.stdout;
        let bundle = text
            .split("(ferros) continue --show operands,locals,bt:1\n")
            .nth(1)
            .and_then(|rest| rest.split("(ferros) continue\n").next())
            .unwrap_or_else(|| panic!("no bundle: {text}"));
        assert!(
            bundle.contains("\noperands:\n  idx: usize = 0\n  running_sum: i64 = 5\n"),
            "{bundle}"
        );
        assert!(bundle.contains("\nframes:\n  #0 "), "{bundle}");
        assert!(bundle.contains("run_vec_invariant at "), "{bundle}");
        assert!(bundle.contains("  hidden: "), "{bundle}");
        assert!(bundle.contains("\nlocals:\n  items: "), "{bundle}");
        // A plain `continue` prints the stop alone.
        let plain = text.split("(ferros) continue\n").nth(1).expect("plain continue");
        assert!(!plain.contains("locals:"), "{plain}");
    });
}

/// The REPL and `--json` report a replaced program once, and say why a protected one ended
/// (#1394).
#[test]
fn a_replaced_program_is_reported_once_in_text_and_json()
{
    run(|t| {
        let fixture = fixture!("exec_program");
        let new = fixture!("exit_code").path().display().to_string();
        let ferros = |mode: &str, program: &str| {
            let output = transcript::ferros_command()
                .args(["launch", mode])
                .args(["-c", "continue"].repeat(2))
                .arg(fixture.path())
                .args(["--", "exec", program])
                .arg(t.tag().as_str())
                .stdin(Stdio::null())
                .output()
                .expect("run ferros launch");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };

        let text = ferros("--no-tui", &new);
        assert_eq!(text.matches("stopped: ").count(), 1, "{text}");
        assert!(text.contains(&format!("stopped: exec: new program {new} (thread ")), "{text}");
        assert!(text.contains("process exited with status 7"), "{text}");

        let json = ferros("--json", &new);
        let stops: Vec<serde_json::Value> = json
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .filter(|message: &serde_json::Value| message["type"] == "stop")
            .collect();
        let [exec, exited] = &stops[..] else {
            panic!("expected two stops:\n{json}");
        };
        assert_eq!(exec["data"]["reason"], "exec", "{exec}");
        assert_eq!(exec["data"]["terminal"], false, "{exec}");
        assert_eq!(exec["data"]["detail"], new, "{exec}");
        assert!(exec["data"]["pc"].is_string(), "{exec}");
        assert_eq!(exited["data"]["exit_code"], 7, "{exited}");

        let text = ferros("--no-tui", "/usr/bin/true");
        if !ferros_tests::host_policy::host_enforces_debugging_restrictions() {
            // Nothing is protected on this host: it is followed like any other program.
            assert!(text.contains("stopped: exec: new program /usr/bin/true (thread "), "{text}");
            assert!(text.contains("process exited with status 0"), "{text}");
            return;
        }
        assert!(
            text.contains(
                "process killed by signal 5 (SIGTRAP): it replaced itself with /usr/bin/true (exec), which macOS protects"
            ),
            "{text}"
        );
    });
}

/// `ferros clean` removes the log of a session that ended and keeps, and names, the log of one
/// that still runs, whichever way that log got into `~/.ferros` (#1442).
#[test]
fn clean_keeps_the_log_of_a_running_session()
{
    run(|t| {
        let home = scratch::create_dir("ferros-clean-home");
        t.remove_on_cleanup(home.clone());
        let logs = home.join(".ferros");
        let ferros = |args: &[&str]| {
            let mut command = transcript::ferros_command();
            command
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("XDG_CACHE_HOME", home.join("cache"))
                .env("FERROS_RESIGN_DIR", home.join("resign"))
                .env_remove("FERROS_LOG_FILE")
                .env_remove("FERROS_HISTORY")
                .args(args)
                .stdin(Stdio::null());
            command
        };
        let clean = |args: &[&str]| {
            let output = ferros(&[&["clean"], args].concat()).output().expect("run ferros clean");
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).expect("utf-8 output")
        };
        // Waits for requests until its stdin closes; its first line means the log is open.
        let start = |flags: &[&str]| {
            let tag = t.tag();
            let fixture = fixture!("hello");
            let mut child = ferros(flags)
                .args(["launch", "--json"])
                .arg(fixture.path())
                .args(["--", tag.as_str()])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("start ferros");
            let mut stdout = std::io::BufReader::new(child.stdout.take().expect("piped stdout"));
            let mut line = String::new();
            std::io::BufRead::read_line(&mut stdout, &mut line).expect("the launched event");
            assert!(line.contains("launched"), "{line}");
            (child, stdout, tag)
        };

        let explicit = logs.join("mine.log");
        let mut sessions = vec![start(&[]), start(&["--log-file", explicit.to_str().expect("utf-8 path")])];
        let dated = std::fs::read_dir(&logs)
            .expect("the log directory")
            .map(|entry| entry.expect("log entry").path())
            .find(|path| {
                path.to_string_lossy()
                    .ends_with(&format!("-ferros-{}.log", sessions[0].0.id()))
            })
            .expect("the session's dated log");
        let ended = logs.join("2026-01-02-ferros-1.log");
        std::fs::write(&ended, "ended").expect("write an old log");

        for args in [&["--dry-run"][..], &[]] {
            let text = clean(args);
            for log in [&dated, &explicit] {
                let name = log.file_name().and_then(|name| name.to_str()).expect("log name");
                assert!(
                    text.contains(&format!("Kept ~/.ferros/{name}: a running session uses it\n")),
                    "{text}"
                );
                assert!(log.exists(), "{text}");
            }
            assert_eq!(ended.exists(), !args.is_empty(), "{text}");
        }

        for (child, _, _) in &mut sessions {
            drop(child.stdin.take());
            assert!(child.wait().expect("wait for ferros").success());
        }
        let text = clean(&[]);
        assert!(!text.contains("a running session"), "{text}");
        assert!(!logs.exists(), "{text}");
    });
}

/// An empty `XDG_CACHE_HOME` counts as unset: the cache goes to `HOME`, not to the directory
/// ferros runs in (#1442).
#[test]
fn an_empty_cache_variable_keeps_the_cache_out_of_the_working_directory()
{
    run(|t| {
        let scratch = TempDir::new("cache");
        let (project, home) = (scratch.0.join("project"), scratch.0.join("home"));
        std::fs::create_dir(&project).expect("project directory");
        std::fs::create_dir(&home).expect("home directory");
        // Away from its dSYM, so ferros looks in the cache and then runs `dsymutil`.
        let executable = scratch.0.join("program");
        std::fs::copy(fixture!("hello").path(), &executable).expect("copy executable");
        let tag = t.tag();
        let output = transcript::ferros_command()
            .current_dir(&project)
            .env("XDG_CACHE_HOME", "")
            .env("HOME", &home)
            .args(["launch", "-c", "break main"])
            .arg(&executable)
            .args(["--", tag.as_str()])
            .stdin(Stdio::null())
            .output()
            .expect("run ferros launch");
        assert!(home.join(".cache/ferros/debuginfo").is_dir(), "{output:?}");
        assert_eq!(std::fs::read_dir(&project).expect("project").count(), 0, "{output:?}");
    });
}

/// `ferros clean` keeps the directory a running session's `dsymutil` writes to, and removes one
/// that a killed session left (#1442).
#[test]
fn clean_keeps_the_work_directory_of_a_running_dsymutil()
{
    run(|t| {
        let scratch = TempDir::new("cache");
        let executable = scratch.0.join("program");
        std::fs::copy(fixture!("hello").path(), &executable).expect("copy executable");
        // Runs until the test creates `release`, then fails.
        let (started, release) = (scratch.0.join("started"), scratch.0.join("release"));
        let tools = scratch.0.join("bin");
        std::fs::create_dir(&tools).expect("tool directory");
        let tool = tools.join("dsymutil");
        let script = format!(
            "#!/bin/sh\n: > '{}'\nwhile [ ! -e '{}' ]; do /bin/sleep 0.02; done\nexit 1\n",
            started.display(),
            release.display()
        );
        std::fs::write(&tool, script).expect("tool script");
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("executable script");
        let cache = scratch.0.join("cache/ferros/debuginfo");
        let left_behind = cache.join(".build-1-0");
        std::fs::create_dir_all(&left_behind).expect("a killed session's directory");

        let ferros = || {
            let mut command = transcript::ferros_command();
            command
                .env("HOME", &scratch.0)
                .env("XDG_CONFIG_HOME", scratch.0.join("config"))
                .env("XDG_CACHE_HOME", scratch.0.join("cache"))
                .env("FERROS_RESIGN_DIR", scratch.0.join("resign"))
                .env("PATH", &tools)
                .env_remove("FERROS_HISTORY")
                .stdin(Stdio::null())
                .stdout(Stdio::piped());
            command
        };
        let tag = t.tag();
        let session = ferros()
            .args(["launch", "-c", "break main"])
            .arg(&executable)
            .args(["--", tag.as_str()])
            .spawn()
            .expect("start ferros");
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !started.exists() {
            assert!(std::time::Instant::now() < deadline, "ferros did not run dsymutil");
            std::thread::sleep(Duration::from_millis(5));
        }

        let output = ferros().arg("clean").output().expect("run ferros clean");
        let text = String::from_utf8_lossy(&output.stdout);
        let builds: Vec<_> = std::fs::read_dir(&cache)
            .expect("the cache stays")
            .map(|entry| entry.expect("cache entry").path())
            .collect();
        std::fs::write(&release, "").expect("release dsymutil");
        let _ = session.wait_with_output().expect("wait for ferros");
        assert!(output.status.success(), "{output:?}");
        let [build] = builds.as_slice() else {
            panic!("only the running tool's directory stays: {builds:?}\n{text}");
        };
        assert_ne!(build, &left_behind);
        let name = build.file_name().and_then(|name| name.to_str()).expect("directory name");
        assert!(
            text.contains(&format!("Kept ~/cache/ferros/debuginfo/{name}: a running session uses it\n")),
            "{text}"
        );
    });
}

/// Issue #1397: the REPL notes under a stop that its source changed after the build. A
/// program rebuilt while it runs is still compared with the build that runs.
#[test]
fn a_stop_in_an_edited_source_says_so()
{
    run(|t| {
        let built = StaleSource::build(t);
        let tag = t.tag();
        let mut repl = Interactive::launch(&tag, &built.fixture, &[]);
        repl.send(&format!("break {}", built.location("plugin.rs", "in_plugin")));
        repl.send(&format!("break {}", built.location("main.rs", "in_main")));
        let fresh = repl.send("continue");
        assert!(fresh.contains("plugin_add") && !fresh.contains("note:"), "{fresh}");

        built.edit("main.rs", "app");
        std::fs::File::open(built.path("app"))
            .and_then(|file| file.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)))
            .expect("a rebuild");
        let edited = repl.send("continue");
        let note = format!("note: {}\n", built.notice("main.rs", "app"));
        assert!(edited.contains(&note), "{edited}");
        let (status, _) = repl.finish();
        assert!(status.success(), "status {status}");
    });
}

/// Issue #1401: a crash says in words what went wrong. The bad address and the address of the
/// code are told apart, the source line is the program's own, and the signal has its name.
#[test]
fn a_crash_is_described_in_words()
{
    run(|t| {
        let crash = |fixture: &Fixture, mode: &str| {
            transcript::launch_batch(&t.tag(), fixture, &[mode], &["continue", "kill"]).stdout
        };
        let soft_faults = fixture!("soft_faults");
        let text = crash(&soft_faults, "--write-low");
        let line = soft_faults.marker_line("write_low");
        assert!(
            text.contains(
                "stopped: memory access fault: cannot access address 0x8, where there is no memory, from the code at 0x"
            ),
            "{text}"
        );
        assert!(text.contains(&format!("soft_faults.c:{line}\n")), "{text}");
        assert!(text.contains("usually stops here again\n"), "{text}");
        assert!(text.contains("process killed by signal 9 (SIGKILL)\n"), "{text}");

        let text = crash(&soft_faults, "--jump-null");
        let jump = "the program tried to run code at address 0x0, where there is no memory (thread ";
        assert!(text.contains(jump), "{text}");
        let text = crash(&soft_faults, "--write-read-only");
        assert!(text.contains(" does not allow this access, from the code at 0x"), "{text}");
        let text = crash(&soft_faults, "--misaligned");
        assert!(
            text.contains(" is not aligned as this instruction needs, from the code at 0x"),
            "{text}"
        );
        let text = crash(&soft_faults, "--undefined-instruction");
        assert!(text.contains("stopped: illegal instruction in the code at 0x"), "{text}");

        let crashes = fixture!("crashes");
        for mode in ["--overflow", "--overflow-thread"] {
            let text = crash(&crashes, mode);
            assert!(
                text.contains("stopped: stack overflow: the thread used all of its stack"),
                "{text}"
            );
            assert!(text.contains("\n  ferros_fixture_crashes::recurse at "), "{text}");
            assert!(!text.contains("memory access fault"), "{text}");
        }
        let text = crash(&crashes, "--abort");
        assert!(text.contains("stopped: signal 6 (SIGABRT) (thread "), "{text}");
    });
}
