use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Size};

use super::*;
use crate::tui::keymap::{self, Action};
use crate::tui::msg::{Msg, Update};
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, SIZES, breakpoint_stop, key, key_with, render, snapshot_sizes, text, wheel};

fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

/// Every key [`keymap::global`] can bind: every code, plain and with each modifier.
fn bound_actions() -> Vec<(KeyEvent, Action)>
{
    let mut codes: Vec<KeyCode> = (' '..='~').map(KeyCode::Char).collect();
    codes.extend((1..=24).map(KeyCode::F));
    codes.extend([
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Esc,
        KeyCode::Enter,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ]);
    let modifiers = [
        KeyModifiers::NONE,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
    ];
    codes
        .into_iter()
        .flat_map(|code| modifiers.map(|modifiers| KeyEvent::new(code, modifiers)))
        .filter_map(|key| keymap::global(key).map(|action| (key, action)))
        .collect()
}

/// The overlay's text for `state`, every page of it, at `width`×`height`.
fn overlay_pages(state: &mut AppState, width: u16, height: u16) -> String
{
    state.resized(Size::new(width, height));
    let mut screens = String::new();
    loop {
        screens.push_str(&text(&render(state, width, height)));
        let before = state.help.as_ref().map(HelpOverlay::scroll);
        state.update(key(KeyCode::Char('j')));
        if state.help.as_ref().map(HelpOverlay::scroll) == before {
            return screens;
        }
    }
}

// ---- T1: the overlay lists every binding ----

#[test]
fn every_bound_global_key_has_a_help_line_in_a_section()
{
    let listed: Vec<Action> = keymap::SECTIONS.iter().flat_map(|section| section.actions).copied().collect();
    let bound = bound_actions();
    assert!(bound.len() > 20, "the probe found the bindings: {bound:?}");
    for (key, action) in bound {
        // The first-release pane numbers share the `1-7` line, the extra panes `8/9/0`.
        let action = match action {
            Action::Focus(id) if id.is_extra() => Action::Focus(PaneId::Registers),
            Action::Focus(_) => Action::Focus(PaneId::Source),
            other => other,
        };
        assert!(
            listed.contains(&action),
            "{key:?} binds {action:?}, which no help section lists"
        );
    }
    // And no section lists an action twice.
    for (index, action) in listed.iter().enumerate() {
        assert!(!listed[index + 1..].contains(action), "{action:?} is listed twice");
    }
}

#[test]
fn the_overlay_shows_every_global_key_and_the_focused_panes_keys_first()
{
    for pane in PaneId::ALL {
        let mut state = stopped();
        state.update(key(KeyCode::Char(char::from(b'0' + pane.number()))));
        state.update(key(KeyCode::Char('?')));
        let overlay = state.help.as_ref().expect("? opens the overlay");
        assert_eq!(overlay.pane, pane);
        let content = state.help_content();
        let entries = content.entries();
        let pane_help = state.panes.get(pane).help();
        assert_eq!(&entries[..pane_help.len()], pane_help, "{pane:?}'s keys come first");
        let screen = overlay_pages(&mut state, 200, 50);
        for Help { keys, action } in entries {
            assert!(screen.contains(keys), "{pane:?}: {keys:?} missing:\n{screen}");
            assert!(screen.contains(action), "{pane:?}: {action:?} missing:\n{screen}");
        }
        assert!(screen.contains(SHIFT_DRAG), "the mouse is on by default");
    }
}

#[test]
fn the_shift_drag_note_shows_only_while_the_mouse_is_on()
{
    let mut state = stopped().with_mouse(false);
    state.update(key(KeyCode::Char('?')));
    assert!(!overlay_pages(&mut state, 200, 50).contains(SHIFT_DRAG));
}

#[test]
fn esc_question_mark_and_q_close_the_overlay_and_other_keys_do_not_reach_the_panes()
{
    for close in [KeyCode::Esc, KeyCode::Char('?'), KeyCode::Char('q')] {
        let mut state = stopped();
        state.update(key(KeyCode::Char('?')));
        assert!(state.take_flow().redraw);
        // A pane number, a frame key and `b` do nothing while the overlay is open.
        assert_eq!(state.update(key(KeyCode::Char('3'))), []);
        assert_eq!(state.update(key(KeyCode::Char('u'))), []);
        assert_eq!(state.update(key(KeyCode::Char('b'))), []);
        assert_eq!(state.focus, PaneId::Source);
        let cmds = state.update(key(close));
        assert_eq!(cmds, [], "{close:?} closes the overlay and never quits");
        assert!(state.help.is_none(), "{close:?}");
        assert!(!state.take_flow().quit);
    }
}

#[test]
fn ctrl_l_and_ctrl_c_still_act_while_the_overlay_is_open()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('?')));
    state.take_flow();
    state.update(key_with(KeyCode::Char('l'), KeyModifiers::CONTROL));
    assert!(state.take_flow().clear);
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(
        state.message.as_ref().map(|m| m.text.as_str()),
        Some(crate::tui::state::QUIT_HINT)
    );
    assert!(state.help.is_some());
}

// ---- T2: the overlay at every size ----

#[test]
fn the_overlay_fits_60x16_by_scrolling()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('?')));
    state.resized(Size::new(60, 16));
    let first = text(&render(&state, 60, 16));
    assert!(first.contains("Keys"), "{first}");
    assert!(first.contains('↓'), "more below is marked:\n{first}");
    assert!(!first.contains(SHIFT_DRAG), "the note is below the first page:\n{first}");
    // The wheel and the keys scroll it to the end; everything is reachable.
    state.update(wheel(true, Position::new(30, 8)));
    assert_eq!(state.help.as_ref().map(HelpOverlay::scroll), Some(3));
    state.update(key(KeyCode::Char('G')));
    let last = text(&render(&state, 60, 16));
    assert!(last.contains(SHIFT_DRAG), "{last}");
    assert!(last.contains('↑'), "{last}");
    state.update(key(KeyCode::Char('g')));
    let screens = overlay_pages(&mut state, 60, 16);
    for Help { keys, action } in state.help_content().entries() {
        assert!(screens.contains(keys) && screens.contains(action), "{keys} {action}");
    }
    // Nothing is drawn past the screen's right edge or over the status, message and hints lines.
    let buffer = render(&state, 60, 16);
    let rows = text(&buffer);
    let rows: Vec<&str> = rows.lines().collect();
    assert!(!rows[0].contains("Keys") && !rows[14].contains('┃') && !rows[15].contains('┃'));
}

#[test]
fn snapshot_help_overlay()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('?')));
    snapshot_sizes!("help", &mut state);
}

// ---- T1: the hints line ----

fn hints(state: &AppState, width: u16) -> String
{
    let screen = text(&render(state, width, 24));
    screen.lines().last().unwrap_or_default().to_owned()
}

#[test]
fn the_hints_line_follows_the_run_state()
{
    let mut state = stopped();
    let stop = hints(&state, 200);
    assert!(
        stop.contains("? help") && stop.contains("q quit") && stop.contains("u caller"),
        "{stop}"
    );
    assert!(!stop.contains("Ctrl-C"), "{stop}");
    assert!(
        stop.starts_with(" c/F5 continue  n/F10 next"),
        "the run keys lead at a stop: {stop}"
    );

    state.update(Msg::Engine(Update::Running { thread: None }));
    let running = hints(&state, 200);
    assert!(running.starts_with(" Ctrl-C/F6 interrupt"), "{running}");
    assert!(!running.contains("continue"), "no resume while running: {running}");
    assert!(!running.contains("u caller"), "no frame to move while running: {running}");

    state.update(key(KeyCode::Char('?')));
    let overlay = hints(&state, 200);
    assert!(overlay.contains("Esc back out") && overlay.contains("↑↓ scroll"), "{overlay}");
}

#[test]
fn a_narrow_hints_line_keeps_help_and_quit()
{
    let state = stopped();
    let wide = hints(&state, 200);
    for width in [60, 80, 120] {
        let line = hints(&state, width);
        assert!(line.contains("? help") && line.contains("q quit"), "{width}: {line}");
        assert!(line.chars().count() <= usize::from(width), "{width}: {line}");
        assert!(!line.ends_with("…") && !line.ends_with('-'), "no hint is cut in half: {line}");
    }
    assert!(hints(&state, 60).len() < wide.len());
    for (width, _) in SIZES {
        assert!(hints(&state, width).contains("? help"));
    }
}

#[test]
fn a_global_key_a_pane_also_lists_shows_once_in_the_hints_line()
{
    let line = hints(&stopped(), 200);
    assert_eq!(line.matches("b/F9").count(), 1, "{line}");
}

#[test]
fn question_mark_types_into_an_open_command_line_instead_of_opening_help()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char(':')));
    state.update(key(KeyCode::Char('?')));
    assert!(state.help.is_none());
    assert_eq!(
        state.command_line.as_ref().map(crate::tui::cmdline::CommandLine::text),
        Some("?")
    );
}

/// `docs/guide/tui.mdx` names every key and `:` command the help overlay lists, so the user
/// guide cannot fall behind the bindings. The overlay writes `S-` for `Shift-` and joins
/// alternates with `/`; the guide writes each alternate in its own code span.
#[test]
fn the_user_guide_names_every_key_and_command_in_the_help_overlay()
{
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide/tui.mdx");
    let guide = std::fs::read_to_string(&path)
        .expect("read docs/guide/tui.mdx")
        .replace("\\|", "|");
    let mut keys: Vec<&str> = keymap::SECTIONS
        .iter()
        .flat_map(|section| section.actions.iter().map(|&action| keymap::help(action).keys))
        .collect();
    for pane in PaneId::ALL {
        let state = stopped();
        keys.extend(state.panes.get(pane).help().iter().map(|help| help.keys));
    }
    for keys in keys {
        for key in keys.split('/').filter(|key| !key.is_empty()) {
            let key = key
                .strip_prefix("S-")
                .map_or_else(|| key.to_owned(), |rest| format!("Shift-{rest}"));
            assert!(
                guide.contains(&format!("`{key}`")),
                "docs/guide/tui.mdx does not name the key `{key}`"
            );
        }
    }
    for Help { keys, .. } in commands::OVERLAY {
        assert!(
            guide.contains(&format!("`{keys}`")),
            "docs/guide/tui.mdx does not name `{keys}`"
        );
    }
}
