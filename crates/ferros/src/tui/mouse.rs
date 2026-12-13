//! Mouse hit-testing against the layout of the last draw (`docs/design/tui.md`, "Mouse").
//!
//! The mouse is on by default (decision 8); `--no-mouse` never turns capture on and
//! [`AppState::set_mouse`](super::state::AppState::set_mouse) turns it off or on at runtime
//! (`:mouse off`). Every action also has a key.
//!
//! [`hit`] finds what a terminal cell is: a tab of a tab group's strip, a pane's frame, or a
//! cell of a pane's content, relative to the content area. It lays the screen out exactly as
//! drawing does ([`layout::screen`], [`LayoutState::slots`], [`Slot::tab_at`]), so a click
//! lands where the pane was drawn. [`event`] turns a crossterm mouse event into a
//! [`Mouse`] action:
//!
//! - a left click on a tab focuses its pane;
//! - a left click in a pane focuses it and hands the pane the cell ([`Pane::click`]): a row
//!   is selected, the Source gutter toggles a breakpoint, `▸`/`▾` expands or collapses;
//! - the wheel scrolls the pane under the pointer by [`SCROLL_LINES`] ([`Pane::scroll`])
//!   without moving focus.
//!
//! [`Pane::click`]: super::pane::Pane::click
//! [`Pane::scroll`]: super::pane::Pane::scroll

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Margin, Position, Rect};

use super::glyphs::Glyphs;
use super::layout::{self, LayoutState, SizeClass, Slot};
use super::pane::PaneId;

/// Rows one wheel notch scrolls.
pub const SCROLL_LINES: i16 = 3;

/// What a terminal cell is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit
{
    /// A tab of a group's tab strip.
    Tab(PaneId),
    /// The frame of the pane a slot shows (its border or title, off every tab).
    Frame(PaneId),
    /// A cell of a pane's content, relative to the content area's top-left corner.
    Content(PaneId, Position),
}

impl Hit
{
    /// The pane the cell belongs to.
    #[must_use]
    pub const fn pane(self) -> PaneId
    {
        match self {
            Self::Tab(id) | Self::Frame(id) | Self::Content(id, _) => id,
        }
    }
}

/// What a mouse event asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse
{
    /// Focus the pane (a click on its tab or frame).
    Focus(PaneId),
    /// Focus the pane and click its content at this cell.
    Click(PaneId, Position),
    /// Scroll the pane by this many rows (negative: up).
    Scroll(PaneId, i16),
}

/// What the cell at `column`, `row` of a `screen`-sized terminal is, laid out as drawn while
/// `focus` has focus. `None` outside the slots (status bar, panic strip, message and hints
/// lines) and on a too-small screen.
#[must_use]
pub fn hit(layout: &LayoutState, screen: Rect, focus: PaneId, glyphs: &'static Glyphs, column: u16, row: u16)
-> Option<Hit>
{
    let class = layout.class_at(screen.as_size());
    if class == SizeClass::TooSmall {
        return None;
    }
    let [_, body, _, _] = layout::screen(screen);
    let at = Position::new(column, row);
    let slot = layout
        .slots(class, body, focus)
        .into_iter()
        .find(|slot| slot.area.contains(at))?;
    Some(in_slot(&slot, layout, focus, glyphs, at))
}

/// What `at`, inside `slot`, is.
fn in_slot(slot: &Slot, layout: &LayoutState, focus: PaneId, glyphs: &'static Glyphs, at: Position) -> Hit
{
    if at.y == slot.area.y
        && let Some(tab) = slot.tab_at(at.x, focus, layout, glyphs)
    {
        return Hit::Tab(tab);
    }
    let inner = slot.area.inner(Margin::new(1, 1));
    if inner.contains(at) {
        Hit::Content(slot.shown, Position::new(at.x - inner.x, at.y - inner.y))
    } else {
        Hit::Frame(slot.shown)
    }
}

/// The action of `event` on a `screen`-sized terminal, laid out as drawn while `focus` has
/// focus. Only a left press and the vertical wheel act; a press of another button, a
/// release, a drag or a move does nothing.
#[must_use]
pub fn event(layout: &LayoutState, screen: Rect, focus: PaneId, glyphs: &'static Glyphs, event: MouseEvent)
-> Option<Mouse>
{
    let lines = match event.kind {
        MouseEventKind::Down(MouseButton::Left) => 0,
        MouseEventKind::ScrollUp => -SCROLL_LINES,
        MouseEventKind::ScrollDown => SCROLL_LINES,
        _ => return None,
    };
    let hit = hit(layout, screen, focus, glyphs, event.column, event.row)?;
    Some(match hit {
        _ if lines != 0 => Mouse::Scroll(hit.pane(), lines),
        Hit::Tab(id) | Hit::Frame(id) => Mouse::Focus(id),
        Hit::Content(id, at) => Mouse::Click(id, at),
    })
}

#[cfg(test)]
mod tests
{
    use crossterm::event::KeyModifiers;
    use ratatui::layout::Size;

    use super::*;
    use crate::tui::glyphs::{ASCII, UNICODE};
    use crate::tui::layout::LayoutChoice;
    use crate::tui::test_util::SIZES;

    fn layout(width: u16, height: u16) -> LayoutState
    {
        let mut layout = LayoutState::new();
        layout.size = Size::new(width, height);
        layout
    }

    fn screen(width: u16, height: u16) -> Rect
    {
        Rect::new(0, 0, width, height)
    }

    /// The pane whose content holds the middle cell of each slot, at every size class.
    #[test]
    fn the_middle_of_each_slot_is_the_content_of_the_pane_it_shows_at_every_size_class()
    {
        for (width, height) in SIZES {
            let layout = layout(width, height);
            let area = screen(width, height);
            let class = layout.class();
            let [_, body, _, _] = layout::screen(area);
            let slots = layout.slots(class, body, PaneId::Source);
            assert_eq!(slots.len(), class.groups().len(), "{width}x{height}");
            for slot in slots {
                let middle = Position::new(slot.area.x + slot.area.width / 2, slot.area.y + slot.area.height / 2);
                let hit = hit(&layout, area, PaneId::Source, &UNICODE, middle.x, middle.y);
                let Some(Hit::Content(id, at)) = hit else {
                    panic!("{width}x{height}: {middle:?} is {hit:?}");
                };
                assert_eq!(id, slot.shown, "{width}x{height}");
                assert_eq!(at.x, middle.x - slot.area.x - 1, "relative to the content");
                assert_eq!(at.y, middle.y - slot.area.y - 1, "relative to the content");
            }
        }
    }

    #[test]
    fn the_status_message_and_hints_rows_hit_nothing_at_every_size_class()
    {
        for (width, height) in SIZES {
            let layout = layout(width, height);
            let area = screen(width, height);
            for row in [0, height - 2, height - 1] {
                for column in [0, width / 2, width - 1] {
                    assert_eq!(
                        hit(&layout, area, PaneId::Source, &UNICODE, column, row),
                        None,
                        "{width}x{height} at {column},{row}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_border_cell_is_the_frame_of_the_pane_the_slot_shows()
    {
        for (width, height) in SIZES {
            let layout = layout(width, height);
            let area = screen(width, height);
            // The top-left corner of the body is Source's frame in every class.
            assert_eq!(
                hit(&layout, area, PaneId::Source, &UNICODE, 0, 1),
                Some(Hit::Frame(PaneId::Source)),
                "{width}x{height}"
            );
            // The bottom-right corner of the body is the last slot's frame.
            let [_, body, _, _] = layout::screen(area);
            let last = layout.slots(layout.class(), body, PaneId::Source).pop().expect("a slot");
            assert_eq!(
                hit(&layout, area, PaneId::Source, &UNICODE, body.right() - 1, body.bottom() - 1),
                Some(Hit::Frame(last.shown)),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn the_too_small_screen_hits_nothing()
    {
        let layout = layout(59, 40);
        assert_eq!(hit(&layout, screen(59, 40), PaneId::Source, &UNICODE, 10, 10), None);
    }

    /// The top border of `slot` as drawn, one `(column, symbol)` per cell.
    fn rendered_title(slot: &Slot, layout: &LayoutState, glyphs: &'static Glyphs) -> Vec<(u16, String)>
    {
        use ratatui::buffer::Buffer;
        use ratatui::widgets::Widget as _;

        use crate::tui::theme::Theme;

        let mut buf = Buffer::empty(slot.area);
        slot.frame(PaneId::Source, layout, Theme::monochrome(), glyphs, None)
            .render(slot.area, &mut buf);
        (slot.area.left()..slot.area.right())
            .map(|x| (x, buf[(x, slot.area.y)].symbol().to_owned()))
            .collect()
    }

    /// The digit and the title of every tab label, as drawn, hit that tab, with either glyph
    /// set, with changed marks on the hidden tabs, and with the extra panes opened or not
    /// (their tabs crowd a strip down to bare digits); the space before the strip is the
    /// frame. A lone pane's title has no tabs.
    #[test]
    fn each_drawn_tab_label_hits_its_tab_at_every_size_class()
    {
        for (glyphs, extras) in [(&UNICODE, false), (&ASCII, false), (&UNICODE, true), (&ASCII, true)] {
            for (width, height) in SIZES {
                let mut layout = layout(width, height);
                if extras {
                    for id in [PaneId::Registers, PaneId::Memory, PaneId::Images, PaneId::Source] {
                        layout.focused(id);
                    }
                }
                layout.changed(&PaneId::ALL, PaneId::Source);
                let area = screen(width, height);
                let [_, body, _, _] = layout::screen(area);
                for slot in layout.slots(layout.class(), body, PaneId::Source) {
                    let at = |x: u16| hit(&layout, area, PaneId::Source, glyphs, x, slot.area.y);
                    if slot.panes.len() <= 1 {
                        for x in slot.area.left()..slot.area.right() {
                            assert_eq!(at(x), Some(Hit::Frame(slot.shown)), "{width}x{height}: a lone pane");
                        }
                        continue;
                    }
                    assert_eq!(at(slot.area.x + 1), Some(Hit::Frame(slot.shown)), "{width}x{height}");
                    let title: Vec<String> = rendered_title(&slot, &layout, glyphs)
                        .into_iter()
                        .map(|(_, symbol)| symbol)
                        .collect();
                    let mut seen = Vec::new();
                    // `[1 Source]` or `2 Var`: a digit, a space, then the title; or a bare
                    // digit, followed by a space or the changed mark.
                    for (i, pair) in title.windows(2).enumerate() {
                        let after = pair[1] == " " || pair[1] == glyphs.changed;
                        let Some(number) = pair[0].parse::<u8>().ok().filter(|_| after) else {
                            continue;
                        };
                        let id = PaneId::from_number(number).expect("1-7");
                        let x = slot.area.x + u16::try_from(i).expect("narrow");
                        let text = format!("{width}x{height}: {:?} at {i}", title.concat());
                        assert_eq!(at(x), Some(Hit::Tab(id)), "{text}");
                        if pair[1] == " " && title.get(i + 2).is_some_and(|next| next != " ") {
                            assert_eq!(at(x + 2), Some(Hit::Tab(id)), "{text}: the title");
                        }
                        seen.push(id);
                    }
                    assert_eq!(seen, slot.panes, "{width}x{height}: every tab is drawn");
                }
            }
        }
    }

    #[test]
    fn zoomed_the_whole_body_is_the_focused_pane()
    {
        for (width, height) in SIZES {
            let mut layout = layout(width, height);
            layout.zoomed = true;
            let area = screen(width, height);
            assert_eq!(
                hit(&layout, area, PaneId::Threads, &UNICODE, width / 2, height / 2),
                Some(Hit::Content(PaneId::Threads, Position::new(width / 2 - 1, height / 2 - 2))),
                "{width}x{height}"
            );
            // The zoom title has no tabs.
            assert_eq!(
                hit(&layout, area, PaneId::Threads, &UNICODE, 3, 1),
                Some(Hit::Frame(PaneId::Threads))
            );
        }
    }

    #[test]
    fn a_fixed_layout_is_hit_as_drawn()
    {
        let mut layout = layout(200, 50);
        layout.choice = LayoutChoice::Fixed(SizeClass::Narrow);
        let area = screen(200, 50);
        // Narrow: one group of all seven; the middle is the shown pane's content.
        assert!(matches!(
            hit(&layout, area, PaneId::Stack, &UNICODE, 100, 25),
            Some(Hit::Content(PaneId::Stack, _))
        ));
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent
    {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn a_left_press_clicks_or_focuses_and_the_wheel_scrolls_the_pane_under_the_pointer()
    {
        // Wide: Variables is the top of the right column.
        let layout = layout(200, 50);
        let area = screen(200, 50);
        let [_, body, _, _] = layout::screen(area);
        let slots = layout.slots(SizeClass::Wide, body, PaneId::Source);
        let variables = slots[1].area;
        let (x, y) = (variables.x + 3, variables.y + 2);
        let down = MouseEventKind::Down(MouseButton::Left);
        assert_eq!(
            event(&layout, area, PaneId::Source, &UNICODE, mouse(down, x, y)),
            Some(Mouse::Click(PaneId::Variables, Position::new(2, 1)))
        );
        assert_eq!(
            event(&layout, area, PaneId::Source, &UNICODE, mouse(down, variables.x, y)),
            Some(Mouse::Focus(PaneId::Variables)),
            "the border focuses"
        );
        assert_eq!(
            event(
                &layout,
                area,
                PaneId::Source,
                &UNICODE,
                mouse(MouseEventKind::ScrollDown, x, y)
            ),
            Some(Mouse::Scroll(PaneId::Variables, SCROLL_LINES))
        );
        assert_eq!(
            event(
                &layout,
                area,
                PaneId::Source,
                &UNICODE,
                mouse(MouseEventKind::ScrollUp, variables.x, y)
            ),
            Some(Mouse::Scroll(PaneId::Variables, -SCROLL_LINES)),
            "the wheel over a border scrolls that pane"
        );
        for kind in [
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
        ] {
            assert_eq!(
                event(&layout, area, PaneId::Source, &UNICODE, mouse(kind, x, y)),
                None,
                "{kind:?}"
            );
        }
        assert_eq!(
            event(&layout, area, PaneId::Source, &UNICODE, mouse(down, x, 0)),
            None,
            "the status bar"
        );
    }
}
