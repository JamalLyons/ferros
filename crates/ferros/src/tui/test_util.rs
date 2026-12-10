//! Test helpers for the TUI: fixed fake engine data, `TestBackend` rendering at the design's
//! five sizes with `insta` snapshots, and cell-style assertions.
//!
//! Snapshots carry text only, never color ([ratatui #1402]), so a style that carries meaning
//! (the focus border, the error role) is checked with [`assert_style`] or [`cells_with`].
//! Fake data never holds a real pid, thread id, address or time, so snapshots are stable.
//!
//! A new or changed snapshot fails `just test` (`INSTA_UPDATE=no`); review it with
//! `cargo insta review` (`brew install cargo-insta`).
//!
//! [ratatui #1402]: https://github.com/ratatui/ratatui/issues/1402

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{
    Address, BreakpointHit, BreakpointLocation, BreakpointSite, FrameId, FrameKind, LaunchSpec, LogicalBreakpoint,
    LogicalBreakpointId, ProcessId, ProcessOwnership, SessionState, SourcePosition, StackFrame, Status, StopDetails,
    StopEvent, Target, ThreadId, ValueNode,
};
use ferros_core::types::{FrameStatus, SourceLocation, SymbolLanguage, SymbolName};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::{Color, Style};

use super::msg::{Msg, StopSnapshot, Update};
use super::state::AppState;
use super::theme::is_named;

/// The sizes every layout is snapshotted at (`docs/design/tui.md`, "Test levels"): the
/// smallest of the narrow, compact, medium (the demo's 120×34) and wide classes, and 200×50.
pub const SIZES: [(u16, u16); 5] = [(60, 16), (80, 24), (120, 34), (160, 40), (200, 50)];

/// The main thread of the fake program.
pub const MAIN_THREAD: ThreadId = ThreadId::new(0x1001);
/// A worker thread of the fake program.
pub const WORKER_THREAD: ThreadId = ThreadId::new(0x1002);

/// A key press.
#[must_use]
pub fn key(code: KeyCode) -> Msg
{
    key_with(code, KeyModifiers::NONE)
}

/// A key press with modifiers.
#[must_use]
pub fn key_with(code: KeyCode, modifiers: KeyModifiers) -> Msg
{
    Msg::Input(Event::Key(KeyEvent::new(code, modifiers)))
}

/// A frame at `index` of `thread` in `function`, at `file:line`.
#[must_use]
pub fn frame(thread: ThreadId, index: usize, function: &str, file: &str, line: u32) -> StackFrame
{
    let depth = u32::try_from(index).unwrap_or(u32::MAX);
    let pc = Address::from(0x1000 + 0x10 * u64::from(depth));
    let sp = Address::from(0x8000 - 0x100 * u64::from(depth));
    StackFrame {
        id: FrameId::from_parts(thread, depth, 0, pc, sp),
        thread,
        index,
        kind: FrameKind::Physical,
        pc,
        sp,
        fp: sp,
        return_address: None,
        symbol: Some(SymbolName::from_debug_info(
            function.to_owned(),
            Some(function.to_owned()),
            SymbolLanguage::Rust,
        )),
        location: Some(SourceLocation {
            file: file.to_owned(),
            line: Some(line),
            column: None,
        }),
        parameters: Vec::new(),
        status: FrameStatus::Complete,
    }
}

/// A resolved breakpoint at `file:line` in `function`.
#[must_use]
pub fn breakpoint(id: u64, file: &str, line: u32, function: &str) -> LogicalBreakpoint
{
    LogicalBreakpoint {
        id: LogicalBreakpointId::new(id),
        location: BreakpointLocation::Line {
            file: file.to_owned(),
            line,
        },
        enabled: true,
        hit_count: 1,
        hit_condition: None,
        condition: None,
        log_message: None,
        sites: vec![site(file, line, function)],
        pending: None,
    }
}

fn site(file: &str, line: u32, function: &str) -> BreakpointSite
{
    BreakpointSite {
        address: Address::from(0x1000),
        position: SourcePosition {
            function: Some(function.to_owned()),
            file: Some(file.to_owned()),
            line: Some(line),
        },
        image: None,
    }
}

/// A leaf value.
#[must_use]
pub fn leaf(name: &str, type_name: &str, summary: &str) -> ValueNode
{
    ValueNode {
        name: name.to_owned(),
        type_name: Some(type_name.to_owned()),
        summary: summary.to_owned(),
        unavailable: None,
        children: None,
    }
}

/// The fake program `dx-demo`, pid 4242, launched.
#[must_use]
pub fn status(stop_generation: u64, event: &StopEvent, thread: ThreadId, frame: usize) -> Status
{
    Status::new(SessionState::Stopped)
        .pid(Some(ProcessId::from(4242)))
        .ownership(Some(ProcessOwnership::Launched))
        .target(Some(Target::Launch(LaunchSpec::new("/work/dx-demo/target/debug/dx-demo"))))
        .last_stop(Some(event.clone()))
        .selected_thread(Some(thread))
        .selected_frame(frame)
        .stop_generation(stop_generation)
}

/// A stop at breakpoint 1 on `thread`, line 206 of `src/main.rs` in `main`, frame 0 selected.
#[must_use]
pub fn breakpoint_stop(stop_generation: u64, thread: ThreadId) -> Update
{
    let event = StopEvent::Breakpoint {
        thread,
        pc: Address::from(0x1000),
    };
    let bp = breakpoint(1, "src/main.rs", 206, "dx_demo::main");
    let details = StopDetails {
        breakpoint: Some(BreakpointHit {
            id: bp.id,
            thread,
            site: site("src/main.rs", 206, "dx_demo::main"),
            condition_error: None,
        }),
        pc: Some(Address::from(0x1000)),
        position: SourcePosition {
            function: Some("dx_demo::main".to_owned()),
            file: Some("src/main.rs".to_owned()),
            line: Some(206),
        },
    };
    Update::Stopped(Box::new(StopSnapshot {
        stop_generation,
        status: status(stop_generation, &event, thread, 0),
        event: Some(event),
        details,
        frames: vec![
            frame(thread, 0, "dx_demo::main", "src/main.rs", 206),
            frame(
                thread,
                1,
                "core::ops::function::FnOnce::call_once",
                "core/src/ops/function.rs",
                250,
            ),
        ],
        selected_frame: 0,
        nodes: vec![leaf("maybe_len", "usize", "2"), leaf("weight", "u32", "40")],
        breakpoints: vec![bp],
        threads: vec![MAIN_THREAD, WORKER_THREAD],
        selected_thread: Some(thread),
    }))
}

/// Render `state` into a `width`×`height` `TestBackend` and return its buffer.
#[must_use]
pub fn render(state: &AppState, width: u16, height: u16) -> Buffer
{
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test backend never fails");
    terminal.draw(|frame| state.draw(frame)).expect("a test backend never fails");
    terminal.backend().buffer().clone()
}

/// Row `y` of the buffer, one symbol per cell. Every glyph the TUI draws is one cell wide.
fn row(buffer: &Buffer, y: u16) -> String
{
    (buffer.area.left()..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// The buffer's text, one line per row with trailing spaces trimmed.
#[must_use]
pub fn text(buffer: &Buffer) -> String
{
    let area = buffer.area;
    (area.top()..area.bottom())
        .map(|y| row(buffer, y).trim_end().to_owned() + "\n")
        .collect()
}

/// Snapshot an [`AppState`] at every size in [`SIZES`], named `<name>@<w>x<h>`, in the
/// calling module's `snapshots/` directory.
macro_rules! snapshot_sizes {
    ($name:expr, $state:expr) => {
        for (width, height) in $crate::tui::test_util::SIZES {
            let screen = $crate::tui::test_util::text(&$crate::tui::test_util::render($state, width, height));
            insta::assert_snapshot!(format!("{}@{width}x{height}", $name), screen);
        }
    };
}
pub(crate) use snapshot_sizes;

/// The positions of the cells whose symbol is `symbol`.
#[must_use]
pub fn cells_with(buffer: &Buffer, symbol: &str) -> Vec<Position>
{
    let area = buffer.area;
    (area.top()..area.bottom())
        .flat_map(|y| (area.left()..area.right()).map(move |x| Position::new(x, y)))
        .filter(|&position| buffer[position].symbol() == symbol)
        .collect()
}

/// The position of the first cell of the first occurrence of `needle` on one row.
#[must_use]
pub fn find(buffer: &Buffer, needle: &str) -> Option<Position>
{
    let area = buffer.area;
    (area.top()..area.bottom()).find_map(|y| {
        let row = row(buffer, y);
        let byte = row.find(needle)?;
        let column = u16::try_from(row[..byte].chars().count()).ok()?;
        Some(Position::new(area.left() + column, y))
    })
}

/// Assert that the `len` cells from `at` along its row all have `style`'s foreground and
/// include its modifiers.
#[track_caller]
pub fn assert_style(buffer: &Buffer, at: Position, len: u16, style: Style)
{
    for x in at.x..at.x + len {
        let cell = &buffer[(x, at.y)];
        if let Some(fg) = style.fg {
            assert_eq!(cell.fg, fg, "foreground of {:?} at ({x}, {})", cell.symbol(), at.y);
        }
        assert!(
            cell.modifier.contains(style.add_modifier),
            "{:?} at ({x}, {}) has {:?}, wants {:?}",
            cell.symbol(),
            at.y,
            cell.modifier,
            style.add_modifier
        );
    }
}

/// Assert that every cell uses only the 16 named colors or the terminal default.
#[track_caller]
pub fn assert_named_colors(buffer: &Buffer)
{
    for cell in &buffer.content {
        for color in [cell.fg, cell.bg] {
            assert!(is_named(color), "{:?} uses {color:?}", cell.symbol());
        }
    }
}

/// Assert that no cell has a color: what a monochrome theme draws.
#[track_caller]
pub fn assert_no_color(buffer: &Buffer)
{
    for cell in &buffer.content {
        assert_eq!(
            (cell.fg, cell.bg),
            (Color::Reset, Color::Reset),
            "{:?} is colored",
            cell.symbol()
        );
    }
}
