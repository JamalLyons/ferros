//! The pane trait, the seven pane ids and the frame every pane is drawn in.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes"). A pane renders its content into a
//! [`Rect`], handles the keys it owns, and reports its help lines. It never talks to the
//! controller: a key it handles returns [`Cmd`]s for the driver thread, and the answers come
//! back as [`Update`]s that [`AppState`](super::state::AppState) applies
//! to the [`Model`] every pane reads.
//!
//! The focused pane has a heavy border **and** its number in brackets in the title
//! (`[1 Source]`), so focus never depends on color ([`frame`]).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget as _};

use super::glyphs::Glyphs;
use super::msg::{Cmd, Update};
use super::search::Searchable;
use super::state::Model;
use super::theme::{Role, Theme};

/// One of the seven panes, numbered as the `1`-`7` keys select them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PaneId
{
    /// The selected frame's source file.
    Source,
    /// The selected frame's arguments and locals.
    Variables,
    /// The selected thread's frames.
    Stack,
    /// Every thread.
    Threads,
    /// Every breakpoint.
    Breakpoints,
    /// Captured program output.
    Output,
    /// `:` commands and their output.
    Console,
}

impl PaneId
{
    /// Every pane, in key order.
    pub const ALL: [Self; 7] = [
        Self::Source,
        Self::Variables,
        Self::Stack,
        Self::Threads,
        Self::Breakpoints,
        Self::Output,
        Self::Console,
    ];

    /// The pane's number, `1` to `7`.
    #[must_use]
    pub const fn number(self) -> u8
    {
        self as u8 + 1
    }

    /// The pane numbered `number` (`1` to `7`).
    #[must_use]
    pub fn from_number(number: u8) -> Option<Self>
    {
        Self::ALL.get(usize::from(number.checked_sub(1)?)).copied()
    }

    /// The pane's title.
    #[must_use]
    pub const fn title(self) -> &'static str
    {
        match self {
            Self::Source => "Source",
            Self::Variables => "Variables",
            Self::Stack => "Stack",
            Self::Threads => "Threads",
            Self::Breakpoints => "Breakpoints",
            Self::Output => "Output",
            Self::Console => "Console",
        }
    }

    /// The pane's short title, for a tab strip too narrow for [`title`](Self::title).
    #[must_use]
    pub const fn short_title(self) -> &'static str
    {
        match self {
            Self::Source => "Src",
            Self::Variables => "Var",
            Self::Stack => "Stk",
            Self::Threads => "Thr",
            Self::Breakpoints => "Bp",
            Self::Output => "Out",
            Self::Console => "Con",
        }
    }

    /// The next pane in key order, wrapping after Console (`Tab`).
    #[must_use]
    pub fn next(self) -> Self
    {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    /// The previous pane in key order, wrapping before Source (`Shift-Tab`).
    #[must_use]
    pub fn previous(self) -> Self
    {
        Self::ALL[(self as usize + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// One line of help: the keys and what they do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Help
{
    /// The keys, as the help overlay prints them (`Tab`, `1-7`, `Enter`).
    pub keys: &'static str,
    /// What they do.
    pub action: &'static str,
}

/// What a pane did with a key.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyOutcome
{
    /// Not one of the pane's keys: the global keymap may take it.
    Ignored,
    /// The pane took the key. Its display may have changed; the commands go to the driver.
    Handled(Vec<Cmd>),
    /// Show `file:line` in Source and focus it (`Enter` on a breakpoint).
    Show
    {
        /// The file, as the debug info or the breakpoint names it.
        file: String,
        /// The 1-based line.
        line: u32,
    },
    /// Add this path to the watch list (`w` on a Variables row).
    Watch(String),
}

/// What a pane is drawn with.
#[derive(Debug, Clone, Copy)]
pub struct View<'a>
{
    /// The engine data every pane reads.
    pub model: &'a Model,
    /// Role to style.
    pub theme: Theme,
    /// The glyph set.
    pub glyphs: &'static Glyphs,
    /// Whether this pane has focus.
    pub focused: bool,
}

impl View<'_>
{
    /// The style of `role` in this view's theme.
    #[must_use]
    pub fn style(&self, role: Role) -> ratatui::style::Style
    {
        self.theme.style(role)
    }
}

/// A pane: a view of the [`Model`] with its own keys and display state.
pub trait Pane
{
    /// Which pane this is.
    fn id(&self) -> PaneId;

    /// Draw the pane's content into `area` (inside its border).
    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer);

    /// Handle a key while the pane has focus.
    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome;

    /// The pane's own keys, for the help overlay and the hints line.
    fn help(&self) -> &'static [Help];

    /// Take a driver report before the [`Model`] does (a page of children, a stop that
    /// drops cached reads). Returns whether the pane's display changed.
    fn engine(&mut self, _update: &Update) -> bool
    {
        false
    }

    /// The reads the pane needs for what it shows now (pages for the rows on screen),
    /// asked after every message and every draw. A read is asked for once.
    fn wants(&mut self, _model: &Model) -> Vec<Cmd>
    {
        Vec::new()
    }

    /// Optional status label drawn on the bottom-right border (for example `follow`).
    fn footer(&self, _view: &View<'_>) -> Option<String>
    {
        None
    }

    /// Text after the pane's title when it has a frame of its own (Source's file name).
    fn detail(&self, _view: &View<'_>) -> Option<String>
    {
        None
    }

    /// Show `file:line` until the next stop or frame selection (Source only). Returns
    /// whether the pane shows it.
    fn show(&mut self, _file: &str, _line: u32, _model: &Model) -> bool
    {
        false
    }

    /// The source line `b`/`F9` toggles a breakpoint on, as `(file, line)` (Source only:
    /// its cursor line).
    fn breakpoint_line(&self, _model: &Model) -> Option<(String, u32)>
    {
        None
    }

    /// `:expand <path>`: open every value on the way to `path` and select it (Variables
    /// only). Pages that are not loaded yet are asked for through [`wants`](Self::wants)
    /// and the walk goes on as they arrive. Returns whether the pane took it.
    fn expand_path(&mut self, _path: &str) -> bool
    {
        false
    }

    /// A message for the message line the pane has for the user (an `:expand` that found
    /// no such value), taken once.
    fn take_error(&mut self) -> Option<String>
    {
        None
    }

    /// Whether the pane is taking text (a search box): every key goes to it first, before
    /// the global keymap.
    fn captures_text(&self) -> bool
    {
        false
    }

    /// The pane's rows for `/` search, when it has any to search.
    fn searchable(&self) -> Option<&dyn Searchable>
    {
        None
    }

    /// [`searchable`](Self::searchable), mutably: a match is revealed through it.
    fn searchable_mut(&mut self) -> Option<&mut dyn Searchable>
    {
        None
    }

    /// How many entries the pane keeps beyond the [`Model`] (cached reads, open paths,
    /// pages): the memory budget's measure (`docs/design/tui.md`, section 5).
    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        0
    }

    /// A left click at `at`, relative to the content area of the last draw (inside the
    /// border). The pane is focused already; by default the click does nothing more.
    fn click(&mut self, _at: Position, _model: &Model) -> KeyOutcome
    {
        KeyOutcome::Handled(Vec::new())
    }

    /// The wheel turned over the pane: `lines` rows down, or up when negative. By default
    /// the pane gets that many `Down` (or `Up`) keys.
    fn scroll(&mut self, lines: i16, model: &Model) -> Vec<Cmd>
    {
        let code = if lines < 0 { KeyCode::Up } else { KeyCode::Down };
        let mut cmds = Vec::new();
        for _ in 0..lines.unsigned_abs() {
            if let KeyOutcome::Handled(more) = self.handle_key(KeyEvent::from(code), model) {
                cmds.extend(more);
            }
        }
        cmds
    }
}

/// The border and title of pane `id`: heavy with `[n Title]` when focused, plain with
/// `n Title` otherwise. `detail` follows the title (the file name, the frame's function).
#[must_use]
pub fn frame<'a>(id: PaneId, detail: Option<&'a str>, focused: bool, theme: Theme, glyphs: &'static Glyphs) -> Block<'a>
{
    let label = if focused {
        format!("[{} {}]", id.number(), id.title())
    } else {
        format!("{} {}", id.number(), id.title())
    };
    let role = if focused { Role::Focus } else { Role::Dim };
    let mut title = vec![Span::styled(label, theme.style(role))];
    if let Some(detail) = detail {
        title.push(Span::raw(" "));
        title.push(Span::raw(detail));
    }
    frame_titled(title, focused, theme, glyphs)
}

/// A pane border titled with `title` (a pane's label or a tab strip), heavy when `focused`.
#[must_use]
pub fn frame_titled<'a>(mut title: Vec<Span<'a>>, focused: bool, theme: Theme, glyphs: &'static Glyphs) -> Block<'a>
{
    let (border, role) = if focused {
        (glyphs.focused_border, Role::Focus)
    } else {
        (glyphs.border, Role::Dim)
    };
    title.insert(0, Span::raw(" "));
    title.push(Span::raw(" "));
    Block::bordered()
        .border_set(border)
        .border_style(theme.style(role))
        .title(Line::from(title))
}

/// Draw `pane` in `block` (its frame, from [`frame`] or a tab group's) over `area`; returns
/// the content area inside the border.
pub fn draw(pane: &dyn Pane, view: &View<'_>, mut block: Block<'_>, area: Rect, buf: &mut Buffer) -> Rect
{
    if let Some(footer) = pane.footer(view) {
        let role = if view.focused { Role::Focus } else { Role::Dim };
        block = block.title_bottom(Line::styled(format!(" {footer} "), view.style(role)).right_aligned());
    }
    let inner = block.inner(area);
    block.render(area, buf);
    pane.render(view, inner, buf);
    inner
}

/// A pane that is not built yet: its frame and one dim line. Every pane starts as one, and
/// each pane's task replaces its placeholder in [`Panes`].
#[derive(Debug, Clone, Copy)]
pub struct Placeholder(pub PaneId);

impl Pane for Placeholder
{
    fn id(&self) -> PaneId
    {
        self.0
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        Paragraph::new(Line::styled("nothing to show yet", view.style(Role::Dim))).render(area, buf);
    }

    fn handle_key(&mut self, _key: KeyEvent, _model: &Model) -> KeyOutcome
    {
        KeyOutcome::Ignored
    }

    fn help(&self) -> &'static [Help]
    {
        &[]
    }
}

/// The registry of the seven panes, one per [`PaneId`].
pub struct Panes
{
    panes: [Box<dyn Pane>; 7],
}

impl Panes
{
    /// Every pane as a [`Placeholder`].
    #[must_use]
    pub fn placeholders() -> Self
    {
        Self {
            panes: PaneId::ALL.map(|id| Box::new(Placeholder(id)) as Box<dyn Pane>),
        }
    }

    /// Put `pane` in its slot, replacing what was there.
    #[must_use]
    pub fn with(mut self, pane: Box<dyn Pane>) -> Self
    {
        let slot = pane.id() as usize;
        self.panes[slot] = pane;
        self
    }

    /// The pane `id`.
    #[must_use]
    pub fn get(&self, id: PaneId) -> &dyn Pane
    {
        self.panes[id as usize].as_ref()
    }

    /// The pane `id`, mutably.
    pub fn get_mut(&mut self, id: PaneId) -> &mut dyn Pane
    {
        self.panes[id as usize].as_mut()
    }

    /// Every pane, mutably, in key order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut dyn Pane>
    {
        self.panes.iter_mut().map(|pane| &mut **pane as &mut dyn Pane)
    }
}

impl std::fmt::Debug for Panes
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_list().entries(self.panes.iter().map(|pane| pane.id())).finish()
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn panes_are_numbered_one_to_seven_and_cycle_in_both_directions()
    {
        for (i, id) in PaneId::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(id.number()), i + 1);
            assert_eq!(PaneId::from_number(id.number()), Some(id));
            assert_eq!(id.next().previous(), id);
        }
        assert_eq!(PaneId::from_number(0), None);
        assert_eq!(PaneId::from_number(8), None);
        assert_eq!(PaneId::Console.next(), PaneId::Source);
        assert_eq!(PaneId::Source.previous(), PaneId::Console);
    }

    #[test]
    fn the_registry_holds_one_pane_per_id_and_a_replacement_takes_its_slot()
    {
        struct Custom;
        impl Pane for Custom
        {
            fn id(&self) -> PaneId
            {
                PaneId::Stack
            }

            fn render(&self, _: &View<'_>, _: Rect, _: &mut Buffer) {}

            fn handle_key(&mut self, _: KeyEvent, _: &Model) -> KeyOutcome
            {
                KeyOutcome::Handled(vec![Cmd::SelectFrame(1)])
            }

            fn help(&self) -> &'static [Help]
            {
                &[Help {
                    keys: "u/d",
                    action: "caller / callee",
                }]
            }
        }

        let mut panes = Panes::placeholders().with(Box::new(Custom));
        for id in PaneId::ALL {
            assert_eq!(panes.get(id).id(), id);
        }
        assert_eq!(panes.get(PaneId::Stack).help().len(), 1);
        assert_eq!(panes.get(PaneId::Source).help(), &[]);
        let key = KeyEvent::from(crossterm::event::KeyCode::Char('u'));
        let model = Model::default();
        assert_eq!(
            panes.get_mut(PaneId::Stack).handle_key(key, &model),
            KeyOutcome::Handled(vec![Cmd::SelectFrame(1)])
        );
        assert_eq!(panes.get_mut(PaneId::Source).handle_key(key, &model), KeyOutcome::Ignored);
    }
}
