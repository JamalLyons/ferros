//! The TUI config file, `~/.config/ferros/tui.toml`: keymap overrides, theme colors, the
//! default layout, the mouse default, program-output colors and the default UI.
//!
//! Design: `docs/design/tui.md`, Tier 2 ("Config file"). The file is read once at start and
//! again by `:config reload`; `:config path` says where it is. Every key is optional:
//!
//! ```toml
//! default_ui = "tui"   # or "repl"
//! layout = "auto"      # auto, wide, medium, compact or narrow (as `:layout`)
//! mouse = true         # --no-mouse still turns it off
//! output_colors = true # program output's ANSI colors in the Output pane (as `:output colors`)
//!
//! [keys]               # action = key, or a list of keys; replaces all the action's defaults
//! step_over = ["j", "F10"]
//! continue = "Ctrl-G"
//!
//! [theme]              # role = one of the 16 named colors, or "default"
//! error = "light_red"
//! current_line = "blue"
//! ```
//!
//! A file with any error is not used at all: the TUI starts with the defaults and shows the
//! first error on the message line (all of them go to stderr before the screen opens). A
//! rebound key that another global key or a pane key already has is an error that names
//! both. A missing file is not an error.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use ratatui::style::Color;
use toml::{Table, Value};

use super::keymap::{Action, Key, Keymap, PaneKeys};
use super::layout::LayoutChoice;
use super::theme::{COLOR_NAMES, Role, named_color};

/// The file under the config directory.
const FILE: &str = "ferros/tui.toml";

/// The keys a file may have at the top level.
const TOP_LEVEL: &str = "default_ui, layout, mouse, output_colors, keys, theme";

/// Which interface `ferros launch` and `ferros attach` start without `--tui` or `--no-tui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultUi
{
    /// The terminal UI.
    Tui,
    /// The line REPL.
    Repl,
}

/// What a valid config file sets. Every field left out keeps the built-in default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config
{
    /// The keymap: the defaults with the `[keys]` overrides.
    pub keymap: Keymap,
    /// The `[theme]` colors.
    pub colors: Vec<(Role, Color)>,
    /// `layout`.
    pub layout: Option<LayoutChoice>,
    /// `mouse`.
    pub mouse: Option<bool>,
    /// `output_colors`.
    pub output_colors: Option<bool>,
    /// `default_ui`: which interface `ferros launch` and `ferros attach` start on an
    /// interactive terminal (`docs/design/tui.md`, decision 2). Read before the session
    /// starts by [`default_ui`]; the TUI itself does not use it.
    pub default_ui: Option<DefaultUi>,
}

/// Why a config file was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError
{
    /// The file.
    pub path: PathBuf,
    /// Every problem, in file order; never empty.
    pub errors: Vec<String>,
}

impl ConfigError
{
    /// The message line's text: the first problem, how many more, and that the defaults are
    /// in use.
    #[must_use]
    pub fn summary(&self) -> String
    {
        let first = self.errors.first().map_or("", String::as_str);
        let more = match self.errors.len() {
            0 | 1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        format!("config {}: {first}{more}; using the defaults", self.path.display())
    }
}

impl fmt::Display for ConfigError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "error: config {} not used:", self.path.display())?;
        for error in &self.errors {
            write!(f, "\n  {error}")?;
        }
        Ok(())
    }
}

/// Where the config file is: `$XDG_CONFIG_HOME/ferros/tui.toml` when that is set to an
/// absolute path, otherwise `$HOME/.config/ferros/tui.toml`; `None` without either.
#[must_use]
pub fn path(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf>
{
    let xdg = xdg_config_home.map(PathBuf::from).filter(|path| path.is_absolute());
    let base = xdg.or_else(|| {
        home.filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    })?;
    Some(base.join(FILE))
}

/// [`path`] with this process's environment.
#[must_use]
pub fn path_from_env() -> Option<PathBuf>
{
    path(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"))
}

/// The file's `default_ui` at `path`, read before the session starts so `ferros launch`
/// and `ferros attach` know which interface to open. `None` when there is no file, it is not
/// TOML, or `default_ui` is missing or not `"tui"` or `"repl"`; the rest of the file is not
/// checked here (the TUI reports its errors when it starts).
#[must_use]
pub fn default_ui(path: &Path) -> Option<DefaultUi>
{
    let text = std::fs::read_to_string(path).ok()?;
    default_ui_in(&text)
}

/// [`default_ui`] for the file's `text`.
fn default_ui_in(text: &str) -> Option<DefaultUi>
{
    let table: Table = text.parse().ok()?;
    match table.get("default_ui")?.as_str()? {
        "tui" => Some(DefaultUi::Tui),
        "repl" => Some(DefaultUi::Repl),
        _ => None,
    }
}

/// Read the file at `path`, checking rebound keys against `panes`. `Ok(None)` when there is
/// no file.
///
/// # Errors
///
/// The file cannot be read, is not TOML, or has an unknown key, a bad value or a key
/// conflict.
pub fn load(path: &Path, panes: PaneKeys<'_>) -> Result<Option<Config>, ConfigError>
{
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ConfigError {
                path: path.to_owned(),
                errors: vec![format!("cannot read it: {error}")],
            });
        }
    };
    parse(&text, panes).map(Some).map_err(|errors| ConfigError {
        path: path.to_owned(),
        errors,
    })
}

/// Read a config file's text, checking rebound keys against `panes`.
///
/// # Errors
///
/// Every problem found, in file order.
pub fn parse(text: &str, panes: PaneKeys<'_>) -> Result<Config, Vec<String>>
{
    let table: Table = text
        .parse()
        .map_err(|error: toml::de::Error| vec![one_line(&error.to_string())])?;
    let mut errors = Vec::new();
    let mut config = Config::default();
    let mut rebound = Vec::new();
    for (key, value) in &table {
        match key.as_str() {
            "default_ui" => {
                config.default_ui = word(key, value, &mut errors, "tui or repl", |word| match word {
                    "tui" => Some(DefaultUi::Tui),
                    "repl" => Some(DefaultUi::Repl),
                    _ => None,
                });
            }
            "layout" => config.layout = word(key, value, &mut errors, LayoutChoice::WORDS, LayoutChoice::parse),
            "mouse" => match value {
                Value::Boolean(on) => config.mouse = Some(*on),
                other => errors.push(format!("mouse: expected true or false, found {}", other.type_str())),
            },
            "output_colors" => match value {
                Value::Boolean(on) => config.output_colors = Some(*on),
                other => errors.push(format!("output_colors: expected true or false, found {}", other.type_str())),
            },
            "keys" => rebound = keys(value, &mut errors),
            "theme" => config.colors = theme(value, &mut errors),
            other => errors.push(format!("unknown key '{other}': expected {TOP_LEVEL}")),
        }
    }
    if errors.is_empty() {
        match Keymap::new(rebound, panes) {
            Ok(keymap) => config.keymap = keymap,
            Err(conflicts) => errors.extend(conflicts),
        }
    }
    if errors.is_empty() { Ok(config) } else { Err(errors) }
}

/// The value of `key`, a string that `read` turns into a `T`.
fn word<T>(
    key: &str,
    value: &Value,
    errors: &mut Vec<String>,
    expected: &str,
    read: impl FnOnce(&str) -> Option<T>,
) -> Option<T>
{
    let Value::String(text) = value else {
        errors.push(format!("{key}: expected a string ({expected}), found {}", value.type_str()));
        return None;
    };
    let parsed = read(text);
    if parsed.is_none() {
        errors.push(format!("{key}: unknown value '{text}': use {expected}"));
    }
    parsed
}

/// The `[keys]` table: each action and the keys that replace its defaults.
fn keys(value: &Value, errors: &mut Vec<String>) -> Vec<(Action, Vec<Key>)>
{
    let Value::Table(table) = value else {
        errors.push(format!("keys: expected a table, found {}", value.type_str()));
        return Vec::new();
    };
    let mut rebound = Vec::new();
    for (name, value) in table {
        let Some(action) = Action::from_name(name) else {
            errors.push(format!(
                "keys.{name}: unknown action; the actions are {}",
                rebindable_names().join(", ")
            ));
            continue;
        };
        let texts: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        if texts.is_empty() {
            errors.push(format!("keys.{name}: needs at least one key"));
            continue;
        }
        let mut keys = Vec::new();
        for text in texts {
            match text {
                Value::String(text) => match Key::parse(text) {
                    Ok(key) => keys.push(key),
                    Err(error) => errors.push(format!("keys.{name}: {error}")),
                },
                other => errors.push(format!(
                    "keys.{name}: expected a key or a list of keys, found {}",
                    other.type_str()
                )),
            }
        }
        rebound.push((action, keys));
    }
    rebound
}

/// The names of the actions `[keys]` may rebind.
fn rebindable_names() -> Vec<&'static str>
{
    super::keymap::SECTIONS
        .iter()
        .flat_map(|section| section.actions.iter())
        .filter(|action| action.rebindable())
        .map(|action| action.name())
        .collect()
}

/// The `[theme]` table: each role and its color.
fn theme(value: &Value, errors: &mut Vec<String>) -> Vec<(Role, Color)>
{
    let Value::Table(table) = value else {
        errors.push(format!("theme: expected a table, found {}", value.type_str()));
        return Vec::new();
    };
    let mut colors = Vec::new();
    for (name, value) in table {
        let Some(role) = Role::from_name(name) else {
            let roles: Vec<&str> = Role::ALL.iter().map(|role| role.name()).collect();
            errors.push(format!("theme.{name}: unknown role; the roles are {}", roles.join(", ")));
            continue;
        };
        let names = || COLOR_NAMES.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ");
        match value {
            Value::String(text) => match named_color(text) {
                Some(color) => colors.push((role, color)),
                None => errors.push(format!("theme.{name}: unknown color '{text}': use {}", names())),
            },
            other => errors.push(format!("theme.{name}: expected a color name, found {}", other.type_str())),
        }
    }
    colors
}

/// A TOML error on one line: its first line, which says where, and the problem.
fn one_line(error: &str) -> String
{
    let mut lines = error.lines().map(str::trim).filter(|line| !line.is_empty());
    let head = lines.next().unwrap_or("not TOML").to_owned();
    // toml's message: "TOML parse error at line 3, column 7", the source excerpt with a
    // caret, then the problem.
    match lines.next_back() {
        Some(problem) if problem != head => format!("{head}: {problem}"),
        _ => head,
    }
}

#[cfg(test)]
mod tests;
