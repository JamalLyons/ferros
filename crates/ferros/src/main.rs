mod dap;
#[cfg(test)]
mod docs_gen;
mod platform;
mod repl;
mod rpc;
mod tui;

use std::collections::VecDeque;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use ferros_core::backend::{ProcessGroup, StdioSpec};
use ferros_core::{LaunchSpec, ProcessId};
use ferros_protocol::{ErrorCode, ErrorObject};
use ferros_utils::{LogFilter, LogFormat, info, log_directory, start_file_logging};

use crate::platform::create_session;
use crate::repl::jobs::JobControl;
use crate::repl::{Debugger, Input, Target};
use crate::rpc::wire::Framing;

/// A Rust debugger for macOS arm64.
#[derive(Parser, Debug)]
#[command(name = "ferros")]
#[command(version)]
#[command(about = "A Rust debugger for macOS arm64", long_about = None)]
struct Cli
{
    /// Set the log level (error, warn, info, debug, trace) or `RUST_LOG`-style
    /// directives (`info,ferros_core=trace`); overrides `RUST_LOG`.
    /// Logs go to a file under ~/.ferros (see `ferros find-logs`), never to the terminal.
    #[arg(long, value_name = "FILTER", global = true)]
    log_level: Option<String>,

    /// Write the log to this file instead of ~/.ferros; overrides `FERROS_LOG_FILE`.
    #[arg(long, value_name = "PATH", global = true)]
    log_file: Option<PathBuf>,

    /// Set the log format of the log file (pretty, json); overrides `FERROS_LOG_FORMAT`.
    #[arg(long, value_name = "FORMAT", global = true)]
    log_format: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands
{
    /// Launch a program, stopped at its entry, and debug it
    ///
    /// Program arguments go after `--`: `ferros launch ./prog -- --flag value`.
    Launch
    {
        #[command(flatten)]
        script: Script,
        #[command(flatten)]
        streams: Streams,
        #[command(flatten)]
        launch: LaunchOptions,
        /// Path to the executable to launch
        program: PathBuf,
        /// Arguments passed to the program (after `--`)
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Attach to a running process by PID and debug it
    Attach
    {
        #[command(flatten)]
        script: Script,
        /// Process ID (PID) to attach to
        pid: u32,
    },
    /// Serve the Debug Adapter Protocol for an editor or IDE
    ///
    /// Reads DAP messages (`Content-Length` framed JSON) on stdin and writes them on
    /// stdout; the program to debug comes from the client's `launch` or `attach` request,
    /// and its output is sent to the client as `output` events.
    Dap
    {
        /// Serve one client over TCP on 127.0.0.1:PORT instead of stdio (for debugging
        /// the adapter; 0 picks a free port, printed on stderr)
        #[arg(long, value_name = "PORT")]
        port: Option<u16>,
    },
    /// Serve JSON-RPC 2.0 on stdio for one launched or attached program
    ///
    /// Reads one JSON-RPC request per line on stdin (`method` is a command name, `params`
    /// `{"args": "<arguments>"}`) and writes one response or `event/<name>` notification
    /// per line on stdout. Requests are served while the program runs.
    Rpc
    {
        #[command(subcommand)]
        target: RpcTarget,
    },
    /// Print the directory that holds the Ferros log files
    FindLogs,
}

/// What `ferros rpc` debugs.
#[derive(Subcommand, Debug)]
enum RpcTarget
{
    /// Launch a program, stopped at its entry; its stdout and stderr become
    /// `event/output` notifications
    Launch
    {
        /// Feed FILE to the program's stdin (otherwise /dev/null)
        #[arg(long, value_name = "FILE")]
        stdin: Option<PathBuf>,
        #[command(flatten)]
        launch: LaunchOptions,
        /// Path to the executable to launch
        program: PathBuf,
        /// Arguments passed to the program (after `--`)
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Attach to a running process by PID
    Attach
    {
        /// Process ID (PID) to attach to
        pid: u32,
    },
}

/// Working directory and environment overrides for a launched program.
#[derive(Args, Debug)]
struct LaunchOptions
{
    /// Run the program with DIR as its working directory
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,
    /// Set or override an environment variable (KEY=VALUE, repeatable)
    #[arg(long, value_name = "KEY=VALUE", value_parser = parse_env_var)]
    env: Vec<(String, String)>,
}

/// Parse a `KEY=VALUE` argument for `--env`.
fn parse_env_var(text: &str) -> Result<(String, String), String>
{
    let Some((key, value)) = text.split_once('=') else {
        return Err(format!("expected KEY=VALUE, got '{text}'"));
    };
    if key.is_empty() {
        return Err("environment variable name cannot be empty".to_owned());
    }
    Ok((key.to_owned(), value.to_owned()))
}

/// Where a launched program's standard streams go.
#[derive(Args, Debug)]
struct Streams
{
    /// Feed FILE to the program's stdin. Terminal reads otherwise stop the background
    /// program with SIGTTIN; piped commands and `--json` mode give it /dev/null unless
    /// `--stdin FILE` is passed; plain batch stdin is inherited
    #[arg(long, value_name = "FILE")]
    stdin: Option<PathBuf>,
    /// Give the program the terminal while it runs, so it can read typed input and
    /// change terminal settings. Ctrl-C and Ctrl-Z then stop the program with
    /// SIGINT and SIGTSTP. Ferros takes the terminal back at each stop. Not with --tui;
    /// keeps the line REPL
    #[arg(long, conflicts_with = "tui")]
    terminal: bool,
    /// Capture the program's stdout and stderr instead of sharing ferros's: ferros
    /// reads both and prints them on its own stderr, in order with its output, so
    /// its stdout carries only ferros's lines. Not with --terminal: a program that owns
    /// the terminal writes to it directly
    #[arg(long, conflicts_with = "terminal")]
    capture_output: bool,
}

/// Commands to run instead of reading them interactively.
#[allow(
    clippy::large_stack_arrays,
    reason = "the derived `Args` code builds arrays of `&str` (a known false positive)"
)]
#[expect(clippy::struct_excessive_bools, reason = "independent command-line flags, one field each")]
#[derive(Args, Debug)]
struct Script
{
    /// Run the commands in FILE (one per line; `#` starts a comment), then end the session
    #[arg(long, value_name = "FILE")]
    batch: Option<PathBuf>,
    /// Run CMD (repeatable; runs after --batch), then end the session. With --tui, run
    /// each CMD before the first stop is shown and keep the session open; without it,
    /// the TUI does not open
    #[arg(long = "command", short = 'c', value_name = "CMD")]
    commands: Vec<String>,
    /// Emit contract v1 JSON lines on stdout instead of plain text. Without --batch or
    /// --command, read one JSON request per line on stdin, served while the program runs.
    /// On launch it also turns on output capture
    #[arg(long)]
    json: bool,
    /// Open the terminal UI, the default when stdin and stdout are both a terminal and no
    /// --batch, --command, --json, --terminal or --no-tui is given (config `default_ui =
    /// "repl"` turns that default off). Needs a terminal on stdin and stdout. On launch it
    /// also turns on output capture, and the program's stdin is /dev/null unless --stdin
    /// FILE is passed. --command lines run first
    #[arg(long, conflicts_with_all = ["batch", "json"])]
    tui: bool,
    /// Use the line REPL instead of the terminal UI on an interactive terminal
    #[arg(long, conflicts_with = "tui")]
    no_tui: bool,
    /// In the TUI: when to use color. `auto` uses color unless `NO_COLOR` is set and
    /// non-empty; bold, reverse and glyphs carry the meaning without it
    #[arg(long, value_name = "WHEN", value_enum, default_value_t, conflicts_with = "no_tui")]
    color: tui::ColorChoice,
    /// In the TUI: draw ASCII glyphs and `+-|` borders instead of Unicode symbols and box
    /// drawing (also `FERROS_ASCII=1`)
    #[arg(long, conflicts_with = "no_tui")]
    ascii: bool,
    /// In the TUI: start with mouse capture off, so the terminal selects text as usual (the
    /// mouse is on by default; every mouse action also has a key; `:mouse on` turns it on)
    #[arg(long, conflicts_with = "no_tui")]
    no_mouse: bool,
}

impl Script
{
    /// The batch command list, or `None` when commands come from stdin.
    fn lines(&self) -> io::Result<Option<Vec<String>>>
    {
        if self.batch.is_none() && self.commands.is_empty() {
            return Ok(None);
        }
        let mut lines = Vec::new();
        if let Some(path) = &self.batch {
            let text = std::fs::read_to_string(path)
                .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
            lines.extend(text.lines().map(str::to_owned));
        }
        lines.extend(self.commands.iter().cloned());
        Ok(Some(lines))
    }

    /// Whether this session opens the TUI: with `--tui`; otherwise when `terminals` (stdin
    /// and stdout are both a terminal), no `--no-tui`, `--batch`, `--command`, `--json` or
    /// `--terminal` (`give_terminal`) is given, and `default_ui` (the config file's) is not
    /// `repl` (`docs/design/tui.md`, decision 2). `default_ui` is read only when it decides.
    fn opens_tui(
        &self,
        give_terminal: bool,
        terminals: bool,
        default_ui: impl FnOnce() -> Option<tui::config::DefaultUi>,
    ) -> bool
    {
        if self.tui {
            return true;
        }
        let scripted = self.batch.is_some() || !self.commands.is_empty() || self.json;
        if self.no_tui || scripted || give_terminal || !terminals {
            return false;
        }
        default_ui() != Some(tui::config::DefaultUi::Repl)
    }
}

/// Set `--tui` on a `launch` or `attach` that opens the TUI: without `--tui` or `--no-tui`,
/// an interactive terminal (`terminals`) opens it (decision 2).
fn choose_ui(command: &mut Commands, terminals: bool)
{
    match command {
        Commands::Launch { script, streams, .. } => {
            script.tui = script.opens_tui(streams.terminal, terminals, configured_ui);
        }
        Commands::Attach { script, .. } => script.tui = script.opens_tui(false, terminals, configured_ui),
        Commands::Rpc { .. } | Commands::Dap { .. } | Commands::FindLogs => {}
    }
}

/// The config file's `default_ui`, if it has one.
fn configured_ui() -> Option<tui::config::DefaultUi>
{
    tui::config::path_from_env().and_then(|path| tui::config::default_ui(&path))
}

fn main() -> ExitCode
{
    // The logging session owns the log worker. It lives until `main` returns, so the
    // records written just before exit (the last one is below) reach the file.
    let mut logging = None;
    let code = run(&mut logging);
    info!("ferros exiting");
    code
}

/// Report a failure before the session starts: on stdout in the wire format when there
/// is one, otherwise as `error: <message>` on stderr.
fn report_error(wire: Option<Framing>, code: ErrorCode, message: impl Into<String>)
{
    let message = message.into();
    match wire {
        Some(framing) => write_wire_error(framing, &mut io::stdout().lock(), ErrorObject::new(code, message)),
        None => eprintln!("error: {message}"),
    }
}

/// Write `error`, answering no request, in `framing` to `out`.
fn write_wire_error(framing: Framing, out: &mut dyn io::Write, error: ErrorObject)
{
    if let Some(line) = framing.error(None, false, None, error) {
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }
}

fn parse_logging(cli: &Cli) -> Result<(Option<LogFilter>, LogFormat), String>
{
    let level = cli.log_level.as_deref().map(str::parse::<LogFilter>).transpose()?;
    let format = cli
        .log_format
        .clone()
        .or_else(|| std::env::var("FERROS_LOG_FORMAT").ok())
        .map_or(Ok(LogFormat::Pretty), |text| text.parse::<LogFormat>())?;
    Ok((level, format))
}

fn run(logging: &mut Option<ferros_utils::LoggingSession>) -> ExitCode
{
    let mut cli = Cli::parse();
    let terminals = io::stdin().is_terminal() && io::stdout().is_terminal();
    choose_ui(&mut cli.command, terminals);
    // The wire format of stdout: contract v1 JSON lines for `--json`, JSON-RPC for `rpc`.
    let wire = match &cli.command {
        Commands::Launch { script, .. } | Commands::Attach { script, .. } => script.json.then_some(Framing::Lines),
        Commands::Rpc { .. } => Some(Framing::JsonRpc),
        Commands::FindLogs | Commands::Dap { .. } => None,
    };
    let json = wire.is_some();

    let (level, format) = match parse_logging(&cli) {
        Ok(parsed) => parsed,
        Err(error) => {
            report_error(wire, ErrorCode::InvalidArgument, error);
            return ExitCode::FAILURE;
        }
    };

    let (script, mut target, stdin_file, give_terminal, capture_output) = match cli.command {
        Commands::FindLogs => return print_log_directory(),
        Commands::Dap { port } => {
            // Before any client `launch` or `attach`, and on stderr so DAP stdout stays a protocol stream.
            platform::warn_if_missing_debugger_entitlement();
            return run_dap(logging, level.as_ref(), format, cli.log_file.as_deref(), port);
        }
        command => session_parts(command, json),
    };
    if script.tui && !terminals {
        eprintln!("error: {}", tui::NEEDS_TERMINAL);
        return ExitCode::FAILURE;
    }

    // Logs go to a file so the session output stays deterministic (no timestamps, no colour).
    match start_file_logging(level.as_ref(), format, cli.log_file.as_deref()) {
        Ok(session) => *logging = Some(session),
        Err(error) => {
            if !json {
                eprintln!("warning: logging is disabled: {error}");
            }
        }
    }

    let lines = match script.lines() {
        Ok(lines) => lines,
        Err(error) => {
            report_error(wire, ErrorCode::IoError, error.to_string());
            return ExitCode::FAILURE;
        }
    };

    // Decided before the launch: the program's stdin depends on where commands come from.
    let mode = if script.tui {
        Mode::Tui(
            lines.unwrap_or_default(),
            tui::Look {
                color: script.color,
                ascii: script.ascii,
                no_mouse: script.no_mouse,
            },
        )
    } else {
        Mode::of(lines, io::stdin().is_terminal())
    };
    if json && give_terminal {
        report_error(wire, ErrorCode::InvalidArgument, "--json cannot be used with --terminal");
        return ExitCode::FAILURE;
    }
    if let Target::Launch(spec) = &mut target {
        let stdin_file = stdin_file.map(|path| absolute(&path));
        if let Some(path) = &stdin_file
            && let Err(error) = std::fs::File::open(path)
        {
            report_error(wire, ErrorCode::IoError, format!("{}: {error}", path.display()));
            return ExitCode::FAILURE;
        }
        spec.stdin = debuggee_stdin(stdin_file, &mode, json);
    }

    let mut jobs = match platform::job_control(give_terminal, io::stdin().is_terminal()) {
        Ok(jobs) => jobs,
        Err(error) => {
            report_error(
                wire,
                ErrorCode::OsError,
                format!("--terminal needs ferros in the foreground of a terminal on stdin: {error}"),
            );
            return ExitCode::FAILURE;
        }
    };

    let capture = if capture_output {
        match platform::stdio_capture() {
            Ok(capture) => Some(capture),
            Err(error) => {
                report_error(wire, ErrorCode::OsError, format!("--capture-output: {error}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    if run_session(target, mode, &mut *jobs, capture, wire) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// What a `launch`, `attach` or `rpc` command debugs, and how: the script, the target,
/// the program's stdin file, whether it gets the terminal and whether its output is
/// captured (always with a wire format, `json`).
fn session_parts(command: Commands, json: bool) -> (Script, Target, Option<PathBuf>, bool, bool)
{
    let launch = |program: &Path, args: Vec<String>, options: LaunchOptions| {
        let mut spec = LaunchSpec::new(absolute(program)).args(args).process_group(ProcessGroup::New);
        if let Some(cwd) = options.cwd {
            spec = spec.cwd(absolute(&cwd));
        }
        for (key, value) in options.env {
            spec = spec.env(key, value);
        }
        Target::Launch(spec)
    };
    match command {
        Commands::Launch {
            script,
            streams,
            launch: options,
            program,
            args,
        } => {
            let capture = streams.capture_output || json || script.tui;
            (
                script,
                launch(&program, args, options),
                streams.stdin,
                streams.terminal,
                capture,
            )
        }
        Commands::Attach { script, pid } => (script, Target::Attach(ProcessId::from(pid)), None, false, false),
        Commands::Rpc { target } => {
            let script = Script {
                batch: None,
                commands: Vec::new(),
                json: true,
                tui: false,
                no_tui: true,
                color: tui::ColorChoice::Auto,
                ascii: false,
                no_mouse: false,
            };
            match target {
                RpcTarget::Launch {
                    stdin,
                    launch: options,
                    program,
                    args,
                } => (script, launch(&program, args, options), stdin, false, true),
                RpcTarget::Attach { pid } => (script, Target::Attach(ProcessId::from(pid)), None, false, false),
            }
        }
        Commands::FindLogs | Commands::Dap { .. } => unreachable!("handled before a session is started"),
    }
}

/// Run `ferros dap` with file logging (stdout carries only DAP messages).
fn run_dap(
    logging: &mut Option<ferros_utils::LoggingSession>,
    level: Option<&LogFilter>,
    format: LogFormat,
    file: Option<&Path>,
    port: Option<u16>,
) -> ExitCode
{
    match start_file_logging(level, format, file) {
        Ok(session) => *logging = Some(session),
        Err(error) => eprintln!("warning: logging is disabled: {error}"),
    }
    match dap::run(port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: ferros dap: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Print [`log_directory`], the directory the logger opens, followed by a newline.
///
/// The OS bytes are written unchanged (`Path::display` would replace bytes that are
/// not UTF-8), so the printed path names the directory the logger actually opened.
fn print_log_directory() -> ExitCode
{
    let directory = log_directory();
    let mut out = io::stdout().lock();
    let written = out
        .write_all(directory.as_os_str().as_encoded_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The CLI's own next step after a failed start, printed under the error.
///
/// A refused attach can often be replaced by launching the program under ferros; the
/// backend's message stays front-end neutral, so the CLI adds this itself.
fn start_error_hint(error: &ferros_core::DebuggerError, launched: bool) -> Option<&'static str>
{
    match error {
        ferros_core::DebuggerError::PermissionDenied(_) if !launched => {
            Some("hint: to start a new process under the debugger instead, use `ferros launch <program>`")
        }
        _ => None,
    }
}

/// `program` as an absolute path (the backend spawns it by path).
fn absolute(program: &Path) -> PathBuf
{
    if program.is_absolute() {
        program.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| program.to_path_buf(), |cwd| cwd.join(program))
    }
}

/// Where the commands come from.
#[derive(Debug, PartialEq, Eq)]
enum Mode
{
    /// `--batch` and `--command` lines; stdin is not read.
    Batch(Vec<String>),
    /// A line editor on the terminal.
    Terminal,
    /// Lines read from stdin, which is not a terminal (a pipe or a file).
    Pipe,
    /// The terminal UI (`--tui`): it reads the terminal itself, after running the
    /// `--command` lines it holds, drawn with `--color` and `--ascii`, with `--no-mouse`.
    Tui(Vec<String>, tui::Look),
}

impl Mode
{
    /// The mode for the batch `lines` (if any) and whether stdin is a terminal.
    fn of(lines: Option<Vec<String>>, stdin_is_terminal: bool) -> Self
    {
        match lines {
            Some(lines) => Self::Batch(lines),
            None if stdin_is_terminal => Self::Terminal,
            None => Self::Pipe,
        }
    }
}

/// The launched program's stdin: `file` when given; otherwise `/dev/null` in pipe mode,
/// `--json` mode and `--tui` mode, where ferros reserves stdin for its own protocol or
/// its own keys or must not let the program read it, and ferros's own stdin in the others.
fn debuggee_stdin(file: Option<PathBuf>, mode: &Mode, json: bool) -> StdioSpec
{
    match (file, mode) {
        (Some(path), _) => StdioSpec::Path(path),
        (None, _) if json => StdioSpec::Null,
        (None, Mode::Pipe | Mode::Tui(..)) => StdioSpec::Null,
        (None, Mode::Batch(_) | Mode::Terminal) => StdioSpec::Inherit,
    }
}

/// Start the session and run the command loop. Returns `true` when nothing failed.
///
/// With a `wire` format, stdout carries only that format: errors before the loop are
/// written there, the `launched`/`attached` event comes first, and stdin (unless the
/// commands come from `--batch`/`--command`) is read by the request loop ([`rpc::run`]).
fn run_session(
    target: Target,
    mode: Mode,
    jobs: &mut dyn JobControl,
    capture: Option<Box<dyn ferros_controller::StdioCapture>>,
    wire: Option<Framing>,
) -> bool
{
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();

    // The request loop reads stdin on its own thread; there is no line editor or prompt.
    let requests = wire.is_some() && !matches!(mode, Mode::Batch(_));
    let stdin = io::stdin();
    let mut tui = None;
    let input = match mode {
        Mode::Batch(lines) => Input::Lines(lines.into()),
        Mode::Terminal | Mode::Pipe if requests => Input::Lines(VecDeque::new()),
        // The TUI's input thread reads the terminal; no line editor is created.
        Mode::Tui(lines, look) => {
            tui = Some((lines, look));
            Input::Lines(VecDeque::new())
        }
        Mode::Terminal => match repl::editor() {
            Ok(editor) => editor,
            Err(error) => {
                let _ = writeln!(err, "error: cannot start the line editor: {error}");
                Input::Reader(stdin.lock())
            }
        },
        Mode::Pipe => Input::Reader(stdin.lock()),
    };
    // rustyline installs its own SIGINT handler when the editor is created. Install
    // ours afterwards so signals received while a command runs reach wait_for_stop_with_events.
    // At the prompt Ctrl-C is a raw-mode key, handled by the editor itself.
    let interrupt = repl::interrupt::install();
    let launched = matches!(target, Target::Launch(_));
    // Before `task_for_pid`. Stderr only: `--json` and `ferros rpc` keep stdout for the wire format.
    platform::warn_if_missing_debugger_entitlement();
    let started =
        create_session().and_then(|session| Debugger::start(session, target, platform::terminal_signals(), capture));
    let (mut debugger, message) = match started {
        Ok(started) => started,
        Err(error) => {
            if let Some(framing) = wire {
                write_wire_error(framing, &mut out, ErrorObject::from(&error));
            } else {
                let _ = writeln!(err, "error: {error}");
                if let Some(hint) = start_error_hint(&error, launched) {
                    let _ = writeln!(err, "{hint}");
                }
            }
            return false;
        }
    };
    info!("{message}");
    if let Some((startup, look)) = tui {
        drop((input, out, err));
        return tui::run(debugger, &message, startup, look);
    }
    let Some(framing) = wire else {
        let _ = writeln!(out, "{message}");
        if matches!(&input, Input::Editor(..)) {
            let _ = writeln!(out, "Type 'help' for the commands; 'quit' or Ctrl-D ends the session.");
        }
        return repl::run(&mut debugger, input, &mut out, &mut err, &interrupt, jobs);
    };

    let pid = match debugger.controller.status().map(|status| status.pid) {
        Ok(Some(pid)) => pid,
        Ok(None) => {
            write_wire_error(
                framing,
                &mut out,
                ErrorObject::new(ErrorCode::InternalError, "started session has no pid"),
            );
            return false;
        }
        Err(error) => {
            write_wire_error(framing, &mut out, ErrorObject::from(&error));
            return false;
        }
    };
    let started = framing.event(repl::json::started_event(launched, pid));
    if let Err(error) = writeln!(out, "{started}").and_then(|()| out.flush()) {
        let _ = writeln!(err, "error: {error}");
        return false;
    }
    if requests {
        drop(input);
        return rpc::run(&mut debugger, framing, io::BufReader::new(stdin), &mut out, &interrupt);
    }
    repl::run_json(&mut debugger, input, &mut out, &mut err, &interrupt, jobs)
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn only_a_refused_attach_suggests_ferros_launch()
    {
        let denied = ferros_core::DebuggerError::PermissionDenied("no".into());
        let hint = start_error_hint(&denied, false).expect("attach hint");
        assert!(hint.contains("ferros launch <program>"), "{hint}");
        assert_eq!(start_error_hint(&denied, true), None);
        let other = ferros_core::DebuggerError::InvalidArgument("x".into());
        assert_eq!(start_error_hint(&other, false), None);
    }

    #[test]
    fn mode_follows_the_script_then_the_terminal()
    {
        assert_eq!(
            Mode::of(Some(vec!["status".into()]), false),
            Mode::Batch(vec!["status".into()])
        );
        assert_eq!(Mode::of(Some(Vec::new()), true), Mode::Batch(Vec::new()));
        assert_eq!(Mode::of(None, true), Mode::Terminal);
        assert_eq!(Mode::of(None, false), Mode::Pipe);
    }

    #[test]
    fn only_pipe_and_json_mode_close_the_program_stdin()
    {
        assert_eq!(debuggee_stdin(None, &Mode::Pipe, false), StdioSpec::Null);
        assert_eq!(debuggee_stdin(None, &Mode::Terminal, false), StdioSpec::Inherit);
        assert_eq!(debuggee_stdin(None, &Mode::Batch(Vec::new()), false), StdioSpec::Inherit);
        assert_eq!(debuggee_stdin(None, &Mode::Batch(Vec::new()), true), StdioSpec::Null);
    }

    #[test]
    fn an_explicit_stdin_file_wins_in_every_mode()
    {
        let file = PathBuf::from("/tmp/input.txt");
        let expected = StdioSpec::Path(file.clone());
        assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Pipe, false), expected);
        assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Terminal, false), expected);
        assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Batch(Vec::new()), false), expected);
        assert_eq!(debuggee_stdin(Some(file), &Mode::Batch(Vec::new()), true), expected);
    }

    #[test]
    fn rpc_takes_a_launch_or_attach_target()
    {
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "/bin/true", "--", "a"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--stdin", "in.txt", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "attach", "123"]).is_ok());
        assert!(Cli::try_parse_from(["ferros", "rpc"]).is_err());
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--json", "/bin/true"]).is_err());
    }

    #[test]
    fn json_flag_is_accepted_on_launch_and_attach_and_rejected_elsewhere()
    {
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--json", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--json", "-c", "status", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "attach", "--json", "-c", "status", "123"]).is_ok());
        assert!(Cli::try_parse_from(["ferros", "find-logs", "--json"]).is_err());
        assert!(Cli::try_parse_from(["ferros", "dap", "--json"]).is_err());
    }

    #[test]
    fn tui_is_accepted_on_launch_and_attach_and_conflicts_with_scripted_modes()
    {
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--stdin", "in.txt", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "123"]).is_ok());
        // `--command` lines are a startup script for the TUI.
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "-c", "break main", "/bin/true"]).is_ok());
        let conflicting: Vec<Vec<&str>> = vec![vec!["--json"], vec!["--batch", "cmds.txt"], vec!["--terminal"]];
        for flags in conflicting {
            let mut args = vec!["ferros", "launch", "--tui"];
            args.extend(flags);
            args.push("/bin/true");
            let error = Cli::try_parse_from(&args).expect_err("--tui conflicts");
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict, "{args:?}: {error}");
        }
        assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--json", "123"]).is_err());
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--tui", "/bin/true"]).is_err());
    }

    #[test]
    fn color_and_ascii_go_with_tui_on_launch_and_attach()
    {
        let cli = Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--color", "never", "--ascii", "/bin/true"])
            .expect("parse");
        let (script, ..) = session_parts(cli.command, false);
        assert_eq!(script.color, tui::ColorChoice::Never);
        assert!(script.ascii);
        let cli = Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--color", "always", "123"]).expect("parse");
        let (script, ..) = session_parts(cli.command, false);
        assert_eq!(script.color, tui::ColorChoice::Always);
        assert!(!script.ascii);
        let cli = Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).expect("parse");
        let (script, ..) = session_parts(cli.command, false);
        assert_eq!(script.color, tui::ColorChoice::Auto, "auto by default");
        assert!(!script.no_mouse, "the mouse is on by default");
        let cli = Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--no-mouse", "123"]).expect("parse");
        let (script, ..) = session_parts(cli.command, false);
        assert!(script.no_mouse);

        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--color", "sometimes", "/bin/true"]).is_err());
        // The TUI is the default, so its look flags need no --tui; --no-tui refuses them.
        let look_flags: &[&[&str]] = &[&["--ascii"], &["--color", "never"], &["--no-mouse"]];
        for &flags in look_flags {
            let mut args = vec!["ferros", "launch"];
            args.extend(flags);
            args.push("/bin/true");
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
            args.insert(2, "--no-tui");
            let error = Cli::try_parse_from(&args).expect_err("conflicts with --no-tui");
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict, "{args:?}: {error}");
        }
    }

    /// The script `args` (after `ferros launch`) give, with `/bin/true` as the program.
    fn launch_script(args: &[&str]) -> (Script, bool)
    {
        let mut command_line = vec!["ferros", "launch"];
        command_line.extend(args);
        command_line.push("/bin/true");
        match Cli::try_parse_from(&command_line).expect("parse").command {
            Commands::Launch { script, streams, .. } => (script, streams.terminal),
            other => panic!("not a launch: {other:?}"),
        }
    }

    #[test]
    fn an_interactive_terminal_opens_the_tui_unless_told_otherwise()
    {
        use tui::config::DefaultUi;
        let opens = |args: &[&str], terminals: bool, config: Option<DefaultUi>| {
            let (script, terminal) = launch_script(args);
            script.opens_tui(terminal, terminals, || config)
        };
        assert!(opens(&[], true, None), "the default on a terminal");
        assert!(opens(&[], true, Some(DefaultUi::Tui)));
        assert!(!opens(&[], true, Some(DefaultUi::Repl)), "config default_ui = \"repl\"");
        assert!(opens(&["--tui"], true, Some(DefaultUi::Repl)), "--tui beats the config");
        assert!(!opens(&["--no-tui"], true, None));
        assert!(!opens(&[], false, None), "a pipe keeps the REPL");
        assert!(
            opens(&["--tui"], false, None),
            "--tui on a pipe is refused later, not ignored"
        );
        let scripted: Vec<&[&str]> = vec![&["-c", "continue"], &["--batch", "cmds.txt"], &["--json"], &["--terminal"]];
        for flags in scripted {
            assert!(!opens(flags, true, None), "{flags:?} keeps its own mode");
        }
        assert!(
            opens(&["-c", "break main", "--tui"], true, None),
            "-c with --tui is a startup script"
        );
        assert!(opens(&["--capture-output", "--stdin", "in.txt"], true, None));

        // The config file is read only when nothing on the command line decides.
        let (script, terminal) = launch_script(&["--no-tui"]);
        assert!(!script.opens_tui(terminal, true, || panic!("config read")));
        let (script, terminal) = launch_script(&["--tui"]);
        assert!(script.opens_tui(terminal, false, || panic!("config read")));

        let cli = Cli::try_parse_from(vec!["ferros", "attach", "--no-tui", "123"]).expect("parse");
        let Commands::Attach { script, .. } = cli.command else {
            panic!("not an attach")
        };
        assert!(!script.opens_tui(false, true, || None));
        assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--no-tui", "123"]).is_err());
    }

    #[test]
    fn tui_captures_output_and_closes_the_program_stdin()
    {
        let cli = Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).expect("parse");
        let (script, _, stdin, terminal, capture) = session_parts(cli.command, false);
        assert!(script.tui);
        assert!(capture, "--tui implies --capture-output");
        assert!(!terminal);
        assert_eq!(
            debuggee_stdin(stdin, &Mode::Tui(Vec::new(), tui::Look::default()), false),
            StdioSpec::Null
        );
        let file = PathBuf::from("/tmp/input.txt");
        assert_eq!(
            debuggee_stdin(Some(file.clone()), &Mode::Tui(Vec::new(), tui::Look::default()), false),
            StdioSpec::Path(file)
        );
    }

    #[test]
    fn launch_and_rpc_launch_accept_cwd_and_repeatable_env()
    {
        let cli = Cli::try_parse_from(vec![
            "ferros",
            "launch",
            "--cwd",
            "/tmp/work",
            "--env",
            "A=1",
            "--env",
            "B=two=three",
            "--env",
            "EMPTY=",
            "/bin/true",
        ])
        .expect("parse ferros launch");
        let (_, target, _, _, _) = session_parts(cli.command, false);
        let Target::Launch(spec) = target else {
            panic!("expected launch target");
        };
        assert_eq!(spec.cwd, Some(PathBuf::from("/tmp/work")));
        assert_eq!(
            spec.env.vars,
            vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "two=three".to_owned()),
                ("EMPTY".to_owned(), String::new()),
            ]
        );

        let rpc = Cli::try_parse_from(vec![
            "ferros",
            "rpc",
            "launch",
            "--cwd",
            "/tmp/rpc",
            "--env",
            "X=42",
            "/bin/true",
        ])
        .expect("parse ferros rpc launch");
        let (_, rpc_target, _, _, _) = session_parts(rpc.command, true);
        let Target::Launch(rpc_spec) = rpc_target else {
            panic!("expected rpc launch target");
        };
        assert_eq!(rpc_spec.cwd, Some(PathBuf::from("/tmp/rpc")));
        assert_eq!(rpc_spec.env.vars, vec![("X".to_owned(), "42".to_owned())]);

        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--env", "NO_EQUALS", "/bin/true"]).is_err());
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--env", "=VALUE", "/bin/true"]).is_err());
        assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--env", "NO_EQUALS", "/bin/true"]).is_err());
    }
}
