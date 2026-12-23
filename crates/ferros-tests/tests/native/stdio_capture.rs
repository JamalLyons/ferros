//! Capture of a launched program's stdout and stderr (issue #453): the controller
//! publishes them as `ControllerEvent::Output`, settled before `Stopped` and drained
//! before `Exited`, and
//! `ferros launch --capture-output` keeps them off ferros's stdout.
#![cfg(target_os = "macos")]

use std::io::Read;
use std::process::Command;
use std::time::Duration;

use ferros_controller::{
    CaptureEndpoints, Controller, ControllerEvent, ControllerOptions, OutputStream, ResumeMode, StdioCapture, Target,
};
use ferros_core::backend::StdioSpec;
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent};
use ferros_macos::PipeCapture;
use ferros_tests::transcript::{self, normalize};
use ferros_tests::{fixture, harness};

/// Long enough for any event here; a hang fails instead of blocking.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Bytes of `x` the fixture writes right before it exits (`TAIL_BYTES` there).
const TAIL_BYTES: usize = 200_000;

/// A reader that reads at most [`SLOW_READ`] bytes at a time and sleeps
/// [`SLOW_PAUSE`] before each read, so bytes are still in the pipe when the program
/// exits.
struct Slow(Box<dyn Read + Send>);

/// Most bytes one [`Slow`] read returns.
const SLOW_READ: usize = 4096;

/// Pause before each [`Slow`] read. A full pipe (64 KiB) then takes about 160 ms to
/// drain on an idle machine.
const SLOW_PAUSE: Duration = Duration::from_millis(10);

/// Options for a controller with [`Slow`] readers: the drain and settle bound is
/// [`TIMEOUT`], not the default one second. Under full-suite load the throttled readers
/// can take longer than a second to empty a full pipe (issue #1009: 192,512 of 200,001
/// bytes arrived before `Stopped`, the rest after the one-second settle gave up). These
/// tests check the order, not the speed; a settle that never ends still fails, as no
/// stop within [`TIMEOUT`].
fn slow_options() -> ControllerOptions
{
    ControllerOptions::default().output_drain_timeout(TIMEOUT)
}

impl Read for Slow
{
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
    {
        std::thread::sleep(SLOW_PAUSE);
        let len = buffer.len().min(SLOW_READ);
        self.0.read(&mut buffer[..len])
    }
}

/// [`PipeCapture`] with [`Slow`] readers.
struct SlowCapture(PipeCapture);

impl StdioCapture for SlowCapture
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        let mut endpoints = self.0.open()?;
        endpoints.stdout.reader = Box::new(Slow(endpoints.stdout.reader));
        endpoints.stderr.reader = Box::new(Slow(endpoints.stderr.reader));
        Ok(endpoints)
    }
}

/// Text collected from `Output` events, per stream.
#[derive(Default)]
struct Collected
{
    stdout: String,
    stderr: String,
}

impl Collected
{
    /// Read events until the first `Stopped` or `Exited`, collecting output; return it.
    fn until_stop(&mut self, controller: &Controller) -> ControllerEvent
    {
        loop {
            match controller.next_event(Some(TIMEOUT)).expect("controller alive") {
                Some(ControllerEvent::Output(output)) => match output.stream {
                    OutputStream::Stdout => self.stdout.push_str(&output.text),
                    OutputStream::Stderr => self.stderr.push_str(&output.text),
                },
                Some(ControllerEvent::Continued { .. }) => {}
                Some(event) => return event,
                None => panic!("no stop within {TIMEOUT:?}"),
            }
        }
    }
}

/// A capturing controller publishes the fixture's stdout and stderr as output events with
/// the right stream and text, and the last bytes, written just before `exit`, arrive
/// before `Exited`. Nothing follows `Exited`. The readers are throttled ([`Slow`]), so
/// the pipe still holds the tail when the exit is seen: without the drain, `Exited` would
/// come first.
#[test]
fn output_events_carry_both_streams_and_precede_the_exit()
{
    harness::run(|t| {
        let fixture = fixture!("stdio_streams");
        // Every process carrying the tag is killed when the test ends or fails.
        let tag = t.tag();
        let controller = Controller::spawn_capturing(
            ferros_macos::new_session().expect("session"),
            slow_options(),
            Box::new(SlowCapture(PipeCapture::new())),
        )
        .expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "stdio_streams.rs".into(),
                line: fixture.marker_line("after_first_lines"),
            })
            .expect("breakpoint");

        let mut collected = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume");
        let stop = collected.until_stop(&controller);
        assert!(
            matches!(stop, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
            "{stop:?}"
        );

        controller.resume(ResumeMode::Continue).expect("resume to exit");
        let exit = collected.until_stop(&controller);
        assert!(
            matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 3 })),
            "{exit:?}"
        );

        let expected_stdout = format!("out: first line\n{}\nout: last line\n", "x".repeat(TAIL_BYTES));
        assert!(
            collected.stdout == expected_stdout,
            "stdout before Exited: {} bytes, ends {:?}",
            collected.stdout.len(),
            &collected.stdout[collected.stdout.len().saturating_sub(40)..]
        );
        assert_eq!(collected.stderr, "err: first line\nerr: last line\n");

        let late = controller
            .next_event(Some(Duration::from_millis(200)))
            .expect("controller alive");
        assert!(late.is_none(), "an event after Exited: {late:?}");
    });
}

/// Bytes of `y` the `stdio_burst` fixture writes before its marker (`BURST_BYTES` there).
const BURST_BYTES: usize = 200_000;

/// Everything the program wrote before a breakpoint is published before `Stopped`, and
/// nothing of it after. The burst is larger than the pipe buffer and the readers are throttled
/// ([`Slow`]), so when the breakpoint is hit the pipe still holds most of a buffer: only
/// the settle before `Stopped` makes it arrive first.
#[test]
fn output_written_before_a_stop_precedes_stopped()
{
    harness::run(|t| {
        let fixture = fixture!("stdio_burst");
        let tag = t.tag();
        let controller = Controller::spawn_capturing(
            ferros_macos::new_session().expect("session"),
            slow_options(),
            Box::new(SlowCapture(PipeCapture::new())),
        )
        .expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "stdio_burst.rs".into(),
                line: fixture.marker_line("after_burst"),
            })
            .expect("breakpoint");

        let mut before = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume");
        let stop = before.until_stop(&controller);
        assert!(
            matches!(stop, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
            "{stop:?}"
        );
        let expected = format!("{}\n", "y".repeat(BURST_BYTES));
        assert!(
            before.stdout == expected,
            "stdout before Stopped: {} of {} bytes",
            before.stdout.len(),
            expected.len()
        );
        assert_eq!(before.stderr, "err: before the stop\n");

        let mut after = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume to exit");
        let exit = after.until_stop(&controller);
        assert!(
            matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
            "{exit:?}"
        );
        assert_eq!(after.stdout, "out: after the stop\n");
        assert_eq!(after.stderr, "");
    });
}

/// A relaunch gets fresh capture endpoints: the second process's output is captured too.
#[test]
fn a_relaunched_program_is_captured_again()
{
    harness::run(|t| {
        let fixture = fixture!("stdio_streams");
        let tag = t.tag();
        let controller = Controller::spawn_capturing(
            ferros_macos::new_session().expect("session"),
            ControllerOptions::default(),
            Box::new(PipeCapture::new()),
        )
        .expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        for run in 0..2 {
            if run > 0 {
                controller.relaunch().expect("relaunch");
            }
            let mut collected = Collected::default();
            controller.resume(ResumeMode::Continue).expect("resume");
            let exit = collected.until_stop(&controller);
            assert!(
                matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 3 })),
                "run {run}: {exit:?}"
            );
            assert!(collected.stdout.starts_with("out: first line\n"), "run {run}");
            assert!(collected.stdout.ends_with("\nout: last line\n"), "run {run}");
            assert_eq!(collected.stderr, "err: first line\nerr: last line\n", "run {run}");
        }
    });
}

/// `ferros launch --capture-output`: the program's output never reaches ferros's stdout,
/// which holds only ferros's lines; it is printed on ferros's stderr, all of it before
/// ferros reports the exit.
#[test]
fn capture_output_keeps_program_output_off_ferros_stdout()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch_with(
            &tag,
            &fixture!("stdio_streams"),
            &["--capture-output"],
            &[],
            &["continue"],
            None,
        );
        assert!(run.status.success(), "status {}: {}", run.status, run.stderr);
        let stdout = normalize(&run.stdout);
        assert!(
            stdout == "launched process <pid>\n(ferros) continue\nprocess exited with status 3\n",
            "program output on ferros's stdout ({} bytes), starts {:?}",
            stdout.len(),
            &stdout[..stdout.len().min(120)]
        );
        for line in "out: first line\nerr: first line\nout: last line\nerr: last line\n".lines() {
            assert!(run.stderr.contains(&format!("{line}\n")), "{line:?} missing from stderr");
        }
        // Both program streams reach ferros's stderr from separate readers, so a stderr
        // line can fall between two chunks of the tail: count its bytes, not one run.
        let tail = run.stderr.bytes().filter(|&byte| byte == b'x').count();
        assert_eq!(tail, TAIL_BYTES, "the tail is incomplete on stderr");
        assert_eq!(harness::tagged_pids(tag.as_str()), Vec::<u32>::new());
    });
}

/// Without `--capture-output` the program shares ferros's streams, as before.
#[test]
fn without_capture_output_the_program_shares_ferros_streams()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture!("stdio_streams"), &[], &["continue"]);
        assert!(run.status.success(), "status {}: {}", run.status, run.stderr);
        assert!(run.stdout.contains("out: first line\n"));
        assert!(run.stdout.ends_with("\nout: last line\nprocess exited with status 3\n"));
        assert_eq!(run.stderr, "err: first line\nerr: last line\n");
    });
}

/// `--capture-output` and `--terminal` are refused together: a program that owns the
/// terminal writes to it directly, so nothing would be captured. Clap rejects the
/// arguments before any launch, so no fixture process starts and the harness is not
/// needed.
#[test]
fn capture_output_conflicts_with_terminal()
{
    let output = transcript::ferros_command()
        .arg("launch")
        .arg("--capture-output")
        .arg("--terminal")
        .arg("--")
        .arg(fixture!("stdio_streams").path())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run ferros");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

/// A captured stream's probe blocks while idle (no timer) and wakes on data and on EOF.
/// The wakeup counter proves no timer: `poll` returns at most once over ~100 ms idle,
/// where a 10 ms poll slice would return about ten times.
///
/// This test launches no fixture and skips `harness::run`: it exercises only the capture
/// pipes and their probe, writing to the program end itself.
#[test]
fn probe_blocks_while_idle_and_wakes_on_data_and_eof()
{
    use std::io::Write as _;
    use std::sync::{Arc, mpsc};

    /// Idle time each wait is watched for.
    const IDLE: Duration = Duration::from_millis(100);

    let mut capture = PipeCapture::new();
    let wakeups = capture.wakeups();
    let mut endpoints = capture.open().expect("open");
    let StdioSpec::Descriptor(fd) = endpoints.stdout.spec else {
        panic!("a descriptor spec: {:?}", endpoints.stdout.spec);
    };
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/dev/fd/{fd}"))
        .expect("writer");
    let probe: Arc<dyn ferros_controller::StreamProbe> = Arc::from(endpoints.stdout.probe.take().expect("probe"));
    assert_eq!(probe.unread().expect("unread"), 0);

    // Waiting on an idle stream stays blocked past the old 10 ms poll slice.
    let (tx, rx) = mpsc::channel();
    let probe_thread = Arc::clone(&probe);
    let waiter = std::thread::spawn(move || {
        let result = probe_thread.wait_readable();
        let _ = tx.send(result);
    });
    assert!(
        matches!(rx.recv_timeout(IDLE), Err(mpsc::RecvTimeoutError::Timeout)),
        "wait_readable returned while stream was idle"
    );
    assert!(wakeups.count() <= 1, "{} poll wakeups while idle", wakeups.count());

    // Writing wakes the probe and reports unread bytes.
    writer.write_all(b"x").expect("write");
    rx.recv_timeout(TIMEOUT).expect("wake on data").expect("wait_readable");
    waiter.join().expect("join");
    assert_eq!(probe.unread().expect("unread after write"), 1);

    let mut byte = [0_u8; 1];
    endpoints.stdout.reader.read_exact(&mut byte).expect("read");
    assert_eq!(byte, *b"x");
    assert_eq!(probe.unread().expect("unread after read"), 0);

    // Waiting on an idle stream again stays blocked until all writers close (EOF).
    let (tx, rx) = mpsc::channel();
    let probe_thread = Arc::clone(&probe);
    let waiter = std::thread::spawn(move || {
        let result = probe_thread.wait_readable();
        let _ = tx.send(result);
    });
    let before = wakeups.count();
    assert!(
        matches!(rx.recv_timeout(IDLE), Err(mpsc::RecvTimeoutError::Timeout)),
        "wait_readable returned before EOF"
    );
    assert!(
        wakeups.count() - before <= 1,
        "{} poll wakeups while idle",
        wakeups.count() - before
    );
    drop(writer);
    drop(endpoints.launch_guard);
    rx.recv_timeout(TIMEOUT).expect("wake on EOF").expect("wait_readable");
    waiter.join().expect("join");
}

/// A launch passes the program only stdin, stdout and stderr: a debugger descriptor that
/// is not close-on-exec (as a `std::io::pipe` end is on macOS until its second, separate
/// `fcntl`, which another thread's launch can race) does not reach the program. Here the
/// test clears close-on-exec on a pipe's write end, launches, stops the program at a
/// breakpoint so it is alive, and drops its own write end: the reader sees end of file
/// only if the program did not inherit a copy.
#[test]
fn a_launched_program_inherits_no_debugger_descriptor()
{
    use std::os::fd::AsFd as _;
    use std::sync::mpsc;

    use nix::fcntl::{F_GETFD, F_SETFD, FdFlag, fcntl};

    harness::run(|t| {
        let fixture = fixture!("stdio_streams");
        let tag = t.tag();
        let (mut reader, writer) = std::io::pipe().expect("pipe");
        fcntl(writer.as_fd(), F_SETFD(FdFlag::empty())).expect("clear close-on-exec");
        assert_eq!(fcntl(writer.as_fd(), F_GETFD).expect("flags"), 0);

        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path())
                    .arg(tag.as_str())
                    .stdout(StdioSpec::Null)
                    .stderr(StdioSpec::Null),
            ))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "stdio_streams.rs".into(),
                line: fixture.marker_line("after_first_lines"),
            })
            .expect("breakpoint");
        controller.resume(ResumeMode::Continue).expect("resume");
        let stop = Collected::default().until_stop(&controller);
        assert!(
            matches!(stop, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
            "{stop:?}"
        );

        drop(writer);
        let (tx, rx) = mpsc::channel();
        let read_thread = std::thread::spawn(move || {
            let mut rest = Vec::new();
            let _ = tx.send(reader.read_to_end(&mut rest).map(|_| rest));
        });
        let eof = rx.recv_timeout(Duration::from_secs(2));
        // Kill the program first: it holds the leaked write end, if any.
        let _ = controller.kill();
        let rest = eof
            .expect("no end of file: the stopped program inherited the pipe's write end")
            .expect("read");
        assert!(rest.is_empty(), "{rest:?}");
        read_thread.join().expect("join");
    });
}

/// Detaching a captured launch leaves the program able to write: the debugger keeps the
/// read end of each pipe open (reading and discarding), so the program's next write does
/// not fail with `EPIPE`/`SIGPIPE` (quality pass 2026-12-04, finding 3). The fixture
/// prints a line every 10 ms; Rust ignores `SIGPIPE`, so a closed pipe makes `println!`
/// panic and the program exit, which a detached child leaves as a zombie.
#[test]
fn a_detached_captured_program_keeps_writing()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let backend = ferros_macos::MacOSBackend::new().expect("backend");
        let child = backend.child_cleanup();
        let controller = Controller::spawn_capturing(
            ferros_macos::session_with(backend),
            ControllerOptions::default(),
            Box::new(PipeCapture::new()),
        )
        .expect("spawn");
        let pid = controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).args([
                "3000",
                "--progress",
                tag.as_str(),
            ])))
            .expect("launch")
            .raw();
        controller.detach().expect("detach");

        // This wait is needed: nothing reports the lines the debugger discards. Dozens are
        // written in this time; the first after the reader closed would end the program.
        std::thread::sleep(Duration::from_millis(500));
        let state = harness::process_state(pid);
        assert!(
            !state.is_empty() && !state.starts_with('Z'),
            "the detached program died writing to its captured stdout (state {state:?})"
        );

        // The program is this test's child: collect it here, or the tag's cleanup waits its
        // whole settle window for a zombie to go away.
        let killed = Command::new("/bin/kill").args(["-9", &pid.to_string()]).status();
        assert!(killed.expect("run kill").success());
        assert!(child.reap().expect("collect the detached program"));
    });
}

/// On the macOS backend, `Duration::MAX` as the wait slice and the drain timeout means
/// "no limit": the backend's wait, the stop settle and the exit drain do not panic adding
/// it to now (quality pass 2026-12-04, finding 5).
#[test]
fn a_maximal_wait_slice_and_drain_timeout_run_a_captured_program_to_its_exit()
{
    harness::run(|t| {
        let fixture = fixture!("stdio_streams");
        let tag = t.tag();
        let controller = Controller::spawn_capturing(
            ferros_macos::new_session().expect("session"),
            ControllerOptions::new()
                .wait_slice(Duration::MAX)
                .output_drain_timeout(Duration::MAX),
            Box::new(PipeCapture::new()),
        )
        .expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "stdio_streams.rs".into(),
                line: fixture.marker_line("after_first_lines"),
            })
            .expect("breakpoint");

        let mut collected = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume");
        let stop = collected.until_stop(&controller);
        assert!(
            matches!(stop, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
            "{stop:?}"
        );
        assert_eq!(collected.stdout, "out: first line\n");

        controller.resume(ResumeMode::Continue).expect("resume to exit");
        let exit = collected.until_stop(&controller);
        assert!(
            matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 3 })),
            "{exit:?}"
        );
        assert!(collected.stdout.ends_with("\nout: last line\n"));
    });
}

/// With a small `max_queued_output_bytes` and nobody reading events, a real program's
/// burst overflows the queue: the oldest output is replaced by `OutputDropped` markers,
/// the newest bytes survive, every byte is either queued or counted as dropped, and the
/// `Stopped` event is kept (issue #619).
#[test]
fn a_burst_past_the_queue_bound_is_dropped_with_a_marker()
{
    /// Output text bytes the queue holds, beyond one event's overhead.
    const KEPT: usize = 4096;

    harness::run(|t| {
        let fixture = fixture!("stdio_burst");
        let tag = t.tag();
        let controller = Controller::spawn_capturing(
            ferros_macos::new_session().expect("session"),
            ControllerOptions::new().max_queued_output_bytes(ferros_controller::OUTPUT_EVENT_OVERHEAD + KEPT),
            Box::new(PipeCapture::new()),
        )
        .expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "stdio_burst.rs".into(),
                line: fixture.marker_line("after_burst"),
            })
            .expect("breakpoint");
        controller.resume(ResumeMode::Continue).expect("resume");

        // Read nothing until the program has stopped, so the burst piles up in the queue.
        let deadline = std::time::Instant::now() + TIMEOUT;
        while controller.status().expect("status").running {
            assert!(std::time::Instant::now() < deadline, "the program did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut queued = Vec::new();
        let mut markers = 0_u64;
        let mut marked = 0_u64;
        let mut stopped = false;
        for event in controller.drain_events() {
            match event {
                ControllerEvent::Output(output) => queued.push(output),
                ControllerEvent::OutputDropped { bytes } => {
                    assert!(!stopped, "a drop marker after Stopped");
                    markers += 1;
                    marked += bytes;
                }
                ControllerEvent::Stopped(StopEvent::Breakpoint { .. }) => stopped = true,
                ControllerEvent::Continued { .. } => {}
                other => panic!("unexpected event {other:?}"),
            }
        }
        assert!(stopped, "the Stopped event was dropped");
        assert!(markers > 0, "no OutputDropped marker");
        let dropped = controller.dropped_output_bytes();
        assert_eq!(marked, dropped, "markers count every dropped byte");

        let text_len: usize = queued.iter().map(|output| output.text.len()).sum();
        assert!(text_len <= KEPT, "queued {text_len} bytes of output past the bound");
        let total = BURST_BYTES + "\n".len() + "err: before the stop\n".len();
        assert_eq!(text_len as u64 + dropped, total as u64, "every byte queued or dropped");
        // The two streams are read on separate threads, so which chunk is newest varies;
        // whatever survives is real program output and the newest bytes are kept.
        assert!(text_len > 0, "the newest output was dropped too");
        for output in &queued {
            let expected = match output.stream {
                OutputStream::Stdout => output.text.bytes().all(|byte| byte == b'y' || byte == b'\n'),
                OutputStream::Stderr => "err: before the stop\n".ends_with(output.text.as_str()),
            };
            assert!(expected, "unexpected {:?} text {:?}", output.stream, output.text);
        }
    });
}
