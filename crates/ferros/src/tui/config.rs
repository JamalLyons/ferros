//! The TUI's tables of the config file (`config.toml`, read by [`crate::config`]): keymap
//! overrides, theme colors, the default layout, the mouse default, program-output colors,
//! color and ASCII.
//!
//! Design: `docs/design/tui.md`, Tier 2 ("Config file"); reference:
//! `docs/guide/configuration.md`. The file is read once at start and again by
//! `:config reload`; `:config path` says where it is. Every key is optional:
//!
//! ```toml
//! [tui]
//! layout = "auto"      # auto, wide, medium, compact or narrow (as `:layout`)
//! mouse = true         # --no-mouse still turns it off
//! output_colors = true # program output's ANSI colors in the Output pane (as `:output colors`)
//! color = "auto"       # auto, always or never (as --color); read at start only
//! ascii = false        # as --ascii; read at start only
//!
//! [tui.keys]           # action = key, or a list of keys; replaces all the action's defaults
//! step_over = ["j", "F10"]
//! continue = "Ctrl-G"
//!
//! [tui.theme]          # role = one of the 16 named colors, or "default"
//! error = "light_red"
//! current_line = "blue"
//! ```
//!
//! A `[tui]` table with any error is not used at all: the TUI starts with its defaults and
//! shows the first error on the message line (all of them go to stderr before the screen
//! opens); the file's other tables still apply. A rebound key that another global key or a
//! pane key already has is an error that names both.

use std::path::PathBuf;

use ratatui::style::Color;
use toml::{Table, Value};

use super::keymap::{Action, Key, Keymap, PaneKeys};
use super::layout::LayoutChoice;
use super::theme::{COLOR_NAMES, ColorChoice, Role, named_color};
use crate::config::{boolean, table, unknown, word};

/// The keys of `[tui]`; `keys` and `theme` are the tables `[tui.keys]` and `[tui.theme]`.
pub const KEYS: &[&str] = &["layout", "mouse", "output_colors", "color", "ascii", "keys", "theme"];

/// What a valid `[tui]` table sets, as the file says it. Every field left out keeps the
/// built-in default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section
{
    /// `[tui.keys]`: each action and the keys that replace its defaults.
    pub rebound: Vec<(Action, Vec<Key>)>,
    /// `[tui.theme]`.
    pub colors: Vec<(Role, Color)>,
    /// `layout`.
    pub layout: Option<LayoutChoice>,
    /// `mouse`.
    pub mouse: Option<bool>,
    /// `output_colors`.
    pub output_colors: Option<bool>,
    /// `color`: as `--color`; the CLI applies it ([`crate::config::color`]).
    pub color: Option<ColorChoice>,
    /// `ascii`: as `--ascii`; the CLI applies it ([`crate::config::ascii`]).
    pub ascii: Option<bool>,
}

/// What the TUI applies from a valid `[tui]` table: [`Section`] with the keymap built.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config
{
    /// The keymap: the defaults with the `[tui.keys]` overrides.
    pub keymap: Keymap,
    /// The `[tui.theme]` colors.
    pub colors: Vec<(Role, Color)>,
    /// `layout`.
    pub layout: Option<LayoutChoice>,
    /// `mouse`.
    pub mouse: Option<bool>,
    /// `output_colors`.
    pub output_colors: Option<bool>,
}

impl Section
{
    /// The config to apply, checking rebound keys against `panes`.
    ///
    /// # Errors
    ///
    /// Each key conflict, named `tui.keys...`.
    pub fn build(&self, panes: PaneKeys<'_>) -> Result<Config, Vec<String>>
    {
        let keymap = Keymap::new(self.rebound.clone(), panes)
            .map_err(|errors| errors.into_iter().map(|error| format!("tui.{error}")).collect::<Vec<_>>())?;
        Ok(Config {
            keymap,
            colors: self.colors.clone(),
            layout: self.layout,
            mouse: self.mouse,
            output_colors: self.output_colors,
        })
    }
}

/// Why the `[tui]` table was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError
{
    /// The file.
    pub path: Option<PathBuf>,
    /// Every problem, in file order; never empty.
    pub errors: Vec<String>,
}

impl ConfigError
{
    /// The message line's text: the first problem, how many more, and that the TUI's
    /// defaults are in use.
    #[must_use]
    pub fn summary(&self) -> String
    {
        let first = self.errors.first().map_or("", String::as_str);
        let more = match self.errors.len() {
            0 | 1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        format!("config {}: {first}{more}; [tui] uses its defaults", self.file())
    }

    /// The file, for messages.
    fn file(&self) -> String
    {
        self.path
            .as_ref()
            .map_or_else(|| "(none)".to_owned(), |path| path.display().to_string())
    }
}

impl std::fmt::Display for ConfigError
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        write!(f, "error: config {}: [tui] not used:", self.file())?;
        for error in &self.errors {
            write!(f, "\n  {error}")?;
        }
        Ok(())
    }
}

/// Read the `[tui]` table; each problem joins `errors`, named by its full key path.
pub fn parse_section(table: &Table, errors: &mut Vec<String>) -> Section
{
    let mut section = Section::default();
    for (key, value) in table {
        let path = format!("tui.{key}");
        match key.as_str() {
            "layout" => section.layout = word(&path, value, errors, LayoutChoice::WORDS, LayoutChoice::parse),
            "mouse" => section.mouse = boolean(&path, value, errors),
            "output_colors" => section.output_colors = boolean(&path, value, errors),
            "color" => section.color = word(&path, value, errors, "auto, always or never", color_choice),
            "ascii" => section.ascii = boolean(&path, value, errors),
            "keys" => section.rebound = keys(value, errors),
            "theme" => section.colors = theme(value, errors),
            _ => unknown(&path, "the keys of [tui] are", KEYS, errors),
        }
    }
    section
}

/// `--color`'s words.
fn color_choice(word: &str) -> Option<ColorChoice>
{
    match word {
        "auto" => Some(ColorChoice::Auto),
        "always" => Some(ColorChoice::Always),
        "never" => Some(ColorChoice::Never),
        _ => None,
    }
}

/// The `[tui.keys]` table: each action and the keys that replace its defaults.
fn keys(value: &Value, errors: &mut Vec<String>) -> Vec<(Action, Vec<Key>)>
{
    let Some(table) = table("tui.keys", value, errors) else {
        return Vec::new();
    };
    let mut rebound = Vec::new();
    for (name, value) in table {
        let Some(action) = Action::from_name(name) else {
            errors.push(format!(
                "tui.keys.{name}: unknown action; the actions are {}",
                rebindable_names().join(", ")
            ));
            continue;
        };
        let texts: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        if texts.is_empty() {
            errors.push(format!("tui.keys.{name}: needs at least one key"));
            continue;
        }
        let mut keys = Vec::new();
        for text in texts {
            match text {
                Value::String(text) => match Key::parse(text) {
                    Ok(key) => keys.push(key),
                    Err(error) => errors.push(format!("tui.keys.{name}: {error}")),
                },
                other => errors.push(format!(
                    "tui.keys.{name}: expected a key or a list of keys, found {}",
                    other.type_str()
                )),
            }
        }
        rebound.push((action, keys));
    }
    rebound
}

/// The names of the actions `[tui.keys]` may rebind.
fn rebindable_names() -> Vec<&'static str>
{
    super::keymap::SECTIONS
        .iter()
        .flat_map(|section| section.actions.iter())
        .filter(|action| action.rebindable())
        .map(|action| action.name())
        .collect()
}

/// The `[tui.theme]` table: each role and its color.
fn theme(value: &Value, errors: &mut Vec<String>) -> Vec<(Role, Color)>
{
    let Some(table) = table("tui.theme", value, errors) else {
        return Vec::new();
    };
    let mut colors = Vec::new();
    for (name, value) in table {
        let Some(role) = Role::from_name(name) else {
            let roles: Vec<&str> = Role::ALL.iter().map(|role| role.name()).collect();
            errors.push(format!("tui.theme.{name}: unknown role; the roles are {}", roles.join(", ")));
            continue;
        };
        let names = || COLOR_NAMES.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ");
        match value {
            Value::String(text) => match named_color(text) {
                Some(color) => colors.push((role, color)),
                None => errors.push(format!("tui.theme.{name}: unknown color '{text}': use {}", names())),
            },
            other => errors.push(format!("tui.theme.{name}: expected a color name, found {}", other.type_str())),
        }
    }
    colors
}

#[cfg(test)]
mod tests;
