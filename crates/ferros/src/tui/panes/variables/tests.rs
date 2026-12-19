//! T1, T2 and T3 tests of the Variables pane.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use ferros_controller::{LaunchSpec, ValueNode};

use super::*;
use crate::tui::driver::Driver;
use crate::tui::msg::Msg;
use crate::tui::perf_tests::{EXPAND_BUDGET, assert_within};
use crate::tui::state::AppState;
use crate::tui::test_util::{
    MAIN_THREAD, VALUES_THREAD, assert_style, breakpoint_stop, find, key, leaf, render, snapshot_sizes, text, value_nodes,
    values_session,
};
use crate::tui::tree::PAGE;

/// A breakpoint stop of generation `generation` whose frame holds `nodes`.
fn stop_with(generation: u64, nodes: Vec<ValueNode>) -> Msg
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(generation, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.nodes = nodes;
    Msg::Engine(Update::Stopped(snapshot))
}

fn children(generation: u64, path: &str, start: usize, nodes: Vec<ValueNode>) -> Msg
{
    Msg::Engine(Update::Children {
        stop_generation: generation,
        path: path.to_owned(),
        start,
        nodes,
    })
}

fn expand(path: &str, start: usize) -> Cmd
{
    Cmd::Expand {
        path: path.to_owned(),
        start,
        count: PAGE,
    }
}

fn point_fields(x: &str, y: &str) -> Vec<ValueNode>
{
    vec![leaf("x", "u8", x), leaf("y", "u8", y)]
}

/// Stopped in generation 1 over `point` and `items`, Variables focused.
fn focused() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    assert_eq!(state.update(stop_with(1, value_nodes())), []);
    state.update(key(KeyCode::Char('2')));
    state.take_flow();
    state
}

/// Whether a row of `screen` shows `name` then `value`, apart only by spaces.
fn has_row(screen: &str, name: &str, value: &str) -> bool
{
    screen.lines().any(|line| {
        line.split(['┃', '│'])
            .any(|cell| cell.split_whitespace().collect::<Vec<_>>() == [name, value])
    })
}

/// The text of the Variables pane at 80×24 (the compact class's bottom-left slot).
fn screen(state: &AppState) -> String
{
    text(&render(state, 80, 24))
}

#[test]
fn right_opens_a_struct_and_its_page_shows_its_fields()
{
    let mut state = focused();
    assert_eq!(state.update(key(KeyCode::Right)), [expand("point", 0)]);
    assert!(screen(&state).contains("[0] … loading"), "{}", screen(&state));
    assert_eq!(
        crate::tui::test_util::without_disassembly(state.update(children(1, "point", 0, point_fields("3", "4")))),
        []
    );
    let shown = screen(&state);
    assert!(shown.contains("▾ point"), "{shown}");
    assert!(has_row(&shown, "x", "3"), "{shown}");
    assert!(has_row(&shown, "y", "4"), "{shown}");
}

/// Stepping through a loop with a struct open keeps it open: the next stop asks for the
/// same path again and shows the new values.
#[test]
fn a_step_keeps_an_open_struct_open_and_reads_it_again()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('l')));
    state.update(children(1, "point", 0, point_fields("3", "4")));

    for (generation, x) in [(2, "5"), (3, "6")] {
        let cmds = crate::tui::test_util::without_disassembly(state.update(stop_with(generation, value_nodes())));
        assert_eq!(cmds, [expand("point", 0)], "stop {generation} re-reads the open path");
        state.update(children(generation, "point", 0, point_fields(x, "4")));
        let shown = screen(&state);
        assert!(shown.contains("▾ point"), "{shown}");
        assert!(has_row(&shown, "x", x), "{shown}");
    }
}

#[test]
fn a_page_of_an_earlier_stop_is_dropped()
{
    let mut state = focused();
    state.update(key(KeyCode::Right));
    state.update(stop_with(2, value_nodes()));
    state.take_flow();
    state.update(children(1, "point", 0, point_fields("3", "4")));
    assert!(!state.take_flow().redraw, "nothing changed");
    assert!(!has_row(&screen(&state), "x", "3"), "{}", screen(&state));
}

#[test]
fn left_closes_a_node_or_moves_to_its_parent_and_enter_toggles()
{
    let mut state = focused();
    state.update(key(KeyCode::Right));
    state.update(children(1, "point", 0, point_fields("3", "4")));
    state.update(key(KeyCode::Right));
    assert!(
        find(&render(&state, 80, 24), "u8").is_some(),
        "the detail line shows x's type"
    );
    state.update(key(KeyCode::Left));
    let shown = screen(&state);
    assert!(shown.contains("▾ point"), "left on a leaf moves to its parent\n{shown}");
    state.update(key(KeyCode::Char('h')));
    assert!(screen(&state).contains("▸ point"), "{}", screen(&state));
    assert_eq!(state.update(key(KeyCode::Enter)), [], "the page is still loaded");
    assert!(screen(&state).contains("▾ point"), "{}", screen(&state));
    state.update(key(KeyCode::Enter));
    assert!(screen(&state).contains("▸ point"), "{}", screen(&state));
}

#[test]
fn moving_past_the_last_row_stops_there_and_g_goes_back()
{
    let mut state = focused();
    for _ in 0..5 {
        state.update(key(KeyCode::Char('j')));
    }
    // The detail line names the selected row's full type.
    assert!(screen(&state).contains("[u8; 1000]"), "{}", screen(&state));
    state.update(key(KeyCode::Char('g')));
    assert!(screen(&state).contains("┃Point "), "{}", screen(&state));
}

#[test]
fn while_running_one_line_replaces_the_values_and_keys_are_ignored()
{
    let mut state = focused();
    state.update(Msg::Engine(Update::Running { thread: None }));
    let shown = screen(&state);
    assert!(shown.contains("(program running: values are"), "{shown}");
    assert!(!shown.contains("▸ point"), "{shown}");
    assert_eq!(state.update(key(KeyCode::Right)), []);
}

#[test]
fn an_unavailable_value_shows_its_reason_dim()
{
    let mut state = AppState::new("");
    let mut gone = leaf("gone", "u64", "<unavailable: optimized out>");
    gone.unavailable = Some("optimized out".to_owned());
    state.update(stop_with(1, vec![gone]));
    let buffer = render(&state, 80, 24);
    let at =
        find(&buffer, "<unavailable: optimized out>").unwrap_or_else(|| panic!("the reason is shown:\n{}", text(&buffer)));
    assert_style(&buffer, at, 5, state.theme.style(Role::Dim));
}

#[test]
fn a_row_with_children_shows_its_short_type_and_the_detail_line_the_full_one()
{
    const FULL: &str = "alloc::vec::Vec<u8, alloc::alloc::Global>";
    let mut nodes = value_nodes();
    let items = nodes.iter_mut().find(|node| node.name == "items").expect("items");
    items.type_name = Some(FULL.to_owned());
    let mut state = AppState::new("launched process 4242");
    state.update(stop_with(1, nodes));
    state.update(key(KeyCode::Char('2')));
    // The last row is the Statics header: `items` is the one above it.
    state.update(key(KeyCode::Char('G')));
    state.update(key(KeyCode::Char('k')));
    let buffer = render(&state, 80, 24);
    let at = find(&buffer, "Vec<u8>  [0, 1").expect("the short type is on the row");
    assert_style(&buffer, at, 7, state.theme.style(Role::Dim));
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains(FULL), "the detail line has the full name:\n{screen}");
    // A struct's text names its type, so the row does not repeat it.
    assert!(
        screen
            .lines()
            .any(|line| line.contains("▸ point") && line.contains("  Point { x: 3, y: 4 }")),
        "{screen}"
    );
}

#[test]
fn snapshot_variables_expanded()
{
    let mut state = focused();
    state.update(key(KeyCode::Right));
    state.update(children(1, "point", 0, point_fields("3", "4")));
    state.update(key(KeyCode::Char('G')));
    state.update(key(KeyCode::Char('k')));
    state.update(key(KeyCode::Enter));
    let page: Vec<ValueNode> = (0..PAGE)
        .map(|i| leaf(&format!("[{i}]"), "u8", &(i % 256).to_string()))
        .collect();
    state.update(children(1, "items", 0, page));
    snapshot_sizes!("variables_expanded", &mut state);
}

/// T3: the driver reads the first page of 200 children and the pane draws it within the
/// design's budget of 50 ms, measured from the request to the drawn frame.
#[test]
fn the_first_page_of_two_hundred_children_is_drawn_within_fifty_milliseconds()
{
    let (session, _mock, _image) = values_session();
    let (debugger, _) = crate::repl::Debugger::start(
        session,
        crate::repl::Target::Launch(LaunchSpec::new("/bin/prog")),
        crate::repl::tests::TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    let next = || match rx.recv_timeout(Duration::from_secs(10)).expect("an update") {
        Msg::Engine(update) => update,
        other => panic!("{other:?}"),
    };
    let mut state = AppState::new("");
    let first = next();
    let Update::Stopped(ref snapshot) = first else {
        panic!("the start stop: {first:?}")
    };
    assert_eq!(snapshot.selected_thread, Some(VALUES_THREAD));
    state.update(Msg::Engine(first));
    state.update(key(KeyCode::Char('2')));
    state.update(key(KeyCode::Char('j')));

    let mut best = Duration::MAX;
    for _ in 0..5 {
        let started = Instant::now();
        let cmds = state.update(key(KeyCode::Right));
        assert_eq!(cmds, [expand("items", 0)]);
        for cmd in cmds {
            driver.send(cmd);
        }
        let page = next();
        let Update::Children { ref nodes, .. } = page else {
            panic!("a page: {page:?}")
        };
        assert_eq!(nodes.len(), PAGE);
        state.update(Msg::Engine(page));
        let shown = text(&render(&state, 120, 34));
        best = best.min(started.elapsed());
        assert!(shown.contains("[0]") && shown.contains("[1]"), "{shown}");
        // Close it again so the next iteration reads the page again.
        state.update(key(KeyCode::Left));
        state.update(stop_with(state.model.stop_generation, state.model.nodes.clone()));
    }
    assert_within("the first page", best, EXPAND_BUDGET);
    driver.quit().expect("release");
}

// ---- T1: mouse ----

/// The cell `x` columns into the Variables content on the row showing `needle`, relative
/// to the content area, at 80×24 (compact: Variables is the bottom-left slot, its title on
/// the slot's top border).
fn cell_of(state: &AppState, needle: &str, x: u16) -> ratatui::layout::Position
{
    let buffer = render(state, 80, 24);
    let at = find(&buffer, needle).unwrap_or_else(|| panic!("{needle} is not shown\n{}", text(&buffer)));
    let title = find(&buffer, "2 Variables").expect("the Variables title");
    ratatui::layout::Position::new(x, at.y - title.y - 1)
}

#[test]
fn a_click_on_the_expand_glyph_opens_and_closes_a_node_and_a_click_on_the_name_selects_it()
{
    let mut state = focused();
    // The glyph is the first content column of a top-level row.
    let glyph = cell_of(&state, "▸ point", 0);
    let pane = state.panes.get_mut(PaneId::Variables);
    assert_eq!(pane.click(glyph, &state.model), KeyOutcome::Handled(vec![expand("point", 0)]));
    state.update(children(1, "point", 0, point_fields("3", "4")));
    assert!(screen(&state).contains("▾ point"), "{}", screen(&state));

    // A click on `x`'s name selects it without opening anything.
    let name = cell_of(&state, "x ", 4);
    let pane = state.panes.get_mut(PaneId::Variables);
    assert_eq!(pane.click(name, &state.model), KeyOutcome::Handled(Vec::new()));
    assert!(screen(&state).contains("▾ point"));
    assert!(
        find(&render(&state, 80, 24), "u8").is_some(),
        "the detail line shows x's type"
    );

    // A click on `▾` closes it again.
    let glyph = cell_of(&state, "▾ point", 0);
    let pane = state.panes.get_mut(PaneId::Variables);
    assert_eq!(pane.click(glyph, &state.model), KeyOutcome::Handled(Vec::new()));
    assert!(screen(&state).contains("▸ point"), "{}", screen(&state));
}

#[test]
fn a_click_through_the_app_focuses_variables_and_expands()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('1')));
    let buffer = render(&state, 80, 24);
    let at = find(&buffer, "▸ point").expect("point is shown");
    assert_eq!(
        crate::tui::test_util::without_disassembly(state.update(crate::tui::test_util::click(at))),
        [expand("point", 0)]
    );
    assert_eq!(state.focus, PaneId::Variables);
}

fn statics_page(generation: u64, path: &str, total: Option<usize>, nodes: Vec<ValueNode>) -> Msg
{
    Msg::Engine(Update::StaticChildren {
        stop_generation: generation,
        path: path.to_owned(),
        start: 0,
        total,
        nodes,
    })
}

fn expand_static(path: &str) -> Cmd
{
    Cmd::ExpandStatic {
        path: path.to_owned(),
        start: 0,
        count: PAGE,
    }
}

/// The frame's nodes renamed as two statics: `app::ORIGIN` (the `Point`, which opens) and
/// `app::LIMIT` (a leaf).
fn static_nodes() -> Vec<ValueNode>
{
    let mut origin = value_nodes().into_iter().find(|node| node.name == "point").expect("point");
    origin.name = "app::ORIGIN".to_owned();
    vec![origin, leaf("app::LIMIT", "u16", "512")]
}

#[test]
fn the_statics_section_is_one_closed_row_after_the_frame_and_reads_nothing_until_opened()
{
    let mut state = focused();
    let shown = screen(&state);
    assert!(shown.contains("▸ Statics"), "{shown}");
    assert_eq!(crate::tui::test_util::without_disassembly(state.wants()), []);
    // `G` reaches the header, the last row.
    state.update(key(KeyCode::Char('G')));
    assert_eq!(state.wants(), [], "selecting it reads nothing");
}

#[test]
fn opening_statics_lists_them_and_a_static_opens_like_a_local()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('G')));
    assert_eq!(state.update(key(KeyCode::Right)), [expand_static("Statics")]);
    let shown = screen(&state);
    assert!(shown.contains("▾ Statics"), "{shown}");
    assert!(shown.contains("[0] … loading"), "{shown}");

    state.update(statics_page(1, "Statics", Some(2), static_nodes()));
    let shown = screen(&state);
    assert!(shown.contains("Statics  2 statics"), "{shown}");
    assert!(shown.contains("▸ app::ORIGIN"), "{shown}");
    assert!(has_row(&shown, "app::LIMIT", "512"), "{shown}");

    // Down to `app::ORIGIN` and open it: its fields are read by its path in the section.
    state.update(key(KeyCode::Down));
    assert_eq!(state.update(key(KeyCode::Right)), [expand_static("Statics[app::ORIGIN]")]);
    state.update(statics_page(1, "Statics[app::ORIGIN]", None, point_fields("3", "4")));
    let shown = screen(&state);
    assert!(shown.contains("▾ app::ORIGIN"), "{shown}");
    assert!(has_row(&shown, "x", "3"), "{shown}");

    // `h` on a field moves to its static, again closes it, again moves to the header.
    state.update(key(KeyCode::Down));
    state.update(key(KeyCode::Left));
    state.update(key(KeyCode::Left));
    state.update(key(KeyCode::Left));
    state.update(key(KeyCode::Enter));
    let shown = screen(&state);
    assert!(shown.contains("▸ Statics"), "{shown}");
    assert!(!shown.contains("app::ORIGIN"), "{shown}");
}

#[test]
fn open_statics_are_read_again_after_a_stop_and_a_failed_page_is_not_retried()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('G')));
    state.update(key(KeyCode::Right));
    state.update(statics_page(1, "Statics", Some(2), static_nodes()));
    assert_eq!(state.update(stop_with(2, value_nodes())), [expand_static("Statics")]);
    // A page of the earlier stop is dropped.
    state.update(statics_page(1, "Statics", Some(2), static_nodes()));
    assert!(screen(&state).contains("[0] … loading"));

    state.update(Msg::Engine(Update::ChildrenFailed {
        path: "Statics".to_owned(),
        start: 0,
        message: "cannot expand Statics: no image".to_owned(),
    }));
    assert_eq!(state.wants(), [], "not asked again in this stop");
}

#[test]
fn a_frame_without_values_still_shows_the_statics_section()
{
    let mut state = AppState::new("");
    state.update(stop_with(1, Vec::new()));
    state.update(key(KeyCode::Char('2')));
    let shown = screen(&state);
    assert!(shown.contains("(no arguments or locals"), "{shown}");
    assert!(shown.contains("▸ Statics"), "{shown}");
    state.update(key(KeyCode::Char('G')));
    assert_eq!(state.update(key(KeyCode::Right)), [expand_static("Statics")]);
}

/// `m` and `w` on a static take the path `print` takes, its qualified name: found by #861,
/// where `m` on `dx_demo::BANNER` did nothing and said nothing (#961).
#[test]
fn m_and_w_on_a_static_take_its_qualified_name()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('G')));
    state.update(key(KeyCode::Right));
    let mut nodes = static_nodes();
    nodes.push(leaf("dx_demo::BANNER", "&str", "\"dx-demo\""));
    state.update(statics_page(1, "Statics", Some(3), nodes));
    state.update(key(KeyCode::Char('G')));
    assert_eq!(
        state.update(key(KeyCode::Char('m'))),
        [Cmd::MemoryOf("dx_demo::BANNER".to_owned())]
    );

    // A static's field: the field of the static's name.
    state.update(key(KeyCode::Up));
    state.update(key(KeyCode::Up));
    state.update(key(KeyCode::Right));
    state.update(statics_page(1, "Statics[app::ORIGIN]", None, point_fields("3", "4")));
    state.update(key(KeyCode::Down));
    assert_eq!(
        state.update(key(KeyCode::Char('m'))),
        [Cmd::MemoryOf("app::ORIGIN.x".to_owned())]
    );
    assert_eq!(
        state.update(key(KeyCode::Char('w'))),
        [Cmd::SetWatches(vec!["app::ORIGIN.x".to_owned()])]
    );
}

/// `m` or `w` on a row with no value, such as the `Statics` header, says why on the
/// message line instead of doing nothing (#961).
#[test]
fn m_and_w_on_the_statics_header_say_why_not()
{
    let mut state = focused();
    state.update(key(KeyCode::Char('G')));
    state.message = None;
    assert_eq!(state.update(key(KeyCode::Char('m'))), []);
    let message = state.message.as_ref().map(|message| message.text.clone());
    assert!(
        message.as_deref().is_some_and(|text| text.contains("m shows the memory")),
        "{message:?}"
    );
    assert_eq!(state.update(key(KeyCode::Char('w'))), []);
    let message = state.message.as_ref().map(|message| message.text.clone());
    assert!(
        message.as_deref().is_some_and(|text| text.contains("w watches a value")),
        "{message:?}"
    );
}

#[test]
fn a_long_qualified_name_keeps_its_tail()
{
    assert_eq!(fit("ferros_fixture_values_statics::TABLE", 12), "…tics::TABLE");
    assert_eq!(fit("a_very_long_local_name", 8), "a_very_…");
    assert_eq!(fit("app::X", 8), "app::X  ");
}

/// `W` sets a hardware watchpoint on the row's value, by the path `w` would watch (#874).
#[test]
fn capital_w_sets_a_watchpoint_on_the_selected_value()
{
    let mut state = focused();
    let cmds = state.update(key(KeyCode::Char('W')));
    let [Cmd::SetWatchpoint(path)] = cmds.as_slice() else {
        panic!("W sets a watchpoint: {cmds:?}");
    };
    let path = path.clone();
    assert_eq!(state.update(key(KeyCode::Char('w'))), [Cmd::SetWatches(vec![path])]);

    // On the `Statics` header there is no value: the message line says so.
    state.update(key(KeyCode::Char('G')));
    state.message = None;
    assert_eq!(state.update(key(KeyCode::Char('W'))), []);
    let message = state.message.as_ref().map(|message| message.text.clone());
    assert!(
        message.as_deref().is_some_and(|text| text.contains("W sets a watchpoint")),
        "{message:?}"
    );
}
