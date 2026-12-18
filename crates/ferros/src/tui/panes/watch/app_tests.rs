//! T1 tests of watch expressions through [`AppState`], and a driver test that evaluates
//! them in a mock session.

use std::sync::mpsc;
use std::time::Duration;

use crossterm::event::KeyCode;
use ferros_controller::{LaunchSpec, ValueNode};

use crate::tui::driver::Driver;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::state::AppState;
use crate::tui::test_util::{
    MAIN_THREAD, assert_style, breakpoint_stop, find, key, leaf, render, text, value_nodes, values_session,
};
use crate::tui::theme::Role;
use crate::tui::watch::{PENDING, WatchValue};

/// A breakpoint stop of `generation` over `nodes`, with `watches` evaluated in it.
fn stop(generation: u64, nodes: Vec<ValueNode>, watches: Vec<WatchValue>) -> Msg
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(generation, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.nodes = nodes;
    snapshot.watches = watches;
    Msg::Engine(Update::Stopped(snapshot))
}

fn ok(expr: &str, summary: &str) -> WatchValue
{
    WatchValue {
        expr: expr.to_owned(),
        value: Ok(leaf(expr, "u64", summary)),
    }
}

fn failed(expr: &str, error: &str) -> WatchValue
{
    WatchValue {
        expr: expr.to_owned(),
        value: Err(error.to_owned()),
    }
}

fn watches(generation: u64, values: Vec<WatchValue>) -> Msg
{
    Msg::Engine(Update::Watches {
        stop_generation: generation,
        values,
    })
}

fn set(exprs: &[&str]) -> Cmd
{
    Cmd::SetWatches(exprs.iter().map(|&expr| expr.to_owned()).collect())
}

/// Type `line` on the `:` line and run it.
fn command(state: &mut AppState, line: &str) -> Vec<Cmd>
{
    let mut cmds = state.update(key(KeyCode::Char(':')));
    for c in line.chars() {
        cmds.extend(state.update(key(KeyCode::Char(c))));
    }
    cmds.extend(state.update(key(KeyCode::Enter)));
    crate::tui::test_util::without_disassembly(cmds)
}

/// Stopped in generation 1 over `counter = 0`, Variables focused.
fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(stop(1, vec![leaf("counter", "u64", "0")], Vec::new()));
    state.update(key(KeyCode::Char('2')));
    state
}

/// The screen lines of the Variables pane at 120×34, each cut to the pane's cell.
fn lines(state: &AppState) -> Vec<String>
{
    text(&render(state, 120, 34))
        .lines()
        .filter_map(|line| line.split(['┃', '│']).nth(3).map(|cell| cell.trim().to_owned()))
        .filter(|cell| !cell.is_empty())
        .collect()
}

/// The words of the Variables line right under `title`.
fn under(state: &AppState, title: &str) -> Vec<String>
{
    let lines = lines(state);
    let at = lines.iter().position(|line| line == title).unwrap_or_else(|| {
        panic!("no {title} line in {lines:#?}");
    });
    lines[at + 1].split_whitespace().map(str::to_owned).collect()
}

#[test]
fn a_watch_updates_at_each_stop_and_stays_across_them()
{
    let mut state = stopped();
    assert_eq!(command(&mut state, "display counter"), [set(&["counter"])]);
    assert_eq!(under(&state, "Watch").join(" "), format!("counter {PENDING}"));

    state.update(watches(1, vec![ok("counter", "0")]));
    assert_eq!(under(&state, "Watch"), ["counter", "0"]);
    assert_eq!(under(&state, "Locals"), ["counter", "0"], "the local is still shown");

    for (generation, value) in [(2, "1"), (3, "2")] {
        let cmds = crate::tui::test_util::without_disassembly(state.update(stop(
            generation,
            vec![leaf("counter", "u64", value)],
            vec![ok("counter", value)],
        )));
        assert_eq!(cmds, [], "the snapshot carries the watches");
        assert_eq!(under(&state, "Watch"), ["counter", value], "stop {generation}");
    }

    // A read of an earlier stop is dropped.
    state.update(watches(2, vec![ok("counter", "9")]));
    assert_eq!(under(&state, "Watch"), ["counter", "2"]);
}

#[test]
fn a_failed_watch_shows_its_error_dim_and_the_stop_reads_as_usual()
{
    let mut state = stopped();
    command(&mut state, "display nothing");
    command(&mut state, "display counter");
    state.update(stop(
        2,
        vec![leaf("counter", "u64", "5")],
        vec![failed("nothing", "no variable 'nothing' in this frame"), ok("counter", "5")],
    ));
    let buffer = render(&state, 120, 34);
    let at = find(&buffer, "no variable 'nothing' in this frame").expect("the error is shown");
    assert_style(&buffer, at, 10, state.theme.style(Role::Dim));
    let shown = lines(&state);
    let watch = shown.iter().position(|line| line == "Watch").expect("a Watch title");
    assert!(shown[watch + 1].starts_with("nothing"), "{shown:#?}");
    assert_eq!(shown[watch + 2].split_whitespace().collect::<Vec<_>>(), ["counter", "5"]);
    assert_eq!(under(&state, "Locals"), ["counter", "5"]);
    assert!(text(&buffer).contains("STOPPED"), "the stop is shown\n{}", text(&buffer));
}

#[test]
fn w_watches_the_selected_value_and_undisplay_removes_it()
{
    let mut state = AppState::new("launched process 4242");
    state.update(stop(1, value_nodes(), Vec::new()));
    state.update(key(KeyCode::Char('2')));
    // The first local, `point`, is selected.
    assert_eq!(state.update(key(KeyCode::Char('w'))), [set(&["point"])]);
    assert_eq!(state.update(key(KeyCode::Char('w'))), [], "already watched");
    assert!(
        text(&render(&state, 120, 34)).contains("already watching point"),
        "{}",
        text(&render(&state, 120, 34))
    );
    assert_eq!(under(&state, "Watch")[0], "point");

    assert_eq!(command(&mut state, "display"), [], "a listing only");
    assert_eq!(command(&mut state, "undisplay 2"), [], "no second watch");
    assert!(text(&render(&state, 120, 34)).contains("error: no watch expression 2"));
    assert_eq!(command(&mut state, "undisplay 1"), [set(&[])]);
    assert!(!lines(&state).iter().any(|line| line == "Watch"), "{:#?}", lines(&state));
}

#[test]
fn a_watch_opens_like_a_local_and_selection_skips_the_titles()
{
    let mut state = AppState::new("launched process 4242");
    state.update(stop(1, value_nodes(), Vec::new()));
    state.update(key(KeyCode::Char('2')));
    command(&mut state, "display point");
    let point = value_nodes().into_iter().find(|node| node.name == "point").expect("point");
    state.update(watches(
        1,
        vec![WatchValue {
            expr: "point".to_owned(),
            value: Ok(point),
        }],
    ));
    // Row 0 is the watch: `l` opens it by its path.
    state.update(key(KeyCode::Char('g')));
    assert_eq!(
        state.update(key(KeyCode::Char('l'))),
        [Cmd::Expand {
            path: "point".to_owned(),
            start: 0,
            count: crate::tui::tree::PAGE,
        }]
    );
    // The selection moves from the watch's loading children to the first local, past the
    // Locals title.
    let shown = lines(&state);
    assert_eq!(shown[0], "Watch");
    assert!(shown[1].starts_with("▾ point"), "{shown:#?}");
    let locals = shown.iter().position(|line| line == "Locals").expect("Locals");
    assert!(shown[locals + 1].starts_with("▾ point"), "{shown:#?}");
}

/// The driver evaluates the list it was sent at the stop, a watch that names nothing gets
/// its error, and selecting a frame sends the watches again.
#[test]
fn the_driver_evaluates_watches_in_the_selected_frame()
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
    let Update::Stopped(first) = next() else {
        panic!("the start stop")
    };
    assert_eq!(first.watches, Vec::<WatchValue>::new());

    driver.send(set(&["point.x", "nothing", "point.("]));
    let Update::Watches { stop_generation, values } = next() else {
        panic!("the watches")
    };
    assert_eq!(stop_generation, first.stop_generation);
    let exprs: Vec<&str> = values.iter().map(|value| value.expr.as_str()).collect();
    assert_eq!(exprs, ["point.x", "nothing", "point.("]);
    let x = values[0].value.as_ref().expect("point.x evaluates");
    assert_eq!(x.summary, "3");
    assert_eq!(values[1].value, Err("no variable 'nothing' in this frame".to_owned()));
    assert!(values[2].value.is_err(), "a path that does not parse is an error row");

    driver.send(Cmd::SelectFrame(0));
    assert!(matches!(next(), Update::Frame { .. }));
    assert!(
        matches!(next(), Update::Watches { ref values, .. } if values.len() == 3),
        "the watches follow the frame"
    );
    driver.quit().expect("release");
}
