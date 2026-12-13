//! Theme roles: what a piece of text means, mapped to a style.
//!
//! Design: `docs/design/tui.md`, "Accessibility and themes". Panes ask for a [`Role`], never
//! for a color. A role maps to one of the 16 named ANSI colors (which the user's terminal
//! theme defines) plus bold, dim, reverse or underline. There are no RGB or indexed colors and
//! no background fills other than reverse video for the selection, so light, dark and
//! high-contrast themes all work. No role uses yellow or white, which default light palettes
//! (Terminal.app, iTerm2, kitty, `WezTerm`, VS Code) leave nearly invisible, and none uses black
//! or light gray, which dark palettes hide (dark gray, for comments, reads on both). Color is redundant for the structural roles: each of those
//! also has a glyph or a word, and [`Theme::monochrome`] keeps only the modifiers. The syntax
//! roles ([`Role::Comment`], [`Role::String`], [`Role::Keyword`], [`Role::Number`],
//! [`Role::Lifetime`]) are color only, so monochrome leaves that source text plain.
//! [`Theme::choose`] picks the theme from `--color` ([`ColorChoice`]) and `NO_COLOR`.
//!
//! The config file's `[theme]` table maps a role ([`Role::name`]) to another named color
//! ([`named_color`]); [`Theme::with_colors`] applies it. The modifiers stay, and a
//! monochrome theme still drops every color.

use std::ffi::OsStr;

use ratatui::style::{Color, Modifier, Style};

/// When the TUI uses color (`--color never|auto|always`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum ColorChoice
{
    /// Color unless `NO_COLOR` is set and non-empty.
    #[default]
    Auto,
    /// Color even when `NO_COLOR` is set.
    Always,
    /// No color: bold, dim, reverse, underline and the glyphs carry the meaning.
    Never,
}

/// What a piece of text means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role
{
    /// Plain text.
    Normal,
    /// The line or frame the program is stopped at.
    CurrentLine,
    /// An enabled, resolved breakpoint.
    Breakpoint,
    /// A breakpoint with no site yet.
    Pending,
    /// A disabled breakpoint.
    Disabled,
    /// An error message; always paired with the word `error:`.
    Error,
    /// A warning message; always paired with the word `warning:`.
    Warning,
    /// A line the program wrote to stderr; always paired with the `!` mark.
    Stderr,
    /// A logpoint and its messages; always paired with the logpoint glyph.
    Logpoint,
    /// The focused pane's border and title; always paired with a heavy border and `[n Title]`.
    Focus,
    /// Secondary text: unfocused borders, stale data, unavailable values, hints.
    Dim,
    /// The selected row of a list: reverse video.
    Selection,
    /// A `/` search match: reverse video and underline, so it shows on a selected row too.
    Match,
    /// A comment (`//`, `/* */`). Color only.
    Comment,
    /// A string or character literal. Color only.
    String,
    /// A keyword. Color only.
    Keyword,
    /// A numeric literal. Color only.
    Number,
    /// A lifetime (`'a`). Color only.
    Lifetime,
}

impl Role
{
    /// Every role, in declaration order.
    pub const ALL: [Self; 18] = [
        Self::Normal,
        Self::CurrentLine,
        Self::Breakpoint,
        Self::Pending,
        Self::Disabled,
        Self::Error,
        Self::Warning,
        Self::Stderr,
        Self::Logpoint,
        Self::Focus,
        Self::Dim,
        Self::Selection,
        Self::Match,
        Self::Comment,
        Self::String,
        Self::Keyword,
        Self::Number,
        Self::Lifetime,
    ];

    /// The role's name in the config file's `[theme]` table.
    #[must_use]
    pub const fn name(self) -> &'static str
    {
        match self {
            Self::Normal => "normal",
            Self::CurrentLine => "current_line",
            Self::Breakpoint => "breakpoint",
            Self::Pending => "pending",
            Self::Disabled => "disabled",
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Stderr => "stderr",
            Self::Logpoint => "logpoint",
            Self::Focus => "focus",
            Self::Dim => "dim",
            Self::Selection => "selection",
            Self::Match => "match",
            Self::Comment => "comment",
            Self::String => "string",
            Self::Keyword => "keyword",
            Self::Number => "number",
            Self::Lifetime => "lifetime",
        }
    }

    /// The role named `name` in the `[theme]` table.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self>
    {
        Self::ALL.into_iter().find(|role| role.name() == name)
    }
}

/// The color names the `[theme]` table takes: the 16 named ANSI colors and the terminal's
/// default.
pub const COLOR_NAMES: &[(&str, Color)] = &[
    ("default", Color::Reset),
    ("black", Color::Black),
    ("red", Color::Red),
    ("green", Color::Green),
    ("yellow", Color::Yellow),
    ("blue", Color::Blue),
    ("magenta", Color::Magenta),
    ("cyan", Color::Cyan),
    ("gray", Color::Gray),
    ("dark_gray", Color::DarkGray),
    ("light_red", Color::LightRed),
    ("light_green", Color::LightGreen),
    ("light_yellow", Color::LightYellow),
    ("light_blue", Color::LightBlue),
    ("light_magenta", Color::LightMagenta),
    ("light_cyan", Color::LightCyan),
    ("white", Color::White),
];

/// The named color `name` (`red`, `light_blue`, `default`); `-` works for `_`.
#[must_use]
pub fn named_color(name: &str) -> Option<Color>
{
    let name = name.replace('-', "_");
    COLOR_NAMES.iter().find(|(known, _)| *known == name).map(|(_, color)| *color)
}

/// The mapping from roles to styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme
{
    color: bool,
    /// The config file's color for each role, by [`Role`] index.
    colors: [Option<Color>; Role::ALL.len()],
}

impl Theme
{
    /// Named colors plus modifiers.
    #[must_use]
    pub const fn color() -> Self
    {
        Self {
            color: true,
            colors: [None; Role::ALL.len()],
        }
    }

    /// Modifiers only (`NO_COLOR`, `--color never`): bold, dim, reverse and underline stay.
    #[must_use]
    pub const fn monochrome() -> Self
    {
        Self {
            color: false,
            colors: [None; Role::ALL.len()],
        }
    }

    /// This theme with the config file's `colors` in place of the defaults of their roles
    /// (and no earlier file's).
    #[must_use]
    pub fn with_colors(mut self, colors: &[(Role, Color)]) -> Self
    {
        self.colors = [None; Role::ALL.len()];
        for &(role, color) in colors {
            self.colors[role as usize] = Some(color);
        }
        self
    }

    /// Whether this theme uses color.
    #[must_use]
    pub const fn has_color(self) -> bool
    {
        self.color
    }

    /// The theme for `choice` when the `NO_COLOR` variable is `no_color`
    /// ([no-color.org](https://no-color.org/): set and non-empty turns color off).
    #[must_use]
    pub fn choose(choice: ColorChoice, no_color: Option<&OsStr>) -> Self
    {
        let color = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => no_color.is_none_or(OsStr::is_empty),
        };
        if color { Self::color() } else { Self::monochrome() }
    }

    /// [`Theme::choose`] with this process's `NO_COLOR`.
    #[must_use]
    pub fn from_env(choice: ColorChoice) -> Self
    {
        Self::choose(choice, std::env::var_os("NO_COLOR").as_deref())
    }

    /// The style of `role`.
    #[must_use]
    pub fn style(self, role: Role) -> Style
    {
        let (color, modifier) = Self::parts(role);
        let color = self.colors[role as usize].or(color);
        let style = Style::new().add_modifier(modifier);
        match color {
            Some(color) if self.color => style.fg(color),
            _ => style,
        }
    }

    /// The named color (if any) and modifiers of `role`.
    const fn parts(role: Role) -> (Option<Color>, Modifier)
    {
        match role {
            Role::Normal => (None, Modifier::empty()),
            Role::CurrentLine => (Some(Color::Magenta), Modifier::BOLD),
            Role::Breakpoint => (Some(Color::Red), Modifier::empty()),
            Role::Disabled | Role::Dim => (None, Modifier::DIM),
            Role::Error => (Some(Color::Red), Modifier::BOLD),
            Role::Stderr => (Some(Color::LightRed), Modifier::empty()),
            Role::Pending | Role::Warning | Role::Logpoint => (Some(Color::Magenta), Modifier::empty()),
            Role::Focus => (Some(Color::Cyan), Modifier::BOLD),
            Role::Selection => (None, Modifier::REVERSED),
            Role::Match => (Some(Color::Magenta), Modifier::REVERSED.union(Modifier::UNDERLINED)),
            Role::Comment => (Some(Color::DarkGray), Modifier::empty()),
            Role::String => (Some(Color::Green), Modifier::empty()),
            Role::Keyword => (Some(Color::Blue), Modifier::empty()),
            Role::Number => (Some(Color::Cyan), Modifier::empty()),
            Role::Lifetime => (Some(Color::LightMagenta), Modifier::empty()),
        }
    }
}

impl Default for Theme
{
    fn default() -> Self
    {
        Self::color()
    }
}

/// Whether `color` is one of the 16 named ANSI colors or the terminal default.
#[cfg(test)]
#[must_use]
pub const fn is_named(color: Color) -> bool
{
    matches!(
        color,
        Color::Reset
            | Color::Black
            | Color::Red
            | Color::Green
            | Color::Yellow
            | Color::Blue
            | Color::Magenta
            | Color::Cyan
            | Color::Gray
            | Color::DarkGray
            | Color::LightRed
            | Color::LightGreen
            | Color::LightYellow
            | Color::LightBlue
            | Color::LightMagenta
            | Color::LightCyan
            | Color::White
    )
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn every_role_uses_only_named_colors_and_no_background()
    {
        for role in Role::ALL {
            let style = Theme::color().style(role);
            if let Some(fg) = style.fg {
                assert!(is_named(fg), "{role:?} uses {fg:?}");
            }
            assert_eq!(style.bg, None, "{role:?} fills the background");
        }
    }

    #[test]
    fn no_role_uses_a_color_that_light_or_dark_backgrounds_hide()
    {
        for role in Role::ALL {
            let fg = Theme::color().style(role).fg;
            assert!(
                !matches!(
                    fg,
                    Some(Color::Yellow | Color::LightYellow | Color::White | Color::Gray | Color::Black)
                ),
                "{role:?} uses {fg:?}, unreadable on a light or a dark background"
            );
        }
    }

    #[test]
    fn monochrome_keeps_the_modifiers_and_drops_every_color()
    {
        for role in Role::ALL {
            let color = Theme::color().style(role);
            let mono = Theme::monochrome().style(role);
            assert_eq!(mono.fg, None, "{role:?}");
            assert_eq!(mono.add_modifier, color.add_modifier, "{role:?}");
        }
        assert!(!Theme::monochrome().has_color());
        assert!(Theme::default().has_color());
    }

    #[test]
    fn no_color_set_and_non_empty_turns_color_off_unless_color_is_always()
    {
        let set = Some(OsStr::new("1"));
        let empty = Some(OsStr::new(""));
        assert!(Theme::choose(ColorChoice::Auto, None).has_color());
        assert!(
            Theme::choose(ColorChoice::Auto, empty).has_color(),
            "an empty NO_COLOR is unset"
        );
        assert!(!Theme::choose(ColorChoice::Auto, set).has_color());
        assert!(Theme::choose(ColorChoice::Always, set).has_color());
        assert!(!Theme::choose(ColorChoice::Never, None).has_color());
        assert_eq!(ColorChoice::default(), ColorChoice::Auto);
    }

    #[test]
    fn the_config_colors_replace_a_roles_color_and_keep_its_modifiers()
    {
        let theme = Theme::color().with_colors(&[(Role::Error, Color::LightBlue), (Role::Normal, Color::Green)]);
        assert_eq!(theme.style(Role::Error).fg, Some(Color::LightBlue));
        assert_eq!(theme.style(Role::Error).add_modifier, Modifier::BOLD);
        assert_eq!(theme.style(Role::Normal).fg, Some(Color::Green));
        assert_eq!(theme.style(Role::Focus), Theme::color().style(Role::Focus));
        assert_eq!(theme.with_colors(&[]), Theme::color(), "a reload replaces the colors");
        let mono = Theme::monochrome().with_colors(&[(Role::Error, Color::LightBlue)]);
        assert_eq!(mono.style(Role::Error).fg, None, "monochrome drops the config's colors too");
    }

    #[test]
    fn role_and_color_names_round_trip()
    {
        for role in Role::ALL {
            assert_eq!(Role::from_name(role.name()), Some(role));
        }
        assert_eq!(Role::from_name("Error"), None);
        assert_eq!(named_color("light_blue"), Some(Color::LightBlue));
        assert_eq!(named_color("light-blue"), Some(Color::LightBlue));
        assert_eq!(named_color("default"), Some(Color::Reset));
        assert_eq!(named_color("#ff0000"), None, "no RGB");
        assert_eq!(named_color("12"), None, "no indexed colors");
        for (_, color) in COLOR_NAMES {
            assert!(is_named(*color));
        }
    }

    #[test]
    fn roles_that_must_stand_out_without_color_carry_a_modifier()
    {
        for role in [
            Role::CurrentLine,
            Role::Error,
            Role::Focus,
            Role::Selection,
            Role::Match,
            Role::Dim,
        ] {
            assert!(
                !Theme::monochrome().style(role).add_modifier.is_empty(),
                "{role:?} is invisible in monochrome"
            );
        }
    }
}
