//! `ferros config path|init|check`: find, create and validate the config file from the
//! command line.
//!
//! Each command takes the file's path (resolved by [`super::path_from_env`]) and the
//! output streams, so tests run them on a scratch directory.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

/// The file `ferros config init` writes: every key, commented out at its built-in default.
/// Each table header is live, so uncommenting one key turns it on.
pub const TEMPLATE: &str = r#"# Ferros config file. Every key is optional; a key left out (or commented out) keeps its
# built-in default, shown here. A command-line flag or environment variable beats this file.
# Reference: https://github.com/JamalLyons/ferros/blob/trunk/docs/guide/configuration.md
# Check this file with `ferros config check`.

# Which interface `ferros launch` and `ferros attach` open on a terminal: "tui" or "repl".
# default_ui = "tui"

[tui]
# The starting layout: "auto", "wide", "medium", "compact" or "narrow".
# layout = "auto"
# Mouse capture (--no-mouse turns it off for one run).
# mouse = true
# The program's own ANSI colors in the Output pane.
# output_colors = true
# When to use color: "auto", "always" or "never".
# color = "auto"
# ASCII glyphs and +-| borders instead of Unicode.
# ascii = false

[tui.keys]
# Rebind an action to a key or a list of keys; the list replaces its default keys.
# step_over = ["n", "F10"]

[tui.theme]
# Recolor a role with a color name.
# error = "red"

[log]
# A level (error, warn, info, debug, trace) or RUST_LOG-style directives.
# level = "info"
# The log file's format: "pretty" or "json".
# format = "pretty"
# One file to append every run's log to (default: a new file per run under ~/.ferros).
# file = "~/.ferros/ferros.log"

[repl]
# The command history file, shared by the line REPL and the TUI's : line.
# history = "~/.ferros_history"

[launch]
# Capture the program's stdout and stderr, as --capture-output does.
# capture_output = false
# Give the program the terminal while it runs, as --terminal does (line REPL only).
# terminal = false

[session]
# Which calls `step` runs over instead of entering: "off", "std" or "deps".
# step_filter = "std"
# Stop when the program panics.
# catch_panic = false

[session.signals]
# What a signal the program gets does: "stop", or "pass" to deliver it without a stop.
# These are passed by default; every other signal stops.
# SIGCHLD = "pass"
# SIGURG = "pass"
# SIGWINCH = "pass"

[values]
# Levels of a value shown, the root included (1 or more).
# max_depth = 8
# Children of an aggregate shown (1 or more).
# max_elements = 16

[source]

[source.map]
# Where the source files are of a program built with replaced paths (Cargo's trim-paths) that
# has no .trim-paths.json beside it: the start of the recorded paths = a directory, as
# --source-map does. "." is the start of every relative path. Applies to every program.
# "/build/app" = "~/work/app"
"#;

/// The message when neither `XDG_CONFIG_HOME` nor `HOME` names a directory.
const NO_PATH: &str = "no config path: set XDG_CONFIG_HOME to an absolute path or HOME";

/// `ferros config path`: print the file's path on `out`, whether or not it exists.
pub fn path(file: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode
{
    let Some(file) = file else {
        let _ = writeln!(err, "error: {NO_PATH}");
        return ExitCode::FAILURE;
    };
    let _ = writeln!(out, "{}", file.display());
    ExitCode::SUCCESS
}

/// `ferros config init`: write [`TEMPLATE`] to `file`, creating its directory. An existing
/// file is an error unless `force`, which replaces it.
pub fn init(file: Option<&Path>, force: bool, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode
{
    let Some(file) = file else {
        let _ = writeln!(err, "error: {NO_PATH}");
        return ExitCode::FAILURE;
    };
    match write_template(file, force) {
        Ok(()) => {
            let _ = writeln!(out, "wrote {}", file.display());
            ExitCode::SUCCESS
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = writeln!(err, "error: {} already exists; pass --force to replace it", file.display());
            ExitCode::FAILURE
        }
        Err(error) => {
            let _ = writeln!(err, "error: cannot write {}: {error}", file.display());
            ExitCode::FAILURE
        }
    }
}

/// Write [`TEMPLATE`] to `file`: only a new file unless `force`.
fn write_template(file: &Path, force: bool) -> io::Result<()>
{
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut options = OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    options.open(file)?.write_all(TEMPLATE.as_bytes())
}

/// `ferros config check`: read `file` (`~/` in paths under `home`) and report every error
/// with its full key path on `err`, failing when there is one. A missing file is the
/// built-in defaults and passes.
pub fn check(file: Option<&Path>, home: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode
{
    let Some(file) = file else {
        let _ = writeln!(err, "error: {NO_PATH}");
        return ExitCode::FAILURE;
    };
    let (_, errors, exists) = super::load(file, home);
    if !exists {
        let _ = writeln!(out, "{}: no file; the built-in defaults apply", file.display());
        return ExitCode::SUCCESS;
    }
    if errors.is_empty() {
        let _ = writeln!(out, "{}: ok", file.display());
        return ExitCode::SUCCESS;
    }
    let _ = writeln!(err, "error: config {}:", file.display());
    for error in &errors {
        let _ = writeln!(err, "  {error}");
    }
    ExitCode::FAILURE
}
