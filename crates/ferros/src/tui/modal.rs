//! The lost-program modal (`docs/design/tui.md`, "States, pending work and errors"): when
//! waiting for the program fails or the controller stops ([`Update::Lost`]), the debugger no
//! longer knows where the program is. A box over the panes says
//! `the debugger lost the program: <error>` and offers `r relaunch` and `q quit`.
//!
//! While it is open it takes every key ([`LostModal::action`]): `r` relaunches (an attached process
//! cannot be relaunched, so only `q` is offered), `q` quits at once, and `Ctrl-C`, `Ctrl-L`
//! and `Ctrl-Z` act as always, so the terminal is never left unusable. Every other key and
//! every click is dropped. The next stop (the relaunch's entry stop) closes it.
//!
//! [`Update::Lost`]: super::msg::Update::Lost

use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph, Widget as _, Wrap};

use super::glyphs::Glyphs;
use super::keymap::Action;
use super::theme::{Role, Theme};

/// The modal's first words.
pub const LOST: &str = "the debugger lost the program";

/// The keys an attached process's modal offers: it cannot be relaunched. A launched
/// program's adds `r relaunch` before it.
pub const QUIT_KEY: &str = "q quit";

/// The relaunch key a launched program's modal offers.
pub const RELAUNCH_KEY: &str = "r relaunch";

/// The open lost-program modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostModal
{
    /// What failed, as the driver reported it.
    pub error: String,
    /// The process was attached: `r` is not offered.
    pub attached: bool,
}

/// What a key does while the modal is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKey
{
    /// `r` on a launched program: kill what is left and launch it again.
    Relaunch,
    /// `q`: quit ferros now.
    Quit,
    /// A key that acts everywhere (`Ctrl-C`, `Ctrl-L`, `Ctrl-Z`).
    Global(Action),
    /// Nothing.
    Ignored,
}

impl LostModal
{
    /// The modal for `error`; `attached` drops the relaunch key.
    #[must_use]
    pub fn new(error: impl Into<String>, attached: bool) -> Self
    {
        Self {
            error: error.into(),
            attached,
        }
    }

    /// What `key` does with the default keymap.
    #[cfg(test)]
    #[must_use]
    pub fn key(&self, key: crossterm::event::KeyEvent) -> ModalKey
    {
        self.action(super::keymap::global(key))
    }

    /// What a key whose global action is `action` does.
    #[must_use]
    pub const fn action(&self, action: Option<Action>) -> ModalKey
    {
        match action {
            Some(Action::Relaunch) if !self.attached => ModalKey::Relaunch,
            Some(Action::Quit) => ModalKey::Quit,
            Some(action @ (Action::Interrupt | Action::Redraw | Action::Suspend)) => ModalKey::Global(action),
            _ => ModalKey::Ignored,
        }
    }

    /// The modal's text: what happened, then the keys.
    fn lines(&self, glyphs: &Glyphs) -> Vec<Line<'static>>
    {
        let keys = if self.attached {
            QUIT_KEY.to_owned()
        } else {
            format!("{RELAUNCH_KEY} {} {QUIT_KEY}", glyphs.separator)
        };
        vec![Line::raw(format!("{LOST}: {}", self.error)), Line::default(), Line::raw(keys)]
    }

    /// Draw the modal centered over `body`.
    pub fn render(&self, theme: Theme, glyphs: &'static Glyphs, body: Rect, buf: &mut Buffer)
    {
        let inside = body.inner(Margin::new(2, 1));
        let inside = if inside.width < 30 || inside.height < 5 {
            body
        } else {
            inside
        };
        let lines = self.lines(glyphs);
        // Wide enough for the longest line, at most the body; the text wraps inside.
        let longest = lines.iter().map(Line::width).max().unwrap_or(0);
        let width = u16::try_from(longest + 4).unwrap_or(u16::MAX).min(inside.width);
        let text_width = usize::from(width.saturating_sub(4)).max(1);
        let rows: usize = lines.iter().map(|line| line.width().max(1).div_ceil(text_width)).sum();
        let height = u16::try_from(rows + 2).unwrap_or(u16::MAX).min(inside.height);
        let area = Rect {
            x: inside.x + (inside.width - width) / 2,
            y: inside.y + (inside.height - height) / 2,
            width,
            height,
        };
        let block = Block::bordered()
            .border_set(glyphs.focused_border)
            .border_style(theme.style(Role::Error))
            .title(Line::styled(" error ", theme.style(Role::Error)));
        Clear.render(area, buf);
        let inner = block.inner(area).inner(Margin::new(1, 0));
        block.render(area, buf);
        Paragraph::new(lines).wrap(Wrap { trim: true }).render(inner, buf);
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;

    fn press(code: KeyCode) -> KeyEvent
    {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn r_relaunches_a_launch_q_quits_and_other_keys_are_dropped()
    {
        let modal = LostModal::new("boom", false);
        assert_eq!(modal.key(press(KeyCode::Char('r'))), ModalKey::Relaunch);
        assert_eq!(modal.key(press(KeyCode::Char('q'))), ModalKey::Quit);
        assert_eq!(modal.key(press(KeyCode::Char('c'))), ModalKey::Ignored);
        assert_eq!(modal.key(press(KeyCode::Char('n'))), ModalKey::Ignored);
        assert_eq!(
            modal.key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL)),
            ModalKey::Global(Action::Redraw)
        );
        assert_eq!(
            modal.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ModalKey::Global(Action::Interrupt)
        );
    }

    #[test]
    fn an_attached_process_is_not_offered_a_relaunch()
    {
        let modal = LostModal::new("boom", true);
        assert_eq!(modal.key(press(KeyCode::Char('r'))), ModalKey::Ignored);
        assert_eq!(modal.lines(&crate::tui::glyphs::UNICODE)[2], Line::raw(QUIT_KEY));
    }
}
