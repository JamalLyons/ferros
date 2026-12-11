//! The panic strip: what a `catch panic` stop panicked with (`docs/design/tui.md`, section 2,
//! "80×24, stopped on a panic").
//!
//! At a [`StopEvent::Panic`] the layout puts the strip between Source and the panes under it
//! ([`LayoutState::panic_strip`](super::layout::LayoutState::panic_strip)). Framed, titled
//! `panicked`, two lines:
//!
//! ```text
//! ┌─ panicked ──────────────────────────────────────────┐
//! │ dx-demo panic: --panic                              │
//! │ at src/main.rs:166 · thread 1 · c lets the panic unwind │
//! └─────────────────────────────────────────────────────┘
//! ```
//!
//! The message is the one the engine decoded from the payload; a payload it could not read as
//! text says so. The place is the user's panicking frame the engine found
//! ([`StopDetails::position`](ferros_controller::StopDetails::position)), relative to the
//! program's workspace as Source's title is. In the narrow class the strip is one line:
//! `panicked: <message> · at <place> · thread <n> · c lets the panic unwind`, cut at the width.

use ferros_controller::StopEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget as _};

use super::glyphs::Glyphs;
use super::panes::source;
use super::state::Model;
use super::theme::{Role, Theme};

/// The strip's title, and the word that marks the one-line strip.
pub const TITLE: &str = "panicked";

/// What the strip says after the place: the next `c` runs the panic on.
pub const UNWIND_HINT: &str = "c lets the panic unwind";

/// The message line at a panic stop, after the stopped glyph.
pub const STOP_MESSAGE: &str = "stopped: panic (catch panic is on; P turns it off)";

/// Shown instead of a message the engine could not read as text.
pub const NO_MESSAGE: &str = "(the panic payload is not a string)";

/// The panic message, or [`NO_MESSAGE`]; `None` when the last stop is not a panic.
#[must_use]
pub fn message(model: &Model) -> Option<&str>
{
    match &model.event {
        Some(StopEvent::Panic { message, .. }) => {
            Some(message.as_deref().filter(|text| !text.is_empty()).unwrap_or(NO_MESSAGE))
        }
        _ => None,
    }
}

/// `at src/main.rs:166 · thread 1 · c lets the panic unwind`, leaving out what is unknown.
#[must_use]
pub fn place(model: &Model, glyphs: &Glyphs) -> String
{
    let mut parts = Vec::new();
    let position = &model.details.position;
    if let Some(file) = &position.file {
        let file = source::display_path(file, &source::roots(model));
        parts.push(match position.line {
            Some(line) => format!("at {file}:{line}"),
            None => format!("at {file}"),
        });
    }
    if let Some(thread) = model.event.as_ref().and_then(StopEvent::thread) {
        parts.push(format!("thread {}", model.thread_number(thread)));
    }
    parts.push(UNWIND_HINT.to_owned());
    parts.join(&format!(" {} ", glyphs.separator))
}

/// Draw the strip for `model`'s panic over `area`: framed when it has [`STRIP_ROWS`] rows,
/// otherwise one line. Draws nothing when the last stop is not a panic.
///
/// [`STRIP_ROWS`]: super::layout::STRIP_ROWS
pub fn render(model: &Model, theme: Theme, glyphs: &'static Glyphs, area: Rect, buf: &mut Buffer)
{
    let Some(text) = message(model) else {
        return;
    };
    let place = place(model, glyphs);
    let width = usize::from(area.width);
    if area.height < super::layout::STRIP_ROWS {
        let separator = glyphs.separator;
        let line = cut(&format!(" {TITLE}: {text} {separator} {place}"), width, glyphs.ellipsis);
        Paragraph::new(Line::styled(line, theme.style(Role::CurrentLine))).render(area, buf);
        return;
    }
    let block = Block::bordered()
        .border_set(glyphs.border)
        .border_style(theme.style(Role::CurrentLine))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(TITLE, theme.style(Role::CurrentLine)),
            Span::raw(" "),
        ]));
    let inner = block.inner(area);
    block.render(area, buf);
    let room = usize::from(inner.width).saturating_sub(1);
    let lines = vec![
        Line::raw(format!(" {}", cut(text, room, glyphs.ellipsis))),
        Line::styled(format!(" {}", cut(&place, room, glyphs.ellipsis)), theme.style(Role::Dim)),
    ];
    Paragraph::new(lines).render(inner, buf);
}

/// `text` cut to `width` characters, the cut end replaced with `ellipsis`. A multi-line
/// message shows its first line.
fn cut(text: &str, width: usize, ellipsis: &str) -> String
{
    let first = text.lines().next().unwrap_or_default();
    let more = first.len() < text.trim_end().len();
    if first.chars().count() <= width && !more {
        return first.to_owned();
    }
    let ellipsis_width = ellipsis.chars().count();
    if width <= ellipsis_width {
        return ellipsis.chars().take(width).collect();
    }
    let keep = (width - ellipsis_width).min(first.chars().count());
    let mut out: String = first.chars().take(keep).collect();
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn cut_keeps_what_fits_and_marks_a_cut_or_a_hidden_line()
    {
        assert_eq!(cut("boom 7", 10, "…"), "boom 7");
        assert_eq!(cut("boom 7", 4, "…"), "boo…");
        assert_eq!(cut("first\nsecond", 20, "…"), "first…");
        assert_eq!(cut("abc", 1, "..."), ".");
    }
}
