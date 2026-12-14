//! Where the panes go: size classes, tab groups, zoom and the too-small screen.
//!
//! Design: `docs/design/tui.md`, section 2 ("Size classes"). The body between the status bar
//! and the message and hints lines is split into **slots**. A slot holds one pane, or a **tab
//! group** of several that shows one at a time with a tab strip in its frame title:
//!
//! | Class | Size | Slots |
//! |---|---|---|
//! | Wide | at least 160×40 | every first-release pane in its own slot |
//! | Medium | at least 100×30 | Source left (60%); Variables over a Stack/Threads group; a Breakpoints/Output/Console group along the bottom |
//! | Compact | at least 80×24 | Source on top; Variables bottom-left; one group of the other five bottom-right |
//! | Narrow | at least 60×16 | one group of every pane |
//! | Too small | under 60×16 | no panes: a centered "terminal too small" screen |
//!
//! The extra panes (Registers `8`, Memory `9`, Images `0`) have no slot of their own: each is
//! a tab of an existing group, and it joins that group the first time it is focused, so the
//! first-release layout is unchanged until then. An opened extra pane stays in its group for
//! the session; `Tab` skips the ones not opened.
//!
//! | Class | Registers | Memory | Images |
//! |---|---|---|---|
//! | Wide | with Stack | with Output | with Threads |
//! | Medium | Stack/Threads group | bottom group | bottom group |
//! | Compact | the group of five | the group of five | the group of five |
//! | Narrow | the one group | the one group | the one group |
//!
//! A group shows the focused pane when it holds it, and otherwise the member focused most
//! recently, so a resize or a focus change elsewhere never flips a group's tab. `z` zooms the
//! focused pane to the whole body and `z` or `Esc` restores the layout. Panes keep their own
//! state whether or not they are shown; a stop (or new output) that changes a pane nobody can
//! see marks its tab with `•` until it is shown again. `:layout` fixes a class
//! ([`LayoutChoice`]); a terminal under the minimum still gets the too-small screen.
//!
//! At a `catch panic` stop the body also holds the **panic strip** ([`LayoutState::panic_strip`],
//! drawn by [`super::panic_strip`]): [`STRIP_ROWS`] rows between the Source row and the panes
//! under it, or one row above the group in the narrow class. Zoomed, the pane fills the body
//! and the strip is not shown.

use ratatui::layout::{Constraint, Layout, Rect, Size};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;

use super::glyphs::Glyphs;
use super::pane::{self, PaneId};
use super::theme::{Role, Theme};

/// The smallest terminal the panes are drawn in.
pub const MIN: Size = Size::new(60, 16);

/// Rows the framed panic strip takes: a border, the message, the place, a border.
pub const STRIP_ROWS: u16 = 4;

/// A terminal size class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeClass
{
    /// Under [`MIN`]: the too-small screen.
    TooSmall,
    /// One pane at a time with a tab strip.
    Narrow,
    /// Source on top, Variables and one tab group under it.
    Compact,
    /// Source left, Variables and Stack/Threads right, a bottom tab group.
    Medium,
    /// Every pane in its own slot.
    Wide,
}

impl SizeClass
{
    /// The class's name, as `:layout` takes it.
    #[must_use]
    pub const fn name(self) -> &'static str
    {
        match self {
            Self::TooSmall => "too small",
            Self::Narrow => "narrow",
            Self::Compact => "compact",
            Self::Medium => "medium",
            Self::Wide => "wide",
        }
    }

    /// The class a terminal of `size` gets by default.
    #[must_use]
    pub const fn of(size: Size) -> Self
    {
        let Size { width, height } = size;
        if width >= 160 && height >= 40 {
            Self::Wide
        } else if width >= 100 && height >= 30 {
            Self::Medium
        } else if width >= 80 && height >= 24 {
            Self::Compact
        } else if width >= MIN.width && height >= MIN.height {
            Self::Narrow
        } else {
            Self::TooSmall
        }
    }

    /// The slots of this class, in drawing order: each is the panes it can show, extra panes
    /// included (a slot shows only the extra panes that were opened).
    #[must_use]
    pub const fn groups(self) -> &'static [&'static [PaneId]]
    {
        use PaneId::{Breakpoints, Console, Images, Memory, Output, Registers, Source, Stack, Threads, Variables};
        match self {
            Self::Wide => &[
                &[Source],
                &[Variables],
                &[Stack, Registers],
                &[Threads, Images],
                &[Breakpoints],
                &[Output, Memory],
                &[Console],
            ],
            Self::Medium => &[
                &[Source],
                &[Variables],
                &[Stack, Threads, Registers],
                &[Breakpoints, Output, Console, Memory, Images],
            ],
            Self::Compact => &[
                &[Source],
                &[Variables],
                &[Stack, Threads, Breakpoints, Output, Console, Registers, Memory, Images],
            ],
            Self::Narrow => &[&PaneId::ALL],
            Self::TooSmall => &[],
        }
    }

    /// The area of each of [`groups`](Self::groups) in `body`, in the same order.
    #[must_use]
    pub fn areas(self, body: Rect) -> Vec<Rect>
    {
        match self {
            Self::Wide => {
                let [top, bottom] = Layout::vertical([Constraint::Percentage(71), Constraint::Fill(1)]).areas(body);
                let [source, right] = Layout::horizontal([Constraint::Percentage(60), Constraint::Fill(1)]).areas(top);
                let [variables, stack, threads] =
                    Layout::vertical([Constraint::Percentage(50), Constraint::Fill(1), Constraint::Fill(1)]).areas(right);
                let [breakpoints, output, console] = Layout::horizontal([Constraint::Fill(1); 3]).areas(bottom);
                vec![source, variables, stack, threads, breakpoints, output, console]
            }
            Self::Medium => {
                let [top, bottom] = Layout::vertical([Constraint::Percentage(70), Constraint::Fill(1)]).areas(body);
                let [source, right] = Layout::horizontal([Constraint::Percentage(60), Constraint::Fill(1)]).areas(top);
                let [variables, stack] = Layout::vertical([Constraint::Fill(1); 2]).areas(right);
                vec![source, variables, stack, bottom]
            }
            Self::Compact => {
                let [top, bottom] = Layout::vertical([Constraint::Percentage(55), Constraint::Fill(1)]).areas(body);
                let [variables, group] = Layout::horizontal([Constraint::Fill(1); 2]).areas(bottom);
                vec![top, variables, group]
            }
            Self::Narrow => vec![body],
            Self::TooSmall => Vec::new(),
        }
    }

    /// Rows the panic strip takes in this class: one line in the narrow class, a framed
    /// strip of [`STRIP_ROWS`] otherwise.
    #[must_use]
    pub const fn strip_rows(self) -> u16
    {
        match self {
            Self::TooSmall => 0,
            Self::Narrow => 1,
            Self::Compact | Self::Medium | Self::Wide => STRIP_ROWS,
        }
    }

    /// [`areas`](Self::areas) of `body` with the panic strip's rows taken out, and the
    /// strip's area: between the Source row and the panes under it (above the one group in
    /// the narrow class). No strip when the body has no room for it beside one row per slot.
    #[must_use]
    pub fn areas_with_strip(self, body: Rect) -> (Vec<Rect>, Option<Rect>)
    {
        let rows = self.strip_rows();
        // Each slot keeps at least its frame and one row.
        if rows == 0 || body.height < rows + 6 {
            return (self.areas(body), None);
        }
        let rest = Rect {
            height: body.height - rows,
            ..body
        };
        let mut areas = self.areas(rest);
        // The row the strip goes in: under the Source row, or the top of the narrow body.
        let cut = match self {
            Self::Narrow => body.y,
            _ => areas.first().map_or(body.y, |source| source.bottom()),
        };
        for area in &mut areas {
            if area.y >= cut {
                area.y += rows;
            }
        }
        let strip = Rect {
            y: cut,
            height: rows,
            ..body
        };
        (areas, Some(strip))
    }
}

/// The class `:layout` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutChoice
{
    /// Follow the terminal size (the default).
    #[default]
    Auto,
    /// Always this class while the terminal is at least [`MIN`]. Never [`SizeClass::TooSmall`].
    Fixed(SizeClass),
}

impl LayoutChoice
{
    /// The words `:layout` takes: `auto`, `wide`, `medium`, `compact`, `narrow`.
    pub const WORDS: &'static str = "auto, wide, medium, compact or narrow";

    /// Parse the argument of `:layout`.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self>
    {
        Some(match word.trim() {
            "auto" => Self::Auto,
            "wide" => Self::Fixed(SizeClass::Wide),
            "medium" => Self::Fixed(SizeClass::Medium),
            "compact" => Self::Fixed(SizeClass::Compact),
            "narrow" => Self::Fixed(SizeClass::Narrow),
            _ => return None,
        })
    }
}

/// The layout's display state: the terminal size, the chosen class, zoom, which member each
/// tab group shows, which extra panes were opened, and which hidden panes changed.
#[derive(Debug, Clone)]
pub struct LayoutState
{
    /// The terminal size, from the last resize.
    pub size: Size,
    /// What `:layout` chose.
    pub choice: LayoutChoice,
    /// Whether the focused pane fills the body (`z`).
    pub zoomed: bool,
    /// Whether the body holds the panic strip (a `catch panic` stop is shown).
    pub panic_strip: bool,
    /// Every pane, most recently focused first: a group not holding focus shows its first.
    recent: [PaneId; PaneId::COUNT],
    /// Per pane: changed while hidden, not shown since.
    changed: [bool; PaneId::COUNT],
    /// Per pane: in the layout. The first-release panes always are; an extra pane is from
    /// the first time it is focused.
    open: [bool; PaneId::COUNT],
}

impl Default for LayoutState
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl LayoutState
{
    /// Automatic class, no zoom, sized 80×24 until the first resize says otherwise.
    #[must_use]
    pub const fn new() -> Self
    {
        Self {
            size: Size::new(80, 24),
            choice: LayoutChoice::Auto,
            zoomed: false,
            panic_strip: false,
            recent: PaneId::ALL,
            changed: [false; PaneId::COUNT],
            open: [true, true, true, true, true, true, true, false, false, false],
        }
    }

    /// The class at the current size.
    #[must_use]
    pub const fn class(&self) -> SizeClass
    {
        self.class_at(self.size)
    }

    /// The class a terminal of `size` gets under the current choice.
    #[must_use]
    pub const fn class_at(&self, size: Size) -> SizeClass
    {
        match (SizeClass::of(size), self.choice) {
            (SizeClass::TooSmall, _) | (_, LayoutChoice::Fixed(SizeClass::TooSmall)) => SizeClass::TooSmall,
            (_, LayoutChoice::Fixed(class)) | (class, LayoutChoice::Auto) => class,
        }
    }

    /// `focus` was focused: an extra pane joins its group, and groups holding it remember it.
    pub fn focused(&mut self, focus: PaneId)
    {
        self.open[focus as usize] = true;
        if let Some(at) = self.recent.iter().position(|&id| id == focus) {
            self.recent[..=at].rotate_right(1);
        }
    }

    /// Whether `id` is in the layout: a first-release pane, or an extra pane opened before.
    #[must_use]
    pub const fn is_open(&self, id: PaneId) -> bool
    {
        self.open[id as usize]
    }

    /// The panes of `group` that are in the layout, in key order.
    #[must_use]
    pub fn members(&self, group: &[PaneId]) -> Vec<PaneId>
    {
        group.iter().copied().filter(|&id| self.is_open(id)).collect()
    }

    /// The pane `Tab` focuses after `focus`: the next one in the layout, in key order.
    #[must_use]
    pub fn next(&self, focus: PaneId) -> PaneId
    {
        let mut id = focus.next();
        while !self.is_open(id) {
            id = id.next();
        }
        id
    }

    /// The pane `Shift-Tab` focuses before `focus`: the previous one in the layout.
    #[must_use]
    pub fn previous(&self, focus: PaneId) -> PaneId
    {
        let mut id = focus.previous();
        while !self.is_open(id) {
            id = id.previous();
        }
        id
    }

    /// The member of `group` it shows while `focus` has focus.
    #[must_use]
    pub fn shown(&self, group: &[PaneId], focus: PaneId) -> PaneId
    {
        if group.contains(&focus) {
            return focus;
        }
        self.recent.iter().copied().find(|id| group.contains(id)).unwrap_or(group[0])
    }

    /// The slots of a body of `area` at `class`: each slot's area, the panes it can show and
    /// the one it shows. Zoomed, the focused pane fills the body.
    #[must_use]
    pub fn slots(&self, class: SizeClass, body: Rect, focus: PaneId) -> Vec<Slot>
    {
        self.body(class, body, focus).0
    }

    /// The slots of a body of `area` at `class`, as [`slots`](Self::slots), and the panic
    /// strip's area when [`panic_strip`](Self::panic_strip) is set, the layout is not zoomed
    /// and the body has room for it.
    #[must_use]
    pub fn body(&self, class: SizeClass, body: Rect, focus: PaneId) -> (Vec<Slot>, Option<Rect>)
    {
        if class == SizeClass::TooSmall {
            return (Vec::new(), None);
        }
        if self.zoomed {
            let slot = Slot {
                area: body,
                panes: Vec::new(),
                shown: focus,
            };
            return (vec![slot], None);
        }
        let (areas, strip) = if self.panic_strip {
            class.areas_with_strip(body)
        } else {
            (class.areas(body), None)
        };
        let slots = class
            .groups()
            .iter()
            .zip(areas)
            .map(|(&group, area)| {
                let panes = self.members(group);
                let shown = self.shown(&panes, focus);
                Slot { area, panes, shown }
            })
            .collect();
        (slots, strip)
    }

    /// Which panes are on screen at the current size while `focus` has focus.
    #[must_use]
    pub fn visible(&self, focus: PaneId) -> [bool; PaneId::COUNT]
    {
        let mut visible = [false; PaneId::COUNT];
        match self.class() {
            SizeClass::TooSmall => {}
            _ if self.zoomed => visible[focus as usize] = true,
            class => {
                for group in class.groups() {
                    visible[self.shown(&self.members(group), focus) as usize] = true;
                }
            }
        }
        visible
    }

    /// The content of `panes` changed: mark the hidden ones that are in the layout (an extra
    /// pane not opened has no tab to mark). Returns whether a mark was added.
    pub fn changed(&mut self, panes: &[PaneId], focus: PaneId) -> bool
    {
        let visible = self.visible(focus);
        let mut added = false;
        for &id in panes {
            let slot = id as usize;
            if self.open[slot] && !visible[slot] && !self.changed[slot] {
                self.changed[slot] = true;
                added = true;
            }
        }
        added
    }

    /// Clear the marks of the panes on screen.
    pub fn settle(&mut self, focus: PaneId)
    {
        let visible = self.visible(focus);
        for (changed, visible) in self.changed.iter_mut().zip(visible) {
            *changed &= !visible;
        }
    }

    /// Whether `id` changed while hidden and has not been shown since.
    #[must_use]
    pub const fn is_marked(&self, id: PaneId) -> bool
    {
        self.changed[id as usize]
    }
}

/// One part of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot
{
    /// Where it is drawn, frame included.
    pub area: Rect,
    /// The panes its tab strip names, in key order; one pane (or none, zoomed) draws a plain
    /// title.
    pub panes: Vec<PaneId>,
    /// The pane it shows.
    pub shown: PaneId,
}

impl Slot
{
    /// The slot's frame: heavy when `focus` is the shown pane, titled with the pane or, for a
    /// group, a tab strip (the shown tab in brackets, a `•` after a tab that changed). Tab
    /// labels shorten to fit the width. `detail` follows a lone pane's title, and a group's tabs
    /// when it fits after them.
    #[must_use]
    pub fn frame<'a>(
        &self,
        focus: PaneId,
        layout: &LayoutState,
        theme: Theme,
        glyphs: &'static Glyphs,
        detail: Option<&'a str>,
    ) -> Block<'a>
    {
        let focused = self.shown == focus;
        if self.panes.len() <= 1 {
            if !self.panes.is_empty() {
                return pane::frame(self.shown, detail, focused, theme, glyphs);
            }
            let id = self.shown;
            let label = if focused {
                format!("[{} {}]", id.number(), id.title())
            } else {
                format!("{} {}", id.number(), id.title())
            };
            let role = if focused { Role::Focus } else { Role::Dim };
            let mut title = vec![Span::styled(label, theme.style(role))];
            if let Some(detail) = detail {
                title.push(Span::raw(format!(" {detail} {}", glyphs.separator)));
            }
            title.push(Span::raw(format!(" zoomed {} z restores", glyphs.separator)));
            return pane::frame_titled(title, focused, theme, glyphs);
        }
        let mut spans: Vec<Span<'a>> = self
            .strip(focus, layout, theme, glyphs)
            .into_iter()
            .map(|(_, span)| span)
            .collect();
        // The shown pane's detail (Memory's address, a count) follows the tabs when it fits.
        if let Some(detail) = detail {
            let room = usize::from(self.area.width.saturating_sub(4));
            let used: usize = spans.iter().map(Span::width).sum();
            if used + 1 + Span::raw(detail).width() <= room {
                spans.push(Span::raw(" "));
                spans.push(Span::raw(detail));
            }
        }
        pane::frame_titled(spans, focused, theme, glyphs)
    }

    /// The tab whose label (or changed mark) is drawn at `column` of the slot's top border,
    /// as [`frame`](Self::frame) draws the strip; `None` off every tab and for a lone pane.
    #[must_use]
    pub fn tab_at(&self, column: u16, focus: PaneId, layout: &LayoutState, glyphs: &'static Glyphs) -> Option<PaneId>
    {
        if self.panes.len() <= 1 {
            return None;
        }
        // The left corner, then the space `frame_titled` puts before the title.
        let mut x = self.area.x.saturating_add(2);
        // The right corner is never part of the title.
        let end = self.area.right().saturating_sub(1);
        for (owner, span) in self.strip(focus, layout, Theme::monochrome(), glyphs) {
            let width = u16::try_from(span.width()).unwrap_or(u16::MAX);
            let next = x.saturating_add(width).min(end);
            if (x..next).contains(&column) {
                return owner;
            }
            x = next;
        }
        None
    }

    /// The tab strip's spans, each with the tab it belongs to (`None` between tabs), with
    /// the labels shortened until the strip fits the width.
    fn strip(
        &self,
        focus: PaneId,
        layout: &LayoutState,
        theme: Theme,
        glyphs: &'static Glyphs,
    ) -> Vec<(Option<PaneId>, Span<'static>)>
    {
        // Corners plus the spaces around the title.
        let room = usize::from(self.area.width.saturating_sub(4));
        let fits = |spans: &[(Option<PaneId>, Span<'_>)]| spans.iter().map(|(_, span)| span.width()).sum::<usize>() <= room;
        let mut spans = tabs(self, focus, layout, theme, glyphs, Labels::Full);
        // The narrow strip names every pane; it shortens them all at once, as the mockup does.
        let every = PaneId::ALL.iter().filter(|&&id| layout.is_open(id)).count();
        if !fits(&spans) && self.panes.len() < every {
            spans = tabs(self, focus, layout, theme, glyphs, Labels::ShownFull);
        }
        if !fits(&spans) {
            spans = tabs(self, focus, layout, theme, glyphs, Labels::Short);
        }
        // Extra panes can crowd even short titles out: the others keep only their digits.
        if !fits(&spans) {
            spans = tabs(self, focus, layout, theme, glyphs, Labels::Digits);
        }
        spans
    }
}

/// How long a tab strip's labels are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Labels
{
    /// Every title in full.
    Full,
    /// The shown tab in full, the others short.
    ShownFull,
    /// Every title short.
    Short,
    /// The shown tab's title short, the others their digit alone.
    Digits,
}

/// The tab strip of `slot`, each span with the tab it belongs to.
fn tabs(
    slot: &Slot,
    focus: PaneId,
    layout: &LayoutState,
    theme: Theme,
    glyphs: &'static Glyphs,
    labels: Labels,
) -> Vec<(Option<PaneId>, Span<'static>)>
{
    let mut spans = Vec::new();
    for (i, &id) in slot.panes.iter().enumerate() {
        if i > 0 {
            spans.push((None, Span::raw(" ")));
        }
        let shown = id == slot.shown;
        let title = match labels {
            Labels::Full => id.title(),
            Labels::ShownFull if shown => id.title(),
            Labels::ShownFull | Labels::Short | Labels::Digits => id.short_title(),
        };
        if shown {
            let role = if id == focus { Role::Focus } else { Role::Normal };
            spans.push((
                Some(id),
                Span::styled(format!("[{} {title}]", id.number()), theme.style(role)),
            ));
        } else {
            let label = if labels == Labels::Digits {
                id.number().to_string()
            } else {
                format!("{} {title}", id.number())
            };
            spans.push((Some(id), Span::styled(label, theme.style(Role::Dim))));
            if layout.is_marked(id) {
                spans.push((Some(id), Span::styled(glyphs.changed, theme.style(Role::Warning))));
            }
        }
    }
    spans
}

/// The four rows of a screen of `area` that is not too small: the status bar, the body the
/// slots split, the message line and the hints line.
#[must_use]
pub fn screen(area: Rect) -> [Rect; 4]
{
    Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area)
}

/// The too-small screen's lines: what is needed, and that `q` still quits.
#[must_use]
pub fn too_small_lines(size: Size, glyphs: &'static Glyphs) -> [Line<'static>; 3]
{
    let times = glyphs.times;
    [
        Line::raw(format!("terminal too small ({}{times}{} needed)", MIN.width, MIN.height)),
        Line::raw(format!("this one is {}{times}{}", size.width, size.height)),
        Line::raw("q quits"),
    ]
}

#[cfg(test)]
mod tests;
