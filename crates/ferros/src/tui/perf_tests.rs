//! The latency, scale and memory budgets of `docs/design/tui.md`, section 5, measured with
//! timestamps over the state layer (T1) and the driver over a `MockBackend` (T3).
//!
//! Each budget has one test here. Timings compare against the design's budget times a
//! [`MARGIN`] for a loaded CI machine; an unloaded machine meets the budget itself (the
//! numbers are in the PR for #836). Scale and memory budgets are exact counts, not times.
//!
//! The stop budget on the demo (`tools/dx-walkthrough/demo`) is a manual measurement: run
//! `ferros --log-level debug launch --tui` on it, and the log has
//! `tui: stop snapshot read in <us>` from the driver and `tui: stop <n> drawn <us> after its
//! snapshot arrived` from the UI thread for every stop. The T3 test here bounds the same
//! path over the mock.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use ferros_controller::{FrameOrigin, LaunchSpec, ResumeMode, StopEvent, ValueNode};

use super::driver::Driver;
use super::msg::{Cmd, Msg, Update};
use super::pane::PaneId;
use super::picker::{Entry, Kind};
use super::state::{AppState, RunState};
use super::test_util::{
    MAIN_THREAD, MockStop, VALUES_THREAD, breakpoint_stop, key, leaf, render, text, value_nodes, values_session,
};
use super::tree::PAGE;
use crate::repl::tests::{TEST_TERMINAL_SIGNALS, THREAD, dwarf_session};
use crate::repl::{Debugger, Target};

/// How far over a budget a measurement may go before a test fails: `just check` and CI
/// run many tests in parallel on shared cores, and an unoptimized debug build is several
/// times slower than a release one (the 50,000-entry picker already takes ~17 ms unloaded
/// in debug mode). 20x still catches algorithmic regressions while holding under load.
pub(super) const MARGIN: u32 = 20;

/// One frame: the key-to-redraw budget for local actions.
const FRAME_BUDGET: Duration = Duration::from_millis(16);

/// Stop event to a fully drawn stop.
const STOP_BUDGET: Duration = Duration::from_millis(100);

/// The first page of an expansion, drawn.
pub(super) const EXPAND_BUDGET: Duration = Duration::from_millis(50);

/// Long enough for any driver update on a loaded machine.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The sizes a budget is drawn at: the compact and the wide layouts.
const DRAW_SIZES: [(u16, u16); 2] = [(80, 24), (200, 50)];

/// The fastest of `runs` timings of `measure`: the budget's cost without the scheduler's
/// noise. Each run gets a fresh state from `setup`.
fn fastest<S>(runs: usize, mut setup: impl FnMut() -> S, mut measure: impl FnMut(&mut S)) -> Duration
{
    (0..runs)
        .map(|_| {
            let mut state = setup();
            let started = Instant::now();
            measure(&mut state);
            started.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// The median of `samples` (upper-middle for an even count): reflects the steady-state
/// cost of repeated steps without failing on an isolated scheduler preemption.
fn median(mut samples: Vec<Duration>) -> Duration
{
    samples.sort_unstable();
    *samples.get(samples.len() / 2).expect("at least one sample")
}

pub(super) fn assert_within(what: &str, took: Duration, budget: Duration)
{
    // Shown with `--no-capture`: the numbers for the PR's measurement note.
    eprintln!("{what}: {took:?} (budget {budget:?})");
    assert!(
        took < budget * MARGIN,
        "{what} took {took:?}; the budget is {budget:?} (x{MARGIN} for debug/load)"
    );
}

/// The UI channel's next driver update.
fn next(rx: &Receiver<Msg>) -> Update
{
    match rx.recv_timeout(TIMEOUT).expect("an update from the driver") {
        Msg::Engine(update) => update,
        other => panic!("expected an update, got {other:?}"),
    }
}

/// `point`, then one `Vec` of `count` elements and one `HashMap` of `entries` entries, all
/// closed, as the engine reads them at top level.
fn large_locals(count: u64, entries: u64) -> Vec<ValueNode>
{
    let mut nodes = value_nodes();
    let mut vec = nodes.remove(1);
    vec.name = "big_vec".to_owned();
    vec.type_name = Some("alloc::vec::Vec<u64>".to_owned());
    vec.summary = format!("[0, 1, 2, 3, …] (len {count})");
    let mut map = vec.clone();
    map.name = "big_map".to_owned();
    map.type_name = Some("std::collections::hash::map::HashMap<u64, u64>".to_owned());
    map.summary = format!("{{…}} (len {entries})");
    if let Some(children) = vec.children.as_mut() {
        children.count = count;
    }
    if let Some(children) = map.children.as_mut() {
        children.count = entries;
        children.kind = ferros_controller::ChildKind::Entries;
    }
    nodes.extend([vec, map]);
    nodes
}

/// A breakpoint stop of `generation` whose frame holds `nodes`.
fn busy_stop(generation: u64, nodes: Vec<ValueNode>) -> Msg
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(generation, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.nodes = nodes;
    Msg::Engine(Update::Stopped(snapshot))
}

/// A stopped state over the large locals with 64 output lines, focus on `pane`, drawn once
/// at `size`.
fn stopped(pane: PaneId, size: (u16, u16)) -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(busy_stop(1, large_locals(1_000_000, 10_000)));
    let lines: Vec<_> = (0..64)
        .map(|n| ferros_controller::Output {
            stream: ferros_controller::OutputStream::Stdout,
            text: format!("[dx-demo] line {n}\n"),
        })
        .collect();
    state.update(Msg::Engine(Update::Output(lines)));
    state.update(key(KeyCode::Char(char::from(b'1' + pane as u8))));
    let _ = render(&state, size.0, size.1);
    state.take_flow();
    state
}

// ---- Key to redraw ----

/// Every local action (move, scroll, fold, focus, help, zoom) is applied and drawn within
/// one frame, at the compact and the wide size, with the largest locals on screen.
#[test]
fn a_local_action_is_applied_and_drawn_within_one_frame()
{
    let actions: [(&str, PaneId, KeyCode); 9] = [
        ("move in Source", PaneId::Source, KeyCode::Char('j')),
        ("scroll Source a page", PaneId::Source, KeyCode::PageDown),
        ("move in Variables", PaneId::Variables, KeyCode::Char('j')),
        ("go to the last local", PaneId::Variables, KeyCode::Char('G')),
        ("fold in Stack", PaneId::Stack, KeyCode::Char('h')),
        ("scroll Output", PaneId::Output, KeyCode::Char('k')),
        ("focus the next pane", PaneId::Source, KeyCode::Tab),
        ("open help", PaneId::Source, KeyCode::Char('?')),
        ("zoom", PaneId::Variables, KeyCode::Char('z')),
    ];
    for size in DRAW_SIZES {
        for (what, pane, code) in actions {
            let took = fastest(
                5,
                || stopped(pane, size),
                |state| {
                    state.update(key(code));
                    assert!(state.take_flow().redraw, "{what} changes the screen");
                    let _ = render(state, size.0, size.1);
                },
            );
            assert_within(&format!("{what} at {size:?}"), took, FRAME_BUDGET);
        }
    }
}

/// The open-file picker over 50,000 files and functions: each key typed (the first letter
/// scans every entry, a longer query narrows), a backspace back to the whole list, and a
/// page move are applied and drawn within one frame.
#[test]
fn the_picker_filters_fifty_thousand_entries_within_one_frame()
{
    const ENTRIES: usize = 50_000;
    let entries: Vec<Entry> = (0..ENTRIES)
        .map(|n| {
            let name = format!("crate_{}::module_{}::function_{n}", n % 50, n % 97);
            let file = format!("src/module_{}.rs", n % 97);
            Entry::new(
                Kind::Function,
                name,
                format!("{file}:{}", n % 400 + 1),
                file,
                1,
                FrameOrigin::User,
            )
        })
        .collect();
    let open = |size: (u16, u16), typed: &str| {
        let mut state = stopped(PaneId::Source, size);
        assert!(state.update(key(KeyCode::Char('o'))).contains(&Cmd::Listing));
        state.picker.loaded(1, entries.clone(), ENTRIES);
        for c in typed.chars() {
            state.update(key(KeyCode::Char(c)));
        }
        let _ = render(&state, size.0, size.1);
        state.take_flow();
        state
    };
    let steps: [(&str, &str, KeyCode); 5] = [
        ("type the first letter", "", KeyCode::Char('f')),
        ("type a letter matching every entry", "function_", KeyCode::Char('1')),
        ("type a letter matching none", "function_1", KeyCode::Char('z')),
        ("backspace to the whole list", "f", KeyCode::Backspace),
        ("page down", "mod", KeyCode::PageDown),
    ];
    for size in DRAW_SIZES {
        for (what, typed, code) in steps {
            let time = |runs| {
                fastest(
                    runs,
                    || open(size, typed),
                    |state| {
                        state.update(key(code));
                        assert!(state.take_flow().redraw, "{what} changes the screen");
                        let _ = render(state, size.0, size.1);
                    },
                )
            };
            let mut took = time(3);
            if took >= FRAME_BUDGET * MARGIN {
                // A saturated Mac can stall three runs in a row; a slow picker stays slow.
                took = time(10);
            }
            assert_within(&format!("picker: {what} at {size:?}"), took, FRAME_BUDGET);
        }
    }
}

// ---- Stop to drawn ----

/// A stop snapshot from the controller's stop to the drawn screen (status, source, stack,
/// locals of frame 0) over the driver, inside the stop budget. The demo's number is the
/// manual measurement in the module docs.
#[test]
fn a_stop_is_read_applied_and_drawn_within_the_stop_budget()
{
    let (session, mock, _image) = dwarf_session();
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    let mut state = AppState::new("launched process 42");
    state.update(Msg::Engine(next(&rx)));

    let mut best = Duration::MAX;
    for _ in 0..5 {
        mock.script(MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 30,
        }));
        let resumed = Instant::now();
        assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
        let stop = loop {
            match next(&rx) {
                update @ Update::Stopped(_) => break update,
                other => {
                    state.update(Msg::Engine(other));
                }
            }
        };
        state.update(Msg::Engine(stop));
        let shown = text(&render(&state, 200, 50));
        best = best.min(resumed.elapsed());
        assert_eq!(state.model.run, RunState::Stopped);
        assert!(shown.contains("STOPPED"), "{shown}");
        assert!(shown.contains("x "), "frame 0's locals are drawn\n{shown}");
    }
    // From the resume, so the measure includes the resume, the wait and the snapshot reads.
    assert_within("a stop", best, STOP_BUDGET);
    driver.quit().expect("release");
}

// ---- Expand ----

/// Opening a 200-child node draws its first page under the budget; the page asked for is
/// one [`PAGE`], never one read of every child.
#[test]
fn the_first_page_of_an_expansion_is_drawn_within_its_budget()
{
    let (session, _mock, _image) = values_session();
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    let first = next(&rx);
    assert!(matches!(first, Update::Stopped(ref snapshot) if snapshot.selected_thread == Some(VALUES_THREAD)));
    let mut state = AppState::new("");
    state.update(Msg::Engine(first));
    state.update(key(KeyCode::Char('2')));
    state.update(key(KeyCode::Char('j')));

    let mut best = Duration::MAX;
    for _ in 0..5 {
        let started = Instant::now();
        let cmds = state.update(key(KeyCode::Right));
        assert_eq!(
            cmds,
            [Cmd::Expand {
                path: "items".to_owned(),
                start: 0,
                count: PAGE
            }]
        );
        for cmd in cmds {
            driver.send(cmd);
        }
        let page = next(&rx);
        assert!(matches!(page, Update::Children { ref nodes, .. } if nodes.len() == PAGE));
        state.update(Msg::Engine(page));
        let shown = text(&render(&state, 120, 34));
        best = best.min(started.elapsed());
        assert!(shown.contains("[0]") && shown.contains("[1]"), "{shown}");
        // Close it again: the next open reads the page again.
        state.update(key(KeyCode::Left));
        state.update(busy_stop(state.model.stop_generation, state.model.nodes.clone()));
    }
    assert_within("the first page", best, EXPAND_BUDGET);
    driver.quit().expect("release");
}

// ---- Large locals ----

/// A `Vec` of 1,000,000 elements and a `HashMap` of 10,000 entries are one summary row
/// each until opened; opened, only the rows on screen are built and only their page is
/// asked for, and drawing stays inside a frame.
#[test]
fn large_locals_are_one_row_until_opened_and_then_build_only_the_rows_on_screen()
{
    let mut state = stopped(PaneId::Variables, (200, 50));
    assert!(
        !state.wants().iter().any(|cmd| matches!(cmd, Cmd::Expand { .. })),
        "nothing is read for closed values"
    );
    let shown = text(&render(&state, 200, 50));
    assert!(shown.contains("(len 1000000)") && shown.contains("(len 10000)"), "{shown}");

    // `point`, `big_vec`, `big_map`: open the Vec.
    state.update(key(KeyCode::Char('j')));
    let cmds = state.update(key(KeyCode::Right));
    assert_eq!(
        cmds,
        [Cmd::Expand {
            path: "big_vec".to_owned(),
            start: 0,
            count: PAGE
        }],
        "one page, not a million children"
    );
    let took = fastest(
        5,
        || (),
        |()| {
            let _ = render(&state, 200, 50);
        },
    );
    assert_within("drawing an open million-element Vec", took, FRAME_BUDGET);

    // To the last row: only the Vec's last page is asked for.
    let took = fastest(
        5,
        || {
            let mut s = stopped(PaneId::Variables, (200, 50));
            s.update(key(KeyCode::Char('j')));
            s.update(key(KeyCode::Right));
            s
        },
        |s| {
            let _ = s.update(key(KeyCode::Char('G')));
            let _ = render(s, 200, 50);
        },
    );
    assert_within("going past a million elements", took, FRAME_BUDGET);

    let mut cmds = state.update(key(KeyCode::Char('G')));
    let _ = render(&state, 200, 50);
    cmds.extend(state.wants());
    let pages: Vec<(String, usize)> = cmds
        .into_iter()
        .filter_map(|cmd| match cmd {
            Cmd::Expand { path, start, count } => {
                assert_eq!(count, PAGE);
                Some((path, start))
            }
            _ => None,
        })
        .collect();
    assert_eq!(pages, [("big_vec".to_owned(), 999_800)], "only the last page on screen");
}

// ---- Many threads ----

/// With 500 threads, a stop draws within a frame and asks frames only for the rows on
/// screen, at most a screen at a time.
#[test]
fn five_hundred_threads_draw_within_a_frame_and_read_only_visible_rows()
{
    let threads: Vec<_> = (0..500).map(|n| ferros_controller::ThreadId::new(0x2000 + n)).collect();
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, threads[0]) else {
        unreachable!()
    };
    snapshot.threads = threads;
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.update(key(KeyCode::Char('4')));

    let took = fastest(
        5,
        || (),
        |()| {
            let _ = render(&state, 200, 50);
        },
    );
    assert_within("drawing 500 threads", took, FRAME_BUDGET);
    let asked: usize = state
        .wants()
        .iter()
        .map(|cmd| match cmd {
            Cmd::ThreadFrames(threads) => threads.len(),
            _ => 0,
        })
        .sum();
    assert!(asked > 0 && asked < 50, "asked frames for {asked} threads");
}

// ---- Fast output ----

/// A burst of output (8 MB in 8 KB chunks, as the controller delivers it) keeps keys
/// within a frame: applying a chunk is cheap, the ring stays bounded, and a key between
/// chunks is drawn at once.
#[test]
fn an_output_burst_keeps_keys_within_a_frame_and_the_ring_bounded()
{
    let mut state = stopped(PaneId::Output, (120, 34));
    let chunk = "y".repeat(8191) + "\n";
    let mut chunk_times = Vec::with_capacity(1024);
    let mut key_draw_times = Vec::with_capacity(16);
    for n in 0..1024 {
        let started = Instant::now();
        state.update(Msg::Engine(Update::Output(vec![ferros_controller::Output {
            stream: ferros_controller::OutputStream::Stdout,
            text: chunk.clone(),
        }])));
        if n % 64 == 0 {
            state.update(key(KeyCode::Char('k')));
            let _ = render(&state, 120, 34);
            state.update(key(KeyCode::Char('G')));
            key_draw_times.push(started.elapsed());
        } else {
            chunk_times.push(started.elapsed());
        }
    }
    state.update(Msg::Engine(Update::OutputDropped { bytes: 1 << 20 }));
    // Steady-state cost of a chunk and of a chunk with a key and its draw during a burst,
    // using the median so a single scheduler preemption does not fail the test.
    assert_within("a chunk during a burst", median(chunk_times), FRAME_BUDGET);
    assert_within("a chunk and a key during a burst", median(key_draw_times), FRAME_BUDGET);
    assert!(state.model.output.len() <= super::ring::DEFAULT_MAX_LINES);
    assert!(state.model.output.bytes() <= super::ring::DEFAULT_MAX_BYTES + chunk.len());
    let shown = text(&render(&state, 120, 34));
    assert!(shown.contains("1.0 MB dropped"), "{shown}");
}

// ---- Memory ----

/// Everything the panes keep beyond the model, counted.
fn footprint(state: &AppState) -> usize
{
    PaneId::ALL.iter().map(|id| state.panes.get(*id).footprint()).sum::<usize>()
        + state.model.output.len()
        + state.model.nodes.len()
        + state.model.frames.len()
}

/// 1,000 steps with a struct open, through the driver's answers: what the panes keep
/// after the last step is what they kept after the tenth.
#[test]
fn a_thousand_steps_do_not_grow_what_the_panes_keep()
{
    let mut state = AppState::new("launched process 4242");
    state.update(key(KeyCode::Char('2')));
    let mut after_ten = 0;
    for generation in 1..=1000 {
        let mut cmds = state.update(busy_stop(generation, value_nodes()));
        if generation == 1 {
            cmds.extend(state.update(key(KeyCode::Right)));
        }
        let _ = render(&state, 120, 34);
        cmds.extend(state.wants());
        for cmd in cmds {
            match cmd {
                Cmd::Expand { path, start, .. } => {
                    state.update(Msg::Engine(Update::Children {
                        stop_generation: generation,
                        path,
                        start,
                        nodes: vec![leaf("x", "u8", &generation.to_string()), leaf("y", "u8", "4")],
                    }));
                }
                Cmd::CodeLines { file, start, end } => {
                    state.update(Msg::Engine(Update::CodeLines {
                        file,
                        start,
                        end,
                        lines: (start..=end).map(|line| (line, true)).collect(),
                    }));
                }
                Cmd::ThreadFrames(threads) => {
                    state.update(Msg::Engine(Update::ThreadFrames {
                        stop_generation: generation,
                        frames: threads.into_iter().map(|thread| (thread, Vec::new())).collect(),
                    }));
                }
                _ => {}
            }
        }
        state.update(Msg::Engine(Update::Output(vec![ferros_controller::Output {
            stream: ferros_controller::OutputStream::Stdout,
            text: format!("step {generation}\n"),
        }])));
        if generation == 10 {
            after_ten = footprint(&state) - state.model.output.len();
        }
        if generation == 1000 {
            let shown = text(&render(&state, 120, 34));
            assert!(shown.contains("▾ point"), "the struct stayed open\n{shown}");
            assert!(shown.contains("1000"), "the last step's value is shown\n{shown}");
        }
        state.update(Msg::Engine(Update::Running {
            thread: Some(MAIN_THREAD),
        }));
    }
    assert_eq!(
        footprint(&state) - state.model.output.len(),
        after_ten,
        "the panes keep the same entries after 1,000 steps as after 10"
    );
    assert_eq!(state.model.output.len(), 1000, "the output ring holds each step's line");
}
