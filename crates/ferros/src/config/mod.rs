//! The ferros config file, `$XDG_CONFIG_HOME/ferros/config.toml` (or
//! `~/.config/ferros/config.toml`): one file, one table per feature. Reference:
//! `docs/guide/configuration.md`.
//!
//! This module is the only reader of the file. [`load_from_env`] reads and checks it once at
//! start (`:config reload` in the TUI reads it again through [`load`]); every feature gets its
//! own section, already typed. Every key is optional and a missing key is the built-in
//! default. A missing file is not an error.
//!
//! ```toml
//! default_ui = "tui"        # which UI launch/attach open on a terminal
//!
//! [tui]                     # crate::tui::config
//! layout = "auto"
//! [tui.keys]
//! step_over = ["N", "F10"]
//! [tui.theme]
//! error = "light_red"
//!
//! [log]
//! level = "info"
//! [repl]
//! history = "~/.ferros_history"
//! [launch]
//! capture_output = false
//! [session]
//! step_filter = "std"
//! [values]
//! max_depth = 8
//! [source.map]
//! "." = "~/work/app"
//! ```
//!
//! Checking is strict: an unknown table, an unknown key and a bad value are each an error
//! that names the full key path (`tui.keys.step_over: ...`). Errors stay inside their section:
//! a section with an error is replaced by its defaults and the other sections still apply.
//!
//! Precedence, strongest first: command-line flag, environment variable, this file, built-in
//! default. The functions at the end of this module (`log_filter`, `color`, ...) apply it; the
//! CLI calls them with its flags and the environment, so feature code only sees final values.

#![allow(
    clippy::large_stack_arrays,
    reason = "derived `Debug` and `PartialEq` on the section structs, and small arrays of `&str`, trip it (a known false \
              positive)"
)]

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use ferros_controller::{FormatOptions, SourcePrefix, StepFilter};
use ferros_utils::{LogFilter, LogFormat};
use toml::{Table, Value};

use crate::tui;
use crate::tui::ColorChoice;

pub mod cli;

/// The file under the config directory.
const FILE: &str = "ferros/config.toml";

/// The top-level keys: `default_ui` and one table per feature.
const TOP_LEVEL: &[&str] = &["default_ui", "tui", "log", "repl", "launch", "session", "values", "source"];
/// The keys of `[log]`.
const LOG_KEYS: &[&str] = &["level", "format", "file"];
/// The keys of `[repl]`.
const REPL_KEYS: &[&str] = &["history"];
/// The keys of `[launch]`.
const LAUNCH_KEYS: &[&str] = &["capture_output", "terminal"];
/// The keys of `[session]`.
const SESSION_KEYS: &[&str] = &["step_filter", "catch_panic", "signals"];
/// The keys of `[values]`.
const VALUES_KEYS: &[&str] = &["max_depth", "max_elements"];
/// The keys of `[source]`.
const SOURCE_KEYS: &[&str] = &["map"];

/// Which interface `ferros launch` and `ferros attach` start without `--tui` or `--no-tui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultUi
{
    /// The terminal UI.
    Tui,
    /// The line REPL.
    Repl,
}

/// `[log]`: the log file's filter, format and path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Log
{
    /// `level`: a level or `RUST_LOG`-style directives.
    pub level: Option<LogFilter>,
    /// `format`: `pretty` or `json`.
    pub format: Option<LogFormat>,
    /// `file`: the log file instead of one under `~/.ferros`.
    pub file: Option<PathBuf>,
}

/// `[repl]`: the line editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repl
{
    /// `history`: the history file the REPL and the TUI's `:` line share.
    pub history: Option<PathBuf>,
}

/// `[launch]`: where a launched program's streams go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Launch
{
    /// `capture_output`: as `--capture-output`.
    pub capture_output: Option<bool>,
    /// `terminal`: as `--terminal`, when the session uses the line REPL on a terminal.
    pub terminal: Option<bool>,
}

/// `[session]`: the starting values of settings a session command changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session
{
    /// `step_filter`: as `step-filter off|std|deps`.
    pub step_filter: Option<StepFilter>,
    /// `catch_panic`: as `catch panic on|off`.
    pub catch_panic: Option<bool>,
    /// `[session.signals]`, as `handle <signal> stop|pass`: each signal's number and
    /// whether it is passed on without a stop.
    pub signals: Vec<(i32, bool)>,
}

/// `[values]`: how much of a value is rendered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values
{
    /// `max_depth`: levels shown, the root included.
    pub max_depth: Option<usize>,
    /// `max_elements`: children shown per aggregate.
    pub max_elements: Option<usize>,
}

impl Values
{
    /// The format options: the built-in limits with these over them.
    #[must_use]
    pub fn format(self) -> FormatOptions
    {
        let default = FormatOptions::default();
        FormatOptions {
            max_depth: self.max_depth.unwrap_or(default.max_depth),
            max_elements: self.max_elements.unwrap_or(default.max_elements),
        }
    }
}

/// `[source]`: where source files are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source
{
    /// `[source.map]`, as `--source-map FROM=DIR`: the start of recorded paths and the
    /// directory it stands for.
    pub map: Vec<SourcePrefix>,
}

/// What the file sets, section by section. A section with an error is its default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config
{
    /// `default_ui`.
    pub default_ui: Option<DefaultUi>,
    /// `[tui]`, `[tui.keys]` and `[tui.theme]`.
    pub tui: tui::config::Section,
    /// `[log]`.
    pub log: Log,
    /// `[repl]`.
    pub repl: Repl,
    /// `[launch]`.
    pub launch: Launch,
    /// `[session]`.
    pub session: Session,
    /// `[values]`.
    pub values: Values,
    /// `[source]`.
    pub source: Source,
}

/// The file read at start: where it is, what it sets and what was wrong with it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loaded
{
    /// The file (`None`: neither `XDG_CONFIG_HOME` nor `HOME` names a directory).
    pub path: Option<PathBuf>,
    /// What it sets.
    pub config: Config,
    /// Every problem, in file order, each starting with its full key path.
    pub errors: Vec<String>,
}

impl Loaded
{
    /// The errors that keep the `section` table from being used ([`section_errors`]).
    #[must_use]
    pub fn section_errors(&self, section: &str) -> Vec<String>
    {
        section_errors(&self.errors, section)
    }

    /// What to print on stderr before any UI opens: every error, or `None`.
    #[must_use]
    pub fn report(&self) -> Option<String>
    {
        if self.errors.is_empty() {
            return None;
        }
        let path = self
            .path
            .as_deref()
            .map_or_else(String::new, |path| format!(" {}", path.display()));
        let mut lines = vec![format!("error: config{path}: a section with an error uses its defaults:")];
        lines.extend(self.errors.iter().map(|error| format!("  {error}")));
        Some(lines.join("\n"))
    }
}

/// The start of an error about the whole file: it cannot be read or is not TOML.
const WHOLE_FILE: [&str; 2] = [CANNOT_READ, NOT_TOML];
/// [`WHOLE_FILE`]: the file cannot be read.
const CANNOT_READ: &str = "cannot read it";
/// [`WHOLE_FILE`]: toml's message for a file that is not TOML.
const NOT_TOML: &str = "TOML parse error";

/// The errors of `errors` that keep the `section` table from being used: its own (`tui`:
/// also `tui.keys` and `tui.theme`) and those about the whole file.
#[must_use]
pub fn section_errors(errors: &[String], section: &str) -> Vec<String>
{
    errors
        .iter()
        .filter(|error| in_section(error, section) || WHOLE_FILE.iter().any(|start| error.starts_with(start)))
        .cloned()
        .collect()
}

/// Whether `error` (`<key path>: <problem>`) is about the `section` table or a table in it.
fn in_section(error: &str, section: &str) -> bool
{
    error
        .strip_prefix(section)
        .is_some_and(|rest| rest.starts_with('.') || rest.starts_with(':'))
}

/// Every key the file accepts, as a full path: the top-level keys and `<table>.<key>`.
/// `tui.keys` and `tui.theme` are tables of actions and roles.
#[cfg(test)]
#[must_use]
pub fn keys() -> Vec<String>
{
    let mut keys = vec!["default_ui".to_owned()];
    let sections: [(&str, &[&str]); 7] = [
        ("tui", tui::config::KEYS),
        ("log", LOG_KEYS),
        ("repl", REPL_KEYS),
        ("launch", LAUNCH_KEYS),
        ("session", SESSION_KEYS),
        ("values", VALUES_KEYS),
        ("source", SOURCE_KEYS),
    ];
    for (section, names) in sections {
        keys.extend(names.iter().map(|name| format!("{section}.{name}")));
    }
    keys
}

/// The config directory: `$XDG_CONFIG_HOME` when that is an absolute path, otherwise
/// `$HOME/.config`; `None` without either.
fn directory(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf>
{
    let xdg = xdg_config_home.map(PathBuf::from).filter(|path| path.is_absolute());
    xdg.or_else(|| {
        home.filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    })
}

/// Where the config file is: `$XDG_CONFIG_HOME/ferros/config.toml` when that is set to an
/// absolute path, otherwise `$HOME/.config/ferros/config.toml`; `None` without either.
#[must_use]
pub fn path(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf>
{
    directory(xdg_config_home, home).map(|dir| dir.join(FILE))
}

/// [`path`] for this process's environment.
#[must_use]
pub fn path_from_env() -> Option<PathBuf>
{
    path(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"))
}

/// This process's `HOME`, when set and not empty; `~/` in a path value is read under it.
#[must_use]
pub fn home_from_env() -> Option<PathBuf>
{
    std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

/// Read the file this process's environment names (`$XDG_CONFIG_HOME/ferros/config.toml`
/// or `$HOME/.config/ferros/config.toml`).
#[must_use]
pub fn load_from_env() -> Loaded
{
    let dir = directory(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"));
    load_in(dir.as_deref(), home_from_env().as_deref())
}

/// [`load_from_env`] for the config directory `dir` and home directory `home`.
#[must_use]
pub fn load_in(dir: Option<&Path>, home: Option<&Path>) -> Loaded
{
    let Some(dir) = dir else {
        return Loaded::default();
    };
    let path = dir.join(FILE);
    let (config, errors, _) = load(&path, home);
    Loaded {
        path: Some(path),
        config,
        errors,
    }
}

/// Read the file at `path`, reading `~/` in paths under `home`: what it sets, its errors and
/// whether it exists. A missing file is the defaults with no error.
#[must_use]
pub fn load(path: &Path, home: Option<&Path>) -> (Config, Vec<String>, bool)
{
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let (config, errors) = parse(&text, home);
            (config, errors, true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Config::default(), Vec::new(), false),
        Err(error) => (Config::default(), vec![format!("{CANNOT_READ}: {error}")], true),
    }
}

/// Read a config file's `text`, reading `~/` in paths under `home`: what it sets and every
/// problem, in file order. A file that is not TOML sets nothing.
#[must_use]
pub fn parse(text: &str, home: Option<&Path>) -> (Config, Vec<String>)
{
    let table: Table = match text.parse() {
        Ok(table) => table,
        Err(error) => return (Config::default(), vec![one_line(&error.to_string())]),
    };
    let mut errors = Vec::new();
    let mut config = Config::default();
    for (key, value) in &table {
        match key.as_str() {
            "default_ui" => {
                config.default_ui = word(key, value, &mut errors, "tui or repl", |word| match word {
                    "tui" => Some(DefaultUi::Tui),
                    "repl" => Some(DefaultUi::Repl),
                    _ => None,
                });
            }
            "tui" => config.tui = section(key, value, &mut errors, tui::config::parse_section),
            "log" => config.log = section(key, value, &mut errors, |table, errors| log(table, home, errors)),
            "repl" => config.repl = section(key, value, &mut errors, |table, errors| repl(table, home, errors)),
            "launch" => config.launch = section(key, value, &mut errors, launch),
            "session" => config.session = section(key, value, &mut errors, session),
            "values" => config.values = section(key, value, &mut errors, values),
            "source" => config.source = section(key, value, &mut errors, |table, errors| source(table, home, errors)),
            other => unknown(other, "the top-level keys are", TOP_LEVEL, &mut errors),
        }
    }
    (config, errors)
}

/// The table `name` read by `read`, or its default when it has any error; the errors join
/// `errors`.
fn section<T: Default>(
    name: &str,
    value: &Value,
    errors: &mut Vec<String>,
    read: impl FnOnce(&Table, &mut Vec<String>) -> T,
) -> T
{
    let mut local = Vec::new();
    let Some(table) = table(name, value, &mut local) else {
        errors.extend(local);
        return T::default();
    };
    let section = read(table, &mut local);
    if local.is_empty() {
        section
    } else {
        errors.extend(local);
        T::default()
    }
}

/// `[log]`.
fn log(table: &Table, home: Option<&Path>, errors: &mut Vec<String>) -> Log
{
    let mut log = Log::default();
    for (key, value) in table {
        let path = format!("log.{key}");
        match key.as_str() {
            "level" => log.level = parsed(&path, value, errors, "a level or RUST_LOG directives"),
            "format" => log.format = parsed(&path, value, errors, "pretty or json"),
            "file" => log.file = file(&path, value, home, errors),
            other => unknown(&format!("log.{other}"), "the keys of [log] are", LOG_KEYS, errors),
        }
    }
    log
}

/// `[repl]`.
fn repl(table: &Table, home: Option<&Path>, errors: &mut Vec<String>) -> Repl
{
    let mut repl = Repl::default();
    for (key, value) in table {
        match key.as_str() {
            "history" => repl.history = file("repl.history", value, home, errors),
            other => unknown(&format!("repl.{other}"), "the keys of [repl] are", REPL_KEYS, errors),
        }
    }
    repl
}

/// `[launch]`.
fn launch(table: &Table, errors: &mut Vec<String>) -> Launch
{
    let mut launch = Launch::default();
    for (key, value) in table {
        match key.as_str() {
            "capture_output" => launch.capture_output = boolean("launch.capture_output", value, errors),
            "terminal" => launch.terminal = boolean("launch.terminal", value, errors),
            other => unknown(&format!("launch.{other}"), "the keys of [launch] are", LAUNCH_KEYS, errors),
        }
    }
    if launch.capture_output == Some(true) && launch.terminal == Some(true) {
        errors.push(
            "launch.terminal: cannot be true with launch.capture_output (a program that owns the terminal writes to it \
             directly)"
                .to_owned(),
        );
    }
    launch
}

/// `[session]`.
fn session(table: &Table, errors: &mut Vec<String>) -> Session
{
    let mut session = Session::default();
    for (key, value) in table {
        match key.as_str() {
            "step_filter" => {
                session.step_filter = word("session.step_filter", value, errors, "off, std or deps", |word| match word {
                    "off" => Some(StepFilter::Off),
                    "std" => Some(StepFilter::Std),
                    "deps" => Some(StepFilter::Deps),
                    _ => None,
                });
            }
            "catch_panic" => session.catch_panic = boolean("session.catch_panic", value, errors),
            "signals" => session.signals = signals(value, errors),
            other => unknown(&format!("session.{other}"), "the keys of [session] are", SESSION_KEYS, errors),
        }
    }
    session
}

/// `[session.signals]`: signal = `"stop"` or `"pass"`.
fn signals(value: &Value, errors: &mut Vec<String>) -> Vec<(i32, bool)>
{
    let mut signals = Vec::new();
    for (name, value) in table("session.signals", value, errors).into_iter().flatten() {
        let path = format!("session.signals.{name}");
        let pass = word(&path, value, errors, "stop or pass", |word| match word {
            "stop" => Some(false),
            "pass" => Some(true),
            _ => None,
        });
        match crate::platform::parse_signal(name) {
            Ok(signal) => signals.extend(pass.map(|pass| (signal, pass))),
            Err(error) => errors.push(format!("{path}: {error}")),
        }
    }
    signals
}

/// `[values]`.
fn values(table: &Table, errors: &mut Vec<String>) -> Values
{
    let mut values = Values::default();
    for (key, value) in table {
        match key.as_str() {
            "max_depth" => values.max_depth = count("values.max_depth", value, errors),
            "max_elements" => values.max_elements = count("values.max_elements", value, errors),
            other => unknown(&format!("values.{other}"), "the keys of [values] are", VALUES_KEYS, errors),
        }
    }
    values
}

/// `[source]`. `[source.map]` is prefix = directory.
fn source(table: &Table, home: Option<&Path>, errors: &mut Vec<String>) -> Source
{
    let mut source = Source::default();
    for (key, value) in table {
        match key.as_str() {
            "map" => {
                for (from, value) in self::table("source.map", value, errors).into_iter().flatten() {
                    let path = format!("source.map.\"{from}\"");
                    if from.is_empty() {
                        errors.push(format!(
                            "{path}: the start of a path cannot be empty; \".\" is every relative path"
                        ));
                    } else if let Some(to) = file(&path, value, home, errors) {
                        match crate::source_map::prefix(from, &to) {
                            Ok(prefix) => source.map.push(prefix),
                            Err(error) => errors.push(format!("{path}: {error}")),
                        }
                    }
                }
            }
            other => unknown(&format!("source.{other}"), "the keys of [source] are", SOURCE_KEYS, errors),
        }
    }
    source
}

// ---- value readers, shared with the `[tui]` reader ----

/// Record that `path` is not a key: `<path>: unknown key; <which> <expected>`.
pub(crate) fn unknown(path: &str, which: &str, expected: &[&str], errors: &mut Vec<String>)
{
    errors.push(format!("{path}: unknown key; {which} {}", expected.join(", ")));
}

/// `value` as the table at `path`.
pub(crate) fn table<'v>(path: &str, value: &'v Value, errors: &mut Vec<String>) -> Option<&'v Table>
{
    if let Value::Table(table) = value {
        Some(table)
    } else {
        errors.push(format!("{path}: expected a table, found {}", value.type_str()));
        None
    }
}

/// `value` as the boolean at `path`.
pub(crate) fn boolean(path: &str, value: &Value, errors: &mut Vec<String>) -> Option<bool>
{
    if let Value::Boolean(on) = value {
        Some(*on)
    } else {
        errors.push(format!("{path}: expected true or false, found {}", value.type_str()));
        None
    }
}

/// `value`, the string at `path`, that `read` turns into a `T` (`expected` says what it
/// takes).
pub(crate) fn word<T>(
    path: &str,
    value: &Value,
    errors: &mut Vec<String>,
    expected: &str,
    read: impl FnOnce(&str) -> Option<T>,
) -> Option<T>
{
    let Value::String(text) = value else {
        errors.push(format!("{path}: expected a string ({expected}), found {}", value.type_str()));
        return None;
    };
    let parsed = read(text);
    if parsed.is_none() {
        errors.push(format!("{path}: unknown value '{text}': use {expected}"));
    }
    parsed
}

/// `value`, the string at `path`, parsed with its `FromStr` (whose message names the
/// problem).
fn parsed<T: std::str::FromStr<Err = String>>(
    path: &str,
    value: &Value,
    errors: &mut Vec<String>,
    expected: &str,
) -> Option<T>
{
    let Value::String(text) = value else {
        errors.push(format!("{path}: expected a string ({expected}), found {}", value.type_str()));
        return None;
    };
    text.parse().map_err(|error| errors.push(format!("{path}: {error}"))).ok()
}

/// `value`, the file path at `path`: absolute, or `~/...` under `home`.
fn file(path: &str, value: &Value, home: Option<&Path>, errors: &mut Vec<String>) -> Option<PathBuf>
{
    let Value::String(text) = value else {
        errors.push(format!("{path}: expected a path (a string), found {}", value.type_str()));
        return None;
    };
    match expand(text, home) {
        Ok(file) => Some(file),
        Err(error) => {
            errors.push(format!("{path}: {error}"));
            None
        }
    }
}

/// `~` or `~/...` read under `home`; `None` for any other path.
pub(crate) fn expand_home(text: &str, home: Option<&Path>) -> Result<Option<PathBuf>, String>
{
    let rest = if text == "~" { Some("") } else { text.strip_prefix("~/") };
    let Some(rest) = rest else {
        return Ok(None);
    };
    let home = home.ok_or_else(|| format!("'{text}' starts with ~ but HOME is not set"))?;
    Ok(Some(if rest.is_empty() {
        home.to_path_buf()
    } else {
        home.join(rest)
    }))
}

/// `text` as an absolute path: `~` or `~/...` is read under `home`.
fn expand(text: &str, home: Option<&Path>) -> Result<PathBuf, String>
{
    if text.is_empty() {
        return Err("the path is empty".to_owned());
    }
    if let Some(path) = expand_home(text, home)? {
        return Ok(path);
    }
    let file = PathBuf::from(text);
    if file.is_absolute() {
        Ok(file)
    } else {
        Err(format!(
            "'{text}' is relative: use an absolute path or one that starts with ~/"
        ))
    }
}

/// `value`, the whole number of at least 1 at `path`.
fn count(path: &str, value: &Value, errors: &mut Vec<String>) -> Option<usize>
{
    let Value::Integer(number) = value else {
        errors.push(format!("{path}: expected a whole number, found {}", value.type_str()));
        return None;
    };
    let count = usize::try_from(*number).ok().filter(|&count| count >= 1);
    if count.is_none() {
        errors.push(format!("{path}: {number} is out of range: use 1 or more"));
    }
    count
}

/// A TOML error on one line: its first line, which says where, and the problem.
fn one_line(error: &str) -> String
{
    let mut lines = error.lines().map(str::trim).filter(|line| !line.is_empty());
    let head = lines.next().unwrap_or(NOT_TOML).to_owned();
    // toml's message: "TOML parse error at line 3, column 7", the source excerpt with a
    // caret, then the problem.
    match lines.next_back() {
        Some(problem) if problem != head => format!("{head}: {problem}"),
        _ => head,
    }
}

// ---- precedence: flag, then environment variable, then the file, then the default ----

/// The log filter to pass to the logger, which reads `RUST_LOG` itself when given none:
/// `--log-level`, else nothing when `RUST_LOG` (`rust_log`) is set and not empty, else
/// `log.level`.
#[must_use]
pub fn log_filter(flag: Option<LogFilter>, rust_log: Option<&OsStr>, config: &Log) -> Option<LogFilter>
{
    if flag.is_some() {
        return flag;
    }
    if rust_log.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    config.level.clone()
}

/// The log format: `--log-format`, else `FERROS_LOG_FORMAT` (`env`), else `log.format`, else
/// `pretty`.
///
/// # Errors
///
/// The flag's or the variable's value is not a format.
pub fn log_format(flag: Option<&str>, env: Option<&str>, config: &Log) -> Result<LogFormat, String>
{
    match flag.or(env) {
        Some(text) => text.parse(),
        None => Ok(config.format.unwrap_or(LogFormat::Pretty)),
    }
}

/// The log file to pass to the logger, which reads `FERROS_LOG_FILE` itself when given none:
/// `--log-file`, else nothing when `FERROS_LOG_FILE` (`env`) is set and not empty, else
/// `log.file`.
#[must_use]
pub fn log_file(flag: Option<PathBuf>, env: Option<&OsStr>, config: &Log) -> Option<PathBuf>
{
    if flag.is_some() {
        return flag;
    }
    if env.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    config.file.clone()
}

/// The history file: `FERROS_HISTORY` (`env`) when set and not empty, else `repl.history`,
/// else `$HOME/.ferros_history`; `None` without any of them.
#[must_use]
pub fn history(env: Option<OsString>, home: Option<&Path>, config: &Repl) -> Option<PathBuf>
{
    match env {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => config
            .history
            .clone()
            .or_else(|| home.map(|home| home.join(".ferros_history"))),
    }
}

/// When the TUI uses color: `--color`, else never when `NO_COLOR` (`no_color`) is set and
/// not empty, else `tui.color`, else `auto` (which is color, as `NO_COLOR` is not set).
#[must_use]
pub fn color(flag: Option<ColorChoice>, no_color: Option<&OsStr>, config: &tui::config::Section) -> ColorChoice
{
    if let Some(choice) = flag {
        return choice;
    }
    if no_color.is_some_and(|value| !value.is_empty()) {
        return ColorChoice::Never;
    }
    config.color.unwrap_or_default()
}

/// Whether the TUI draws ASCII: `--ascii`, else `FERROS_ASCII` (`env`) when set (empty and
/// `0` are off), else `tui.ascii`, else off.
#[must_use]
pub fn ascii(flag: bool, env: Option<&OsStr>, config: &tui::config::Section) -> bool
{
    if flag {
        return true;
    }
    match env {
        Some(value) => !value.is_empty() && value != "0",
        None => config.ascii.unwrap_or(false),
    }
}

/// Whether the launched program's output is captured: `--capture-output` or
/// `--no-capture-output`, else `launch.capture_output`, else off. `--terminal` (`terminal`)
/// turns the file's value off: a program that owns the terminal writes to it directly.
#[must_use]
pub fn capture_output(on: bool, off: bool, terminal: bool, config: Launch) -> bool
{
    if on || off {
        return on;
    }
    !terminal && config.capture_output.unwrap_or(false)
}

/// Whether the launched program gets the terminal: `--terminal` or `--no-terminal`, else
/// `launch.terminal` when the session uses the line REPL on a terminal (`repl_on_terminal`),
/// else off.
#[must_use]
pub fn terminal(on: bool, off: bool, repl_on_terminal: bool, config: Launch) -> bool
{
    if on || off {
        return on;
    }
    repl_on_terminal && config.terminal.unwrap_or(false)
}

#[cfg(test)]
mod tests;
