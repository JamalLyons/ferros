//! A launched program on a pseudo-terminal of its own (issue #869): `PtyCapture` makes
//! the terminal the program's stdin, stdout and stderr, the
//! controller publishes what it writes as stdout output, and `Requester::write_input`
//! writes what it reads.
#![cfg(target_os = "macos")]

use std::io::Read;
use std::time::Duration;

use ferros_controller::{
    CaptureEndpoints, Controller, ControllerEvent, ControllerOptions, OutputStream, ResumeMode, StdioCapture, Target,
};
use ferros_core::error::DebuggerError;
use ferros_core::{BreakpointLocation, LaunchSpec, StopEvent};
use ferros_macos::{PipeCapture, PtyCapture};
use ferros_tests::{fixture, harness};

/// Long enough for any event here; a hang fails instead of blocking.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A reader that sleeps before each small read, so the terminal still holds output when
/// the program exits.
struct Slow(Box<dyn Read + Send>);

impl Read for Slow
{
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
    {
        std::thread::sleep(Duration::from_millis(20));
        let len = buffer.len().min(4);
        self.0.read(&mut buffer[..len])
    }
}

/// [`PtyCapture`] whose stdout reader is [`Slow`].
struct SlowPty(PtyCapture);

impl StdioCapture for SlowPty
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        let mut endpoints = self.0.open()?;
        endpoints.stdout.reader = Box::new(Slow(endpoints.stdout.reader));
        Ok(endpoints)
    }
}

/// Text collected from `Output` events, per stream, until the first `Stopped` or `Exited`.
#[derive(Default)]
struct Collected
{
    stdout: String,
    stderr: String,
}

impl Collected
{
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
                None => panic!("no stop within {TIMEOUT:?}; stdout so far {:?}", self.stdout),
            }
        }
    }
}

fn controller(capture: Box<dyn StdioCapture>) -> Controller
{
    Controller::spawn_capturing(
        ferros_macos::new_session().expect("session"),
        ControllerOptions::default(),
        capture,
    )
    .expect("spawn")
}

/// `read_line` reads the line written through the request while it runs, and what it
/// prints right before it exits arrives before `Exited` even though the reader is slow:
/// the debugger holds the terminal's program side until that output is read, so the
/// program's last close does not discard it. The terminal echoes the input and turns
/// `\n` into `\r\n`, as a terminal does.
#[test]
fn read_line_reads_a_line_written_through_the_request()
{
    harness::run(|t| {
        let fixture = fixture!("read_line");
        let tag = t.tag();
        let controller = controller(Box::new(SlowPty(PtyCapture::new())));
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        controller.resume(ResumeMode::Continue).expect("resume");
        let line = b"hello from the debugger\n";
        let written = controller.write_input(line).expect("write input");
        assert_eq!(written, line.len());

        let mut collected = Collected::default();
        let exit = collected.until_stop(&controller);
        assert!(
            matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
            "{exit:?}"
        );
        assert_eq!(
            collected.stdout,
            "hello from the debugger\r\nread: hello from the debugger\r\n"
        );
        assert_eq!(collected.stderr, "", "stderr shares the terminal, so it arrives as stdout");

        let error = controller.write_input(b"late\n").expect_err("the program ended");
        assert!(matches!(error, DebuggerError::InvalidArgument(_)), "{error:?}");
    });
}

/// Run `terminal_check` on a pty to its `checked` marker; return the controller and the
/// output published before that stop.
fn stopped_at_check(tag: &str) -> (Controller, String)
{
    let fixture = fixture!("terminal_check");
    let controller = controller(Box::new(PtyCapture::new()));
    controller
        .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag)))
        .expect("launch");
    controller
        .set_breakpoint(BreakpointLocation::Line {
            file: "terminal_check.rs".into(),
            line: fixture.marker_line("checked"),
        })
        .expect("breakpoint");
    let mut before = Collected::default();
    controller.resume(ResumeMode::Continue).expect("resume");
    let stop = before.until_stop(&controller);
    assert!(
        matches!(stop, ControllerEvent::Stopped(StopEvent::Breakpoint { .. })),
        "{stop:?}"
    );
    (controller, before.stdout)
}

/// The program's stdin, stdout and stderr are a terminal (`isatty` is true). What it
/// printed before a breakpoint arrives before `Stopped`, and input written while it is
/// stopped waits for it to read.
#[test]
fn the_terminal_is_the_programs_standard_streams()
{
    harness::run(|t| {
        let tag = t.tag();
        let (controller, before) = stopped_at_check(tag.as_str());
        assert_eq!(
            before,
            "stdin terminal: true\r\nstdout terminal: true\r\nstderr terminal: true\r\n"
        );

        assert_eq!(controller.write_input(b"bye\n").expect("write while stopped"), 4);
        let mut after = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume to exit");
        let exit = after.until_stop(&controller);
        assert!(
            matches!(exit, ControllerEvent::Exited(StopEvent::Exited { code: 0 })),
            "{exit:?}"
        );
        // The echo comes when the terminal takes the input, before the program reads it.
        assert!(after.stdout.starts_with("bye\r\n"), "{:?}", after.stdout);
        assert!(after.stdout.ends_with("\r\nread: bye\r\n"), "{:?}", after.stdout);
    });
}

/// The terminal is the program's controlling terminal (`/dev/tty` opens), so its signal
/// keys reach the program.
#[test]
#[ignore = "posix_spawn opens the pty before setsid, so it never becomes the controlling terminal; fixed by #978"]
fn the_terminal_is_the_programs_controlling_terminal()
{
    // Known broken until #978: see the ignore reason.
    harness::run(|t| {
        let tag = t.tag();
        let (controller, _) = stopped_at_check(tag.as_str());
        controller.write_input(b"\n").expect("the line it reads before exiting");
        let mut after = Collected::default();
        controller.resume(ResumeMode::Continue).expect("resume to exit");
        let exit = after.until_stop(&controller);
        assert!(matches!(exit, ControllerEvent::Exited(_)), "{exit:?}");
        assert!(after.stdout.contains("controlling terminal: true\r\n"), "{:?}", after.stdout);
    });
}

/// Without a terminal, there is nothing to write input to: pipe capture refuses the request
/// and the program's stdin stays as the launch spec says.
#[test]
fn input_needs_a_terminal()
{
    harness::run(|t| {
        let fixture = fixture!("read_line");
        let tag = t.tag();
        let controller = controller(Box::new(PipeCapture::new()));
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        let error = controller.write_input(b"hello\n").expect_err("no terminal");
        assert!(matches!(error, DebuggerError::InvalidArgument(_)), "{error:?}");
        controller.resume(ResumeMode::Continue).expect("resume");
        let mut collected = Collected::default();
        let exit = collected.until_stop(&controller);
        assert!(matches!(exit, ControllerEvent::Exited(_)), "{exit:?}");
        assert_eq!(collected.stdout, "read: <eof>\n");
    });
}
