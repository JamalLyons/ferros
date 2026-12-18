//! Drive `ferros launch --tui <fixture>` on a pseudo-terminal and read its screen (macOS only).
//!
//! The T4 level of `docs/design/tui.md` ("Testing"): the signed binary from
//! [`transcript::ferros_bin`] runs on the slave side of a 120×34 pty (as its controlling
//! terminal), keys are written to the master side, and everything the master reads is fed to
//! a [`vt100`] parser, so a test asks what the screen grid shows now: [`TuiScreen::row`],
//! [`TuiScreen::find`], [`TuiScreen::wait_for`]. Every failure message carries the whole
//! grid ([`TuiScreen::dump`]). Tests assert on regions (a row, a match), never on whole
//! screens, and never on pids, thread ids, addresses or times.
//!
//! [`TuiScreen::attach`] starts `ferros attach --tui <pid>` instead,
//! [`TuiScreen::launch_env`] sets environment variables for `ferros`, and
//! [`TuiScreen::launch_plain`] starts `ferros` with other flags in place of `launch --tui`.
//! [`TuiScreen::hang_up`] closes the pty's master, as closing a terminal window does.
//!
//! `ferros` runs under a small `/bin/sh` script on the same pty. When `ferros` exits the
//! script prints its status and then runs `stty -a` on the terminal `ferros` left behind,
//! which [`TuiScreen::terminal_modes`] returns. Opening the pty's slave again after the
//! last process closes it would reset its modes, so the check has to run on the terminal
//! the shell still holds.
//!
//! Call [`transcript::ferros_bin`] before entering [`harness::run`](crate::harness::run):
//! a cold build can outlast the harness deadline.
//!
//! ```ignore
//! use std::time::Duration;
//! use ferros_tests::tui_screen::TuiScreen;
//! use ferros_tests::{fixture, harness, transcript};
//!
//! let _ = transcript::ferros_bin();
//! harness::run(|t| {
//!     let tag = t.tag();
//!     let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
//!     tui.wait_for(r"STOPPED", Duration::from_secs(15));
//!     // `q` asks before it kills the launched program; `y` answers.
//!     tui.send_keys(b"qy");
//!     assert!(tui.wait_exit().success(), "{}", tui.dump());
//! });
//! ```

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use regex::Regex;

use crate::harness::Tag;
use crate::{Fixture, scratch, transcript};

/// Screen rows, as `docs/design/tui.md` fixes them for pty tests.
pub const ROWS: u16 = 34;

/// Screen columns.
pub const COLS: u16 = 120;

/// How long a wait gives `ferros` by default: a launch, a key's effect, an exit.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// How long the output must be quiet before [`TuiScreen::wait_for`] trusts a matched row.
const SETTLE: Duration = Duration::from_millis(100);

/// What the wrapper prints, followed by `ferros`'s exit status, before `stty -a`.
const EXIT_MARKER: &str = "ferros-tui-exit=";

/// Runs `"$@"` (`ferros` and its arguments), then reports its status and the terminal's
/// modes on the same terminal, and exits with its status. `$FERROS_TUI_STDOUT` names where
/// `ferros`'s stdout goes: empty for the terminal.
const WRAPPER: &str = r#"if [ -n "$FERROS_TUI_STDOUT" ]; then "$@" >"$FERROS_TUI_STDOUT"; else "$@"; fi
status=$?
printf '\n%s%s\n' "ferros-tui-exit=" "$status"
/bin/stty -a
exit "$status""#;

/// Where `ferros`'s stdout goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdout
{
    /// The pty, like stdin and stderr.
    Terminal,
    /// `/dev/null`, so stdout is not a terminal (stdin and stderr stay on the pty).
    Null,
}

/// The environment variables that change how the TUI looks.
const LOOK_VARIABLES: [&str; 2] = ["NO_COLOR", "FERROS_ASCII"];

/// Extra `ferros` flags (`--color never`, `--ascii`) and look variables (`NO_COLOR`,
/// `FERROS_ASCII`) for [`TuiScreen::launch_looking`]. The default is neither: the look
/// variables are removed from the inherited environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look
{
    /// Flags after `launch --tui`.
    pub args: Vec<String>,
    /// Variables to set.
    pub env: Vec<(String, String)>,
}

impl Look
{
    /// Add the flag `arg`.
    #[must_use]
    pub fn arg(mut self, arg: &str) -> Self
    {
        self.args.push(arg.to_owned());
        self
    }

    /// Set the variable `name` to `value`.
    #[must_use]
    pub fn env(mut self, name: &str, value: &str) -> Self
    {
        self.env.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// What the reader thread has seen.
struct Output
{
    parser: vt100::Parser,
    /// Every byte read, for what comes after `ferros` exits.
    raw: Vec<u8>,
    /// The master read its end: every process holding the slave is gone (or the test hung
    /// up and the reader stopped).
    ended: bool,
    /// [`TuiScreen::hang_up`] asked the reader to stop and close its end of the master.
    hang_up: bool,
}

/// `ferros launch --tui <fixture>` on a 120×34 pseudo-terminal.
///
/// A background thread feeds the master's output to the screen parser; it is never joined,
/// so a read that does not end cannot hang the test: every wait is bounded. Dropping the
/// value kills the wrapper if it still runs; the [`Tag`] passed to [`TuiScreen::launch`]
/// kills `ferros` and the fixture when it is dropped.
pub struct TuiScreen
{
    child: Box<dyn Child + Send + Sync>,
    /// `None` after [`TuiScreen::hang_up`].
    writer: Option<Box<dyn Write + Send>>,
    output: Arc<(Mutex<Output>, Condvar)>,
    /// Kept open, so the slave stays usable while the test reads it, until
    /// [`TuiScreen::hang_up`].
    master: Option<Box<dyn MasterPty + Send>>,
    /// The slave's device path, for `stty -f` while `ferros` is stopped.
    tty: Option<PathBuf>,
    status: Option<ExitStatus>,
}

impl std::fmt::Debug for TuiScreen
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // The screen and raw output can be large: show the process and terminal only.
        f.debug_struct("TuiScreen")
            .field("pid", &self.child.process_id())
            .field("tty", &self.tty)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl TuiScreen
{
    /// Start `ferros launch --tui <fixture> -- <tag>` on a new pty.
    ///
    /// # Panics
    ///
    /// Panics when the pty cannot be opened or the wrapper cannot be started.
    #[must_use]
    pub fn launch(tag: &Tag, fixture: &Fixture) -> Self
    {
        Self::launch_with(tag, fixture, Stdout::Terminal)
    }

    /// [`TuiScreen::launch`] with `ferros`'s stdout sent to `stdout`.
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_with(tag: &Tag, fixture: &Fixture, stdout: Stdout) -> Self
    {
        Self::start(tag, fixture, stdout, &[], &Look::default())
    }

    /// [`TuiScreen::launch`] with `look`'s flags and environment variables.
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_looking(tag: &Tag, fixture: &Fixture, look: &Look) -> Self
    {
        Self::start(tag, fixture, Stdout::Terminal, &[], look)
    }

    /// [`TuiScreen::launch`] with `-c <command>` for each of `commands`, which the TUI runs
    /// before it shows the first stop (`&["break values_basic.rs:12", "continue"]`).
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_running(tag: &Tag, fixture: &Fixture, commands: &[&str]) -> Self
    {
        Self::start(tag, fixture, Stdout::Terminal, commands, &Look::default())
    }

    /// [`TuiScreen::launch_running`] with `program_args` passed to the program before the tag
    /// (`&["one-line"]` for `hot_loop`).
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_args(tag: &Tag, fixture: &Fixture, commands: &[&str], program_args: &[&str]) -> Self
    {
        let mut args = vec!["launch".to_owned(), "--tui".to_owned()];
        for line in commands {
            args.extend(["-c".to_owned(), (*line).to_owned()]);
        }
        args.push(fixture.path().display().to_string());
        args.push("--".to_owned());
        args.extend(program_args.iter().map(|arg| (*arg).to_owned()));
        args.push(tag.as_str().to_owned());
        Self::spawn(tag, &args, Stdout::Terminal, &[])
    }

    /// [`TuiScreen::launch`] with the environment variables in `env` set for `ferros`
    /// (`&[("FERROS_TUI_TEST_PANIC", "1")]`).
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_env(tag: &Tag, fixture: &Fixture, env: &[(&str, &str)]) -> Self
    {
        let look = env.iter().fold(Look::default(), |look, (name, value)| look.env(name, value));
        Self::start(tag, fixture, Stdout::Terminal, &[], &look)
    }

    /// Start `ferros attach --tui <pid>` on a new pty. The attached process is the caller's
    /// to clean up; `tag` removes the log file.
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn attach(tag: &Tag, pid: u32) -> Self
    {
        let args = vec!["attach".to_owned(), "--tui".to_owned(), pid.to_string()];
        Self::spawn(tag, &args, Stdout::Terminal, &[])
    }

    /// Start `ferros tui <extra_args>` on a new pty with `env` set.
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn tui_launcher(tag: &Tag, extra_args: &[&str], env: &[(&str, &str)]) -> Self
    {
        let mut args = vec!["tui".to_owned()];
        args.extend(extra_args.iter().map(|arg| (*arg).to_owned()));
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Self::spawn(tag, &args, Stdout::Terminal, &env)
    }

    /// Start `ferros <args> <fixture> -- <tag>` on a new pty with `env` set, for a test of
    /// what `ferros` opens without `--tui` (`&["launch"]`, `&["launch", "--no-tui"]`).
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn launch_plain(tag: &Tag, fixture: &Fixture, args: &[&str], env: &[(&str, &str)]) -> Self
    {
        let mut args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        args.push(fixture.path().display().to_string());
        args.extend(["--".to_owned(), tag.as_str().to_owned()]);
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Self::spawn(tag, &args, Stdout::Terminal, &env)
    }

    /// Start `ferros` with no arguments on a new pty with `env` set, for a test of what a bare
    /// `ferros` does on a terminal.
    ///
    /// # Panics
    ///
    /// As for [`TuiScreen::launch`].
    #[must_use]
    pub fn bare(tag: &Tag, env: &[(&str, &str)]) -> Self
    {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Self::spawn(tag, &[], Stdout::Terminal, &env)
    }

    fn start(tag: &Tag, fixture: &Fixture, stdout: Stdout, commands: &[&str], appearance: &Look) -> Self
    {
        let mut args = vec!["launch".to_owned(), "--tui".to_owned()];
        for line in commands {
            args.extend(["-c".to_owned(), (*line).to_owned()]);
        }
        args.extend(appearance.args.iter().cloned());
        args.push(fixture.path().display().to_string());
        args.extend(["--".to_owned(), tag.as_str().to_owned()]);
        Self::spawn(tag, &args, stdout, &appearance.env)
    }

    /// Run `ferros <args>` under the wrapper on a new 120×34 pty.
    fn spawn(tag: &Tag, args: &[String], stdout: Stdout, env: &[(String, String)]) -> Self
    {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pty");
        let log_path = scratch::unique_path("ferros-tui-log", ".log");
        tag.remove_on_cleanup(log_path.clone());

        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", WRAPPER, "ferros-tui"]);
        command.arg(transcript::ferros_bin());
        command.args(args);
        command.env("TERM", "xterm-256color");
        // No config file unless `env` names a directory with one.
        command.env("XDG_CONFIG_HOME", transcript::no_config_home());
        // The test's own environment never picks the look; `env` does.
        for name in LOOK_VARIABLES {
            command.env_remove(name);
        }
        for (name, value) in env {
            command.env(name, value);
        }
        command.env("FERROS_LOG_FILE", &log_path);
        command.env(
            "FERROS_TUI_STDOUT",
            match stdout {
                Stdout::Terminal => "",
                Stdout::Null => "/dev/null",
            },
        );
        let child = pair.slave.spawn_command(command).expect("spawn ferros on the pty");
        // Only the child holds the slave now, so the master sees the end once it exits.
        drop(pair.slave);

        let output = Arc::new((
            Mutex::new(Output {
                parser: vt100::Parser::new(nonzero(ROWS), nonzero(COLS), 0),
                raw: Vec::new(),
                ended: false,
                hang_up: false,
            }),
            Condvar::new(),
        ));
        let mut reader = pair.master.try_clone_reader().expect("pty reader");
        let sink = Arc::clone(&output);
        thread::spawn(move || {
            let mut chunk = vec![0u8; 8192];
            loop {
                let read = reader.read(&mut chunk).unwrap_or(0);
                let (lock, ready) = &*sink;
                let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if read == 0 {
                    state.ended = true;
                    ready.notify_all();
                    return;
                }
                state.parser.process(&chunk[..read]);
                state.raw.extend_from_slice(&chunk[..read]);
                if state.hang_up {
                    // Returning drops this thread's copy of the master.
                    state.ended = true;
                    ready.notify_all();
                    return;
                }
                ready.notify_all();
            }
        });
        let tty = pair.master.tty_name();
        let writer = pair.master.take_writer().expect("pty writer");
        Self {
            child,
            writer: Some(writer),
            output,
            master: Some(pair.master),
            tty,
            status: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Output>
    {
        self.output.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Type `bytes` as keys (`b"q"`, `b"\t"`, `b"\x1b[A"` for Up).
    ///
    /// # Panics
    ///
    /// Panics when the pty cannot be written.
    pub fn send_keys(&mut self, bytes: &[u8])
    {
        let Some(writer) = self.writer.as_mut() else {
            panic!("write {bytes:?} to the pty after hang_up\n{}", self.dump());
        };
        if let Err(err) = writer.write_all(bytes).and_then(|()| writer.flush()) {
            panic!("write {bytes:?} to the pty: {err}\n{}", self.dump());
        }
    }

    /// Close the pty's master, as closing the terminal window does: the slave hangs up, its
    /// session leader (the wrapper) gets `SIGHUP`, and `ferros` reads end of file.
    ///
    /// The reader thread holds its own copy of the master, blocked in a read. One byte written
    /// to the slave (by a `/bin/sh` that does not take the pty as its controlling terminal)
    /// ends that read, and the thread closes its copy. After this the screen no longer
    /// changes, and [`TuiScreen::wait_exit`] is not available (the wrapper dies with the
    /// hang-up before it reports).
    ///
    /// # Panics
    ///
    /// Panics when the pty has no device name or the byte cannot be written.
    pub fn hang_up(&mut self)
    {
        self.lock().hang_up = true;
        self.writer = None;
        if self.master.take().is_none() {
            return;
        }
        let tty = self.tty.as_ref().expect("the pty's device path");
        let status = Command::new("/bin/sh")
            .args(["-c", r#"printf . >"$1""#, "ferros-hang-up"])
            .arg(tty)
            .stdin(Stdio::null())
            .status()
            .expect("run /bin/sh");
        assert!(status.success(), "write to {}: {status}", tty.display());
    }

    /// Row `n` (0 is the top) as it is on the screen now, trailing blanks removed.
    ///
    /// # Panics
    ///
    /// Panics when `n` is not below [`ROWS`].
    #[must_use]
    pub fn row(&self, n: u16) -> String
    {
        assert!(n < ROWS, "row {n} is off the {ROWS}-row screen\n{}", self.dump());
        rows(&self.lock().parser).swap_remove(usize::from(n))
    }

    /// Whether the cell at `row`, `col` (both from 0) is drawn bold now.
    #[must_use]
    pub fn is_bold(&self, row: u16, col: u16) -> bool
    {
        self.lock().parser.screen().cell(row, col).is_some_and(vt100::Cell::bold)
    }

    /// Where `text` first appears on the screen now, as (row, column), both from 0.
    #[must_use]
    pub fn find(&self, text: &str) -> Option<(u16, u16)>
    {
        let rows = rows(&self.lock().parser);
        rows.iter().enumerate().find_map(|(row, line)| {
            let (before, _) = line.split_once(text)?;
            let col = before.chars().count();
            Some((u16::try_from(row).ok()?, u16::try_from(col).ok()?))
        })
    }

    /// Wait until a row of the screen matches `pattern` and return that row's index (from
    /// 0) and text. Each row is matched on its own. Once a row matches, it waits for the output to
    /// stop for 100 ms so the row is not read from a half-drawn frame.
    ///
    /// # Panics
    ///
    /// Panics with the whole screen when `pattern` is not a regex, or no row matches it
    /// within `timeout` or before every process on the pty is gone.
    pub fn wait_for(&self, pattern: &str, timeout: Duration) -> (u16, String)
    {
        let regex = Regex::new(pattern).unwrap_or_else(|err| panic!("bad pattern {pattern:?}: {err}"));
        let deadline = Instant::now() + timeout;
        let (lock, ready) = &*self.output;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let found = rows(&state.parser)
                .into_iter()
                .enumerate()
                .find(|(_, line)| regex.is_match(line));
            if let Some((row, _)) = found {
                // A frame can span several reads; wait for the output to go quiet so the
                // returned row is the whole frame, not the first chunk of it.
                let mut seen = state.raw.len();
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if state.ended || remaining.is_zero() {
                        break;
                    }
                    state = ready
                        .wait_timeout(state, remaining.min(SETTLE))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    if state.raw.len() == seen {
                        break;
                    }
                    seen = state.raw.len();
                }
                let line = rows(&state.parser).swap_remove(row);
                if regex.is_match(&line) {
                    return (u16::try_from(row).expect("row in range"), line);
                }
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if state.ended || remaining.is_zero() {
                let why = if state.ended { "before the pty closed" } else { "in time" };
                let screen = dump_parser(&state.parser);
                drop(state);
                let message = format!("no row matched /{pattern}/ {why} (waited up to {timeout:?})");
                panic!("{message}\n{screen}");
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// The whole screen grid, numbered and framed, for a failure message.
    #[must_use]
    pub fn dump(&self) -> String
    {
        dump_parser(&self.lock().parser)
    }

    /// Wait for the wrapper (and so `ferros`) to exit and the pty to close, and return
    /// `ferros`'s status.
    ///
    /// # Panics
    ///
    /// Panics with the whole screen when that takes longer than [`TIMEOUT`].
    pub fn wait_exit(&mut self) -> ExitStatus
    {
        if let Some(status) = &self.status {
            return status.clone();
        }
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "ferros did not exit within {TIMEOUT:?}\n{}",
                self.dump()
            );
            thread::sleep(Duration::from_millis(20));
        };
        let (lock, ready) = &*self.output;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !state.ended {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let screen = dump_parser(&state.parser);
                drop(state);
                panic!("ferros exited with {status:?} but the pty did not close within {TIMEOUT:?}\n{screen}");
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
        drop(state);
        self.status = Some(status.clone());
        status
    }

    /// The wrapper's pid: the pty's session leader, and the leader of the process group
    /// `ferros` runs in (`kill -CONT -<pid>` stands in for the shell's `fg`).
    ///
    /// # Panics
    ///
    /// Panics when the wrapper has no pid (it already exited).
    #[must_use]
    pub fn wrapper_pid(&self) -> u32
    {
        self.child.process_id().expect("the wrapper's pid")
    }

    /// The pid of `ferros`: the wrapper's only child.
    ///
    /// # Panics
    ///
    /// Panics when `ps` cannot run or the wrapper has no child.
    #[must_use]
    pub fn ferros_pid(&self) -> u32
    {
        let wrapper = self.wrapper_pid();
        let output = Command::new("/bin/ps")
            .args(["-ax", "-o", "pid=,ppid="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .expect("run /bin/ps");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| {
                let mut fields = line.split_whitespace().map(str::parse::<u32>);
                let (Some(Ok(pid)), Some(Ok(parent))) = (fields.next(), fields.next()) else {
                    return None;
                };
                (parent == wrapper).then_some(pid)
            })
            .unwrap_or_else(|| panic!("the wrapper {wrapper} has no child\n{}", self.dump()))
    }

    /// `stty -a` of the pty now, read from its device while `ferros` still runs or is stopped
    /// (after `ferros` exits, use [`TuiScreen::terminal_modes`]).
    ///
    /// # Panics
    ///
    /// Panics when the pty has no device name or `stty` fails.
    #[must_use]
    pub fn terminal_modes_now(&self) -> TerminalModes
    {
        let tty = self.tty.as_ref().expect("the pty's device path");
        let output = Command::new("/bin/stty")
            .arg("-a")
            .arg("-f")
            .arg(tty)
            .stdin(Stdio::null())
            .output()
            .expect("run /bin/stty");
        assert!(
            output.status.success(),
            "stty -a -f {} failed: {}",
            tty.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        TerminalModes(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Everything `ferros` and the wrapper wrote, escape sequences included.
    #[must_use]
    pub fn raw_output(&self) -> String
    {
        String::from_utf8_lossy(&self.lock().raw).into_owned()
    }

    /// `stty -a` of the pty as `ferros` left it, read after [`TuiScreen::wait_exit`].
    ///
    /// # Panics
    ///
    /// Panics when the wrapper printed no report (it was killed, or `ferros` has not
    /// exited).
    #[must_use]
    pub fn terminal_modes(&self) -> TerminalModes
    {
        let raw = self.raw_output();
        let Some((_, report)) = raw.rsplit_once(EXIT_MARKER) else {
            panic!("no terminal report after ferros exited; output:\n{raw}\n{}", self.dump());
        };
        TerminalModes(report.to_owned())
    }
}

impl Drop for TuiScreen
{
    fn drop(&mut self)
    {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The `stty -a` report of a terminal.
#[derive(Debug, Clone)]
pub struct TerminalModes(String);

impl TerminalModes
{
    /// Whether `stty -a` lists `flag` as set (`icanon`, `echo`, `isig`); a cleared flag is
    /// listed as `-flag`.
    #[must_use]
    pub fn has(&self, flag: &str) -> bool
    {
        self.0.split(|c: char| c.is_whitespace() || c == ';').any(|word| word == flag)
    }

    /// The report as printed.
    #[must_use]
    pub fn text(&self) -> &str
    {
        &self.0
    }
}

/// `n` as a parser dimension.
fn nonzero(n: u16) -> NonZeroU16
{
    NonZeroU16::new(n).expect("a screen dimension is not zero")
}

/// The screen's rows, trailing blanks removed.
fn rows(parser: &vt100::Parser) -> Vec<String>
{
    parser.screen().rows(0, COLS).map(|row| row.trim_end().to_owned()).collect()
}

/// The screen grid, one numbered row a line, between frame lines.
fn dump_parser(parser: &vt100::Parser) -> String
{
    let rule = "-".repeat(usize::from(COLS));
    let mut out = format!("screen ({ROWS}x{COLS}):\n    +{rule}+\n");
    for (n, row) in rows(parser).iter().enumerate() {
        let pad = usize::from(COLS).saturating_sub(row.chars().count());
        let _ = writeln!(out, "{n:>3} |{row}{}|", " ".repeat(pad));
    }
    let _ = write!(out, "    +{rule}+");
    out
}
