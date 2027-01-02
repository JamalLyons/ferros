//! The command registry.
//!
//! Every command is a unit struct implementing [`ReplCommand`] in one of the modules
//! below, grouped by area. [`COMMANDS`] lists them in the order `help` prints them.
//!
//! A command only executes: it returns a [`ResponseData`] payload of JSON contract v1
//! (`ferros-protocol`) or a [`CommandError`] carrying a stable [`ErrorCode`]. It prints
//! nothing itself; the loop renders the payload as text with
//! [`output::Text`](super::output::Text), and a JSON front end can serialize the same
//! payload. The only output a command writes directly is the program's captured output,
//! which is not the command's own.
//!
//! To add a command, implement [`ReplCommand`] in a new file of this directory (or an
//! existing one), add one line to the `registry!` invocation at the bottom of this
//! file (`module: [Command]`), and render its payload in `output.rs`.

use std::fmt;

use ferros_controller::ResumeMode;
use ferros_core::{Address, DebuggerError};
use ferros_protocol::{ErrorCode, ErrorObject, ResponseData};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::Ctx;
use super::bundle::{self, ResumeOptions};

/// Why a command failed: a protocol [`ErrorObject`]. The REPL prints its message as
/// `error: <message>` on stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError(pub ErrorObject);

impl CommandError
{
    /// An error with `code` and `message`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self
    {
        Self(ErrorObject::new(code, message))
    }

    /// A bad argument (`invalid_argument`) with `message`.
    pub fn invalid(message: impl Into<String>) -> Self
    {
        Self::new(ErrorCode::InvalidArgument, message)
    }
}

impl fmt::Display for CommandError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(&self.0.message)
    }
}

impl From<DebuggerError> for CommandError
{
    fn from(error: DebuggerError) -> Self
    {
        Self(ErrorObject::from(&error))
    }
}

impl From<std::io::Error> for CommandError
{
    fn from(error: std::io::Error) -> Self
    {
        Self::new(ErrorCode::IoError, format!("output error: {error}"))
    }
}

/// Result of running one command: its response payload. A [`ResponseData::Quit`] ends
/// the loop, which then releases the process and fills in what that did.
pub type CommandResult = Result<ResponseData, CommandError>;

/// One REPL command.
pub trait ReplCommand: Sync
{
    /// The command's name followed by its aliases. The first name is shown by `help`.
    fn names(&self) -> &'static [&'static str];

    /// One line for the `help` overview.
    fn summary(&self) -> &'static str;

    /// Usage and details for `help <command>`.
    fn help(&self) -> &'static str;

    /// Run the command. `args` is the rest of the line after the name, trimmed.
    ///
    /// # Errors
    ///
    /// A [`CommandError`] the loop prints as `error: <message>`; the session continues.
    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult;

    /// Run the command with structured arguments: a JSON object of named fields
    /// (`ferros_protocol::params`), from the JSON-lines and JSON-RPC front ends. A command
    /// that takes them decodes the object into the same typed request [`run`](Self::run)
    /// parses its string into. The default rejects every object.
    ///
    /// # Errors
    ///
    /// `invalid_argument` for an object the command does not take, as
    /// [`run`](Self::run)'s errors otherwise.
    fn run_structured(&self, _ctx: &mut Ctx<'_>, _args: &Map<String, Value>) -> CommandResult
    {
        Err(CommandError::invalid(format!(
            "'{}' takes no structured arguments; send {{\"args\": \"...\"}} in the command's syntax",
            self.names()[0]
        )))
    }

    /// The resume this command starts with `args` in the session's current state, for a
    /// front end that answers at once and reports the stop later (interactive JSON-lines
    /// and JSON-RPC, `crate::rpc`). `None` when the command does not let the program run
    /// here: the front end then calls [`run`](Self::run). The default is `None`.
    ///
    /// A command that returns `Some` builds its own [`run`](Self::run) on it with
    /// [`run_resuming`], so both front ends resume the same way.
    fn resume_mode(&self, _ctx: &Ctx<'_>, _args: &str) -> Option<Result<ResumeMode, CommandError>>
    {
        None
    }
}

/// Run `command`, whose [`ReplCommand::resume_mode`] is `Some` here: resume and wait for
/// the next stop.
///
/// # Errors
///
/// The resume mode's error, or the resume or wait error.
pub fn run_resuming(command: &dyn ReplCommand, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
{
    let (options, args) = resume_options(command, args)?;
    run_resuming_with(command, ctx, &args, &options)
}

/// [`run_resuming`] for a structured request: `args` is a
/// [`ResumeParams`](ferros_protocol::params::ResumeParams) object.
///
/// # Errors
///
/// `invalid_argument` for an object that is not one, otherwise as for [`run_resuming`].
pub fn run_resuming_structured(command: &dyn ReplCommand, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
{
    let options = ResumeOptions::from_params(&decode(command.names()[0], args)?)?;
    run_resuming_with(command, ctx, "", &options)
}

/// Resume with `args` (the command's own arguments) and answer with the stop and the
/// bundle `options` asks for.
fn run_resuming_with(command: &dyn ReplCommand, ctx: &mut Ctx<'_>, args: &str, options: &ResumeOptions) -> CommandResult
{
    let mode = command.resume_mode(ctx, args).unwrap_or_else(|| {
        Err(CommandError::new(
            ErrorCode::InternalError,
            format!("'{}' does not resume the program here", command.names()[0]),
        ))
    })?;
    let stop = ctx.run_program(mode)?;
    Ok(ResponseData::Stop(ctx.debugger.with_bundle(stop, options)))
}

/// Split the [`ResumeOptions`] (`--show`, `--view`, `--full`) out of `args` for a command
/// that takes them ([`bundle::TAKES_OPTIONS`]); other commands keep `args` whole.
///
/// # Errors
///
/// `invalid_argument` for a bad option value.
pub fn resume_options(command: &dyn ReplCommand, args: &str) -> Result<(ResumeOptions, String), CommandError>
{
    if bundle::TAKES_OPTIONS.contains(&command.names()[0]) {
        ResumeOptions::split(args)
    } else {
        Ok((ResumeOptions::default(), args.to_owned()))
    }
}

/// Decode `args` into `command`'s parameter type `T`, or an `invalid_argument` naming the
/// command.
pub fn decode<T: DeserializeOwned>(command: &str, args: &Map<String, Value>) -> Result<T, CommandError>
{
    ferros_protocol::params::decode(args).map_err(|message| CommandError::invalid(format!("{command}: {message}")))
}

/// The command named `name` (or with that alias), if any.
pub fn find(name: &str) -> Option<&'static dyn ReplCommand>
{
    COMMANDS.iter().copied().find(|command| command.names().contains(&name))
}

/// The commands an interactive blank Enter runs again, by canonical name: the stepping,
/// continue, and frame-motion commands, as in gdb and lldb. Nothing that ends, kills,
/// detaches, or changes breakpoints repeats.
pub const REPEATABLE: &[&str] = &["next", "step", "finish", "stepi", "continue", "up", "down"];

/// Whether the command named `name` (or with that alias) is [`REPEATABLE`].
#[must_use]
pub fn repeats(name: &str) -> bool
{
    find(name).is_some_and(|command| REPEATABLE.contains(&command.names()[0]))
}

/// Commands that still run in JSON batch mode after a terminal stop (`exited` or `killed`)
/// because they do not need a live process: relaunch (`run`, `start`), session inspection
/// (`status`), the `catch` settings and recorded errors (`catch`), help (`help`), and exit (`quit`).
pub const RUNS_WITHOUT_PROCESS: &[&str] = &["run", "start", "status", "catch", "quit", "help"];

/// Whether the command named `name` (or with that alias) can run without a live process.
#[must_use]
pub fn runs_without_process(name: &str) -> bool
{
    find(name).is_some_and(|command| RUNS_WITHOUT_PROCESS.contains(&command.names()[0]))
}

/// Every command name and alias that starts with `prefix`, in `help` order.
#[must_use]
pub fn names_starting_with(prefix: &str) -> Vec<&'static str>
{
    COMMANDS
        .iter()
        .flat_map(|command| command.names().iter().copied())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// Fail when a command that takes no arguments was given some.
pub fn no_args(name: &str, args: &str) -> Result<(), CommandError>
{
    if args.is_empty() {
        Ok(())
    } else {
        Err(CommandError::invalid(format!("'{name}' takes no arguments")))
    }
}

/// Parse an unsigned number: `0x`-prefixed hexadecimal or decimal. `_` separators are
/// allowed.
pub fn parse_number(text: &str) -> Result<u64, CommandError>
{
    let cleaned = text.trim().replace('_', "");
    let parsed = if let Some(hex) = cleaned.strip_prefix("0x").or_else(|| cleaned.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        cleaned.parse::<u64>()
    };
    parsed.map_err(|_| CommandError::invalid(format!("invalid number '{text}' (use decimal or 0x-prefixed hex)")))
}

/// Parse an address: a number as for [`parse_number`], optionally prefixed with `*`.
pub fn parse_address(text: &str) -> Result<Address, CommandError>
{
    let text = text.trim();
    let bare = text.strip_prefix('*').unwrap_or(text).trim();
    if bare.is_empty() {
        return Err(CommandError::invalid("missing address"));
    }
    parse_number(bare).map(Address::from)
}

/// Declare the command modules and build [`COMMANDS`] from them.
macro_rules! registry {
    ($($module:ident: [$($command:ident),* $(,)?]),* $(,)?) => {
        $(mod $module;)*

        /// Every command, in the order `help` lists them.
        pub static COMMANDS: &[&dyn ReplCommand] = &[$($(&$module::$command),*),*];
    };
}

pub use handle::handle as handle_signals;
pub use process::{main_location_in, run_to_main};

registry! {
    process: [Run, Start, Continue, Interrupt, Kill, Status, Detach, Quit],
    step: [Next, Step, Finish, StepInstruction, StepFilter],
    breakpoints: [Break, Condition, Delete, Enable, Disable, Breakpoints],
    watchpoints: [Watch, Unwatch, Watchpoints],
    pins: [Pin, Unpin, Pins],
    catch: [Catch],
    handle: [Handle],
    inspect: [Registers, Memory],
    disassemble: [Disassemble],
    threads: [Threads, Thread],
    tasks: [Tasks, Task],
    stack: [Backtrace],
    frame: [Frame, Up, Down],
    images: [Images],
    help: [Help],
    values: [Locals, Print, ExpandValue, Query],
    globals: [Globals],
}
