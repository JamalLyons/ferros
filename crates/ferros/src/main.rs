mod dap;
mod platform;
mod repl;

use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use ferros_core::backend::{ProcessGroup, StdioSpec};
use ferros_core::{LaunchSpec, ProcessId};
use ferros_protocol::{ErrorCode, ErrorObject};
use ferros_utils::{LogFormat, LogLevel, info, log_directory, start_file_logging};

use crate::platform::create_session;
use crate::repl::jobs::JobControl;
use crate::repl::{Debugger, Input, Target};

/// A Rust debugger for macOS arm64.
#[derive(Parser, Debug)]
#[command(name = "ferros")]
#[command(version)]
#[command(about = "A Rust debugger for macOS arm64", long_about = None)]
struct Cli
{
    /// Set the log level (error, warn, info, debug, trace); overrides `RUST_LOG`.
    /// Logs go to a file under ~/.ferros (see `ferros find-logs`), never to the terminal.
    #[arg(long, value_name = "LEVEL", global = true)]
    log_level: Option<String>,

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
    /// Print the directory that holds the Ferros log files
    FindLogs,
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
    /// SIGINT and SIGTSTP. Ferros takes the terminal back at each stop
    #[arg(long)]
    terminal: bool,
    /// Capture the program's stdout and stderr instead of sharing ferros's: ferros
    /// reads both and prints them on its own stderr, in order with its output, so
    /// its stdout carries only ferros's lines. Not with --terminal: a program that owns
    /// the terminal writes to it directly
    #[arg(long, conflicts_with = "terminal")]
    capture_output: bool,
}

/// Commands to run instead of reading them interactively.
#[derive(Args, Debug)]
struct Script
{
    /// Run the commands in FILE (one per line; `#` starts a comment), then end the session
    #[arg(long, value_name = "FILE")]
    batch: Option<PathBuf>,
    /// Run CMD (repeatable; runs after --batch), then end the session
    #[arg(long = "command", short = 'c', value_name = "CMD")]
    commands: Vec<String>,
    /// Emit contract v1 JSON lines on stdout instead of plain text; requires --batch
    /// or --command. On launch it also turns on output capture
    #[arg(long)]
    json: bool,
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

fn report_error(json: bool, code: ErrorCode, message: impl Into<String>)
{
    let message = message.into();
    if json {
        let mut out = io::stdout().lock();
        let _ = repl::json::write_error(&mut out, None, ErrorObject::new(code, message));
    } else {
        eprintln!("error: {message}");
    }
}

fn parse_logging(cli: &Cli) -> Result<(Option<LogLevel>, LogFormat), String>
{
    let level = cli.log_level.as_deref().map(str::parse::<LogLevel>).transpose()?;
    let format = cli
        .log_format
        .clone()
        .or_else(|| std::env::var("FERROS_LOG_FORMAT").ok())
        .map_or(Ok(LogFormat::Pretty), |text| text.parse::<LogFormat>())?;
    Ok((level, format))
}

fn run(logging: &mut Option<ferros_utils::LoggingSession>) -> ExitCode
{
    let cli = Cli::parse();
    let json = match &cli.command {
        Commands::Launch { script, .. } | Commands::Attach { script, .. } => script.json,
        Commands::FindLogs | Commands::Dap { .. } => false,
    };

    let (level, format) = match parse_logging(&cli) {
        Ok(parsed) => parsed,
        Err(error) => {
            report_error(json, ErrorCode::InvalidArgument, error);
            return ExitCode::FAILURE;
        }
    };

    let (script, mut target, stdin_file, give_terminal, capture_output) = match cli.command {
        Commands::FindLogs => return print_log_directory(),
        Commands::Dap { port } => return run_dap(logging, level, format, port),
        Commands::Launch {
            script,
            streams,
            program,
            args,
        } => {
            let spec = LaunchSpec::new(absolute(&program))
                .args(args)
                .process_group(ProcessGroup::New);
            (
                script,
                Target::Launch(spec),
                streams.stdin,
                streams.terminal,
                streams.capture_output || json,
            )
        }
        Commands::Attach { script, pid } => (script, Target::Attach(ProcessId::from(pid)), None, false, false),
    };

    // Logs go to a file so the session output stays deterministic (no timestamps, no colour).
    match start_file_logging(level, format) {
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
            report_error(json, ErrorCode::IoError, error.to_string());
            return ExitCode::FAILURE;
        }
    };

    // Decided before the launch: the program's stdin depends on where commands come from.
    let mode = Mode::of(lines, io::stdin().is_terminal());
    if json && !matches!(mode, Mode::Batch(_)) {
        report_error(json, ErrorCode::InvalidArgument, "--json requires --batch or --command");
        return ExitCode::FAILURE;
    }
    if json && give_terminal {
        report_error(json, ErrorCode::InvalidArgument, "--json cannot be used with --terminal");
        return ExitCode::FAILURE;
    }
    if let Target::Launch(spec) = &mut target {
        let stdin_file = stdin_file.map(|path| absolute(&path));
        if let Some(path) = &stdin_file
            && let Err(error) = std::fs::File::open(path)
        {
            report_error(json, ErrorCode::IoError, format!("{}: {error}", path.display()));
            return ExitCode::FAILURE;
        }
        spec.stdin = debuggee_stdin(stdin_file, &mode, json);
    }

    let mut jobs = match platform::job_control(give_terminal, io::stdin().is_terminal()) {
        Ok(jobs) => jobs,
        Err(error) => {
            report_error(
                json,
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
                report_error(json, ErrorCode::OsError, format!("--capture-output: {error}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    if run_session(target, mode, &mut *jobs, capture, json) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Run `ferros dap` with file logging (stdout carries only DAP messages).
fn run_dap(
    logging: &mut Option<ferros_utils::LoggingSession>,
    level: Option<LogLevel>,
    format: LogFormat,
    port: Option<u16>,
) -> ExitCode
{
    match start_file_logging(level, format) {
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

/// The launched program's stdin: `file` when given; otherwise `/dev/null` in pipe mode
/// and `--json` mode, where ferros reserves stdin for its own protocol or must not let
/// the program read it, and ferros's own stdin in the others.
fn debuggee_stdin(file: Option<PathBuf>, mode: &Mode, json: bool) -> StdioSpec
{
    match (file, mode) {
        (Some(path), _) => StdioSpec::Path(path),
        (None, _) if json => StdioSpec::Null,
        (None, Mode::Pipe) => StdioSpec::Null,
        (None, Mode::Batch(_) | Mode::Terminal) => StdioSpec::Inherit,
    }
}

/// Start the session and run the command loop. Returns `true` when nothing failed.
fn run_session(
    target: Target,
    mode: Mode,
    jobs: &mut dyn JobControl,
    capture: Option<Box<dyn ferros_core::controller::StdioCapture>>,
    json: bool,
) -> bool
{
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();

    let stdin = io::stdin();
    let input = match mode {
        Mode::Batch(lines) => Input::Lines(lines.into()),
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
    let started =
        create_session().and_then(|session| Debugger::start(session, target, platform::terminal_signals(), capture));
    let (mut debugger, message) = match started {
        Ok(started) => started,
        Err(error) => {
            if json {
                let _ = repl::json::write_error(&mut out, None, ErrorObject::from(&error));
            } else {
                let _ = writeln!(err, "error: {error}");
            }
            return false;
        }
    };
    info!("{message}");
    if json {
        let pid = match debugger.controller.status() {
            Ok(status) => {
                let Some(pid) = status.pid else {
                    let _ = repl::json::write_error(
                        &mut out,
                        None,
                        ErrorObject::new(ErrorCode::InternalError, "started session has no pid"),
                    );
                    return false;
                };
                pid
            }
            Err(error) => {
                let _ = repl::json::write_error(&mut out, None, ErrorObject::from(&error));
                return false;
            }
        };
        if let Err(error) = repl::json::write_event(&mut out, repl::json::started_event(launched, pid)) {
            let _ = writeln!(err, "error: {error}");
            return false;
        }
        return repl::run_json(&mut debugger, input, &mut out, &mut err, &interrupt, jobs);
    }

    let _ = writeln!(out, "{message}");

    if matches!(&input, Input::Editor(..)) {
        let _ = writeln!(out, "Type 'help' for the commands; 'quit' or Ctrl-D ends the session.");
    }
    repl::run(&mut debugger, input, &mut out, &mut err, &interrupt, jobs)
}

#[cfg(test)]
mod tests
{
    use super::*;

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
    fn json_flag_is_accepted_on_launch_and_attach_and_rejected_elsewhere()
    {
        assert!(Cli::try_parse_from(vec!["ferros", "launch", "--json", "-c", "status", "/bin/true"]).is_ok());
        assert!(Cli::try_parse_from(vec!["ferros", "attach", "--json", "-c", "status", "123"]).is_ok());
        assert!(Cli::try_parse_from(["ferros", "find-logs", "--json"]).is_err());
        assert!(Cli::try_parse_from(["ferros", "dap", "--json"]).is_err());
    }
}
