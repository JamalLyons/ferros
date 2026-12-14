//! T1 and T2 tests of the Breakpoints pane.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyModifiers};
use ferros_controller::{
    Address, BreakpointLocation, HitCondition, LogMessage, LogicalBreakpoint, ValueCondition, WatchAccess, Watchpoint,
    WatchpointId,
};

use super::EMPTY;
use crate::tui::glyphs::ASCII;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::pane::PaneId;
use crate::tui::state::{AppState, Message, RunState};
use crate::tui::test_util::{MAIN_THREAD, assert_no_color, breakpoint, breakpoint_stop, key, key_with, render, text};
use crate::tui::theme::Theme;

fn conditional(id: u64) -> LogicalBreakpoint
{
    let mut bp = breakpoint(id, "src/main.rs", 113, "dx_demo::accumulate");
    bp.condition = Some(ValueCondition::parse("step == 3").expect("condition"));
    bp.hit_count = 10;
    bp
}

fn logpoint(id: u64) -> LogicalBreakpoint
{
    let mut bp = breakpoint(id, "src/main.rs", 114, "dx_demo::accumulate");
    bp.log_message = Some(LogMessage::parse("step={step}").expect("message"));
    bp.hit_count = 10;
    bp
}

fn pending(id: u64) -> LogicalBreakpoint
{
    let mut bp = breakpoint(id, "plugin.rs", 8, "dx_plugin::run");
    bp.sites.clear();
    bp.hit_count = 0;
    bp.pending = Some("library not loaded".to_owned());
    bp
}

fn disabled(id: u64) -> LogicalBreakpoint
{
    let mut bp = breakpoint(id, "src/main.rs", 40, "dx_demo::describe");
    bp.location = BreakpointLocation::Function("describe".to_owned());
    bp.enabled = false;
    bp.hit_count = 0;
    bp
}

fn hits(id: u64) -> LogicalBreakpoint
{
    let mut bp = breakpoint(id, "src/main.rs", 95, "dx_demo::parallel_sum");
    bp.hit_condition = Some(HitCondition::GreaterOrEqual(3));
    bp
}

/// Every kind of breakpoint: plain, conditional, logpoint, hit-count, pending, disabled.
fn every_kind() -> Vec<LogicalBreakpoint>
{
    vec![
        breakpoint(1, "src/main.rs", 206, "dx_demo::main"),
        conditional(2),
        logpoint(3),
        hits(4),
        pending(5),
        disabled(6),
    ]
}

/// A write watchpoint on `counter`, a `u64`, hit `hits` times.
fn watchpoint(id: u64, hits: u64) -> Watchpoint
{
    Watchpoint {
        id: WatchpointId::new(id),
        expression: "counter".to_owned(),
        address: Address::from(0x16f0_0000),
        len: 8,
        access: WatchAccess::Write,
        type_name: Some("u64".to_owned()),
        hit_count: hits,
    }
}

/// Stopped at breakpoint 1 with `breakpoints`, the Breakpoints pane focused.
fn focused(breakpoints: Vec<LogicalBreakpoint>) -> AppState
{
    focused_with(breakpoints, Vec::new())
}

/// Stopped at breakpoint 1 with `breakpoints` and `watchpoints`, the Breakpoints pane
/// focused.
fn focused_with(breakpoints: Vec<LogicalBreakpoint>, watchpoints: Vec<Watchpoint>) -> AppState
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!("breakpoint_stop is a stop")
    };
    snapshot.breakpoints = breakpoints;
    snapshot.watchpoints = watchpoints;
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.update(key(KeyCode::Char('5')));
    state.take_flow();
    state
}

/// The rows of the screen that mention `needle`.
fn rows_with(screen: &str, needle: &str) -> Vec<String>
{
    screen
        .lines()
        .filter(|line| line.contains(needle))
        .map(str::to_owned)
        .collect()
}

// ---- T2: rendering ----

#[test]
fn every_glyph_state_renders_with_its_location_detail_and_hits()
{
    let state = focused(every_kind());
    let screen = text(&render(&state, 200, 50));
    for (glyph, location, detail) in [
        ("●", "main.rs:206", ""),
        ("◐", "main.rs:113", "if step == 3"),
        ("◆", "main.rs:114", "log \"step={step}\""),
        ("◐", "main.rs:95", "hits >= 3"),
        ("◌", "plugin.rs:8", "pending: library not loaded"),
        ("○", "describe", "disabled"),
    ] {
        let rows = rows_with(&screen, &format!("  {location}"));
        let row = rows
            .iter()
            // The Threads pane marks the stopped thread's row with `● bp 1` too.
            .find(|row| row.contains(glyph) && row.contains(detail) && !row.contains(" tid "))
            .unwrap_or_else(|| panic!("no {glyph} row for {location} with {detail:?}:\n{screen}"));
        assert!(
            row.contains(&format!("{glyph}   ")) || row.contains(&format!("{glyph}  ")),
            "{row}"
        );
    }
    assert!(screen.contains("catch panic: off"), "{screen}");
    assert!(screen.contains("condition / message"), "the header: {screen}");
    // The selection is on the first breakpoint.
    assert!(
        rows_with(&screen, "main.rs:206").iter().any(|row| row.contains("▶ ●")),
        "{screen}"
    );
}

#[test]
fn the_ascii_set_draws_each_mark_and_monochrome_keeps_them()
{
    let state = focused(every_kind()).styled(Theme::monochrome(), &ASCII);
    let buffer = render(&state, 200, 50);
    assert_no_color(&buffer);
    let screen = text(&buffer);
    for (mark, location) in [
        ("*", "main.rs:206"),
        ("?", "main.rs:113"),
        ("@", "main.rs:114"),
        ("o", "plugin.rs:8"),
        ("-", "describe"),
    ] {
        assert!(
            rows_with(&screen, location)
                .iter()
                .any(|row| row.contains(&format!("{mark}  "))),
            "{mark} for {location}:\n{screen}"
        );
    }
}

#[test]
fn an_empty_list_says_how_to_add_one_and_still_shows_catch_panic()
{
    let state = focused(Vec::new());
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains(EMPTY), "{screen}");
    assert!(screen.contains("catch panic: off"), "{screen}");
}

#[test]
fn every_kind_at_the_wide_size()
{
    let mut state = focused(every_kind());
    state.model.break_on_panic = true;
    let screen = text(&render(&state, 200, 50));
    let pane: String = screen
        .lines()
        .skip_while(|line| !line.contains("[5 Breakpoints"))
        .take(12)
        .map(|line| line.chars().take(64).collect::<String>().trim_end().to_owned() + "\n")
        .collect();
    insta::assert_snapshot!("every-kind-200x50", pane);
}

#[test]
fn the_pane_fits_every_size_class()
{
    for (width, height) in crate::tui::test_util::SIZES {
        let state = focused(every_kind());
        let screen = text(&render(&state, width, height));
        // Smaller classes show the pane as the `[5 Bp]` tab.
        assert!(screen.contains("[5 B"), "{width}x{height}:\n{screen}");
        assert!(
            rows_with(&screen, "main.rs:206").iter().any(|row| row.contains("▶ ●")),
            "{width}x{height}:\n{screen}"
        );
        assert!(screen.contains("catch panic: off"), "{width}x{height}:\n{screen}");
    }
}

// ---- T1: keys ----

#[test]
fn space_toggles_the_selected_breakpoint_and_x_or_delete_deletes_it()
{
    let mut state = focused(every_kind());
    assert_eq!(
        state.update(key(KeyCode::Char(' '))),
        vec![Cmd::SetBreakpointEnabled {
            id: 1.into(),
            enabled: false,
        }]
    );
    state.update(key(KeyCode::Char('G')));
    assert_eq!(
        state.update(key(KeyCode::Char(' '))),
        vec![Cmd::SetBreakpointEnabled {
            id: 6.into(),
            enabled: true,
        }]
    );
    state.update(key(KeyCode::Char('k')));
    assert_eq!(state.update(key(KeyCode::Char('x'))), vec![Cmd::DeleteBreakpoint(5.into())]);
    state.update(key(KeyCode::Char('g')));
    state.update(key(KeyCode::Down));
    assert_eq!(state.update(key(KeyCode::Delete)), vec![Cmd::DeleteBreakpoint(2.into())]);
}

#[test]
fn the_cursor_stays_on_a_breakpoint_when_the_list_shrinks()
{
    let mut state = focused(every_kind());
    state.update(key(KeyCode::Char('G')));
    state.update(Msg::Engine(Update::Breakpoints(vec![breakpoint(
        1,
        "src/main.rs",
        206,
        "main",
    )])));
    assert_eq!(state.update(key(KeyCode::Char('x'))), vec![Cmd::DeleteBreakpoint(1.into())]);

    state.update(Msg::Engine(Update::Breakpoints(Vec::new())));
    assert_eq!(state.update(key(KeyCode::Char('x'))), []);
}

#[test]
fn enter_shows_the_breakpoint_line_in_source_and_focuses_it()
{
    let mut state = focused(every_kind());
    state.update(key(KeyCode::Down));
    assert_eq!(state.update(key(KeyCode::Enter)), []);
    assert_eq!(state.focus, PaneId::Source);

    // A pending breakpoint has no site but was asked for at a line.
    let mut state = focused(vec![pending(5)]);
    state.update(key(KeyCode::Enter));
    assert_eq!(state.focus, PaneId::Source);
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains("plugin.rs"), "Source titles the shown file:\n{screen}");
}

#[test]
fn capital_p_toggles_catch_panic_from_any_pane_and_the_answer_updates_the_row()
{
    let mut state = focused(Vec::new());
    state.update(key(KeyCode::Char('1')));
    assert_eq!(
        state.update(key_with(KeyCode::Char('P'), KeyModifiers::SHIFT)),
        vec![Cmd::SetBreakOnPanic(true)]
    );
    state.update(Msg::Engine(Update::BreakOnPanic(true)));
    assert!(state.model.break_on_panic);
    assert_eq!(state.message, Some(Message::info("catch panic: on")));
    assert_eq!(state.update(key(KeyCode::Char('P'))), vec![Cmd::SetBreakOnPanic(false)]);
    state.update(key(KeyCode::Char('5')));
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains("catch panic: on"), "{screen}");

    state.update(Msg::Engine(Update::Exited(ferros_controller::StopEvent::Exited { code: 0 })));
    assert_eq!(state.model.run, RunState::Exited);
    assert_eq!(state.update(key(KeyCode::Char('P'))), [], "nothing to change after the exit");
}

#[test]
fn a_pending_breakpoint_that_resolves_says_where()
{
    let mut state = focused(vec![pending(5)]);
    let mut resolved = breakpoint(5, "plugin.rs", 8, "dx_plugin::run");
    resolved.sites[0].image = Some(PathBuf::from("/work/target/debug/libdx_plugin.dylib"));
    state.update(Msg::Engine(Update::BreakpointChanged(Box::new(resolved))));
    assert_eq!(
        state.message,
        Some(Message::info("breakpoint 5 resolved in libdx_plugin.dylib"))
    );
    let screen = text(&render(&state, 200, 50));
    assert!(
        rows_with(&screen, "plugin.rs:8").iter().any(|row| row.contains('●')),
        "{screen}"
    );

    // A change that is not a resolution (a hit count) says nothing.
    state.message = None;
    let mut hit = breakpoint(5, "plugin.rs", 8, "dx_plugin::run");
    hit.hit_count = 2;
    state.update(Msg::Engine(Update::BreakpointChanged(Box::new(hit))));
    assert_eq!(state.message, None);
}

// ---- Watchpoints (#874) ----

#[test]
fn a_watchpoint_follows_the_breakpoints_with_its_own_mark()
{
    let state = focused_with(
        vec![breakpoint(1, "src/main.rs", 206, "dx_demo::main")],
        vec![watchpoint(1, 2)],
    );
    let screen = text(&render(&state, 200, 50));
    let rows = rows_with(&screen, "  counter");
    let row = rows
        .iter()
        .find(|row| row.contains("◉"))
        .unwrap_or_else(|| panic!("no ◉ row for counter:\n{screen}"));
    assert!(row.contains("write  u64"), "{row}");
    assert!(row.trim_end_matches(['│', '┃', ' ']).ends_with(" 2"), "the hit count: {row}");
    let pane: Vec<&str> = screen
        .lines()
        .filter(|line| line.contains("main.rs:206") || line.contains("◉"))
        .collect();
    assert!(
        pane.len() >= 2 && pane.iter().position(|line| line.contains('◉')) > Some(0),
        "{screen}"
    );

    // ASCII draws it as `w`.
    let state = focused_with(Vec::new(), vec![watchpoint(1, 0)]).styled(Theme::monochrome(), &ASCII);
    let screen = text(&render(&state, 200, 50));
    assert!(
        rows_with(&screen, "  counter")
            .iter()
            .any(|row| row.contains("w  1  counter")),
        "{screen}"
    );
    assert!(!screen.contains(EMPTY), "a watchpoint alone is not an empty list:\n{screen}");
}

#[test]
fn x_deletes_the_selected_watchpoint_and_space_leaves_it()
{
    let mut state = focused_with(
        vec![breakpoint(1, "src/main.rs", 206, "dx_demo::main")],
        vec![watchpoint(1, 0)],
    );
    state.update(key(KeyCode::Char('j')));
    assert_eq!(state.update(key(KeyCode::Char(' '))), []);
    assert_eq!(state.update(key(KeyCode::Enter)), []);
    assert_eq!(state.focus, PaneId::Breakpoints);
    assert_eq!(
        state.update(key(KeyCode::Char('x'))),
        vec![Cmd::DeleteWatchpoint(WatchpointId::new(1))]
    );

    state.update(Msg::Engine(Update::Watchpoints(Vec::new())));
    assert_eq!(state.model.watchpoints, Vec::new());
    assert_eq!(state.update(key(KeyCode::Char('x'))), vec![Cmd::DeleteBreakpoint(1.into())]);
}

#[test]
fn watchpoints_end_with_the_process()
{
    let mut state = focused_with(Vec::new(), vec![watchpoint(1, 0)]);
    state.update(Msg::Engine(Update::Exited(ferros_controller::StopEvent::Exited { code: 0 })));
    assert_eq!(state.model.watchpoints, Vec::new());
}
