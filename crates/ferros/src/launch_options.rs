//! What `ferros launch` and `ferros rpc launch` start and how: the program and its arguments
//! ([`ProgramLine`]), `--cwd`, `--env`, `--resign` and `--stop-at-main`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches};

use crate::platform;

/// Working directory and environment overrides for a launched program.
#[derive(Args, Debug)]
pub struct LaunchOptions
{
    /// Run the program with DIR as its working directory
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<PathBuf>,
    /// Set or override an environment variable (KEY=VALUE, repeatable)
    #[arg(long, value_name = "KEY=VALUE", value_parser = parse_env_var)]
    pub env: Vec<(String, String)>,
    /// Debug a re-signed copy of the program instead of the program itself, for one macOS
    /// will not let a debugger control (Hardened Runtime without get-task-allow, or an Apple
    /// platform binary such as /bin/zsh). The copy is ad-hoc signed with only get-task-allow
    /// and kept under $TMPDIR/ferros-resign (`FERROS_RESIGN_DIR` overrides); the program
    /// itself is not changed. An app bundle is copied whole
    #[arg(long)]
    pub resign: bool,
    /// Stop at the first line of `main` instead of the entry point, as the `start` command
    /// does: the program runs there once and that breakpoint is deleted at the stop. A
    /// program without a `main` stays at its entry point and a warning says so
    #[arg(long)]
    pub stop_at_main: bool,
}

/// The program to launch and its arguments: `PROGRAM [ARGS]...`, the last words of the
/// command line.
///
/// Every word after PROGRAM is the program's, even one that names a Ferros flag, so Cargo
/// (`target.<triple>.runner`) and nextest (`--debugger`) can call `ferros launch` as
/// `runner PROGRAM ARGS...`. One `--` right after PROGRAM is dropped: the older
/// `PROGRAM -- ARGS` form.
///
/// It is one clap argument, not two: clap stops looking for flags only once a
/// `trailing_var_arg` has its first value, so with a separate PROGRAM a first program
/// argument such as `--json` would still be taken as Ferros's.
#[derive(Debug)]
pub struct ProgramLine
{
    /// Path to the executable to launch.
    pub program: PathBuf,
    /// Arguments passed to the program.
    pub args: Vec<String>,
}

/// The clap id of [`ProgramLine`]'s one argument.
const PROGRAM_LINE: &str = "program";

impl Args for ProgramLine
{
    fn augment_args(command: Command) -> Command
    {
        command.arg(
            Arg::new(PROGRAM_LINE)
                .value_name("PROGRAM")
                .help(
                    "Path to the executable to launch, then its arguments: everything after PROGRAM goes to the program, \
                     so Ferros's own options come before it. A `--` right after PROGRAM is dropped",
                )
                .action(ArgAction::Append)
                .value_parser(clap::value_parser!(OsString))
                .num_args(1..)
                .trailing_var_arg(true)
                .required(true),
        )
    }

    fn augment_args_for_update(command: Command) -> Command
    {
        Self::augment_args(command)
    }
}

impl FromArgMatches for ProgramLine
{
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error>
    {
        let mut words = matches.get_many::<OsString>(PROGRAM_LINE).into_iter().flatten().peekable();
        let program = words
            .next()
            .filter(|program| !program.is_empty())
            .ok_or_else(|| clap::Error::raw(ErrorKind::InvalidValue, "PROGRAM cannot be empty"))?;
        let _ = words.next_if(|word| *word == "--");
        let args = words
            .map(|word| {
                word.to_str().map(str::to_owned).ok_or_else(|| {
                    let message = format!("program argument {} is not valid UTF-8", word.display());
                    clap::Error::raw(ErrorKind::InvalidUtf8, message)
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            program: program.into(),
            args,
        })
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error>
    {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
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

impl LaunchOptions
{
    /// With `--resign`, replace `program` with a re-signed copy of it
    /// ([`platform::resigned_copy`]); returns the original and the copy.
    pub fn resign_program(&self, program: &mut PathBuf) -> Result<Option<(PathBuf, PathBuf)>, String>
    {
        if !self.resign {
            return Ok(None);
        }
        let original = absolute(program);
        let copy = platform::resigned_copy(&original).map_err(|error| format!("--resign: {error}"))?;
        program.clone_from(&copy);
        Ok(Some((original, copy)))
    }
}

/// `program` as an absolute path (the backend spawns it by path).
pub fn absolute(program: &Path) -> PathBuf
{
    if program.is_absolute() {
        program.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| program.to_path_buf(), |cwd| cwd.join(program))
    }
}
