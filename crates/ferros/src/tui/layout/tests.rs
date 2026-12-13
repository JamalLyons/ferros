//! T1 layout-state tests and T2 snapshots of the empty layout in every size class.

use crossterm::event::{Event, KeyCode, KeyModifiers};
use ratatui::layout::{Rect, Size};

use super::*;
use crate::tui::glyphs::UNICODE;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::state::{AppState, QUIT_HINT};
use crate::tui::test_util::{
    MAIN_THREAD, WORKER_THREAD, assert_monochrome_carries, breakpoint_stop, cells_with, find, key, key_with, render,
    snapshot_sizes, text,
};

fn resize(width: u16, height: u16) -> Msg
{
    Msg::Input(Event::Resize(width, height))
}

fn sized(width: u16, height: u16) -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(resize(width, height));
    state.take_flow();
    state
}

// ---- T1: size classes ----

#[test]
fn each_size_class_starts_at_its_documented_minimum()
{
    let cases = [
        ((59, 40), SizeClass::TooSmall),
        ((200, 15), SizeClass::TooSmall),
        ((60, 16), SizeClass::Narrow),
        ((79, 50), SizeClass::Narrow),
        ((80, 23), SizeClass::Narrow),
        ((80, 24), SizeClass::Compact),
        ((99, 60), SizeClass::Compact),
        ((100, 30), SizeClass::Medium),
        ((159, 60), SizeClass::Medium),
        ((200, 39), SizeClass::Medium),
        ((160, 40), SizeClass::Wide),
        ((200, 50), SizeClass::Wide),
    ];
    for ((width, height), class) in cases {
        assert_eq!(SizeClass::of(Size::new(width, height)), class, "{width}x{height}");
    }
}

#[test]
fn every_class_but_too_small_holds_each_pane_in_exactly_one_slot_inside_the_body()
{
    let body = Rect::new(0, 1, 200, 47);
    for class in [SizeClass::Narrow, SizeClass::Compact, SizeClass::Medium, SizeClass::Wide] {
        let mut seen: Vec<PaneId> = class.groups().iter().flat_map(|group| group.iter().copied()).collect();
        seen.sort();
        assert_eq!(seen, PaneId::ALL, "{class:?}");
        let areas = class.areas(body);
        assert_eq!(areas.len(), class.groups().len(), "{class:?}");
        for (i, a) in areas.iter().enumerate() {
            assert_eq!(a.intersection(body), *a, "{class:?} slot {i} inside the body");
            for b in &areas[i + 1..] {
                assert!(!a.intersects(*b), "{class:?}: {a:?} overlaps {b:?}");
            }
        }
    }
    assert_eq!(SizeClass::TooSmall.groups(), [] as [&[PaneId]; 0]);
}

#[test]
fn layout_takes_auto_and_the_four_classes_and_a_fixed_class_still_needs_the_minimum()
{
    assert_eq!(LayoutChoice::parse("auto"), Some(LayoutChoice::Auto));
    assert_eq!(LayoutChoice::parse(" wide"), Some(LayoutChoice::Fixed(SizeClass::Wide)));
    assert_eq!(LayoutChoice::parse("medium"), Some(LayoutChoice::Fixed(SizeClass::Medium)));
    assert_eq!(LayoutChoice::parse("compact"), Some(LayoutChoice::Fixed(SizeClass::Compact)));
    assert_eq!(LayoutChoice::parse("narrow"), Some(LayoutChoice::Fixed(SizeClass::Narrow)));
    assert_eq!(LayoutChoice::parse("tiny"), None);
    assert!(LayoutChoice::WORDS.contains("narrow"));

    let mut state = sized(200, 50);
    state.set_layout(LayoutChoice::Fixed(SizeClass::Narrow));
    assert_eq!(state.layout.class(), SizeClass::Narrow);
    assert!(state.take_flow().redraw);
    state.update(resize(50, 10));
    assert_eq!(state.layout.class(), SizeClass::TooSmall, "a fixed class needs the minimum");
    state.update(resize(80, 24));
    assert_eq!(state.layout.class(), SizeClass::Narrow);
    state.set_layout(LayoutChoice::Auto);
    assert_eq!(state.layout.class(), SizeClass::Compact);
}

// ---- T1: resize, zoom, marks ----

#[test]
fn a_resize_from_wide_to_narrow_and_back_keeps_focus_selection_and_each_groups_tab()
{
    let mut state = sized(200, 50);
    state.update(Msg::Engine(breakpoint_stop(1, WORKER_THREAD)));
    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    // Threads, then Output: the compact group would show Output, the medium groups Threads
    // and Output.
    state.update(key(KeyCode::Char('4')));
    state.update(key(KeyCode::Char('6')));
    state.take_flow();

    state.update(resize(70, 20));
    assert!(state.take_flow().redraw);
    assert_eq!(state.layout.class(), SizeClass::Narrow);
    assert_eq!(state.focus, PaneId::Output);
    assert!(find(&render(&state, 70, 20), "[6 Out]").is_some());

    state.update(resize(200, 50));
    assert_eq!(state.layout.class(), SizeClass::Wide);
    assert_eq!(state.focus, PaneId::Output);
    assert_eq!(state.model.selected_thread, Some(WORKER_THREAD));
    assert_eq!(state.model.selected_frame, 1);

    // Medium: the Stack/Threads group still shows Threads, the last of its members focused.
    state.update(resize(120, 34));
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("[4 Threads]"), "{screen}");
    assert!(screen.contains("[6 Output]"), "{screen}");
}

#[test]
fn z_zooms_the_focused_pane_and_esc_restores_the_previous_layout()
{
    let mut state = sized(80, 24);
    state.update(key(KeyCode::Char('5')));
    state.update(Msg::Engine(Update::Failed("kept".to_owned())));
    let before = text(&render(&state, 80, 24));

    state.update(key(KeyCode::Char('z')));
    assert!(state.layout.zoomed);
    let zoomed = render(&state, 80, 24);
    assert_eq!(cells_with(&zoomed, UNICODE.focused_border.top_left).len(), 1);
    assert_eq!(
        cells_with(&zoomed, UNICODE.border.top_left).len(),
        0,
        "one pane fills the body"
    );
    assert!(text(&zoomed).contains("[5 Breakpoints] zoomed"));

    state.update(key(KeyCode::Esc));
    assert!(!state.layout.zoomed);
    assert_eq!(state.focus, PaneId::Breakpoints);
    assert_eq!(
        text(&render(&state, 80, 24)),
        before,
        "Esc leaves zoom before clearing the message"
    );
    state.update(key(KeyCode::Esc));
    assert_eq!(state.message, None);

    state.update(key(KeyCode::Char('z')));
    state.update(key(KeyCode::Char('z')));
    assert!(!state.layout.zoomed, "z again restores too");
}

#[test]
fn a_stop_marks_the_tabs_of_hidden_panes_until_they_are_shown()
{
    let mut state = sized(80, 24);
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    // Compact: Source, Variables and the group's Stack are shown; Threads and Breakpoints
    // are hidden behind Stack. Output and Console did not change.
    for (id, marked) in [
        (PaneId::Source, false),
        (PaneId::Variables, false),
        (PaneId::Stack, false),
        (PaneId::Threads, true),
        (PaneId::Breakpoints, true),
        (PaneId::Output, false),
        (PaneId::Console, false),
    ] {
        assert_eq!(state.layout.is_marked(id), marked, "{id:?}");
    }
    let screen = text(&render(&state, 80, 24));
    assert!(screen.contains("[3 Stack] 4 Thr• 5 Bp• 6 Out 7 Con"), "{screen}");

    state.update(key(KeyCode::Char('4')));
    assert!(!state.layout.is_marked(PaneId::Threads), "shown: the mark goes");
    assert!(state.layout.is_marked(PaneId::Breakpoints));

    // Zoomed, every other pane is hidden; a resize that shows a pane clears it too.
    state.update(key(KeyCode::Char('z')));
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert!(state.layout.is_marked(PaneId::Source));
    state.update(key(KeyCode::Esc));
    assert!(!state.layout.is_marked(PaneId::Source));
    state.update(resize(200, 50));
    assert!(PaneId::ALL.into_iter().all(|id| !state.layout.is_marked(id)));
}

#[test]
fn the_too_small_screen_takes_only_q_ctrl_c_ctrl_l_and_ctrl_z()
{
    let mut state = sized(59, 16);
    assert_eq!(state.layout.class(), SizeClass::TooSmall);
    for code in [KeyCode::Tab, KeyCode::Char('3'), KeyCode::Char('z'), KeyCode::Esc] {
        assert_eq!(state.update(key(code)), []);
    }
    assert_eq!(state.focus, PaneId::Source);
    assert!(!state.layout.zoomed);

    let buffer = render(&state, 59, 16);
    let at = find(&buffer, "terminal too small (60×16 needed)").expect("the notice");
    assert!((6..=7).contains(&at.y), "centered vertically: row {}", at.y);
    assert!(text(&buffer).contains("this one is 59×16"));

    // At a stop, Ctrl-C shows how to quit.
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(state.message.as_ref().map(|m| m.text.as_str()), Some(QUIT_HINT));
    let screen = text(&render(&state, 59, 16));
    assert!(
        screen.contains(QUIT_HINT),
        "Ctrl-C's hint is drawn under the notice\n{screen}"
    );
    state.update(key_with(KeyCode::Char('l'), KeyModifiers::CONTROL));
    assert!(state.take_flow().clear);
    // `q` asks before killing the launched program; the prompt shows under the notice.
    assert_eq!(state.update(key(KeyCode::Char('q'))), []);
    let screen = text(&render(&state, 59, 16));
    assert!(screen.contains("y quits"), "the kill prompt is drawn\n{screen}");
    assert_eq!(state.update(key(KeyCode::Char('y'))), vec![Cmd::Quit]);
    assert!(state.take_flow().quit);
}

#[test]
fn a_narrow_strip_shortens_every_tab_as_the_mockup_does()
{
    let state = sized(60, 16);
    let screen = text(&render(&state, 60, 16));
    assert!(screen.contains("[1 Src] 2 Var 3 Stk 4 Thr 5 Bp 6 Out 7 Con"), "{screen}");
}

#[test]
fn a_read_of_another_frame_marks_hidden_source_and_stack()
{
    let mut state = sized(60, 16);
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.update(key(KeyCode::Char('3')));
    state.update(key(KeyCode::Char('2')));
    assert!(!state.layout.is_marked(PaneId::Stack));

    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 0,
        nodes: Vec::new(),
    }));
    assert!(!state.layout.is_marked(PaneId::Stack), "the same frame moves nothing");

    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    assert!(state.layout.is_marked(PaneId::Source));
    assert!(state.layout.is_marked(PaneId::Stack));
}

#[test]
fn the_ascii_zoom_title_is_ascii()
{
    let mut state = sized(80, 24);
    state.glyphs = &crate::tui::glyphs::ASCII;
    state.update(key(KeyCode::Char('z')));
    let screen = text(&render(&state, 80, 24));
    assert!(screen.contains("zoomed - z restores"), "{screen}");
    assert!(screen.is_ascii(), "{screen}");
}

// ---- T2: snapshots ----

#[test]
fn snapshot_layout_empty()
{
    for (width, height) in crate::tui::test_util::SIZES {
        let mut state = sized(width, height);
        let screen = text(&render(&state, width, height));
        insta::assert_snapshot!(format!("empty@{width}x{height}"), screen);
        assert_monochrome_carries(&mut state);
    }
}

#[test]
fn snapshot_layout_zoomed_and_too_small()
{
    let mut state = AppState::new("launched process 4242");
    state.update(key(KeyCode::Char('2')));
    state.update(key(KeyCode::Char('z')));
    snapshot_sizes!("zoomed", &mut state);
    let mut small = sized(59, 15);
    insta::assert_snapshot!("too_small@59x15", text(&render(&small, 59, 15)));
    assert_monochrome_carries(&mut small);
}

// ---- T1: extra panes ----

/// A state at `width`×`height` with Registers, Memory and Images opened (`8`, `9`, `0`)
/// and focus back on Source.
fn with_extras(width: u16, height: u16) -> AppState
{
    let mut state = sized(width, height);
    for digit in ['8', '9', '0', '1'] {
        state.update(key(KeyCode::Char(digit)));
    }
    state.take_flow();
    state
}

#[test]
fn an_extra_pane_joins_its_group_the_first_time_it_is_focused_and_stays()
{
    for (width, height) in crate::tui::test_util::SIZES {
        let mut state = sized(width, height);
        let before = text(&render(&state, width, height));
        for id in [PaneId::Registers, PaneId::Memory, PaneId::Images] {
            assert!(!state.layout.is_open(id), "{id:?} starts out of the layout");
            assert!(!before.contains(id.title()), "{width}x{height}: no {id:?} tab\n{before}");
        }

        state.update(key(KeyCode::Char('8')));
        assert_eq!(state.focus, PaneId::Registers);
        assert!(state.layout.is_open(PaneId::Registers));
        assert!(!state.layout.is_open(PaneId::Memory));
        let screen = text(&render(&state, width, height));
        assert!(screen.contains("[8 Reg"), "{width}x{height}: the focused tab\n{screen}");

        // Focus elsewhere: the tab stays, behind its group's other member.
        state.update(key(KeyCode::Char('3')));
        let screen = text(&render(&state, width, height));
        assert!(screen.contains("8 Reg"), "{width}x{height}: the tab stays\n{screen}");
    }
}

#[test]
fn tab_skips_the_extra_panes_until_they_are_opened()
{
    let mut state = sized(200, 50);
    state.update(key(KeyCode::Char('7')));
    state.update(key(KeyCode::Tab));
    assert_eq!(state.focus, PaneId::Source, "Console wraps to Source");
    state.update(key_with(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.focus, PaneId::Console, "Source wraps back to Console");

    state.update(key(KeyCode::Char('9')));
    state.update(key(KeyCode::Char('7')));
    state.update(key(KeyCode::Tab));
    assert_eq!(state.focus, PaneId::Memory, "Registers is still not opened");
    state.update(key(KeyCode::Tab));
    assert_eq!(state.focus, PaneId::Source);
    state.update(key_with(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.focus, PaneId::Memory);
}

#[test]
fn a_change_marks_an_opened_extra_tab_but_not_one_never_opened()
{
    let mut state = sized(80, 24);
    // Images, then Stack: the compact group shows Stack and hides Images.
    for digit in ['0', '3', '1'] {
        state.update(key(KeyCode::Char(digit)));
    }
    let mut layout = state.layout.clone();
    assert!(layout.changed(&PaneId::ALL, PaneId::Source));
    assert!(layout.is_marked(PaneId::Images), "opened and hidden");
    assert!(!layout.is_marked(PaneId::Registers), "never opened: no tab to mark");
    assert!(!layout.is_marked(PaneId::Memory));
}

#[test]
fn each_class_puts_the_extra_panes_in_their_documented_groups()
{
    use PaneId::{Breakpoints, Console, Images, Memory, Output, Registers, Source, Stack, Threads, Variables};
    let state = with_extras(200, 50);
    let body = Rect::new(0, 1, 200, 47);
    let groups = |class| -> Vec<Vec<PaneId>> {
        state
            .layout
            .slots(class, body, PaneId::Source)
            .into_iter()
            .map(|slot| slot.panes)
            .collect()
    };
    assert_eq!(
        groups(SizeClass::Wide),
        [
            vec![Source],
            vec![Variables],
            vec![Stack, Registers],
            vec![Threads, Images],
            vec![Breakpoints],
            vec![Output, Memory],
            vec![Console],
        ]
    );
    assert_eq!(
        groups(SizeClass::Medium),
        [
            vec![Source],
            vec![Variables],
            vec![Stack, Threads, Registers],
            vec![Breakpoints, Output, Console, Memory, Images],
        ]
    );
    assert_eq!(
        groups(SizeClass::Compact),
        [
            vec![Source],
            vec![Variables],
            vec![Stack, Threads, Breakpoints, Output, Console, Registers, Memory, Images],
        ]
    );
    assert_eq!(groups(SizeClass::Narrow), [PaneId::ALL.to_vec()]);
    // Without the extras, every slot is the first-release one.
    let first = sized(200, 50);
    let slots = first.layout.slots(SizeClass::Wide, body, PaneId::Source);
    assert!(slots.iter().all(|slot| slot.panes.len() == 1), "{slots:?}");
}

#[test]
fn snapshot_layout_extra_tabs()
{
    for (width, height) in crate::tui::test_util::SIZES {
        let mut state = with_extras(width, height);
        let screen = text(&render(&state, width, height));
        insta::assert_snapshot!(format!("extra_tabs@{width}x{height}"), screen);
        assert_monochrome_carries(&mut state);
    }
}
