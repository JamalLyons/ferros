//! The glyphs the TUI draws, with an ASCII variant for fonts and terminals without them.
//!
//! Design: `docs/design/tui.md`, "Accessibility and themes". Every glyph carries meaning on
//! its own, so the UI stays usable in monochrome. [`ASCII`] maps `●◐◆◌○▶▾▸┄` to
//! `* ? @ o - > v > :` and box drawing to `+-|`. [`Glyphs::choose`] picks the set from
//! `--ascii` and `FERROS_ASCII`.

use std::borrow::Cow;
use std::ffi::OsStr;

use ratatui::symbols::border;

/// One complete glyph set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs
{
    /// An enabled breakpoint.
    pub breakpoint: &'static str,
    /// A breakpoint with a condition.
    pub conditional: &'static str,
    /// A logpoint, and a logpoint's line in Output.
    pub logpoint: &'static str,
    /// A pending breakpoint (no site yet).
    pub pending: &'static str,
    /// A disabled breakpoint.
    pub disabled: &'static str,
    /// A Source line that can take a breakpoint, drawn dim in the gutter.
    pub code: &'static str,
    /// The current line, or the selected item of a list.
    pub current: &'static str,
    /// The Source cursor line when it differs from the current line.
    pub cursor: &'static str,
    /// An expanded tree node.
    pub expanded: &'static str,
    /// A collapsed tree node.
    pub collapsed: &'static str,
    /// A row of folded frames.
    pub folded: &'static str,
    /// Before the first frame with source, after a thread's top frame (Threads).
    pub caller: &'static str,
    /// A stderr line in Output.
    pub stderr: &'static str,
    /// Cut text.
    pub ellipsis: &'static str,
    /// Between items of the status bar.
    pub separator: &'static str,
    /// A hidden pane's tab whose content changed at the last stop.
    pub changed: &'static str,
    /// The status bar's state glyph while stopped.
    pub stopped: &'static str,
    /// The status bar's state glyph while running.
    pub running: &'static str,
    /// The status bar's state glyph after the program ended.
    pub exited: &'static str,
    /// Between a width and a height (`60×16`).
    pub times: &'static str,
    /// The up arrow key in key labels (`↑↓/jk`), and rows above in the help overlay footer.
    pub up: &'static str,
    /// The down arrow key in key labels, and rows below in the help overlay footer.
    pub down: &'static str,
    /// The status bar's spinner frames, shown in turn while a request is slow.
    pub spinner: &'static [&'static str],
    /// The border of an unfocused pane.
    pub border: border::Set<'static>,
    /// The border of the focused pane: heavy, so focus never depends on color.
    pub focused_border: border::Set<'static>,
}

/// The default set: Unicode symbols and box drawing.
pub const UNICODE: Glyphs = Glyphs {
    breakpoint: "●",
    conditional: "◐",
    logpoint: "◆",
    pending: "◌",
    disabled: "○",
    code: "·",
    current: "▶",
    cursor: "›",
    expanded: "▾",
    collapsed: "▸",
    folded: "┄",
    caller: "‹",
    stderr: "!",
    ellipsis: "…",
    separator: "·",
    changed: "•",
    stopped: "■",
    running: "▶",
    exited: "□",
    times: "×",
    up: "↑",
    down: "↓",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
    border: border::PLAIN,
    focused_border: border::THICK,
};

/// The ASCII fallback (`--ascii`, `FERROS_ASCII=1`). The focused border uses `=` across
/// the top and bottom; the `[n Title]` brackets mark focus as well.
pub const ASCII: Glyphs = Glyphs {
    breakpoint: "*",
    conditional: "?",
    logpoint: "@",
    pending: "o",
    disabled: "-",
    code: ".",
    current: ">",
    cursor: ">",
    expanded: "v",
    collapsed: ">",
    folded: ":",
    caller: "<",
    stderr: "!",
    ellipsis: "~",
    separator: "-",
    changed: "*",
    stopped: "#",
    running: ">",
    exited: "-",
    times: "x",
    up: "^",
    down: "v",
    spinner: &["|", "/", "-", "\\"],
    border: ASCII_BORDER,
    focused_border: border::Set {
        horizontal_top: "=",
        horizontal_bottom: "=",
        ..ASCII_BORDER
    },
};

const ASCII_BORDER: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

impl Glyphs
{
    /// The ASCII set when `ascii` is set, the Unicode set otherwise.
    #[must_use]
    pub const fn select(ascii: bool) -> &'static Self
    {
        if ascii { &ASCII } else { &UNICODE }
    }

    /// The ASCII set when `--ascii` was given (`flag`) or the `FERROS_ASCII` variable,
    /// `env`, is set to anything but empty or `0`; the Unicode set otherwise.
    #[must_use]
    pub fn choose(flag: bool, env: Option<&OsStr>) -> &'static Self
    {
        let from_env = env.is_some_and(|value| !value.is_empty() && value != "0");
        Self::select(flag || from_env)
    }

    /// A key label (`↑↓/jk`) in this set: the arrow keys as [`Glyphs::up`] and
    /// [`Glyphs::down`]. Key tables are written with the Unicode arrows.
    #[must_use]
    pub fn keys(&self, label: &'static str) -> Cow<'static, str>
    {
        if *self == UNICODE || label.is_ascii() {
            return Cow::Borrowed(label);
        }
        Cow::Owned(label.replace(UNICODE.up, self.up).replace(UNICODE.down, self.down))
    }

    /// [`Glyphs::choose`] with this process's `FERROS_ASCII`.
    #[must_use]
    pub fn from_env(flag: bool) -> &'static Self
    {
        Self::choose(flag, std::env::var_os("FERROS_ASCII").as_deref())
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// Every symbol of the set, borders included.
    fn symbols(glyphs: &Glyphs) -> impl Iterator<Item = &'static str>
    {
        let marks = [
            glyphs.breakpoint,
            glyphs.conditional,
            glyphs.logpoint,
            glyphs.pending,
            glyphs.disabled,
            glyphs.code,
            glyphs.current,
            glyphs.cursor,
            glyphs.expanded,
            glyphs.collapsed,
            glyphs.folded,
            glyphs.caller,
            glyphs.stderr,
            glyphs.ellipsis,
            glyphs.separator,
            glyphs.changed,
            glyphs.stopped,
            glyphs.running,
            glyphs.exited,
            glyphs.times,
            glyphs.up,
            glyphs.down,
        ];
        let borders = [glyphs.border, glyphs.focused_border].into_iter().flat_map(|set| {
            [
                set.top_left,
                set.top_right,
                set.bottom_left,
                set.bottom_right,
                set.vertical_left,
                set.vertical_right,
                set.horizontal_top,
                set.horizontal_bottom,
            ]
        });
        marks.into_iter().chain(glyphs.spinner.iter().copied()).chain(borders)
    }

    #[test]
    fn every_glyph_is_one_cell_wide_and_the_ascii_set_is_ascii()
    {
        for glyphs in [&UNICODE, &ASCII] {
            for symbol in symbols(glyphs) {
                assert_eq!(symbol.chars().count(), 1, "{symbol:?} is one character");
            }
        }
        for symbol in symbols(&ASCII) {
            assert!(symbol.is_ascii(), "{symbol:?} is ASCII");
        }
    }

    #[test]
    fn the_breakpoint_marks_are_distinct_in_both_sets()
    {
        for glyphs in [&UNICODE, &ASCII] {
            let marks = [
                glyphs.breakpoint,
                glyphs.conditional,
                glyphs.logpoint,
                glyphs.pending,
                glyphs.disabled,
                glyphs.code,
            ];
            for (i, a) in marks.iter().enumerate() {
                for b in &marks[i + 1..] {
                    assert_ne!(a, b, "breakpoint marks must differ without color");
                }
            }
            assert_ne!(glyphs.border, glyphs.focused_border, "focus is visible without color");
        }
    }

    #[test]
    fn the_design_docs_ascii_mapping_holds()
    {
        let unicode = [
            UNICODE.breakpoint,
            UNICODE.conditional,
            UNICODE.logpoint,
            UNICODE.pending,
            UNICODE.disabled,
            UNICODE.current,
            UNICODE.expanded,
            UNICODE.collapsed,
            UNICODE.folded,
        ];
        let ascii = [
            ASCII.breakpoint,
            ASCII.conditional,
            ASCII.logpoint,
            ASCII.pending,
            ASCII.disabled,
            ASCII.current,
            ASCII.expanded,
            ASCII.collapsed,
            ASCII.folded,
        ];
        assert_eq!(unicode.concat(), "●◐◆◌○▶▾▸┄");
        assert_eq!(ascii.concat(), "*?@o->v>:");
        assert_eq!(Glyphs::select(true), &ASCII);
        assert_eq!(Glyphs::select(false), &UNICODE);
    }

    #[test]
    fn key_labels_use_the_sets_arrows()
    {
        assert_eq!(UNICODE.keys("↑↓/jk"), "↑↓/jk");
        assert_eq!(ASCII.keys("↑↓/jk"), "^v/jk");
        assert_eq!(ASCII.keys("g/G"), "g/G");
    }

    #[test]
    fn ascii_comes_from_the_flag_or_a_non_empty_non_zero_ferros_ascii()
    {
        assert_eq!(Glyphs::choose(false, None), &UNICODE);
        assert_eq!(Glyphs::choose(true, None), &ASCII);
        assert_eq!(Glyphs::choose(false, Some(OsStr::new("1"))), &ASCII);
        assert_eq!(Glyphs::choose(false, Some(OsStr::new(""))), &UNICODE);
        assert_eq!(Glyphs::choose(false, Some(OsStr::new("0"))), &UNICODE);
        assert_eq!(Glyphs::choose(true, Some(OsStr::new("0"))), &ASCII, "the flag wins");
    }
}
