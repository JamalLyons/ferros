//! `--cwd`, `--env`, `--resign` and `--stop-at-main`: how `ferros launch` and `ferros rpc launch` start the
//! program.

use std::path::{Path, PathBuf};

use clap::Args;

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
