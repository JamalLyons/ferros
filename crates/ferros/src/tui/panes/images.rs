//! Pane 0, Images: the loaded executable and libraries (an extra pane,
//! `docs/design/tui.md`, section 2).
//!
//! One row per image, in the order the loader reports them (the main executable first when
//! it is reported first): its load address, `dbg` when it has source debug information (a
//! `file:line` breakpoint can resolve in it), and its path, shortened to fit (the home
//! directory as `~`, then the leading directories elided). `U` shows each image's UUID
//! (its build id) on a line under its row, or [`NO_UUID`] when the loader did not report one.
//!
//! The list is the stop snapshot's ([`Model::images`]); which images have debug
//! information is asked of the driver with [`Cmd::DebugInfoImages`] once per stop, and only
//! once the pane has been opened. An image loaded since the previous stop (a `dlopen`, a
//! library the loader mapped late) is marked with
//! [`Glyphs::changed`](super::super::glyphs::Glyphs::changed) before its address, in the
//! warning color, for that stop; the first stop the pane sees marks nothing.

use std::cell::Cell;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::LoadedImage;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _, Wrap};

use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// The line shown while the program runs.
pub const RUNNING: &str = "(program running: images are listed at the next stop)";

/// The line shown before the first stop.
pub const STARTING: &str = "(images are listed at the first stop)";

/// The line shown when the loader reported no image.
pub const EMPTY: &str = "(no images reported)";

/// The marker of an image with source debug information.
pub const DEBUG_INFO: &str = "dbg";

/// The UUID line of an image whose build id the loader did not report.
pub const NO_UUID: &str = "(no uuid)";

/// The width of a load address: `0x` and 12 hex digits, enough for a user-space address.
const ADDRESS_WIDTH: usize = 14;

/// `address` as the pane prints it: `0x` and at least 12 hex digits, then a space.
#[must_use]
pub fn format_address(address: u64) -> String
{
    format!("{address:#0ADDRESS_WIDTH$x} ")
}

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "scroll",
    },
    Help {
        keys: "U",
        action: "show / hide UUIDs",
    },
];

/// An image as the pane tells it apart from the others: its path and load address.
type ImageKey = (std::path::PathBuf, u64);

fn key_of(image: &LoadedImage) -> ImageKey
{
    (image.path.clone(), image.load_address.value())
}

/// `path` shortened to at most `width` characters: the `home` directory as `~`, then, when
/// still too long, the leading characters replaced by `ellipsis` so the file name stays.
#[must_use]
pub fn shorten(path: &Path, home: Option<&Path>, width: usize, ellipsis: &str) -> String
{
    let text = match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if home.is_some_and(|home| !home.as_os_str().is_empty()) => {
            format!("~/{}", rest.display())
        }
        _ => path.display().to_string(),
    };
    let count = text.chars().count();
    if count <= width {
        return text;
    }
    let keep = width.saturating_sub(ellipsis.chars().count());
    let tail: String = text.chars().skip(count - keep).collect();
    format!("{ellipsis}{tail}")
}

/// Which images have debug information at one stop.
#[derive(Debug)]
struct DebugInfo
{
    stop_generation: u64,
    images: Result<HashSet<u64>, String>,
}

/// The Images pane.
#[derive(Debug)]
pub struct ImagesPane
{
    /// Show each image's UUID (`U`).
    uuids: bool,
    /// The stop the pane's sets belong to.
    generation: u64,
    /// The images listed at this stop.
    this_stop: HashSet<ImageKey>,
    /// The images listed at the previous stop the pane saw; `None` before it saw one, so
    /// the first stop marks nothing.
    last_stop: Option<HashSet<ImageKey>>,
    /// The stop the debug information was last asked for.
    asked: Option<u64>,
    /// The answer for the current stop, once it arrived.
    debug_info: Option<DebugInfo>,
    /// The first row on screen.
    top: Cell<usize>,
    /// How many rows the last draw had room for.
    height: Cell<usize>,
}

impl Default for ImagesPane
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl ImagesPane
{
    /// An empty pane, UUIDs hidden.
    #[must_use]
    pub fn new() -> Self
    {
        Self {
            uuids: false,
            generation: 0,
            this_stop: HashSet::new(),
            last_stop: None,
            asked: None,
            debug_info: None,
            top: Cell::new(0),
            height: Cell::new(1),
        }
    }

    /// Whether `image` was loaded since the previous stop.
    fn is_new(&self, image: &LoadedImage) -> bool
    {
        self.last_stop
            .as_ref()
            .is_some_and(|before| !before.is_empty() && !before.contains(&key_of(image)))
    }

    /// The images with debug information at the model's stop, when known.
    fn with_debug_info(&self, model: &Model) -> Option<&Result<HashSet<u64>, String>>
    {
        self.debug_info
            .as_ref()
            .filter(|info| info.stop_generation == model.stop_generation)
            .map(|info| &info.images)
    }

    fn placeholder(model: &Model) -> Option<&'static str>
    {
        match model.run {
            RunState::Starting => Some(STARTING),
            RunState::Running => Some(RUNNING),
            RunState::Stopped | RunState::Exited if model.images.is_empty() => Some(EMPTY),
            RunState::Stopped | RunState::Exited => None,
        }
    }

    fn scroll_to(&self, model: &Model, top: usize)
    {
        let last = model.images.len().saturating_sub(self.height.get());
        self.top.set(top.min(last));
    }
}

impl Pane for ImagesPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Images
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        if let Some(text) = Self::placeholder(model) {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        // With UUIDs shown, each image takes two lines: the UUID goes under its row.
        let per_image = if self.uuids { 2 } else { 1 };
        let height = (usize::from(area.height) / per_image).max(1);
        self.height.set(height);
        self.scroll_to(model, self.top.get());
        let dim = model.run == RunState::Exited;
        let debug_info = match self.with_debug_info(model) {
            Some(Ok(images)) => Some(images),
            _ => None,
        };
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        // `• dbg 0x000100000000 ` before the path.
        let fixed = 2 + DEBUG_INFO.len() + 1 + ADDRESS_WIDTH + 1;
        let path_width = usize::from(area.width).saturating_sub(fixed).max(1);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for image in model.images.iter().skip(self.top.get()).take(height) {
            let new = self.is_new(image);
            let mark = if new { view.glyphs.changed } else { " " };
            let has_debug_info = debug_info.is_some_and(|images| images.contains(&image.load_address.value()));
            let role = match (dim, new) {
                (true, _) => Role::Dim,
                (false, true) => Role::Warning,
                (false, false) => Role::Normal,
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{mark} "), view.style(role)),
                Span::styled(
                    format!("{:<3} ", if has_debug_info { DEBUG_INFO } else { "" }),
                    view.style(if dim { Role::Dim } else { Role::Normal }),
                ),
                Span::styled(format_address(image.load_address.value()), view.style(role)),
                Span::styled(
                    shorten(&image.path, home.as_deref(), path_width, view.glyphs.ellipsis),
                    view.style(role),
                ),
            ]));
            if self.uuids {
                let uuid = image.build_id.known().map_or_else(|| NO_UUID.to_owned(), |id| id.to_string());
                lines.push(Line::styled(format!("  {uuid}"), view.style(Role::Dim)));
            }
        }
        Paragraph::new(lines).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        let top = self.top.get();
        let page = self.height.get().max(1);
        match key.code {
            KeyCode::Char('U') => self.uuids = !self.uuids,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_to(model, top.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_to(model, top + 1),
            KeyCode::PageUp => self.scroll_to(model, top.saturating_sub(page)),
            KeyCode::PageDown => self.scroll_to(model, top + page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll_to(model, 0),
            KeyCode::End | KeyCode::Char('G') => self.scroll_to(model, usize::MAX),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled(Vec::new())
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn footer(&self, view: &View<'_>) -> Option<String>
    {
        let model = view.model;
        if !matches!(model.run, RunState::Stopped | RunState::Exited) {
            return None;
        }
        let count = model.images.len();
        let sep = view.glyphs.separator;
        let mut footer = match self.with_debug_info(model) {
            Some(Ok(images)) => format!("{count} images {sep} {} {DEBUG_INFO}", images.len()),
            Some(Err(error)) => format!("{count} images {sep} {DEBUG_INFO}: {error}"),
            None if model.run == RunState::Stopped => format!("{count} images {sep} reading {DEBUG_INFO}"),
            None => format!("{count} images"),
        };
        if self.uuids {
            let _ = write!(footer, " {sep} uuid");
        }
        Some(footer)
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                if snapshot.stop_generation != self.generation {
                    self.generation = snapshot.stop_generation;
                    let listed = snapshot.images.iter().map(key_of).collect();
                    let before = std::mem::replace(&mut self.this_stop, listed);
                    // A stop whose list could not be read leaves the comparison as it was.
                    if !before.is_empty() || self.last_stop.is_none() {
                        self.last_stop = Some(before);
                    }
                }
                true
            }
            Update::DebugInfoImages { stop_generation, images } => {
                if *stop_generation != self.generation {
                    return false;
                }
                self.debug_info = Some(DebugInfo {
                    stop_generation: *stop_generation,
                    images: images
                        .as_ref()
                        .map(|images| images.iter().copied().collect())
                        .map_err(Clone::clone),
                });
                true
            }
            _ => false,
        }
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped || model.images.is_empty() || self.asked == Some(model.stop_generation) {
            return Vec::new();
        }
        self.asked = Some(model.stop_generation);
        vec![Cmd::DebugInfoImages]
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.this_stop.len() + self.last_stop.as_ref().map_or(0, HashSet::len)
    }
}

#[cfg(test)]
mod tests;
