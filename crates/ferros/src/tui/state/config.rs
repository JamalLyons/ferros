//! Reading the config file (`tui.toml`) at start and on `:config reload`, and applying it.

use std::path::PathBuf;

use super::{AppState, Message};
use crate::tui::commands::TuiLine;
use crate::tui::config::{self, Config, ConfigError};
use crate::tui::keymap::PaneKeys;
use crate::tui::layout::LayoutChoice;
use crate::tui::msg::ConsoleText;
use crate::tui::pane::{Help, PaneId};

/// Where the config file is and what the command line says over it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigSource
{
    /// The file (`None`: no `HOME`).
    pub path: Option<PathBuf>,
    /// `--no-mouse`: the mouse stays off whatever the file says.
    pub no_mouse: bool,
}

impl AppState
{
    /// The keys each pane takes, for checking the config file's `[keys]`.
    #[must_use]
    pub fn pane_keys(&self) -> Vec<(PaneId, &'static [Help])>
    {
        PaneId::ALL.into_iter().map(|id| (id, self.panes.get(id).help())).collect()
    }

    /// Read the config file at `path` (`None`: there is none) and use it, with `no_mouse`
    /// (`--no-mouse`) keeping the mouse off. A file with an error is not used: the defaults
    /// are, and its first error stays on the message line. Returns that error.
    pub fn load_config(&mut self, path: Option<PathBuf>, no_mouse: bool) -> Option<ConfigError>
    {
        self.config = ConfigSource { path, no_mouse };
        let (config, error) = match self.read_config() {
            Ok(config) => (config.unwrap_or_default(), None),
            Err(error) => (Config::default(), Some(error)),
        };
        self.apply_config(&config);
        if let Some(error) = &error {
            self.message = Some(Message::error(error.summary()));
        }
        error
    }

    /// The config file, read and checked against the panes' keys.
    pub(super) fn read_config(&self) -> Result<Option<Config>, ConfigError>
    {
        let Some(path) = &self.config.path else {
            return Ok(None);
        };
        let panes = self.pane_keys();
        let panes: PaneKeys<'_> = &panes;
        config::load(path, panes)
    }

    /// Use `config`: keys, theme colors, layout, mouse and output colors; what it leaves out is the default.
    pub(super) fn apply_config(&mut self, config: &Config)
    {
        self.keymap = config.keymap.clone();
        self.theme = self.theme.with_colors(&config.colors);
        self.layout.choice = config.layout.unwrap_or(LayoutChoice::Auto);
        self.layout.settle(self.focus);
        self.mouse = config.mouse.unwrap_or(true) && !self.config.no_mouse;
        self.model.plain_output = !config.output_colors.unwrap_or(true);
        self.flow.redraw = true;
    }

    /// `:config reload`: read the file again and use it; a file with an error changes
    /// nothing. Returns what to say.
    pub(super) fn reload_config(&mut self) -> Result<String, String>
    {
        let Some(path) = self.config.path.clone() else {
            return Err("config: no config file (HOME is not set)".to_owned());
        };
        match self.read_config() {
            Ok(Some(config)) => {
                self.apply_config(&config);
                Ok(format!("config: reloaded {}", path.display()))
            }
            Ok(None) => {
                self.apply_config(&Config::default());
                Ok(format!("config: {} does not exist; using the defaults", path.display()))
            }
            Err(error) => Err(format!(
                "config {}: {}; nothing changed",
                path.display(),
                error.errors.join("; ")
            )),
        }
    }

    /// `:config path` or `:config reload`; its text goes to `console`.
    pub(super) fn config_command(&mut self, line: &TuiLine, console: &mut ConsoleText)
    {
        match line {
            TuiLine::ConfigPath => {
                console.output = match &self.config.path {
                    Some(path) => format!("config: {}\n", path.display()),
                    None => "config: no config file (HOME is not set)\n".to_owned(),
                };
            }
            TuiLine::ConfigReload => match self.reload_config() {
                Ok(text) => {
                    self.message = Some(Message::info(text.clone()));
                    console.output = format!("{text}\n");
                }
                Err(error) => {
                    self.show_transient(Message::error(&error));
                    console.error = Some(error);
                }
            },
            _ => {}
        }
    }
}
