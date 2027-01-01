//! The `ferros` CLI entry point: argument parsing, subcommand dispatch, session startup,
//! and mode selection (TUI, REPL, JSON-lines, JSON-RPC, DAP).
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- CLI arguments ----`: `AFTER_HELP`, `Cli`, `Commands`, `RpcTarget`, `TuiOptions`, `Streams`, `Script`.
//! - `---- Entry point and dispatch ----`: `choose_ui`, `QUICKSTART`, `parse_cli`, `main`, `build_cargo_target`, `PIPED_COMMANDS`, `report_error`, `write_wire_error`, `parse_logging`, `run`.
//! - `---- Session preparation ----`: `take_stdin_tty`, `open_capture`, `session_defaults`, `prepare_launch_stdin`, `tui_settings`, `session_parts`, `wire_format`, `resigned_copy_notice`, `prepare_launch_options`, `LogSetup`, `opens_tui`, `Notices`.
//! - `---- Subcommand runners ----`: `run_tui_command`, `run_tui_launcher`, `start_launcher_choice`, `run_dap`, `print_log_directory`, `start_error_hint`.
//! - `---- Session execution ----`: `Mode`, `debuggee_stdin`, `Start`, `run_session`, `start_debugger`.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]
mod cargo;
mod clean;
mod config;
mod dap;
#[cfg(test)]
mod docs_gen;
mod launch_options;
mod notices;
mod platform;
mod repl;
mod report;
mod rpc;
mod setup;
mod slow_start;
mod source_map;
mod termination;
mod tui;

use std::collections::VecDeque;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use ferros_controller::SourceMap;
use ferros_core::backend::{ProcessGroup, StdioSpec};
use ferros_core::{LaunchSpec, ProcessId};
use ferros_protocol::{ErrorCode, ErrorObject};
use ferros_utils::{LogFilter, LogFormat, info, log_directory, start_file_logging};

use crate::launch_options::{LaunchOptions, ProgramLine, absolute};
use crate::platform::create_session;
use crate::repl::jobs::JobControl;
use crate::repl::{Debugger, Input, OutputFormat, SessionDefaults, Target};
use crate::rpc::wire::Framing;
use crate::source_map::SourceMaps;

// ---- CLI arguments ----

/// Footer of `ferros --help`: how scripts and coding agents drive Ferros, then where to
/// ask questions and report bugs.
const AFTER_HELP: &str = "Scripts and coding agents: add --json to launch or attach for one JSON object per line \
                          (or use `ferros rpc`); an error's `code` is stable and its `detail.remedy` says what to \
                          do next.\nAgents: https://ferros.jamallyons.com/docs/agents/\nError codes: \
                          https://ferros.jamallyons.com/docs/error-codes/\n\nCommunity: \
                          https://discord.gg/THJnqmUSuC\nBug reports: https://github.com/JamalLyons/ferros/issues";

/// A Rust debugger for macOS arm64.
#[derive(Parser, Debug)]
#[command(name = "ferros")]
#[command(version)]
#[command(about = "A Rust debugger for macOS arm64", long_about = None)]
#[command(after_help = AFTER_HELP)]
struct Cli
{
    /// Set the log level (error, warn, info, debug, trace) or `RUST_LOG`-style
    /// directives (`info,ferros_core=trace`); overrides `RUST_LOG` and config `log.level`.
    /// Logs go to a file under ~/.ferros (see `ferros find-logs`), never to the terminal.
    #[arg(long, value_name = "FILTER", global = true)]
    log_level: Option<String>,

    /// Write the log to this file instead of ~/.ferros; overrides `FERROS_LOG_FILE` and config
    /// `log.file`.
    #[arg(long, value_name = "PATH", global = true)]
    log_file: Option<PathBuf>,

    /// Set the log format of the log file (pretty, json); overrides `FERROS_LOG_FORMAT` and
    /// config `log.format`.
    #[arg(long, value_name = "FORMAT", global = true)]
    log_format: Option<String>,

    /// Look for source files whose recorded path starts with FROM in DIR (repeatable), for a
    /// program built with replaced paths, such as Cargo's `trim-paths`; `.` is the start of
    /// every relative path. Goes over the map Cargo writes beside the program
    /// (`<program>.trim-paths.json`), which goes over config `[source.map]`.
    #[arg(long, value_name = "FROM=DIR", global = true, value_parser = source_map::parse_prefix)]
    source_map: Vec<ferros_controller::SourcePrefix>,

    #[command(subcommand)]
    command: Commands,
}

#[allow(
    clippy::large_stack_arrays,
    reason = "the derived `Subcommand` code builds arrays of `&str` (a known false positive)"
)]
#[derive(Subcommand, Debug)]
enum Commands
{
    /// Launch a program, stopped at its entry, and debug it
    ///
    /// Everything after PROGRAM goes to the program: `ferros launch ./prog --flag value`
    /// (`./prog -- --flag value` is the same). Ferros's own options come before PROGRAM.
    ///
    /// So it also works as a Cargo runner and as nextest's debugger:
    /// `cargo nextest run --debugger "ferros launch" <TEST>`.
    #[command(override_usage = "ferros launch [OPTIONS] <PROGRAM> [ARGS]...")]
    Launch
    {
        #[command(flatten)]
        script: Script,
        #[command(flatten)]
        streams: Streams,
        #[command(flatten)]
        launch: LaunchOptions,
        #[command(flatten)]
        line: ProgramLine,
    },
    /// Build the Cargo project's binary and debug it, stopped at its entry
    ///
    /// Builds in the current directory (or `--manifest-path`) and launches the one binary
    /// built; `--bin` or `--example` picks one when the project has several. The program gets
    /// the working directory, environment and library path `cargo run` gives it. Program
    /// arguments go after `--`.
    Run
    {
        #[command(flatten)]
        target: cargo::RunTarget,
        #[command(flatten)]
        script: Script,
        #[command(flatten)]
        streams: Streams,
        #[command(flatten)]
        launch: LaunchOptions,
        /// Arguments passed to the program (after `--`)
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Build a Cargo test binary and debug it, stopped at its entry
    ///
    /// Builds the tests and launches one test binary with `[FILTER] --nocapture`, then the
    /// arguments after `--`. When the project has several, FILTER picks the only one with a
    /// matching test: each is started once without the debugger to list its tests. `--lib`,
    /// `--bin`, `--test`, `--bench` or `--example` names one instead. The tests get the working directory,
    /// environment and library path `cargo test` gives them. Doctests are not debugged.
    Test
    {
        #[command(flatten)]
        target: cargo::TestTarget,
        #[command(flatten)]
        script: Script,
        #[command(flatten)]
        streams: Streams,
        #[command(flatten)]
        launch: LaunchOptions,
        /// Run only the tests whose name contains FILTER (passed to the test binary), and debug
        /// the test binary that has them
        #[arg(value_name = "FILTER")]
        filter: Option<String>,
        /// Arguments passed to the test binary after FILTER and `--nocapture` (after `--`)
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
    /// Open the terminal UI launcher to pick a binary to launch or a running process to attach to
    Tui(TuiOptions),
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
    /// Remove Ferros logs, caches, and saved session state
    ///
    /// Removes log files (`~/.ferros`), companion DWARF caches (`~/.cache/ferros/debuginfo`),
    /// re-signed target copies (`$TMPDIR/ferros-resign`), recent TUI launches, and REPL/TUI
    /// command history. Keeps `config.toml` unless `--include-config` is passed.
    Clean
    {
        /// Print what would be removed without deleting anything
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Also remove `config.toml` (kept by default)
        #[arg(long)]
        include_config: bool,
    },
    /// Print, create, or validate the config file (`config.toml`)
    Config
    {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print system and permission diagnostics for bug reports
    ///
    /// Collects version, OS, toolchain, code-signature, entitlement, Developer Tools,
    /// taskport authorization, and SIP facts without using sudo or writing files.
    /// Home-directory paths are redacted as `~` and no environment variables are printed.
    /// Text output ends with a short link to file a GitHub issue; `--issue-url` prints a
    /// prefilled issue URL instead. With `--json`, prints one JSON object (`type:
    /// "report"`, `schema: 1`; omits any issue URL).
    Report
    {
        /// Print one JSON object instead of human-readable text
        #[arg(long, conflicts_with = "issue_url")]
        json: bool,
        /// End the text output with a GitHub issue URL prefilled with the report
        #[arg(long)]
        issue_url: bool,
        /// Also inspect the target executable you were trying to debug
        #[arg(long, value_name = "BINARY")]
        target: Option<PathBuf>,
        /// Optional stable error code from a failure (for example `permission_denied`)
        #[arg(value_name = "CODE")]
        code: Option<String>,
    },
    /// Sign this ferros binary with the debugger entitlement it needs (macOS)
    ///
    /// Re-signs the running `ferros` executable ad hoc with
    /// `com.apple.security.cs.debugger`, so a `cargo install ferros` build can call
    /// `task_for_pid`. Needs `codesign` (Xcode command-line tools), not sudo. Changes
    /// nothing when the entitlement is already present; refuses a Homebrew install
    /// (`brew reinstall ferros` restores it) or a binary this user cannot write.
    Setup,
}

/// What `ferros config` does.
#[derive(Subcommand, Debug, Clone, Copy)]
enum ConfigAction
{
    /// Print the config file's path, from `XDG_CONFIG_HOME` or `HOME`, whether or not it exists
    Path,
    /// Write a commented `config.toml` with every key at its default, if there is none
    Init
    {
        /// Replace an existing config file
        #[arg(long)]
        force: bool,
    },
    /// Validate the config file: print each error with its key path and exit non-zero on any
    ///
    /// A missing file passes: the built-in defaults apply.
    Check,
}

/// What `ferros rpc` debugs.
#[derive(Subcommand, Debug)]
enum RpcTarget
{
    /// Launch a program, stopped at its entry; its stdout and stderr become
    /// `event/output` notifications
    ///
    /// Everything after PROGRAM goes to the program, as for `ferros launch`.
    #[command(override_usage = "ferros rpc launch [OPTIONS] <PROGRAM> [ARGS]...")]
    Launch
    {
        /// Feed FILE to the program's stdin (otherwise /dev/null)
        #[arg(long, value_name = "FILE")]
        stdin: Option<PathBuf>,
        #[command(flatten)]
        launch: LaunchOptions,
        #[command(flatten)]
        line: ProgramLine,
    },
    /// Attach to a running process by PID
    Attach
    {
        /// Process ID (PID) to attach to
        pid: u32,
    },
}

/// Options for `ferros tui`.
#[derive(Args, Debug)]
struct TuiOptions
{
    /// Run CMD (repeatable) after the target starts, before the first stop is shown
    #[arg(long = "command", short = 'c', value_name = "CMD")]
    commands: Vec<String>,
    /// When to use color [default: auto]. `auto` uses color unless `NO_COLOR` is set and
    /// non-empty; bold, reverse and glyphs carry the meaning without it. Overrides
    /// `NO_COLOR` and config `tui.color`
    #[arg(long, value_name = "WHEN", value_enum)]
    color: Option<tui::ColorChoice>,
    /// Draw ASCII glyphs and `+-|` borders instead of Unicode symbols and box drawing
    /// (also `FERROS_ASCII=1` and config `tui.ascii`)
    #[arg(long)]
    ascii: bool,
    /// Start with mouse capture off, so the terminal selects text as usual (overrides
    /// config `tui.mouse`)
    #[arg(long)]
    no_mouse: bool,
}

/// Where a launched program's standard streams go.
#[allow(
    clippy::large_stack_arrays,
    reason = "the derived `Args` code builds arrays of `&str` (a known false positive)"
)]
#[expect(clippy::struct_excessive_bools, reason = "independent command-line flags, one field each")]
#[derive(Args, Debug)]
struct Streams
{
    /// Feed FILE to the program's stdin. Terminal reads otherwise stop the background
    /// program with SIGTTIN; piped commands and `--json` mode give it /dev/null unless
    /// `--stdin FILE` is passed; plain batch stdin is inherited, and so is input piped to
    /// `run` or `test` with --json and commands. With --tui, `--stdin tty`
    /// runs the program on a terminal of its own that the Output pane types into
    /// (`Enter` there; `Esc` leaves)
    #[arg(long, value_name = "FILE")]
    stdin: Option<PathBuf>,
    /// Give the program the terminal while it runs, so it can read typed input and
    /// change terminal settings. Ctrl-C and Ctrl-Z then stop the program with
    /// SIGINT and SIGTSTP. Ferros takes the terminal back at each stop. Not with --tui;
    /// keeps the line REPL (config `launch.terminal` does this whenever the line REPL runs
    /// on a terminal)
    #[arg(long, conflicts_with = "tui")]
    terminal: bool,
    /// Keep the terminal from the program even when config `launch.terminal` is true
    #[arg(long, conflicts_with = "terminal")]
    no_terminal: bool,
    /// Capture the program's stdout and stderr instead of sharing ferros's: ferros
    /// reads both and prints them on its own stderr, in order with its output, so
    /// its stdout carries only ferros's lines. Not with --terminal: a program that owns
    /// the terminal writes to it directly (also config `launch.capture_output`)
    #[arg(long, conflicts_with = "terminal")]
    capture_output: bool,
    /// Share ferros's stdout and stderr with the program even when config
    /// `launch.capture_output` is true (--json and the TUI still capture)
    #[arg(long, conflicts_with = "capture_output")]
    no_capture_output: bool,
    /// The program reads ferros's stdin even with `--json`: `ferros run` and `ferros test`
    /// with commands and piped input.
    #[arg(skip)]
    pass_stdin: bool,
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
    /// FILE (or `--stdin tty`) is passed. --command lines run first
    #[arg(long, conflicts_with_all = ["batch", "json"])]
    tui: bool,
    /// Use the line REPL instead of the terminal UI on an interactive terminal
    #[arg(long, conflicts_with = "tui")]
    no_tui: bool,
    /// In the TUI: when to use color [default: auto]. `auto` uses color unless `NO_COLOR` is
    /// set and non-empty; bold, reverse and glyphs carry the meaning without it. Overrides
    /// `NO_COLOR` and config `tui.color`
    #[arg(long, value_name = "WHEN", value_enum, conflicts_with = "no_tui")]
    color: Option<tui::ColorChoice>,
    /// In the TUI: draw ASCII glyphs and `+-|` borders instead of Unicode symbols and box
    /// drawing (also `FERROS_ASCII=1` and config `tui.ascii`)
    #[arg(long, conflicts_with = "no_tui")]
    ascii: bool,
    /// In the TUI: start with mouse capture off, so the terminal selects text as usual (the
    /// mouse is on by default; every mouse action also has a key; `:mouse on` turns it on).
    /// Overrides config `tui.mouse`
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

    /// Whether this session would read plain-text commands from a stdin that is not a
    /// terminal (`stdin_is_terminal`).
    const fn reads_commands_from(&self, stdin_is_terminal: bool) -> bool
    {
        !stdin_is_terminal && self.batch.is_none() && self.commands.is_empty() && !self.json && !self.tui
    }

    /// Whether this session opens the TUI: with `--tui`; otherwise when `terminals` (stdin
    /// and stdout are both a terminal), no `--no-tui`, `--batch`, `--command`, `--json` or
    /// `--terminal` (`give_terminal`) is given, and `default_ui` (the config file's) is not
    /// `repl` (`docs/design/tui.md`, decision 2).
    fn opens_tui(&self, give_terminal: bool, terminals: bool, default_ui: Option<config::DefaultUi>) -> bool
    {
        if self.tui {
            return true;
        }
        let scripted = self.batch.is_some() || !self.commands.is_empty() || self.json;
        if self.no_tui || scripted || give_terminal || !terminals {
            return false;
        }
        default_ui != Some(config::DefaultUi::Repl)
    }
}

// ---- Entry point and dispatch ----

/// Set `--tui` on a `launch` or `attach` that opens the TUI: without `--tui` or `--no-tui`,
/// an interactive terminal (`terminals`) opens it unless config `default_ui` is `repl`
/// (decision 2).
fn choose_ui(command: &mut Commands, terminals: bool, default_ui: Option<config::DefaultUi>)
{
    match command {
        Commands::Launch { script, streams, .. } => {
            script.tui = script.opens_tui(streams.terminal, terminals, default_ui);
        }
        Commands::Attach { script, .. } => script.tui = script.opens_tui(false, terminals, default_ui),
        Commands::Tui { .. }
        | Commands::Run { .. }
        | Commands::Test { .. }
        | Commands::Rpc { .. }
        | Commands::Dap { .. }
        | Commands::FindLogs
        | Commands::Clean { .. }
        | Commands::Config { .. }
        | Commands::Report { .. }
        | Commands::Setup => {}
    }
}

/// The quickstart `ferros` prints with no subcommand on a terminal when config
/// `default_ui = "repl"` keeps it from opening `ferros tui`; the usage line follows it.
const QUICKSTART: &str = "Ferros, a Rust debugger for macOS arm64. To start:
  ferros launch ./target/debug/my-app   debug a program, stopped at its entry
  ferros attach <PID>                   debug a running process
  ferros tui                            pick a program or process in the terminal UI";

/// Parse the command line. With no subcommand on an interactive terminal (stdin and stdout),
/// open `ferros tui`, or print [`QUICKSTART`] and the usage and exit 0 when config
/// `default_ui = "repl"`; elsewhere clap's usage error stands (exit 2), so scripts see the
/// same failure as before.
fn parse_cli() -> Result<Cli, ExitCode>
{
    let error = match Cli::try_parse() {
        Ok(cli) => return Ok(cli),
        Err(error) => error,
    };
    let terminals = io::stdin().is_terminal() && io::stdout().is_terminal();
    let missing = matches!(
        error.kind(),
        clap::error::ErrorKind::MissingSubcommand | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
    if !missing || !terminals {
        error.exit();
    }
    if config::load_from_env().config.default_ui == Some(config::DefaultUi::Repl) {
        let usage = <Cli as clap::CommandFactory>::command().render_usage();
        println!("{QUICKSTART}\n\n{usage}\n\nRun 'ferros --help' for every command and option.");
        return Err(ExitCode::SUCCESS);
    }
    // The global flags given (`--log-level`) apply to the launcher too.
    Ok(Cli::parse_from(std::env::args_os().chain([std::ffi::OsString::from("tui")])))
}

fn main() -> ExitCode
{
    // Cargo calling back for `ferros run` or `ferros test`: not a command line of ours.
    if let Some(code) = cargo::report_to_ferros(std::env::args_os()) {
        return code;
    }
    let mut cli = match parse_cli() {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    if let Err(code) = build_cargo_target(&mut cli.command) {
        return code;
    }
    if let Commands::Report {
        json,
        issue_url,
        target,
        code,
    } = cli.command
    {
        let format = if json {
            report::Format::Json
        } else if issue_url {
            report::Format::TextWithIssueUrl
        } else {
            report::Format::Text
        };
        return report::run(format, target.as_deref(), code.as_deref());
    }
    if let Commands::Setup = cli.command {
        return setup::run(&mut io::stdout().lock(), &mut io::stderr().lock());
    }
    if let Commands::Clean { dry_run, include_config } = cli.command {
        return clean::run(clean::Options { dry_run, include_config });
    }
    if let Commands::Config { action } = cli.command {
        return run_config(action);
    }
    // The logging session owns the log worker. It lives until `main` returns, so the
    // records written just before exit (the last one is below) reach the file.
    let mut logging = None;
    let code = run(cli, &mut logging);
    info!("ferros exiting");
    code
}

/// Turn `ferros run` or `ferros test` into the `ferros launch` of what Cargo starts
/// ([`cargo::start`]): its program, arguments, working directory and environment, under
/// `--cwd` and `--env`. Any other command is left as it is. A failed build or an ambiguous
/// pick is reported (in `--json`'s wire format when given) and exits non-zero.
fn build_cargo_target(command: &mut Commands) -> Result<(), ExitCode>
{
    let placeholder = Commands::FindLogs;
    let (build, script, mut streams, mut launch, words) = match std::mem::replace(command, placeholder) {
        Commands::Run {
            target,
            script,
            streams,
            launch,
            args,
        } => {
            let words = cargo::Words { filter: None, args };
            (cargo::Build::Run(target), script, streams, launch, words)
        }
        Commands::Test {
            target,
            script,
            streams,
            launch,
            filter,
            args,
        } => (
            cargo::Build::Test(target),
            script,
            streams,
            launch,
            cargo::Words { filter, args },
        ),
        other => {
            *command = other;
            return Ok(());
        }
    };
    let wire = script.json.then_some(Framing::Lines);
    let stdin_is_terminal = io::stdin().is_terminal();
    streams.pass_stdin = !stdin_is_terminal && (script.batch.is_some() || !script.commands.is_empty());
    if script.reads_commands_from(stdin_is_terminal) {
        report_error(
            wire,
            ErrorCode::InvalidArgument,
            format!("{}: {PIPED_COMMANDS}", build.command_name()),
        );
        return Err(ExitCode::FAILURE);
    }
    let start = cargo::start(&build, &words, &launch).map_err(|error| {
        let code = match error {
            cargo::CargoError::Ambiguous(_)
            | cargo::CargoError::NoExecutable(_)
            | cargo::CargoError::NoTestMatched(_)
            | cargo::CargoError::OwnRunner(_) => ErrorCode::InvalidArgument,
            cargo::CargoError::Spawn(_) | cargo::CargoError::Failed(_) => ErrorCode::IoError,
        };
        report_error(wire, code, error.to_string());
        ExitCode::FAILURE
    })?;
    launch.cwd.get_or_insert(start.cwd);
    // A later entry overrides an earlier one, so `--env` wins.
    launch.env.splice(0..0, start.env);
    *command = Commands::Launch {
        script,
        streams,
        launch,
        line: ProgramLine {
            program: start.program,
            args: start.args,
        },
    };
    Ok(())
}

/// Why `ferros run` and `ferros test` refuse piped input with no commands given: Cargo would
/// hand it to the program, and the line REPL would read it as commands.
const PIPED_COMMANDS: &str = "stdin is not a terminal, so there is nowhere to type commands; give them with -c CMD or \
                              --batch FILE and the program reads this input, or use --json to send requests on stdin";

/// Run `ferros config <action>` on this process's config file.
fn run_config(action: ConfigAction) -> ExitCode
{
    let file = config::path_from_env();
    let (mut out, mut err) = (io::stdout().lock(), io::stderr().lock());
    match action {
        ConfigAction::Path => config::cli::path(file.as_deref(), &mut out, &mut err),
        ConfigAction::Init { force } => config::cli::init(file.as_deref(), force, &mut out, &mut err),
        ConfigAction::Check => {
            let home = config::home_from_env();
            config::cli::check(file.as_deref(), home.as_deref(), &mut out, &mut err)
        }
    }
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

/// The log filter, format and file: the flags, then `RUST_LOG`, `FERROS_LOG_FORMAT` and
/// `FERROS_LOG_FILE`, then config `[log]` ([`config::log_filter`] and the others).
fn parse_logging(cli: &Cli, log: &config::Log) -> Result<LogSetup, String>
{
    let flag = cli.log_level.as_deref().map(str::parse::<LogFilter>).transpose()?;
    let level = config::log_filter(flag, std::env::var_os("RUST_LOG").as_deref(), log);
    let env_format = std::env::var("FERROS_LOG_FORMAT").ok();
    let format = config::log_format(cli.log_format.as_deref(), env_format.as_deref(), log)?;
    let file = config::log_file(cli.log_file.clone(), std::env::var_os("FERROS_LOG_FILE").as_deref(), log);
    Ok(LogSetup { level, format, file })
}

fn run(mut cli: Cli, logging: &mut Option<ferros_utils::LoggingSession>) -> ExitCode
{
    // Read once, before any UI opens.
    let loaded = config::load_from_env();
    let terminals = io::stdin().is_terminal() && io::stdout().is_terminal();
    choose_ui(&mut cli.command, terminals, loaded.config.default_ui);
    // Its errors go to stderr, or to the TUI's Console once the screen is open.
    let mut notices = Notices::new(opens_tui(&cli.command, terminals));
    loaded.report().into_iter().for_each(|report| notices.push(report));
    let wire = wire_format(&cli.command);
    let json = wire.is_some();

    let logs = match parse_logging(&cli, &loaded.config.log) {
        Ok(parsed) => parsed,
        Err(error) => {
            report_error(wire, ErrorCode::InvalidArgument, error);
            return ExitCode::FAILURE;
        }
    };

    let mut defaults = session_defaults(&loaded.config, std::mem::take(&mut cli.source_map));
    let prepared = prepare_launch_options(&mut cli.command, &mut notices, &mut defaults.source_maps);
    let Ok(stop_at_main) = prepared.inspect_err(|error| report_error(wire, ErrorCode::IoError, error)) else {
        return ExitCode::FAILURE;
    };

    let stdin_is_terminal = io::stdin().is_terminal();
    let pass_stdin = matches!(&cli.command, Commands::Launch { streams, .. } if streams.pass_stdin);
    let (script, mut target, mut stdin_file, give_terminal, capture_output) = match cli.command {
        Commands::FindLogs => return print_log_directory(),
        Commands::Tui(options) => return run_tui_command(logging, &logs, terminals, &loaded, options, &defaults, notices),
        Commands::Dap { port } => {
            // Before any client `launch` or `attach`, and on stderr so DAP stdout stays a protocol stream.
            platform::warn_if_missing_debugger_entitlement();
            return run_dap(logging, &logs, port, defaults.source_maps);
        }
        command => session_parts(command, json, stdin_is_terminal, loaded.config.launch),
    };
    if script.tui && !terminals {
        eprintln!("error: {}", tui::NEEDS_TERMINAL);
        return ExitCode::FAILURE;
    }
    let tty = take_stdin_tty(&target, &mut stdin_file, script.tui);
    let Ok(program_input) = tty.inspect_err(|error| report_error(wire, ErrorCode::InvalidArgument, *error)) else {
        return ExitCode::FAILURE;
    };

    // Logs go to a file so the session output stays deterministic (no timestamps, no colour).
    *logging = logs.start((!json).then_some(&mut notices));

    let lines = match script.lines() {
        Ok(lines) => lines,
        Err(error) => {
            report_error(wire, ErrorCode::IoError, error.to_string());
            return ExitCode::FAILURE;
        }
    };

    let history = config::history(
        std::env::var_os("FERROS_HISTORY"),
        config::home_from_env().as_deref(),
        &loaded.config.repl,
    );
    // Decided before the launch: the program's stdin depends on where commands come from.
    let mode = if script.tui {
        let mut settings = tui_settings(&script, &loaded, history.clone());
        settings.program_input = program_input;
        // `start` first of the startup lines, which run before the first stop is shown.
        let lines = stop_at_main
            .then(|| "start".to_owned())
            .into_iter()
            .chain(lines.unwrap_or_default());
        Mode::Tui(lines.collect(), Box::new(settings))
    } else {
        Mode::of(lines, io::stdin().is_terminal())
    };
    if json && give_terminal {
        report_error(wire, ErrorCode::InvalidArgument, "--json cannot be used with --terminal");
        return ExitCode::FAILURE;
    }
    if let Err(error) = prepare_launch_stdin(&mut target, stdin_file, &mode, json && !pass_stdin) {
        report_error(wire, ErrorCode::IoError, error);
        return ExitCode::FAILURE;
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

    let capture = match open_capture(capture_output, program_input) {
        Ok(capture) => capture,
        Err(error) => {
            report_error(wire, ErrorCode::OsError, error);
            return ExitCode::FAILURE;
        }
    };

    let start = Start {
        history,
        defaults,
        notices,
        stop_at_main,
    };
    if run_session(target, mode, &mut *jobs, capture, wire, start) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ---- Session preparation ----

/// The `--stdin` value that runs the program on a terminal of its own (with `--tui`).
const STDIN_TTY: &str = "tty";

/// Whether a launch's `--stdin` is `tty`, the program on a terminal of its own typed into
/// from the Output pane; it then leaves `stdin_file` empty. Fails without the TUI (`tui`).
fn take_stdin_tty(target: &Target, stdin_file: &mut Option<PathBuf>, tui: bool) -> Result<bool, &'static str>
{
    if !matches!(target, Target::Launch(_)) || stdin_file.as_deref() != Some(Path::new(STDIN_TTY)) {
        return Ok(false);
    }
    if !tui {
        return Err("--stdin tty needs --tui");
    }
    *stdin_file = None;
    Ok(true)
}

/// Open host stdio capture pipes when `enabled`, or a pseudo-terminal for the program when
/// `terminal` (`--stdin tty`).
fn open_capture(enabled: bool, terminal: bool) -> Result<Option<Box<dyn ferros_controller::StdioCapture>>, String>
{
    if terminal {
        platform::pty_capture()
            .map(Some)
            .map_err(|error| format!("--stdin tty: {error}"))
    } else if enabled {
        platform::stdio_capture()
            .map(Some)
            .map_err(|error| format!("--capture-output: {error}"))
    } else {
        Ok(None)
    }
}

/// Starting session defaults from the loaded config file, with the `--source-map` prefixes.
fn session_defaults(config: &config::Config, source_map: Vec<ferros_controller::SourcePrefix>) -> SessionDefaults
{
    SessionDefaults {
        step_filter: config.session.step_filter.unwrap_or_default(),
        catch_panic: config.session.catch_panic.unwrap_or(false),
        signals: config.session.signals.clone(),
        format: config.values.format(),
        source_maps: SourceMaps {
            flag: SourceMap::new(source_map),
            config: SourceMap::new(config.source.map.iter().cloned()),
            resigned: None,
        },
    }
}

/// Validate `--stdin FILE` (when set) and configure `spec.stdin` on a launch target.
fn prepare_launch_stdin(target: &mut Target, stdin_file: Option<PathBuf>, mode: &Mode, json: bool) -> Result<(), String>
{
    if let Target::Launch(spec) = target {
        let stdin_file = stdin_file.map(|path| absolute(&path));
        if let Some(path) = &stdin_file
            && let Err(error) = std::fs::File::open(path)
        {
            return Err(format!("{}: {error}", path.display()));
        }
        spec.stdin = debuggee_stdin(stdin_file, mode, json);
    }
    Ok(())
}

/// The TUI's final settings: `script`'s flags over the environment over `loaded`'s `[tui]`.
fn tui_settings(script: &Script, loaded: &config::Loaded, history: Option<PathBuf>) -> tui::Settings
{
    let section = &loaded.config.tui;
    tui::Settings {
        color: config::color(script.color, std::env::var_os("NO_COLOR").as_deref(), section),
        ascii: config::ascii(script.ascii, std::env::var_os("FERROS_ASCII").as_deref(), section),
        config: tui::ConfigSource {
            path: loaded.path.clone(),
            home: config::home_from_env(),
            no_mouse: script.no_mouse,
        },
        section: section.clone(),
        errors: loaded.section_errors("tui"),
        history,
        program_input: false,
        notices: Vec::new(),
    }
}

/// What a `launch`, `attach` or `rpc` command debugs, and how: the script, the target,
/// the program's stdin file, whether it gets the terminal and whether its output is
/// captured (always with a wire format, `json`, and in the TUI). A `launch`'s flags go over
/// config `[launch]` (`launch`); `launch.terminal` applies only to the line REPL with a
/// terminal on stdin (`stdin_is_terminal`).
fn session_parts(
    command: Commands,
    json: bool,
    stdin_is_terminal: bool,
    config: config::Launch,
) -> (Script, Target, Option<PathBuf>, bool, bool)
{
    let launch = |line: ProgramLine, options: LaunchOptions| {
        let mut spec = LaunchSpec::new(absolute(&line.program))
            .args(line.args)
            .process_group(ProcessGroup::New);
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
            line,
        } => {
            let repl_on_terminal = !json && !script.tui && stdin_is_terminal && !streams.capture_output;
            let terminal = config::terminal(streams.terminal, streams.no_terminal, repl_on_terminal, config);
            let capture = config::capture_output(streams.capture_output, streams.no_capture_output, terminal, config)
                || json
                || script.tui;
            (script, launch(line, options), streams.stdin, terminal, capture)
        }
        Commands::Attach { script, pid } => (script, Target::Attach(ProcessId::from(pid)), None, false, false),
        Commands::Rpc { target } => {
            let script = Script {
                batch: None,
                commands: Vec::new(),
                json: true,
                tui: false,
                no_tui: true,
                color: None,
                ascii: false,
                no_mouse: false,
            };
            match target {
                RpcTarget::Launch {
                    stdin,
                    launch: options,
                    line,
                } => (script, launch(line, options), stdin, false, true),
                RpcTarget::Attach { pid } => (script, Target::Attach(ProcessId::from(pid)), None, false, false),
            }
        }
        Commands::Tui { .. }
        | Commands::Run { .. }
        | Commands::Test { .. }
        | Commands::FindLogs
        | Commands::Clean { .. }
        | Commands::Config { .. }
        | Commands::Report { .. }
        | Commands::Setup
        | Commands::Dap { .. } => {
            unreachable!("handled before a session is started")
        }
    }
}

/// The wire format of stdout: contract v1 JSON lines for `--json`, JSON-RPC for `rpc`.
fn wire_format(command: &Commands) -> Option<Framing>
{
    match command {
        Commands::Launch { script, .. }
        | Commands::Run { script, .. }
        | Commands::Test { script, .. }
        | Commands::Attach { script, .. } => script.json.then_some(Framing::Lines),
        Commands::Rpc { .. } => Some(Framing::JsonRpc),
        Commands::Tui { .. }
        | Commands::FindLogs
        | Commands::Clean { .. }
        | Commands::Config { .. }
        | Commands::Report { .. }
        | Commands::Setup
        | Commands::Dap { .. } => None,
    }
}

/// Notice text for a re-signed copy of `original` at `copy`.
fn resigned_copy_notice(original: &std::path::Path, copy: &std::path::Path) -> String
{
    format!(
        "note: debugging a re-signed copy of {}: {}",
        original.display(),
        copy.display()
    )
}

/// Apply a launch's `--resign` (replacing the program with a re-signed copy) and return its
/// `--stop-at-main`; `false` for any other command. The copy's source map is the program's.
fn prepare_launch_options(
    command: &mut Commands,
    notices: &mut Notices,
    source_maps: &mut SourceMaps,
) -> Result<bool, String>
{
    match command {
        Commands::Launch { line, launch, .. }
        | Commands::Rpc {
            target: RpcTarget::Launch { line, launch, .. },
        } => {
            if let Some((original, copy)) = launch.resign_program(&mut line.program)? {
                notices.push(resigned_copy_notice(&original, &copy));
                source_maps.resigned = Some((copy, original));
            }
            Ok(launch.stop_at_main)
        }
        _ => Ok(false),
    }
}

/// The log filter, format and file ([`parse_logging`]).
struct LogSetup
{
    level: Option<LogFilter>,
    format: LogFormat,
    file: Option<PathBuf>,
}

impl LogSetup
{
    /// Start file logging; when it fails, say so in `notices` when given.
    fn start(&self, notices: Option<&mut Notices>) -> Option<ferros_utils::LoggingSession>
    {
        start_file_logging(self.level.as_ref(), self.format, self.file.as_deref())
            .inspect_err(|error| {
                if let Some(notices) = notices {
                    notices.push(format!("warning: logging is disabled: {error}"));
                }
            })
            .ok()
    }
}

/// Whether `command` opens the terminal UI: `ferros tui`, or a `launch` or `attach` with
/// `--tui` (or `default_ui`, already chosen), on a terminal.
fn opens_tui(command: &Commands, terminals: bool) -> bool
{
    let tui = match command {
        Commands::Tui(_) => true,
        Commands::Launch { script, .. } | Commands::Attach { script, .. } => script.tui,
        Commands::Run { .. }
        | Commands::Test { .. }
        | Commands::Rpc { .. }
        | Commands::Dap { .. }
        | Commands::FindLogs
        | Commands::Clean { .. }
        | Commands::Config { .. }
        | Commands::Report { .. }
        | Commands::Setup => false,
    };
    tui && terminals
}

/// What the CLI says before a session starts (config errors, the `--resign` copy, a
/// missing-entitlement or logging warning): printed on stderr at once, or held for the TUI,
/// whose alternate screen would hide stderr, to log in its Console.
///
/// Held lines nobody took ([`take`](Self::take)) are printed on stderr when dropped, so an
/// early failure before the TUI opens still shows them.
struct Notices
{
    /// `Some` while held for the TUI.
    held: Option<Vec<String>>,
}

impl Notices
{
    /// Held for the TUI when `tui`, otherwise printed as they come.
    const fn new(tui: bool) -> Self
    {
        Self {
            held: if tui { Some(Vec::new()) } else { None },
        }
    }

    /// Say `notice` (one or more lines, no trailing newline).
    fn push(&mut self, notice: String)
    {
        match &mut self.held {
            Some(held) => held.push(notice),
            None => eprintln!("{notice}"),
        }
    }

    /// The held notices, for the TUI; later ones are printed on stderr.
    fn take(&mut self) -> Vec<String>
    {
        self.held.take().unwrap_or_default()
    }

    /// Print the held notices on stderr now, before an error that follows them.
    fn flush(&mut self)
    {
        for notice in self.take() {
            eprintln!("{notice}");
        }
    }
}

impl Drop for Notices
{
    fn drop(&mut self)
    {
        self.flush();
    }
}

// ---- Subcommand runners ----

/// Check terminal requirements, start logging, and run `ferros tui`.
fn run_tui_command(
    logging: &mut Option<ferros_utils::LoggingSession>,
    logs: &LogSetup,
    terminals: bool,
    loaded: &config::Loaded,
    options: TuiOptions,
    defaults: &SessionDefaults,
    mut notices: Notices,
) -> ExitCode
{
    if !terminals {
        notices.flush();
        eprintln!("error: {}", tui::NEEDS_TERMINAL);
        return ExitCode::FAILURE;
    }
    *logging = logs.start(Some(&mut notices));
    run_tui_launcher(loaded, options, defaults, notices)
}

/// Run `ferros tui`: open the launch dialog / attach process picker, then hand off the
/// started session and terminal directly to the debugging TUI, which logs `notices` in its
/// Console. Closing the launcher without a session prints them on stderr instead.
fn run_tui_launcher(
    loaded: &config::Loaded,
    options: TuiOptions,
    defaults: &SessionDefaults,
    mut notices: Notices,
) -> ExitCode
{
    let history = config::history(
        std::env::var_os("FERROS_HISTORY"),
        config::home_from_env().as_deref(),
        &loaded.config.repl,
    );
    let section = &loaded.config.tui;
    let mut settings = tui::Settings {
        color: config::color(options.color, std::env::var_os("NO_COLOR").as_deref(), section),
        ascii: config::ascii(options.ascii, std::env::var_os("FERROS_ASCII").as_deref(), section),
        config: tui::ConfigSource {
            path: loaded.path.clone(),
            home: config::home_from_env(),
            no_mouse: options.no_mouse,
        },
        section: section.clone(),
        errors: loaded.section_errors("tui"),
        history,
        program_input: false,
        notices: Vec::new(),
    };
    let recent_path = loaded
        .path
        .as_ref()
        .and_then(|path| path.parent())
        .map(|dir| dir.join("recent.json"));

    if let Some(warning) = platform::missing_debugger_entitlement() {
        notices.push(warning);
    }
    let _interrupt = repl::interrupt::install();

    let started = tui::launcher::run(
        &settings,
        recent_path,
        |choice| start_launcher_choice(choice, defaults.clone()),
        platform::list_processes,
    );
    match started {
        Ok(Some(tui::launcher::Started {
            debugger,
            message,
            notices: start_notices,
            tui,
            inbox,
            program_input,
        })) => {
            info!("{message}");
            settings.notices = notices.take();
            settings.notices.extend(start_notices);
            settings.program_input = program_input;
            if tui::run_on(debugger, &message, options.commands, settings, tui, inbox) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(error) => {
            notices.flush();
            eprintln!("error: terminal UI: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Start a target chosen in `ferros tui`'s launcher dialog.
fn start_launcher_choice(choice: tui::launcher::Choice, mut defaults: SessionDefaults) -> tui::launcher::StartResult
{
    let mut notices = Vec::new();
    let (target, capture) = match choice {
        tui::launcher::Choice::Launch(req) => {
            let original = absolute(&req.program);
            let program = if req.resign {
                let copy = platform::resigned_copy(&original)
                    .map_err(|error| format!("re-signed copy of {}: {error}", req.program.display()))?;
                notices.push(resigned_copy_notice(&original, &copy));
                defaults.source_maps.resigned = Some((copy.clone(), original));
                copy
            } else {
                original
            };
            let mut spec = LaunchSpec::new(program)
                .args(req.args)
                .process_group(ProcessGroup::New)
                .stdin(StdioSpec::Null);
            if let Some(cwd) = req.cwd {
                spec = spec.cwd(absolute(&cwd));
            }
            for (key, value) in req.env {
                spec = spec.env(key, value);
            }
            let capture = if req.stdin_tty {
                platform::pty_capture().map_err(|error| format!("--stdin tty: {error}"))?
            } else {
                platform::stdio_capture().map_err(|error| format!("stdio capture: {error}"))?
            };
            (Target::Launch(spec), Some(capture))
        }
        tui::launcher::Choice::Attach(pid) => (Target::Attach(pid), None),
    };
    let (debugger, message) = create_session()
        .and_then(|session| Debugger::start_with(session, target, platform::terminal_signals(), capture, defaults))
        .map_err(|error| tui::launcher::StartError {
            message: error.to_string(),
            remedy: ErrorObject::from(&error).remedy().map(str::to_owned),
        })?;
    Ok(tui::launcher::StartOutput {
        debugger,
        message,
        notices,
    })
}

/// Run `ferros dap` with file logging (stdout carries only DAP messages).
fn run_dap(
    logging: &mut Option<ferros_utils::LoggingSession>,
    logs: &LogSetup,
    port: Option<u16>,
    maps: SourceMaps,
) -> ExitCode
{
    *logging = logs.start(Some(&mut Notices::new(false)));
    match dap::run(port, maps) {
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
/// backend's message stays front-end neutral, so the CLI adds this itself. A refused
/// launch suggests `--resign` only when `resign_applies` ([`platform::resign_hint_applies`]):
/// not when ferros itself is unsigned or macOS cannot show its authorization dialog.
fn start_error_hint(error: &ferros_core::DebuggerError, launched: bool, resign_applies: bool) -> Option<&'static str>
{
    match error {
        ferros_core::DebuggerError::PermissionDenied(_) if !launched => {
            Some("hint: to start a new process under the debugger instead, use `ferros launch <program>`")
        }
        ferros_core::DebuggerError::PermissionDenied(_) if resign_applies => Some(
            "hint: if the program is hardened or an Apple system binary, `ferros launch --resign <program>` debugs a \
             re-signed copy of it",
        ),
        _ => None,
    }
}

// ---- Session execution ----

/// Where the commands come from.
#[derive(Debug, PartialEq)]
enum Mode
{
    /// `--batch` and `--command` lines; stdin is not read.
    Batch(Vec<String>),
    /// A line editor on the terminal.
    Terminal,
    /// Lines read from stdin, which is not a terminal (a pipe or a file).
    Pipe,
    /// The terminal UI (`--tui`): it reads the terminal itself, after running the
    /// `--command` lines it holds, with its final settings.
    Tui(Vec<String>, Box<tui::Settings>),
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

/// What every session starts with: the line editor's history file and the session settings.
struct Start
{
    /// The REPL's history file.
    history: Option<PathBuf>,
    /// The starting step filter, break-on-panic and value limits.
    defaults: SessionDefaults,
    /// What the CLI said so far; held for `--tui`, already printed otherwise.
    notices: Notices,
    /// `--stop-at-main`: run a launched program to `main` before the first command (the
    /// TUI runs it as its first startup line instead).
    stop_at_main: bool,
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
    start: Start,
) -> bool
{
    // Before the program is started, and before the line editor changes the terminal.
    let termination = termination::Watch::start();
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
        Mode::Tui(lines, settings) => {
            tui = Some((lines, settings));
            Input::Lines(VecDeque::new())
        }
        Mode::Terminal => match repl::editor(start.history) {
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
    // Before `task_for_pid`. Stderr or the TUI's Console: `--json` and `ferros rpc` keep stdout
    // for the wire format.
    let mut notices = start.notices;
    if let Some(warning) = platform::missing_debugger_entitlement() {
        notices.push(warning);
    }
    // The reminder thread writes to stderr, so this thread must not hold its lock meanwhile.
    drop(err);
    let started = start_debugger(target, capture, start.defaults, wire.is_some());
    let mut err = stderr.lock();
    let (mut debugger, message) = match started {
        Ok(started) => started,
        Err(error) => {
            // The TUI never opened: its notices go to stderr, above the error.
            notices.flush();
            if let Some(framing) = wire {
                write_wire_error(framing, &mut out, ErrorObject::from(&error));
            } else {
                let _ = writeln!(err, "error: {error}");
                if let Some(remedy) = ErrorObject::from(&error).remedy() {
                    let _ = writeln!(err, "hint: {remedy}");
                }
                let resign_applies = launched && platform::resign_hint_applies();
                if let Some(hint) = start_error_hint(&error, launched, resign_applies) {
                    let _ = writeln!(err, "{hint}");
                }
            }
            return false;
        }
    };
    info!("{message}");
    if let Some((startup, mut settings)) = tui {
        drop((input, out, err));
        settings.notices = notices.take();
        return tui::run(debugger, &message, startup, *settings, termination);
    }
    let Some(framing) = wire else {
        let _ = out.write_all(repl::output::started(&message, &debugger.process_notices()).as_bytes());
        let at_main = start.stop_at_main
            && repl::stop_at_main(&mut debugger, &mut out, &mut err, &interrupt, jobs, OutputFormat::Text);
        if matches!(&input, Input::Editor(..)) {
            if launched && !at_main {
                let _ = writeln!(out, "{}", repl::ENTRY_STOP_HINT);
            }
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
    let started = framing.event(repl::json::started_event(launched, pid, debugger.process_notices()));
    if let Err(error) = writeln!(out, "{started}").and_then(|()| out.flush()) {
        let _ = writeln!(err, "error: {error}");
        return false;
    }
    let format = if requests { OutputFormat::Rpc } else { OutputFormat::Json };
    let _ = start.stop_at_main && repl::stop_at_main(&mut debugger, &mut out, &mut err, &interrupt, jobs, format);
    if requests {
        drop(input);
        return rpc::run(&mut debugger, framing, io::BufReader::new(stdin), &mut out, &interrupt);
    }
    repl::run_json(&mut debugger, input, &mut out, &mut err, &interrupt, jobs)
}

/// Create the session and launch or attach to `target`, with the slow-start reminder armed
/// meanwhile ([`slow_start_reminder`], which `wire` is for). Does not return when a signal
/// ended the session as it started.
fn start_debugger(
    target: Target,
    capture: Option<Box<dyn ferros_controller::StdioCapture>>,
    defaults: SessionDefaults,
    wire: bool,
) -> ferros_core::Result<(Debugger, String)>
{
    let _reminder = slow_start_reminder(wire);
    let started = create_session()
        .and_then(|session| Debugger::start_with(session, target, platform::terminal_signals(), capture, defaults));
    termination::hold();
    started
}

/// Arm the stderr reminder about the macOS Developer Tools Access dialog for a session
/// start ([`slow_start`]). None with a `wire` format: `--json` and `ferros rpc` clients get
/// only protocol output, and on an operating system without that dialog.
fn slow_start_reminder(wire: bool) -> Option<slow_start::Reminder>
{
    let message = platform::slow_start_reminder().filter(|_| !wire)?;
    Some(slow_start::Reminder::start(message.to_owned(), slow_start::DELAY, io::stderr))
}

#[cfg(test)]
mod tests;
