//! T1 tests of the picker's matching and keys, through [`AppState`] for `o` and `Enter`,
//! and a T2 snapshot of the overlay.

use crossterm::event::{KeyCode, KeyModifiers};
use ferros_controller::FrameOrigin;

use super::*;
use crate::tui::msg::{Cmd, Listing, Msg, Update};
use crate::tui::pane::PaneId;
use crate::tui::state::{AppState, RunState};
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, key, key_with, snapshot_sizes};

fn function(name: &str, file: &str, line: u32, origin: FrameOrigin) -> Entry
{
    Entry::new(
        Kind::Function,
        name.to_owned(),
        format!("{file}:{line}"),
        file.to_owned(),
        line,
        origin,
    )
}

fn file(path: &str, origin: FrameOrigin) -> Entry
{
    Entry::new(Kind::File, path.to_owned(), String::new(), path.to_owned(), 1, origin)
}

fn entries() -> Vec<Entry>
{
    vec![
        file("src/main.rs", FrameOrigin::User),
        file("std/io/mod.rs", FrameOrigin::Std),
        function("core::fmt::write", "core/fmt/mod.rs", 1200, FrameOrigin::Std),
        function("dx_demo::level_c", "src/main.rs", 24, FrameOrigin::User),
        function("dx_demo::level_b", "src/main.rs", 31, FrameOrigin::User),
        function("dx_demo::main", "src/main.rs", 80, FrameOrigin::User),
        function("<dx_demo::Counter>::bump", "src/main.rs", 50, FrameOrigin::User),
        function("dx_demo::identity::<u64>", "src/main.rs", 60, FrameOrigin::User),
        function("dx_demo::helper_level_c_twin", "src/main.rs", 70, FrameOrigin::User),
    ]
}

fn picker() -> Picker
{
    let mut picker = Picker::default();
    picker.open_loading();
    picker.loaded(1, entries(), 9);
    picker
}

fn typed(picker: &mut Picker, text: &str)
{
    for c in text.chars() {
        assert_eq!(
            picker.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
            PickerKey::Changed
        );
    }
}

fn names(picker: &Picker) -> Vec<&str>
{
    picker.matches().map(|entry| entry.name.as_str()).collect()
}

#[test]
fn the_last_segment_is_the_name_without_its_path_or_generic_arguments()
{
    assert_eq!(last_segment(b"dx_demo::level_c"), b"level_c");
    assert_eq!(last_segment(b"<dx_demo::counter>::bump"), b"bump");
    assert_eq!(last_segment(b"dx_demo::identity::<u64>"), b"identity");
    assert_eq!(last_segment(b"src/main.rs"), b"main.rs");
    assert_eq!(last_segment(b"main"), b"main");
}

#[test]
fn a_name_matches_whole_at_its_end_then_at_a_segment_then_anywhere_then_spread_out()
{
    let exact = score(b"dx_demo::level_c", b"level_c").unwrap();
    let segment = score(b"dx_demo::level_c_twin", b"level_c").unwrap();
    let inside = score(b"dx_demo::xlevel_cx", b"level_c").unwrap();
    let spread = score(b"dx_demo::leave_lc", b"level_c");
    assert!(exact > segment && segment > inside, "{exact} {segment} {inside}");
    assert_eq!(spread, None, "the query's characters must all be there, in order");
    let spread = score(b"dx_demo::lev_el_c", b"levelc").unwrap();
    assert!(spread < inside);
    assert_eq!(score(b"main", b"mainx"), None);
    assert_eq!(score(b"anything", b""), Some(0));
}

#[test]
fn an_empty_query_lists_files_then_functions_in_order()
{
    let picker = picker();
    assert_eq!(picker.matches().len(), 9);
    assert_eq!(names(&picker)[..2], ["src/main.rs", "std/io/mod.rs"]);
}

#[test]
fn typing_filters_and_puts_the_exact_function_first()
{
    let mut picker = picker();
    typed(&mut picker, "level_c");
    assert_eq!(names(&picker), ["dx_demo::level_c", "dx_demo::helper_level_c_twin"]);
    assert_eq!(picker.selected().map(|entry| entry.line), Some(24));

    // Case is ignored, and generic arguments and `<Type>::` do not hide the name.
    picker.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    typed(&mut picker, "BUMP");
    assert_eq!(names(&picker), ["<dx_demo::Counter>::bump"]);
    picker.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    typed(&mut picker, "identity");
    assert_eq!(names(&picker)[0], "dx_demo::identity::<u64>");
}

#[test]
fn the_programs_own_code_wins_a_tie()
{
    let mut picker = Picker::default();
    picker.open();
    picker.loaded(
        1,
        vec![
            function("std::fmt::write", "std/fmt/mod.rs", 1, FrameOrigin::Std),
            function("app::fmt::write", "src/fmt.rs", 2, FrameOrigin::User),
        ],
        2,
    );
    typed(&mut picker, "write");
    assert_eq!(names(&picker), ["app::fmt::write", "std::fmt::write"]);
}

#[test]
fn backspace_widens_and_a_longer_query_narrows()
{
    let mut picker = picker();
    typed(&mut picker, "level_cz");
    assert_eq!(picker.matches().len(), 0);
    assert_eq!(
        picker.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        PickerKey::Ignored
    );
    assert_eq!(
        picker.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
        PickerKey::Changed
    );
    assert_eq!(picker.query(), "level_c");
    assert_eq!(picker.matches().len(), 2);
    typed(&mut picker, "_t");
    assert_eq!(names(&picker), ["dx_demo::helper_level_c_twin"]);
}

#[test]
fn arrows_move_the_selection_and_enter_shows_it()
{
    let mut picker = picker();
    typed(&mut picker, "level");
    assert_eq!(
        picker.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        PickerKey::Changed
    );
    let second = picker.selected().cloned().unwrap();
    assert_eq!(
        picker.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        PickerKey::Show(second.file.clone(), second.line)
    );
    picker.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    picker.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(picker.selected().map(|entry| entry.name.as_str()), Some(names(&picker)[0]));
    picker.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(
        picker.selected().map(|entry| entry.name.as_str()),
        names(&picker).last().copied()
    );
    assert_eq!(picker.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)), PickerKey::Close);
}

#[test]
fn matches_past_the_first_sorted_rows_are_in_order_once_the_selection_nears_them()
{
    let count = SORTED_FIRST + 500;
    let mut picker = Picker::default();
    picker.open();
    // Every name matches `x` at a segment start equally; the later in the list, the longer.
    let entries = (0..count)
        .map(|n| function(&format!("a::x{}", "y".repeat(n / 100)), "src/a.rs", 1, FrameOrigin::User))
        .collect();
    picker.loaded(1, entries, count);
    typed(&mut picker, "x");
    assert_eq!(picker.selected().map(|entry| entry.name.as_str()), Some("a::x"));
    picker.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let lengths: Vec<usize> = picker.matches().map(|entry| entry.name.len()).collect();
    assert!(lengths.is_sorted(), "every match is in order after End");
    assert_eq!(picker.selected().map(|entry| entry.name.len()), lengths.last().copied());
}

#[test]
fn letters_that_are_global_keys_type_into_the_query()
{
    let mut picker = picker();
    typed(&mut picker, "qcnbo");
    assert_eq!(picker.query(), "qcnbo");
}

// ---- Through the state: `o` at a stop, Enter, `b` ----

fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

#[test]
fn o_at_a_stop_reads_the_list_once_and_enter_shows_the_function_for_b()
{
    let mut state = stopped();
    assert_eq!(state.update(key(KeyCode::Char('o'))), [Cmd::Listing]);
    assert!(state.picker.is_open() && state.picker.is_loading());
    // Typed while the list is read: the query applies when it arrives.
    for c in "level_c".chars() {
        assert_eq!(state.update(key(KeyCode::Char(c))), []);
    }
    state.update(Msg::Engine(Update::Listing {
        stop_generation: 1,
        listing: Ok(Listing::default()),
    }));
    state.picker.loaded(1, entries(), 9);
    assert_eq!(state.picker.selected().map(|entry| entry.line), Some(24));

    state.update(key(KeyCode::Enter));
    assert!(!state.picker.is_open());
    assert_eq!(state.focus, PaneId::Source);
    assert_eq!(
        state.update(key(KeyCode::Char('b'))),
        [Cmd::ToggleBreakpoint {
            file: "src/main.rs".into(),
            line: 24
        }],
        "b puts the breakpoint on the function's line"
    );

    // Opened again at the same stop: no second read.
    assert_eq!(state.update(key(KeyCode::Char('o'))), []);
    assert!(state.picker.is_open());
    assert_eq!(state.picker.query(), "", "it opens with an empty query");
    state.update(key(KeyCode::Esc));
    assert!(!state.picker.is_open());
}

#[test]
fn o_while_running_opens_the_last_list_and_before_any_stop_says_why_not()
{
    let mut state = AppState::new("launched process 4242");
    assert_eq!(state.update(key(KeyCode::Char('o'))), []);
    assert!(!state.picker.is_open());
    assert_eq!(state.message.as_ref().map(|message| message.text.as_str()), Some(NOT_STOPPED));

    let mut state = stopped();
    state.picker.loaded(1, entries(), 9);
    state.update(Msg::Engine(Update::Running { thread: None }));
    assert_eq!(state.model.run, RunState::Running);
    assert_eq!(state.update(key(KeyCode::Char('o'))), []);
    assert!(state.picker.is_open(), "the list the last stop read");
    // Ctrl-C still interrupts while the picker takes text.
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(state.take_flow().interrupt);
    assert!(state.picker.is_open());
}

#[test]
fn a_failed_read_closes_the_waiting_picker_and_says_why()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('o')));
    state.update(Msg::Engine(Update::Listing {
        stop_generation: 1,
        listing: Err("no debug info".to_owned()),
    }));
    assert!(!state.picker.is_open());
    assert_eq!(
        state.message.as_ref().map(|message| message.text.as_str()),
        Some("error: cannot list files and functions: no debug info")
    );
}

#[test]
fn render_picker()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('o')));
    state.picker.loaded(1, entries(), 12);
    for c in "lev".chars() {
        state.update(key(KeyCode::Char(c)));
    }
    snapshot_sizes!("picker", &mut state);
}
