//! The interactive (rustyline) REPL, driven through a pseudo-terminal (issue #96).
//!
//! `ferros` picks the line editor only when stdin is a terminal, so these tests start the
//! signed binary from `ferros_tests::transcript` on the slave side of a pty (as its
//! controlling terminal) and type into the master side. Every run gets a temporary `HOME`
//! and a `FERROS_HISTORY` inside it, so the user's `~/.ferros_history` and `~/.ferros`
//! logs are never touched.
//!
//! rustyline reads in raw mode with `ISIG` off: Ctrl-C (0x03) and Ctrl-D (0x04) typed at
//! the prompt arrive as keys, not as `SIGINT` or a tty end of file.
#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, thread};

use ferros_tests::harness::{self, Tag, TestContext};
use ferros_tests::transcript::{self, PROMPT};
use ferros_tests::{Fixture, fixture, scratch};
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};

/// How long one command may take to print what the test waits for.
const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// Ctrl-C and Ctrl-D as typed at a terminal.
const CTRL_C: &[u8] = b"\x03";
const CTRL_D: &[u8] = b"\x04";

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (the build can
/// outlast the harness deadline on a cold runner).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// A temporary directory standing in for `HOME`, removed on drop.
struct Scratch(PathBuf);

impl Scratch
{
    fn new() -> Self
    {
        let path = scratch::create_dir("ferros-repl-pty");
        Self(fs::canonicalize(&path).expect("canonical scratch HOME"))
    }

    fn home(&self) -> &Path
    {
        &self.0
    }

    /// The history file passed in `FERROS_HISTORY` (outside `HOME`'s default location).
    fn history(&self) -> PathBuf
    {
        self.0.join("history-override")
    }
}

impl Drop for Scratch
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Bytes read from the pty master so far, and whether the reader saw the end.
type Screen = Arc<(Mutex<(Vec<u8>, bool)>, Condvar)>;

/// `ferros launch --no-tui <fixture> -- <tag>` on a pseudo-terminal.
///
/// A background thread copies the master's output into a buffer; it is never joined, so a
/// read that does not end (a leaked writer on the slave) cannot hang the test: waits on
/// it are bounded. Dropping the value kills and reaps `ferros` if it is still running.
struct PtyFerros
{
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    screen: Screen,
    /// Kept open so the slave stays usable until the test is done with it; also asked for
    /// the terminal's foreground process group.
    master: Box<dyn MasterPty + Send>,
    /// Byte offset of the output already consumed by [`PtyFerros::expect`].
    cursor: usize,
}

impl PtyFerros
{
    /// Start `ferros` with `HOME` and `FERROS_HISTORY` inside `scratch` and wait for its
    /// first prompt.
    fn launch(tag: &Tag, fixture: &Fixture, scratch: &Scratch) -> Self
    {
        Self::launch_with(tag, fixture, scratch, &[], &[])
    }

    /// [`PtyFerros::launch`] with `ferros launch` `options` (before the program) and
    /// program `args` (before the tag).
    fn launch_with(tag: &Tag, fixture: &Fixture, scratch: &Scratch, options: &[&str], args: &[&str]) -> Self
    {
        Self::launch_under(&[], tag, fixture, scratch, options, args)
    }

    /// [`PtyFerros::launch_with`], with `ferros` started by `wrapper` (a program and its
    /// arguments, which ends by executing the rest of its command line).
    fn launch_under(
        wrapper: &[&str],
        tag: &Tag,
        fixture: &Fixture,
        scratch: &Scratch,
        options: &[&str],
        args: &[&str],
    ) -> Self
    {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 40,
                cols: 200,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pty");
        let mut command = match wrapper.split_first() {
            Some((program, wrapper_args)) => {
                let mut command = CommandBuilder::new(program);
                command.args(wrapper_args);
                command.arg(transcript::ferros_bin());
                command
            }
            None => CommandBuilder::new(transcript::ferros_bin()),
        };
        for (name, value) in transcript::isolation() {
            command.env(name, value);
        }
        // The line REPL; on a terminal the TUI is the default.
        command.arg("launch");
        command.arg("--no-tui");
        for option in options {
            command.arg(option);
        }
        command.arg(fixture.path());
        command.arg("--");
        for arg in args {
            command.arg(arg);
        }
        command.arg(tag.as_str());
        command.cwd(scratch.home());
        command.env("HOME", scratch.home());
        command.env("FERROS_LOG_FILE", scratch.home().join("ferros.log"));
        command.env("FERROS_HISTORY", scratch.history());
        // rustyline falls back to plain line reading on `dumb` and unknown terminals.
        command.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(command).expect("spawn ferros on the pty");
        // Only the child holds the slave now, so the master sees the end once it exits.
        drop(pair.slave);

        let screen: Screen = Arc::default();
        let mut reader = pair.master.try_clone_reader().expect("pty reader");
        let sink = Arc::clone(&screen);
        thread::spawn(move || {
            let mut chunk = vec![0u8; 4096];
            loop {
                let read = reader.read(&mut chunk).unwrap_or(0);
                let (lock, ready) = &*sink;
                let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if read == 0 {
                    state.1 = true;
                    ready.notify_all();
                    return;
                }
                state.0.extend_from_slice(&chunk[..read]);
                ready.notify_all();
            }
        });
        let writer = pair.master.take_writer().expect("pty writer");
        let mut ferros = Self {
            child,
            writer,
            screen,
            master: pair.master,
            cursor: 0,
        };
        ferros.expect("launched process ");
        ferros.expect(PROMPT);
        ferros
    }

    /// Everything read from the terminal so far.
    fn text(&self) -> String
    {
        let state = self.screen.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&state.0).into_owned()
    }

    /// Wait until `needle` appears after the cursor and move the cursor past it.
    fn expect(&mut self, needle: &str)
    {
        let deadline = Instant::now() + STEP_TIMEOUT;
        let (lock, ready) = &*self.screen;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(found) = state
                .0
                .get(self.cursor..)
                .and_then(|rest| rest.windows(needle.len()).position(|window| window == needle.as_bytes()))
            {
                self.cursor += found + needle.len();
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if state.1 || remaining.is_zero() {
                let text = String::from_utf8_lossy(&state.0).into_owned();
                drop(state);
                panic!("no {needle:?} on the terminal within {STEP_TIMEOUT:?}; terminal output:\n{text}");
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Type `bytes` as keys.
    fn type_keys(&mut self, bytes: &[u8])
    {
        self.writer
            .write_all(bytes)
            .and_then(|()| self.writer.flush())
            .unwrap_or_else(|err| panic!("write {bytes:?} to the pty: {err}"));
    }

    /// Type `line` and Enter.
    fn type_line(&mut self, line: &str)
    {
        self.type_keys(format!("{line}\r").as_bytes());
    }

    /// Whether `ferros` is still running.
    fn is_running(&mut self) -> bool
    {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// The pid of `ferros` on the pty.
    fn pid(&self) -> u32
    {
        self.child.process_id().expect("ferros pid")
    }

    /// Wait until the terminal's foreground process group is `group` (`tcgetpgrp`).
    fn wait_for_foreground(&self, group: u32)
    {
        let deadline = Instant::now() + STEP_TIMEOUT;
        let wanted = i32::try_from(group).expect("process group in range");
        loop {
            let current = self.master.process_group_leader();
            if current == Some(wanted) {
                return;
            }
            if Instant::now() >= deadline {
                let what = format!("the terminal foreground is {current:?}, not {group}");
                panic!("{what} after {STEP_TIMEOUT:?}; terminal output:\n{}", self.text());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait for `ferros` to exit, then for the end of its terminal output, and return its
    /// status. Output written just before the exit (an error, say) is in [`PtyFerros::text`]
    /// afterwards. The end comes once every process holding the slave is gone.
    fn wait_exit(&mut self) -> ExitStatus
    {
        let deadline = Instant::now() + STEP_TIMEOUT;
        let status = loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "ferros did not exit within {STEP_TIMEOUT:?}; terminal output:\n{}",
                self.text()
            );
            thread::sleep(Duration::from_millis(20));
        };
        let (lock, ready) = &*self.screen;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !state.1 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let text = String::from_utf8_lossy(&state.0).into_owned();
                drop(state);
                panic!(
                    "ferros exited with {status:?} but its terminal output did not end within {STEP_TIMEOUT:?}; terminal \
                     output:\n{text}"
                );
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
        status
    }
}

impl Drop for PtyFerros
{
    fn drop(&mut self)
    {
        if self.is_running() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Every process still carrying `tag` (the fixture and `ferros`).
fn tagged(tag: &Tag) -> Vec<u32>
{
    harness::tagged_pids(tag.as_str())
}

#[test]
fn continue_then_ctrl_d_ends_the_session()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch(&tag, &fixture!("hello"), &scratch);

        ferros.type_line("continue");
        ferros.expect("hello from ferros fixture");
        ferros.expect("process exited with status 0");
        ferros.expect(PROMPT);

        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// The interactive banner says the launched program is stopped at its entry point and
/// suggests `break main` then `continue` (#1138), and that suggestion works as typed.
#[test]
fn launch_banner_explains_the_entry_stop_and_its_suggestion_works()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch(&tag, &fixture!("hello"), &scratch);
        let text = ferros.text();
        let banner = text
            .lines()
            .skip_while(|line| !line.starts_with("launched process "))
            .nth(1)
            .unwrap_or_default()
            .trim_end()
            .to_owned();
        assert_eq!(
            banner, "The program is stopped at its entry point, before main. Try 'break main', then 'continue'.",
            "terminal output:\n{text}"
        );

        ferros.type_line("break main");
        ferros.expect("breakpoint 1 at ");
        ferros.type_line("continue");
        ferros.expect("stopped: breakpoint 1 at ");
        ferros.expect("ferros_fixture_hello::main at ");
        ferros.expect(PROMPT);

        end_with_ctrl_d(&mut ferros, &tag);
    });
}

#[test]
fn ctrl_c_at_the_prompt_discards_the_line_and_keeps_the_session()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch(&tag, &fixture!("hello"), &scratch);

        // A half-typed line, then Ctrl-C: the line is dropped and a fresh prompt appears.
        ferros.type_keys(b"bogus");
        ferros.expect("bogus");
        ferros.type_keys(CTRL_C);
        ferros.expect(PROMPT);
        // The commands below show it stays up; this catches an exit right after the prompt.
        assert!(ferros.is_running(), "ferros died on Ctrl-C:\n{}", ferros.text());

        // Ctrl-C on an empty line too.
        ferros.type_keys(CTRL_C);
        ferros.expect(PROMPT);

        ferros.type_line("help");
        ferros.expect("list the commands");
        ferros.expect(PROMPT);

        // The debuggee survived and still runs to completion.
        ferros.type_line("continue");
        ferros.expect("hello from ferros fixture");
        ferros.expect("process exited with status 0");
        ferros.expect(PROMPT);

        end_with_ctrl_d(&mut ferros, &tag);
        let text = ferros.text();
        assert!(!text.contains("unknown command 'bogus"), "the interrupted line ran:\n{text}");
    });
}

#[test]
fn history_goes_to_ferros_history_not_home()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let history = scratch.history();
        let default_history = scratch.home().join(".ferros_history");
        fs::write(&history, "earlier-command\n").expect("seed the history file");

        let mut ferros = PtyFerros::launch(&tag, &fixture!("hello"), &scratch);
        // Up-arrow recalls the seeded entry: the history was loaded from the override.
        ferros.type_keys(b"\x1b[A");
        ferros.expect("earlier-command");
        ferros.type_keys(CTRL_C);
        ferros.expect(PROMPT);

        ferros.type_line("status");
        ferros.expect("status: stopped");
        ferros.expect(PROMPT);
        end_with_ctrl_d(&mut ferros, &tag);

        let saved = fs::read_to_string(&history).expect("read the history file");
        let entries: Vec<&str> = saved.lines().filter(|line| !line.starts_with('#')).collect();
        assert!(
            entries.contains(&"earlier-command"),
            "history lost the seeded entry:\n{saved}"
        );
        assert!(entries.contains(&"status"), "history is missing `status`:\n{saved}");
        assert!(
            !default_history.exists(),
            "history was also written to {}",
            default_history.display()
        );
    });
}

/// Type Ctrl-D at the prompt and check that `ferros` exits 0, printed no error anywhere
/// in its terminal output (read to the end), and leaves nothing behind.
fn end_with_ctrl_d(ferros: &mut PtyFerros, tag: &Tag)
{
    ferros.type_keys(CTRL_D);
    let status = ferros.wait_exit();
    let text = ferros.text();
    assert!(status.success(), "ferros exited with {status:?}; terminal output:\n{text}");
    assert!(!text.contains("error:"), "ferros printed an error; terminal output:\n{text}");
    assert!(tagged(tag).is_empty(), "processes left running: {:?}", tagged(tag));
}

/// A launched program keeps inherited terminal stdin, but reads from its background
/// group stop with SIGTTIN. Ferros retains the foreground and can still read commands.
/// `stdin_file_wins_over_the_terminal` covers the supported way to supply program input.
#[test]
fn terminal_stdin_stops_the_background_program_with_sigttin()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch(&tag, &fixture!("read_line"), &scratch);

        ferros.type_line("continue");
        ferros.expect("stopped: signal 21 ");
        ferros.expect("relaunch with `--stdin FILE`");
        ferros.expect(PROMPT);
        assert!(!ferros.text().contains("read: "), "{}", ferros.text());
        ferros.type_line("status");
        ferros.expect("stopped: signal 21 ");
        ferros.expect(PROMPT);
        ferros.type_line("help");
        ferros.expect("list the commands");
        ferros.expect(PROMPT);
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// Runs its arguments with `SIGTTIN` ignored: Perl sets the disposition, then execs.
static IGNORE_SIGTTIN: [&str; 4] = [
    "/usr/bin/perl",
    "-e",
    "$SIG{TTIN} = 'IGNORE'; exec { $ARGV[0] } @ARGV or die $!",
    "--",
];

/// A program launched by a `ferros` whose parent ignores `SIGTTIN` still stops on a
/// terminal read. An ignored signal survives `exec`, so without the launch resetting signal
/// actions the program inherited the ignore and its read failed with `EIO` (issue #530).
#[test]
fn an_inherited_sigttin_ignore_does_not_reach_the_program()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let wrapper = IGNORE_SIGTTIN.as_slice();
        let mut ferros = PtyFerros::launch_under(wrapper, &tag, &fixture!("read_line"), &scratch, &[], &[]);

        ferros.type_line("continue");
        ferros.expect("stopped: signal 21 ");
        ferros.expect(PROMPT);
        assert!(!ferros.text().contains("read: "), "{}", ferros.text());
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// `launch --stdin FILE` in terminal mode: the program reads the file, not the terminal.
#[test]
fn stdin_file_wins_over_the_terminal()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let input = scratch.home().join("input.txt");
        fs::write(&input, "from the file\n").expect("write the stdin file");
        let input = input.to_str().expect("utf-8 path");
        let mut ferros = PtyFerros::launch_with(&tag, &fixture!("read_line"), &scratch, &["--stdin", input], &[]);

        ferros.type_line("continue");
        ferros.expect("read: from the file");
        ferros.expect("process exited with status 0");
        ferros.expect(PROMPT);

        end_with_ctrl_d(&mut ferros, &tag);
        assert!(
            !ferros.text().contains("read: hello"),
            "the program read the terminal:\n{}",
            ferros.text()
        );
    });
}

/// Ctrl-C typed while the program runs stops it and returns to the prompt.
///
/// Ferros keeps the terminal foreground; the program runs in a separate background
/// group. The terminal sends SIGINT only to ferros, which calls `Session::interrupt`.
#[test]
fn ctrl_c_while_the_program_runs_stops_it()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch_with(&tag, &fixture!("loop_counter"), &scratch, &[], &["100000", "--progress"]);

        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        // The commands below show it stays up; this catches an exit right after the prompt.
        assert!(ferros.is_running(), "ferros died on Ctrl-C:\n{}", ferros.text());
        let text = ferros.text();
        assert!(
            text.contains("stopped: interrupted") && !text.contains("stopped: signal 2 "),
            "not an interrupt stop:\n{text}"
        );
        assert!(!text.contains("process killed"), "the program died:\n{text}");

        ferros.type_line("status");
        ferros.expect("status: stopped (pid ");
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        ferros.type_line("backtrace");
        ferros.expect("#0 ");
        ferros.expect(PROMPT);

        // `continue` does not pass the `SIGINT` on: the program keeps counting, and a
        // second Ctrl-C stops it again.
        // A tick printed after the prompt means the program runs again.
        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        let text = ferros.text();
        assert!(!text.contains("process killed"), "the program died:\n{text}");
        assert!(!text.contains("process exited"), "the program ended:\n{text}");

        end_with_ctrl_d(&mut ferros, &tag);
        assert!(ferros.text().contains("killed process "), "{}", ferros.text());
    });
}

/// Send to the entire debugger process group, independently of terminal foreground
/// ownership. Repeating resume/interrupt catches the old racing debuggee SIGINT stop.
#[test]
fn sigint_to_ferros_process_group_always_reports_interrupted()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch_with(&tag, &fixture!("loop_counter"), &scratch, &[], &["100000", "--progress"]);
        let pid = ferros.pid();
        let group = ferros_macos::launch::process_group(ferros_core::ProcessId::new(pid)).expect("ferros group");
        assert_eq!(group.raw(), pid, "pty child must lead its isolated group");
        let targets: Vec<_> = tagged(&tag).into_iter().filter(|candidate| *candidate != pid).collect();
        assert_eq!(targets.len(), 1, "one debuggee must carry the test tag: {targets:?}");
        let target_group =
            ferros_macos::launch::process_group(ferros_core::ProcessId::new(targets[0])).expect("debuggee group");
        assert_eq!(target_group.raw(), targets[0], "debuggee must lead its own group");
        assert_ne!(target_group, group, "killpg must not directly signal the debuggee");
        assert_ne!(
            group,
            ferros_macos::launch::process_group(ferros_core::ProcessId::new(std::process::id())).expect("test group")
        );
        for _ in 0..5 {
            ferros.type_line("continue");
            ferros.expect("tick: ");
            // A negative pid makes kill(1) signal the whole process group.
            let status = std::process::Command::new("/bin/kill")
                .args(["-INT", "--", &format!("-{}", group.raw())])
                .status()
                .expect("killpg");
            assert!(status.success(), "killpg failed: {status}");
            ferros.expect("stopped: interrupted");
            ferros.expect(PROMPT);
            assert!(!ferros.text().contains("stopped: signal 2"), "{}", ferros.text());
        }
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// A real program SIGINT stays a signal stop in both the command reply and status.
#[test]
fn sigint_sent_directly_to_the_debuggee_remains_a_signal_stop()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch_with(&tag, &fixture!("loop_counter"), &scratch, &[], &["100000", "--progress"]);
        let pid = ferros.pid();
        let targets: Vec<_> = tagged(&tag).into_iter().filter(|candidate| *candidate != pid).collect();
        assert_eq!(targets.len(), 1, "one debuggee: {targets:?}");
        ferros.type_line("continue");
        ferros.expect("tick: ");
        let status = std::process::Command::new("/bin/kill")
            .args(["-INT", &targets[0].to_string()])
            .status()
            .expect("signal debuggee pid");
        assert!(status.success(), "kill failed: {status}");
        ferros.expect("stopped: signal 2 ");
        ferros.expect(PROMPT);
        ferros.type_line("status");
        ferros.expect("stopped: signal 2 ");
        ferros.expect(PROMPT);
        assert!(!ferros.text().contains("stopped: interrupted"), "{}", ferros.text());

        // Existing policy suppresses held SIGINT on continue. A later terminal Ctrl-C
        // must still take the separate Session::interrupt path.
        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// Ctrl-Z typed at a terminal.
const CTRL_Z: &[u8] = b"\x1a";

/// Wait until `ps` reports `pid` in a state starting with `letter`.
fn wait_for_state(pid: u32, letter: char, text: impl Fn() -> String)
{
    let deadline = Instant::now() + STEP_TIMEOUT;
    loop {
        let state = harness::process_state(pid);
        if state.starts_with(letter) {
            return;
        }
        if Instant::now() >= deadline {
            let what = format!("process {pid} is {state:?}, not {letter}");
            panic!("{what} after {STEP_TIMEOUT:?}; terminal output:\n{}", text());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// How many ticks `loop_counter` printed in `text`. A stop inside its `println!` lists the
/// source line `println!("tick: {counter}")`, which is not a tick.
fn ticks(text: &str) -> usize
{
    text.split("tick: ")
        .skip(1)
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .count()
}

/// Ctrl-Z while `continue` runs stops the program as well as ferros (issue #122).
///
/// The terminal sends `SIGTSTP` only to ferros's foreground group. Ferros interrupts the
/// program, prints the stop, then stops itself. `SIGCONT` stands in for the shell's `fg`
/// (the pty has no shell). Afterwards the program is still stopped: it prints no more
/// ticks, and `status` shows the interrupt.
#[test]
fn ctrl_z_while_the_program_runs_stops_it_then_ferros()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch_with(&tag, &fixture!("loop_counter"), &scratch, &[], &["100000", "--progress"]);
        let pid = ferros.pid();

        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_Z);
        ferros.expect("stopped: interrupted");
        ferros.expect("ferros suspended");
        wait_for_state(pid, 'T', || ferros.text());

        // The program does not run while ferros is suspended.
        let before = ticks(&ferros.text());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            ticks(&ferros.text()),
            before,
            "the program kept running while ferros was suspended:\n{}",
            ferros.text()
        );

        let status = std::process::Command::new("/bin/kill")
            .args(["-CONT", &pid.to_string()])
            .status()
            .expect("send SIGCONT");
        assert!(status.success(), "kill -CONT failed: {status}");
        ferros.expect(PROMPT);
        ferros.type_line("status");
        ferros.expect("status: stopped (pid ");
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        thread::sleep(Duration::from_millis(100));
        let text = ferros.text();
        assert_eq!(ticks(&text), before, "fg resumed the program:\n{text}");

        // The session goes on: `continue` runs the program again, Ctrl-C stops it.
        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: interrupted");
        ferros.expect(PROMPT);
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// `launch --terminal`: the program reads a line typed at the terminal, and the prompt
/// works at the next stop (issue #122).
#[test]
fn terminal_mode_gives_the_program_typed_input()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let fixture = fixture!("read_line");
        let mut ferros = PtyFerros::launch_with(&tag, &fixture, &scratch, &["--terminal"], &[]);
        let pid = ferros.pid();
        let targets: Vec<_> = tagged(&tag).into_iter().filter(|candidate| *candidate != pid).collect();
        assert_eq!(targets.len(), 1, "one debuggee must carry the test tag: {targets:?}");
        let target_group =
            ferros_macos::launch::process_group(ferros_core::ProcessId::new(targets[0])).expect("debuggee group");
        ferros.wait_for_foreground(pid);

        // Type only once ferros has handed the terminal to the program's group.
        ferros.type_line("continue");
        ferros.wait_for_foreground(target_group.raw());
        ferros.type_line("typed at the terminal");
        ferros.expect("read: typed at the terminal");
        ferros.expect("process exited with status 0");
        ferros.expect(PROMPT);
        // Ferros took the terminal back at the exit.
        ferros.wait_for_foreground(pid);

        ferros.type_line("status");
        ferros.expect("status: exited");
        ferros.expect(PROMPT);
        let text = ferros.text();
        assert!(!text.contains("stopped: signal 21"), "the program got SIGTTIN:\n{text}");
        end_with_ctrl_d(&mut ferros, &tag);
    });
}

/// `launch --terminal`: the line editor works at a stop in the middle of the run, and
/// Ctrl-C typed while the program runs reaches it as a signal stop.
#[test]
fn terminal_mode_returns_the_terminal_at_each_stop()
{
    run(|t| {
        let tag = t.tag();
        let scratch = Scratch::new();
        let mut ferros = PtyFerros::launch_with(
            &tag,
            &fixture!("loop_counter"),
            &scratch,
            &["--terminal"],
            &["100000", "--progress"],
        );

        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: signal 2 ");
        ferros.expect(PROMPT);
        // The line editor has the terminal again: a key typed now is edited by it.
        ferros.type_keys(b"bogus");
        ferros.expect("bogus");
        ferros.type_keys(CTRL_C);
        ferros.expect(PROMPT);
        ferros.type_line("status");
        ferros.expect("stopped: signal 2 ");
        ferros.expect(PROMPT);

        // `continue` does not pass the SIGINT on, so the program keeps counting.
        ferros.type_line("continue");
        ferros.expect("tick: ");
        ferros.type_keys(CTRL_C);
        ferros.expect("stopped: signal 2 ");
        ferros.expect(PROMPT);
        let text = ferros.text();
        assert!(!text.contains("process killed"), "the program died:\n{text}");
        assert!(!text.contains("unknown command 'bogus"), "the discarded line ran:\n{text}");
        end_with_ctrl_d(&mut ferros, &tag);
    });
}
