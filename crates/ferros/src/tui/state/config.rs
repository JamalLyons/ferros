//! Applying the config file's `[tui]` tables (`config.toml`) at start and on
//! `:config reload`.

use std::path::PathBuf;

use super::{AppState, Message};
use crate::config;
use crate::tui::commands::TuiLine;
use crate::tui::config::{Config, ConfigError, Section};
use crate::tui::keymap::PaneKeys;
use crate::tui::layout::LayoutChoice;
use crate::tui::msg::ConsoleText;
use crate::tui::pane::{Help, PaneId};

/// Where the config file is and what the command line says over it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigSource
{
    /// The file (`None`: neither `XDG_CONFIG_HOME` nor `HOME` names a directory).
    pub path: Option<PathBuf>,
    /// `HOME`, for `~/` in the file's paths.
    pub home: Option<PathBuf>,
    /// `--no-mouse`: the mouse stays off whatever the file says.
    pub no_mouse: bool,
}

impl AppState
{
    /// The keys each pane takes, for checking the config file's `[tui.keys]`.
    #[must_use]
    pub fn pane_keys(&self) -> Vec<(PaneId, &'static [Help])>
    {
        PaneId::ALL.into_iter().map(|id| (id, self.panes.get(id).help())).collect()
    }

    /// Use the `[tui]` tables read at start: `section`, with `errors` its loader errors (each
    /// `tui...`). With `--no-mouse` in `source` the mouse stays off. A table with an error is
    /// not used: the defaults are, and its first error stays on the message line. Returns that
    /// error.
    pub fn load_config(&mut self, source: ConfigSource, section: &Section, errors: Vec<String>) -> Option<ConfigError>
    {
        self.config = source;
        let (config, error) = match self.build(section, errors) {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error)),
        };
        self.apply_config(&config);
        if let Some(error) = &error {
            self.message = Some(Message::error(error.summary()));
        }
        error
    }

    /// `section` with its keymap built against the panes' keys, or every error: `errors`
    /// first, then the key conflicts.
    fn build(&self, section: &Section, errors: Vec<String>) -> Result<Config, ConfigError>
    {
        let fail = |errors| ConfigError {
            path: self.config.path.clone(),
            errors,
        };
        if !errors.is_empty() {
            return Err(fail(errors));
        }
        let panes = self.pane_keys();
        let panes: PaneKeys<'_> = &panes;
        section.build(panes).map_err(fail)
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

    /// `:config reload`: read the file again and use its `[tui]` tables; a `[tui]` table with
    /// an error changes nothing. Returns what to say.
    pub(super) fn reload_config(&mut self) -> Result<String, String>
    {
        let Some(path) = self.config.path.clone() else {
            return Err("config: no config file (neither XDG_CONFIG_HOME nor HOME is set)".to_owned());
        };
        let (loaded, errors, found) = config::load(&path, self.config.home.as_deref());
        match self.build(&loaded.tui, config::section_errors(&errors, "tui")) {
            Ok(config) => {
                self.apply_config(&config);
                Ok(if found {
                    format!("config: reloaded {}", path.display())
                } else {
                    format!("config: {} does not exist; using the defaults", path.display())
                })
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
                    None => "config: no config file (neither XDG_CONFIG_HOME nor HOME is set)\n".to_owned(),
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
