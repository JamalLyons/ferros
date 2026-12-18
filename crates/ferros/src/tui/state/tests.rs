//! T1 state tests and T2 render tests of [`AppState`].

use crossterm::event::{Event, KeyCode, KeyModifiers};
use ferros_controller::{LogicalBreakpointId, StopEvent};
use ratatui::layout::Position;

use super::*;
use crate::tui::actions::run::{Confirm, KILL_PROMPT};
use crate::tui::glyphs::{ASCII, UNICODE};
use crate::tui::signals::Signal;
use crate::tui::test_util::{
    MAIN_THREAD, SIZES, WORKER_THREAD, assert_named_colors, assert_no_color, assert_style, breakpoint, breakpoint_stop,
    cells_with, click, find, key, key_with, leaf, panic_stop, render, snapshot_sizes, text, wheel,
};

fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

// ---- T1: focus and selection ----

#[test]
fn a_stop_selects_the_stopped_thread_and_frame_and_leaves_focus_where_it_was()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('5')));
    assert_eq!(state.focus, PaneId::Breakpoints);

    // The user moved to frame 1 of the main thread; the next stop is on the worker.
    state.model.selected_frame = 1;
    let cmds = state.update(Msg::Engine(breakpoint_stop(2, WORKER_THREAD)));

    assert_eq!(cmds, []);
    assert_eq!(state.focus, PaneId::Breakpoints, "a stop never steals focus");
    assert_eq!(state.model.selected_thread, Some(WORKER_THREAD));
    assert_eq!(state.model.selected_frame, 0);
    assert_eq!(state.model.stop_generation, 2);
    assert_eq!(state.model.run, RunState::Stopped);
    assert!(state.take_flow().redraw);
}

#[test]
fn a_stop_without_a_selected_thread_selects_the_thread_that_stopped()
{
    let mut state = AppState::new("");
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, WORKER_THREAD) else {
        unreachable!()
    };
    snapshot.selected_thread = None;
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    assert_eq!(state.model.selected_thread, Some(WORKER_THREAD));
}

#[test]
fn tab_and_shift_tab_cycle_focus_and_digits_jump_to_a_pane()
{
    let mut state = AppState::new("");
    assert_eq!(state.focus, PaneId::Source);
    state.update(key(KeyCode::Tab));
    assert_eq!(state.focus, PaneId::Variables);
    state.update(key_with(KeyCode::BackTab, KeyModifiers::SHIFT));
    state.update(key_with(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.focus, PaneId::Console);
    for id in PaneId::ALL {
        state.update(key(KeyCode::Char(char::from(b'0' + id.number()))));
        assert_eq!(state.focus, id);
    }
    assert!(state.take_flow().redraw);
}

#[test]
fn a_read_of_an_earlier_stop_is_dropped()
{
    let mut state = stopped();
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    state.take_flow();

    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: vec![leaf("stale", "u8", "0")],
    }));
    assert_eq!(state.model.selected_frame, 0);
    assert_ne!(state.model.nodes[0].name, "stale");
    assert!(!state.take_flow().redraw, "nothing changed");

    state.update(Msg::Engine(Update::Frame {
        stop_generation: 2,
        index: 1,
        nodes: vec![leaf("fresh", "u8", "1")],
    }));
    assert_eq!(state.model.selected_frame, 1);
    assert_eq!(state.model.nodes[0].name, "fresh");
    assert!(state.take_flow().redraw);
}

#[test]
fn a_changed_breakpoint_replaces_its_record_or_is_added_in_id_order()
{
    let mut state = stopped();
    let mut pending = breakpoint(3, "plugin.rs", 10, "plugin::run");
    pending.sites.clear();
    pending.pending = Some("no source file matching `plugin.rs`".to_owned());
    state.update(Msg::Engine(Update::BreakpointChanged(Box::new(pending))));
    state.update(Msg::Engine(Update::BreakpointChanged(Box::new(breakpoint(
        2,
        "src/lib.rs",
        5,
        "dx_demo::scale",
    )))));
    let resolved = breakpoint(3, "plugin.rs", 10, "plugin::run");
    state.update(Msg::Engine(Update::BreakpointChanged(Box::new(resolved))));

    let ids: Vec<_> = state.model.breakpoints.iter().map(|bp| bp.id).collect();
    assert_eq!(ids, [1, 2, 3].map(LogicalBreakpointId::new));
    assert_eq!(state.model.breakpoints[2].pending, None, "pending resolved in place");
}

#[test]
fn running_and_exit_change_the_run_state_and_keep_the_last_stop()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    assert_eq!(state.model.run, RunState::Running);
    state.update(Msg::Engine(Update::Exited(StopEvent::Exited { code: 0 })));
    assert_eq!(state.model.run, RunState::Exited);
    assert_eq!(state.model.frames.len(), 2, "the last stop stays for the panes to dim");
}

// ---- T1: global keys ----

#[test]
fn q_quits_through_the_driver_and_ctrl_c_only_shows_a_hint()
{
    let mut state = stopped();
    assert_eq!(state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL)), []);
    assert_eq!(state.message, Some(Message::info(QUIT_HINT)));
    assert!(!state.take_flow().quit);

    assert_eq!(state.update(key_with(KeyCode::Char('q'), KeyModifiers::CONTROL)), []);
    assert!(!state.take_flow().quit);

    // A launched program is alive: `q` asks before killing it.
    assert_eq!(state.update(key(KeyCode::Char('q'))), []);
    assert_eq!(state.message, Some(Message::info(KILL_PROMPT)));
    assert!(!state.take_flow().quit);
    assert_eq!(state.update(key(KeyCode::Char('y'))), vec![Cmd::Quit]);
    assert!(state.take_flow().quit);
}

#[test]
fn ctrl_c_interrupts_a_running_program_and_never_quits()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.take_flow();
    assert_eq!(state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL)), []);
    let flow = state.take_flow();
    assert!(flow.interrupt && !flow.quit);
    assert_eq!(state.message, None, "no quit hint while the program runs");

    // Before the first stop the startup lines may be running the program.
    let mut starting = AppState::new("");
    starting.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(starting.take_flow().interrupt);
}

#[test]
fn two_ctrl_c_within_a_second_at_a_stop_ask_to_quit_and_only_y_quits()
{
    let ctrl_c = || key_with(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let mut state = stopped();
    state.update(ctrl_c());
    assert!(!state.take_flow().interrupt, "a stopped program is not interrupted");
    assert_eq!(state.message, Some(Message::info(QUIT_HINT)));
    state.update(ctrl_c());
    assert_eq!(state.message, Some(Message::info(QUIT_PROMPT)));
    assert_eq!(state.confirm, Some(Confirm::Quit));

    // Any other key closes the prompt and does nothing else.
    assert_eq!(state.update(key(KeyCode::Char('2'))), []);
    assert_eq!(state.confirm, None);
    assert_eq!(state.focus, PaneId::Source, "the closing key is not also a focus key");
    assert!(!state.take_flow().quit);

    state.update(ctrl_c());
    state.update(ctrl_c());
    assert_eq!(state.update(key(KeyCode::Char('y'))), vec![Cmd::Quit]);
    assert!(state.take_flow().quit);
}

#[test]
fn ctrl_c_presses_more_than_a_second_apart_only_show_the_hint()
{
    let mut state = stopped();
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let long_ago = state.last_ctrl_c.and_then(|at| at.checked_sub(DOUBLE_CTRL_C * 2));
    state.last_ctrl_c = long_ago;
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(state.confirm, None);
    assert_eq!(state.message, Some(Message::info(QUIT_HINT)));
}

#[test]
fn sigterm_and_sighup_quit_as_q_does_and_sigcont_redraws_everything()
{
    for signal in [Signal::Terminate, Signal::Hangup] {
        let mut state = stopped();
        assert_eq!(state.update(Msg::Signal(signal)), vec![Cmd::Quit], "{signal:?}");
        assert!(state.take_flow().quit, "{signal:?}");
    }
    let mut state = stopped();
    assert_eq!(state.update(Msg::Signal(Signal::Continue)), []);
    let flow = state.take_flow();
    assert!(flow.clear && flow.redraw && !flow.quit);
}

#[test]
fn ctrl_z_at_a_stop_suspends_at_once()
{
    for msg in [
        key_with(KeyCode::Char('z'), KeyModifiers::CONTROL),
        Msg::Signal(Signal::Suspend),
    ] {
        let mut state = stopped();
        state.update(msg);
        let flow = state.take_flow();
        assert!(flow.suspend && !flow.interrupt && !flow.quit);
        assert!(!state.layout.zoomed, "Ctrl-Z is not `z`");
    }
}

#[test]
fn ctrl_z_while_running_interrupts_first_and_suspends_at_the_stop()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.take_flow();
    state.update(key_with(KeyCode::Char('z'), KeyModifiers::CONTROL));
    let flow = state.take_flow();
    assert!(flow.interrupt && !flow.suspend);
    assert_eq!(state.message, Some(Message::info(SUSPEND_WAIT)));

    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    let flow = state.take_flow();
    assert!(flow.suspend, "the stop the interrupt caused suspends");
    assert_eq!(state.message, None);

    // Only once: the next stop does not suspend again.
    state.update(Msg::Engine(breakpoint_stop(3, MAIN_THREAD)));
    assert!(!state.take_flow().suspend);
}

#[test]
fn esc_clears_the_message_and_ctrl_l_asks_for_a_full_redraw()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Failed("the controller stopped".to_owned())));
    assert_eq!(state.message, Some(Message::error("the controller stopped")));
    state.update(key(KeyCode::Esc));
    assert_eq!(state.message, None);

    state.take_flow();
    state.update(key_with(KeyCode::Char('l'), KeyModifiers::CONTROL));
    let flow = state.take_flow();
    assert!(flow.clear && flow.redraw);
    assert_eq!(state.take_flow(), Flow::default(), "taking the flow resets it");
}

#[test]
fn a_resize_redraws_a_failed_read_quits_and_a_release_ends_the_loop()
{
    let mut state = AppState::new("");
    state.update(Msg::Input(Event::Resize(80, 24)));
    assert!(state.take_flow().redraw);
    state.update(Msg::Input(Event::FocusGained));
    assert_eq!(state.take_flow(), Flow::default());

    state.update(Msg::InputFailed("gone".to_owned()));
    assert!(state.take_flow().quit);
    assert_eq!(state.failed.as_deref(), Some("reading the terminal: gone"));

    let mut state = AppState::new("");
    state.update(Msg::Engine(Update::Released(ferros_protocol::payloads::Quit::from(None))));
    assert!(state.take_flow().quit);
}

#[test]
fn a_focused_pane_that_takes_text_gets_the_global_keys()
{
    use crossterm::event::KeyEvent;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use crate::tui::pane::{Help, KeyOutcome, Pane, View};

    struct Search(Vec<KeyCode>);
    impl Pane for Search
    {
        fn id(&self) -> PaneId
        {
            PaneId::Output
        }

        fn render(&self, _: &View<'_>, _: Rect, _: &mut Buffer) {}

        fn handle_key(&mut self, key: KeyEvent, _: &Model) -> KeyOutcome
        {
            self.0.push(key.code);
            KeyOutcome::Handled(Vec::new())
        }

        fn help(&self) -> &'static [Help]
        {
            &[]
        }

        fn captures_text(&self) -> bool
        {
            true
        }
    }

    let mut state = AppState::new("");
    state.panes = Panes::placeholders().with(Box::new(Search(Vec::new())));
    state.update(key(KeyCode::Char('6')));
    assert_eq!(state.focus, PaneId::Output);
    assert_eq!(state.update(key(KeyCode::Char('q'))), [], "q is typed, not quit");
    state.update(key(KeyCode::Tab));
    assert_eq!(state.focus, PaneId::Output);
    assert!(!state.take_flow().quit);
}

// ---- T1: search ----

/// [`stopped_at`] 200×50 with 300 output lines, `needle` on lines 5 and 10 (far above the
/// followed tail), Output focused and drawn.
fn output_to_search() -> AppState
{
    let (mut state, _) = stopped_at(200, 50);
    let text: String = (0..300)
        .map(|at| {
            if at == 5 || at == 10 {
                format!("a needle on {at}\n")
            } else {
                format!("line {at}\n")
            }
        })
        .collect();
    state.update(Msg::Engine(Update::Output(vec![ferros_controller::Output {
        stream: ferros_controller::OutputStream::Stdout,
        text,
    }])));
    state.update(key(KeyCode::Char('6')));
    drawn(&mut state, 200, 50);
    state.take_flow();
    state
}

fn search_for(state: &mut AppState, query: &str)
{
    state.update(key(KeyCode::Char('/')));
    for c in query.chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter));
}

fn message(state: &AppState) -> &str
{
    state.message.as_ref().map_or("", |message| message.text.as_str())
}

#[test]
fn search_in_output_finds_a_line_not_on_screen_and_scrolls_to_it()
{
    let mut state = output_to_search();
    let before = drawn(&mut state, 200, 50);
    assert!(!text(&before).contains("needle"), "the needle starts off screen");

    state.update(key(KeyCode::Char('/')));
    state.update(key(KeyCode::Char('n')));
    assert_eq!(state.search_line.as_deref(), Some("n"), "n is typed, not step over");
    assert!(text(&drawn(&mut state, 200, 50)).contains("/n"), "the search line is shown");
    for c in "eedle".chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter));
    assert_eq!(state.search_line, None);

    let after = drawn(&mut state, 200, 50);
    let at = find(&after, "needle on 5").expect("the first match is scrolled to");
    assert_style(
        &after,
        at,
        6,
        state.theme.style(Role::Match).patch(state.theme.style(Role::Normal)),
    );
    assert!(message(&state).contains("1/2"), "{}", message(&state));
}

#[test]
fn next_and_previous_match_wrap_with_a_search_wrapped_message()
{
    let mut state = output_to_search();
    // From the followed tail nothing is below: the search wraps to the first match.
    search_for(&mut state, "NEEDLE");
    assert!(message(&state).starts_with("no match"), "an uppercase query is exact");
    search_for(&mut state, "needle");
    assert!(message(&state).starts_with(SEARCH_WRAPPED), "{}", message(&state));
    assert!(text(&drawn(&mut state, 200, 50)).contains("needle on 5"));

    state.update(key(KeyCode::Char(']')));
    assert_eq!(message(&state), "/needle  2/2");
    assert!(text(&drawn(&mut state, 200, 50)).contains("needle on 10"));

    state.update(key(KeyCode::Char(']')));
    assert_eq!(message(&state), format!("{SEARCH_WRAPPED}  1/2"));

    state.update(key(KeyCode::Char('[')));
    assert_eq!(message(&state), format!("{SEARCH_WRAPPED}  2/2"));
    state.update(key(KeyCode::Char('[')));
    assert_eq!(message(&state), "/needle  1/2");
}

#[test]
fn esc_clears_the_search_and_its_highlight()
{
    let mut state = output_to_search();
    search_for(&mut state, "needle");
    let shown = drawn(&mut state, 200, 50);
    let at = find(&shown, "needle on 5").expect("shown");
    assert!(shown[at].style().add_modifier.contains(ratatui::style::Modifier::UNDERLINED));

    state.update(key(KeyCode::Esc));
    assert_eq!(state.search, None);
    let cleared = drawn(&mut state, 200, 50);
    assert!(
        !cleared[at]
            .style()
            .add_modifier
            .contains(ratatui::style::Modifier::UNDERLINED)
    );
    state.update(key(KeyCode::Char(']')));
    assert_eq!(message(&state), NO_SEARCH);

    // Esc on the open search line closes it without searching.
    state.update(key(KeyCode::Char('/')));
    state.update(key(KeyCode::Char('x')));
    state.update(key(KeyCode::Esc));
    assert_eq!((state.search_line.as_deref(), state.search.as_ref()), (None, None));
}

#[test]
fn search_moves_the_cursor_in_the_list_panes()
{
    let (mut state, _) = stopped_at(200, 50);
    state.update(key(KeyCode::Char('3')));
    search_for(&mut state, "call_once");
    assert!(message(&state).contains("1/"), "{}", message(&state));
    assert_eq!(
        state.update(key(KeyCode::Enter)),
        [Cmd::SelectFrame(1)],
        "the cursor is on the match"
    );

    state.update(key(KeyCode::Char('5')));
    search_for(&mut state, "zzz-nothing");
    assert!(message(&state).starts_with("no match"), "{}", message(&state));
}

// ---- T2: render ----

#[test]
fn the_focused_pane_has_a_heavy_border_and_a_bracketed_number()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('3')));
    let buffer = render(&state, 80, 24);

    let focus = state.theme.style(Role::Focus);
    let corners = cells_with(&buffer, UNICODE.focused_border.top_left);
    assert_eq!(corners.len(), 1, "one focused pane");
    let corner = corners[0];
    assert_eq!(cells_with(&buffer, UNICODE.focused_border.bottom_right).len(), 1);
    assert_style(&buffer, corner, 3, focus);
    // The frame's title: ` [3 Stack] ` after the corner.
    let title = Position::new(corner.x + 2, corner.y);
    let label: String = (0..9).map(|i| buffer[(title.x + i, title.y)].symbol()).collect();
    assert_eq!(label, "[3 Stack]");
    assert_style(&buffer, title, 9, focus);
    assert!(find(&buffer, "[1 Source]").is_none());
}

#[test]
fn an_error_message_has_the_error_word_and_the_error_role()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Failed("waiting failed".to_owned())));
    let buffer = render(&state, 80, 24);
    let at = find(&buffer, "error: waiting failed").expect("error line");
    assert_eq!(at.y, 22, "the message line is second from the bottom");
    assert_style(&buffer, at, 21, state.theme.style(Role::Error));
}

#[test]
fn every_size_uses_only_named_colors_and_monochrome_uses_none()
{
    let color = stopped();
    let mono = stopped().styled(Theme::monochrome(), &ASCII);
    for (width, height) in SIZES {
        assert_named_colors(&render(&color, width, height));
        let buffer = render(&mono, width, height);
        assert_no_color(&buffer);
        assert!(text(&buffer).is_ascii(), "the ASCII set draws only ASCII at {width}x{height}");
    }
}

#[test]
fn the_ascii_set_draws_arrow_key_labels_in_ascii()
{
    // Output and Console list `↑↓/jk` in the hints line; the overlay's own hint and its
    // footer name the arrows too.
    for keys in [&['6'][..], &['7'], &['7', '?']] {
        let mut state = stopped().styled(Theme::monochrome(), &ASCII);
        for &key_char in keys {
            state.update(key(KeyCode::Char(key_char)));
        }
        for (width, height) in SIZES {
            let screen = text(&render(&state, width, height));
            assert!(screen.is_ascii(), "{keys:?} at {width}x{height}:\n{screen}");
        }
        assert!(text(&render(&state, 200, 50)).contains("^v"), "{keys:?}: the arrows as ^v");
    }
}

#[test]
fn snapshot_starting()
{
    snapshot_sizes!("starting", &mut AppState::new("launched process 4242"));
}

#[test]
fn snapshot_stopped_at_a_breakpoint()
{
    snapshot_sizes!("stopped", &mut stopped());
}

#[test]
fn snapshot_stopped_ascii_with_an_error()
{
    let mut state = stopped().styled(Theme::monochrome(), &ASCII);
    state.update(key(KeyCode::Char('2')));
    state.update(Msg::Engine(Update::Failed("the controller stopped".to_owned())));
    snapshot_sizes!("stopped_ascii_error", &mut state);
}

fn panicked() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(panic_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

#[test]
fn snapshot_stopped_on_a_panic()
{
    snapshot_sizes!("panicked", &mut panicked());
}

#[test]
fn a_panic_stop_shows_the_strip_the_stop_message_and_the_stack_from_the_users_frame()
{
    let mut state = panicked();
    let buffer = render(&state, 80, 24);
    let screen = text(&buffer);
    let title = find(&buffer, "panicked").expect("the strip's title");
    let message = find(&buffer, "dx-demo panic: --panic").expect("the panic message");
    assert_eq!(message.y, title.y + 1, "the message is the strip's first line\n{screen}");
    let place = find(&buffer, "at src/main.rs:166 · thread 1 · c lets the panic unwind").expect("the place");
    assert_eq!(place.y, title.y + 2, "{screen}");
    // The strip is between Source and the panes under it.
    let source = find(&buffer, "[1 Source]").expect("Source");
    let variables = find(&buffer, "2 Variables").expect("Variables");
    assert!(source.y < title.y && title.y < variables.y, "{screen}");
    assert_eq!(
        message_text(&buffer),
        "■ stopped: panic (catch panic is on; P turns it off)",
        "{screen}"
    );
    // The panic machinery is folded and scrolled past: the stack starts at `explode`.
    state.update(key(KeyCode::Char('3')));
    let buffer = render(&state, 80, 24);
    let stack = find(&buffer, "[3 Stack]").expect("Stack focused");
    let first = row_text(&buffer, stack.y + 1);
    assert!(first.contains("▶ 2  dx_demo::explode"), "{first:?}\n{}", text(&buffer));
    assert!(find(&buffer, "panic_fmt").is_none(), "{}", text(&buffer));

    // A resume takes the strip away; the next breakpoint stop does not bring it back.
    state.update(Msg::Engine(Update::Running { thread: None }));
    assert!(find(&render(&state, 80, 24), "panicked").is_none());
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert!(find(&render(&state, 80, 24), "panicked").is_none());
    assert!(!state.layout.panic_strip);
}

#[test]
fn the_narrow_strip_is_one_line_and_zoom_hides_it()
{
    let mut state = panicked();
    state.resized(Size::new(60, 16));
    let buffer = render(&state, 60, 16);
    let line = find(&buffer, "panicked: dx-demo panic: --panic").expect("the one-line strip");
    assert_eq!(line.y, 1, "the strip is the body's first row\n{}", text(&buffer));
    state.update(key(KeyCode::Char('z')));
    let buffer = render(&state, 60, 16);
    assert!(find(&buffer, "panicked").is_none(), "{}", text(&buffer));
}

#[test]
fn a_click_on_the_strip_does_nothing_and_a_click_under_it_lands_on_the_drawn_pane()
{
    let mut state = panicked();
    state.resized(Size::new(80, 24));
    let buffer = drawn(&mut state, 80, 24);
    let message = find(&buffer, "dx-demo panic").expect("the strip");
    assert_eq!(state.update(click(message)), []);
    assert_eq!(state.focus, PaneId::Source, "the strip is no pane");
    let at = find(&buffer, "dx_demo::main").expect("frame 3 is shown");
    assert_eq!(state.update(click(at)), [Cmd::SelectFrame(3)]);
}

fn row_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String
{
    (buffer.area.left()..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// The message line (second from the bottom), trimmed.
fn message_text(buffer: &ratatui::buffer::Buffer) -> String
{
    row_text(buffer, buffer.area.bottom() - 2).trim().to_owned()
}

#[test]
fn the_start_stop_has_no_event_and_a_breakpoint_list_replaces_the_known_one()
{
    let mut state = AppState::new("");
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.event = None;
    snapshot.selected_thread = None;
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    assert_eq!(state.model.run, RunState::Stopped);
    assert_eq!(state.model.event, None);
    assert_eq!(state.model.selected_thread, None);
    assert!(text(&render(&state, 80, 24)).contains("STOPPED  at entry"));

    state.update(Msg::Engine(Update::Breakpoints(vec![breakpoint(
        4,
        "src/lib.rs",
        9,
        "dx_demo::scale",
    )])));
    let ids: Vec<_> = state.model.breakpoints.iter().map(|bp| bp.id).collect();
    assert_eq!(ids, [LogicalBreakpointId::new(4)]);
}

// ---- T1: mouse ----

/// [`stopped`] on a `width`×`height` terminal, drawn once so the panes know their rows,
/// with the reads that draw asks for taken, as the event loop takes them.
fn stopped_at(width: u16, height: u16) -> (AppState, ratatui::buffer::Buffer)
{
    let mut state = stopped();
    state.resized(Size::new(width, height));
    state.take_flow();
    let buffer = drawn(&mut state, width, height);
    (state, buffer)
}

/// Draw `state` and take the reads the draw asks for.
fn drawn(state: &mut AppState, width: u16, height: u16) -> ratatui::buffer::Buffer
{
    let buffer = render(state, width, height);
    let _ = state.wants();
    buffer
}

#[test]
fn a_click_on_a_frame_row_focuses_stack_and_selects_that_frame()
{
    let (mut state, buffer) = stopped_at(200, 50);
    let at = find(&buffer, "core::ops::function::FnOnce::call_once").expect("frame 1 is shown");
    assert_eq!(state.update(click(at)), [Cmd::SelectFrame(1)]);
    assert_eq!(state.focus, PaneId::Stack);
    assert!(state.take_flow().redraw);
}

#[test]
fn a_click_on_a_tab_focuses_its_pane()
{
    // Compact: the bottom-right group holds Stack, Threads, Breakpoints, Output and Console.
    let (mut state, buffer) = stopped_at(80, 24);
    let at = find(&buffer, "4 Thr").expect("the Threads tab");
    assert_eq!(state.update(click(at)), []);
    assert_eq!(state.focus, PaneId::Threads);
    let screen = text(&render(&state, 80, 24));
    assert!(screen.contains("[4 Thr"), "the group shows Threads now\n{screen}");
}

#[test]
fn a_click_on_a_border_focuses_the_pane_without_acting_on_a_row()
{
    let (mut state, buffer) = stopped_at(200, 50);
    let title = find(&buffer, "3 Stack").expect("the Stack title");
    assert_eq!(state.update(click(title)), []);
    assert_eq!(state.focus, PaneId::Stack);
}

#[test]
fn the_wheel_scrolls_the_pane_under_the_pointer_and_leaves_focus()
{
    let (mut state, buffer) = stopped_at(200, 50);
    let title = find(&buffer, "3 Stack").expect("the Stack title");
    let inside = Position::new(title.x, title.y + 1);
    assert_eq!(state.update(wheel(true, inside)), []);
    assert_eq!(state.focus, PaneId::Source, "the wheel never moves focus");
    // The Stack cursor moved down to the last frame: Enter there selects it.
    state.update(key(KeyCode::Char('3')));
    let last = state.model.frames.len() - 1;
    assert_eq!(state.update(key(KeyCode::Enter)), [Cmd::SelectFrame(last)]);
    state.update(wheel(false, inside));
    assert_eq!(state.update(key(KeyCode::Enter)), [Cmd::SelectFrame(last.saturating_sub(3))]);
}

#[test]
fn with_the_mouse_off_no_mouse_event_acts()
{
    let (state, buffer) = stopped_at(200, 50);
    let mut state = state.with_mouse(false);
    let at = find(&buffer, "core::ops::function::FnOnce::call_once").expect("frame 1");
    assert_eq!(state.update(click(at)), []);
    assert_eq!(state.update(wheel(true, at)), []);
    assert_eq!(state.focus, PaneId::Source);
    assert!(!state.take_flow().redraw);

    // `:mouse on` turns it back on and says so.
    state.set_mouse(true);
    assert!(state.mouse);
    assert_eq!(state.message, Some(Message::info("mouse: on")));
    assert_eq!(state.update(click(at)), [Cmd::SelectFrame(1)]);
    state.set_mouse(false);
    assert!(!state.mouse);
    assert_eq!(state.message, Some(Message::info("mouse: off")));
}

#[test]
fn a_click_on_the_status_bar_a_too_small_screen_or_the_quit_prompt_does_nothing()
{
    let (mut state, _) = stopped_at(200, 50);
    assert_eq!(state.update(click(Position::new(20, 0))), []);
    assert_eq!(state.update(click(Position::new(20, 49))), [], "the hints line");
    assert_eq!(state.focus, PaneId::Source);

    let (mut small, _) = stopped_at(50, 12);
    assert_eq!(small.update(click(Position::new(25, 6))), []);
    assert_eq!(small.focus, PaneId::Source);

    let (mut prompt, buffer) = stopped_at(200, 50);
    prompt.confirm = Some(Confirm::Quit);
    let at = find(&buffer, "core::ops::function::FnOnce::call_once").expect("frame 1");
    assert_eq!(prompt.update(click(at)), []);
    assert_eq!(prompt.confirm, Some(Confirm::Quit), "only a key answers the prompt");
}

#[test]
fn a_click_on_a_thread_row_selects_that_thread()
{
    let (mut state, buffer) = stopped_at(200, 50);
    // The Threads rows name each thread by its id; the worker is the second row.
    let threads = find(&buffer, "4 Threads").expect("the Threads title");
    let row = Position::new(threads.x, threads.y + 2);
    assert_eq!(state.update(click(row)), [Cmd::SelectThread(WORKER_THREAD)]);
    assert_eq!(state.focus, PaneId::Threads);
    let first = Position::new(threads.x, threads.y + 1);
    assert_eq!(state.update(click(first)), [], "the selected thread is selected already");
}

#[test]
fn a_click_on_a_breakpoint_row_selects_it()
{
    let (mut state, _) = stopped_at(200, 50);
    state.update(Msg::Engine(Update::Breakpoints(vec![
        breakpoint(1, "src/main.rs", 206, "dx_demo::main"),
        breakpoint(2, "src/lib.rs", 9, "dx_demo::scale"),
    ])));
    let buffer = drawn(&mut state, 200, 50);
    let at = find(&buffer, "lib.rs:9").expect("breakpoint 2's row");
    assert_eq!(state.update(click(at)), []);
    assert_eq!(state.focus, PaneId::Breakpoints);
    assert_eq!(
        state.update(key(KeyCode::Char('x'))),
        [Cmd::DeleteBreakpoint(LogicalBreakpointId::new(2))]
    );
    // The header row selects nothing.
    let header = Position::new(at.x, at.y - 2);
    state.update(click(header));
    assert_eq!(
        state.update(key(KeyCode::Char('x'))),
        [Cmd::DeleteBreakpoint(LogicalBreakpointId::new(2))]
    );
}

// ---- the `:` line's errors and history ----

fn command_error(state: &mut AppState, error: &str)
{
    state.update(Msg::Engine(Update::Console(crate::tui::msg::ConsoleText {
        input: Some("frame 9".to_owned()),
        output: String::new(),
        error: Some(error.to_owned()),
        hint: None,
    })));
}

/// An error with a hint names it on the message line; the hint itself is in the Console.
#[test]
fn a_command_error_with_a_hint_points_at_the_console()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Console(crate::tui::msg::ConsoleText {
        input: Some("delete 9".to_owned()),
        output: String::new(),
        error: Some("no breakpoint 9".to_owned()),
        hint: Some("Run `breakpoints` to list the breakpoint ids.".to_owned()),
    })));
    assert_eq!(state.message, Some(Message::error("no breakpoint 9; hint in Console (7)")));
}

#[test]
fn a_command_error_stays_for_five_seconds_by_a_fake_clock()
{
    let mut state = stopped();
    command_error(&mut state, "no frame 9");
    assert_eq!(state.message, Some(Message::error("no frame 9")));
    let start = Instant::now();
    assert_eq!(
        state.tick(start),
        Some(start + ERROR_SHOWN),
        "the clock starts at the first tick"
    );
    assert_eq!(
        state.tick(start + ERROR_SHOWN.saturating_sub(Duration::from_millis(1))),
        Some(start + ERROR_SHOWN)
    );
    assert_eq!(state.message, Some(Message::error("no frame 9")));
    state.take_flow();
    assert_eq!(state.tick(start + ERROR_SHOWN), None);
    assert_eq!(state.message, None);
    assert!(state.take_flow().redraw);
}

#[test]
fn a_command_error_goes_at_the_next_key_and_the_key_still_acts()
{
    let mut state = stopped();
    command_error(&mut state, "no frame 9");
    state.tick(Instant::now());
    state.update(key(KeyCode::Char('2')));
    assert_eq!(state.message, None);
    assert_eq!(state.focus, PaneId::from_number(2).expect("pane 2"));
    assert_eq!(state.tick(Instant::now()), None);
}

#[test]
fn a_message_that_replaces_the_error_is_not_cleared_by_its_timer()
{
    let mut state = stopped();
    command_error(&mut state, "no frame 9");
    let start = Instant::now();
    state.tick(start);
    state.update(Msg::Engine(Update::Message("breakpoint 2 set".to_owned())));
    assert_eq!(state.tick(start + ERROR_SHOWN), None);
    assert_eq!(state.message, Some(Message::info("breakpoint 2 set")));
}

#[test]
fn a_line_run_from_the_command_line_is_added_to_the_history()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char(':')));
    for c in "bt".chars() {
        state.update(key(KeyCode::Char(c)));
    }
    assert_eq!(state.update(key(KeyCode::Enter)), [Cmd::RunCommand("bt".to_owned())]);
    assert_eq!(state.history.get(0), Some("bt"));

    state.update(key(KeyCode::Char(':')));
    state.update(key(KeyCode::Up));
    assert_eq!(state.command_line.as_ref().map(CommandLine::text), Some("bt"));
}

#[test]
fn tab_on_the_command_line_completes_instead_of_moving_focus()
{
    let mut state = stopped();
    let focus = state.focus;
    state.update(key(KeyCode::Char(':')));
    state.update(key(KeyCode::Char('b')));
    state.update(key(KeyCode::Char('r')));
    state.update(key(KeyCode::Tab));
    assert_eq!(state.command_line.as_ref().map(CommandLine::text), Some("break"));
    assert_eq!(state.focus, focus);
}

// ---- T1: run control (#830) ----

#[test]
fn n_at_a_stop_sends_a_step_and_run_keys_wait_for_its_answer()
{
    use ferros_controller::ResumeMode;

    use crate::tui::actions::run::{IN_FLIGHT_HINT, RUNNING_HINT};

    let mut state = stopped();
    assert_eq!(state.update(key(KeyCode::Char('n'))), vec![Cmd::Resume(ResumeMode::StepOver)]);
    // Sent, not answered: a second key only says so, as the REPL refuses a command mid-run.
    assert_eq!(state.update(key(KeyCode::Char('c'))), []);
    assert_eq!(state.message, Some(Message::info(IN_FLIGHT_HINT)));
    assert_eq!(state.update(key(KeyCode::F(10))), []);

    state.update(Msg::Engine(Update::Running {
        thread: Some(MAIN_THREAD),
    }));
    assert_eq!(state.update(key(KeyCode::Char('s'))), []);
    assert_eq!(state.message, Some(Message::info(RUNNING_HINT)));

    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert_eq!(state.update(key(KeyCode::F(5))), vec![Cmd::Resume(ResumeMode::Continue)]);
}

#[test]
fn a_refused_resume_frees_the_run_keys_and_shows_why()
{
    use ferros_controller::ResumeMode;

    let mut state = stopped();
    state.update(key(KeyCode::Char('f')));
    state.update(Msg::Engine(Update::Refused("cannot resume: no".to_owned())));
    assert_eq!(state.message, Some(Message::info("cannot resume: no")));
    assert_eq!(
        state.update(key(KeyCode::Char('i'))),
        vec![Cmd::Resume(ResumeMode::StepInstruction(MAIN_THREAD))]
    );
}

#[test]
fn ctrl_c_and_f6_interrupt_while_a_resume_is_in_flight()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('c')));
    state.take_flow();
    // The driver may be blocked in the resume: the interrupt goes through the interrupter.
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(state.take_flow().interrupt);
    state.update(key(KeyCode::F(6)));
    assert!(state.take_flow().interrupt);
}

#[test]
fn r_relaunches_after_an_exit_and_asks_first_while_the_program_lives()
{
    use crate::tui::actions::run::RELAUNCH_PROMPT;

    let mut state = stopped();
    assert_eq!(state.update(key(KeyCode::Char('r'))), []);
    assert_eq!(state.message, Some(Message::info(RELAUNCH_PROMPT)));
    assert_eq!(state.update(key(KeyCode::Char('n'))), [], "any other key stays");
    assert_eq!(state.confirm, None);
    state.update(key(KeyCode::Char('r')));
    assert_eq!(state.update(key(KeyCode::Char('y'))), vec![Cmd::Relaunch]);

    // The kill's exit does not answer the relaunch; the new entry stop does.
    state.update(Msg::Engine(Update::Exited(StopEvent::Killed { signal: 9 })));
    assert_eq!(state.pending, Some(crate::tui::actions::run::Pending::Relaunch));
    state.update(Msg::Engine(breakpoint_stop(3, MAIN_THREAD)));
    assert_eq!(state.pending, None);

    state.update(Msg::Engine(Update::Exited(StopEvent::Exited { code: 0 })));
    assert_eq!(
        state.update(key(KeyCode::Char('r'))),
        vec![Cmd::Relaunch],
        "no question after an exit"
    );
}

#[test]
fn q_quits_at_once_after_an_exit_and_asks_before_detaching_an_attach()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Exited(StopEvent::Exited { code: 0 })));
    assert_eq!(state.update(key(KeyCode::Char('q'))), vec![Cmd::Quit]);

    let mut attached = AppState::new("");
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.status.ownership = Some(ferros_controller::ProcessOwnership::Attached);
    attached.update(Msg::Engine(Update::Stopped(snapshot)));
    assert_eq!(attached.update(key(KeyCode::Char('q'))), Vec::<Cmd>::new(), "q asks first");
    assert_eq!(attached.confirm, Some(Confirm::Detach));
    assert_eq!(
        attached.message,
        Some(Message::info(crate::tui::actions::attach::DETACH_PROMPT))
    );
    assert_eq!(attached.update(key(KeyCode::Char('y'))), vec![Cmd::Quit], "y detaches");
}

// ---- states: exited, lost program ----

fn exited(code: i32) -> AppState
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.update(Msg::Engine(Update::Exited(StopEvent::Exited { code })));
    state.take_flow();
    state
}

fn lost() -> AppState
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.update(Msg::Engine(Update::Lost(
        "waiting for the program failed: the task port died".to_owned(),
    )));
    state.take_flow();
    state
}

#[test]
fn an_exit_shows_its_code_keeps_the_panes_dimmed_and_offers_relaunch()
{
    let state = exited(7);
    let buffer = render(&state, 120, 34);
    let screen = text(&buffer);
    assert!(
        screen.lines().next().is_some_and(|bar| bar.contains("□ EXITED  code 7")),
        "{screen}"
    );
    assert!(screen.contains("program exited"), "Source says the program exited\n{screen}");
    let hints = screen.lines().last().unwrap_or_default();
    assert!(hints.contains("r relaunch") && hints.contains("q quit"), "{hints}");
    // The last stop's values stay, dimmed.
    let at = find(&buffer, "maybe_len").expect("the last stop's local stays");
    assert_style(&buffer, at, 9, state.theme.style(Role::Dim));
}

#[test]
fn a_kill_shows_the_signal_that_ended_the_program()
{
    let mut state = stopped().with_signal_names(|signal| (signal == 9).then_some("SIGKILL"));
    state.update(Msg::Engine(Update::Exited(StopEvent::Killed { signal: 9 })));
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("□ EXITED  killed by SIGKILL"), "{screen}");
}

#[test]
fn a_lost_program_opens_the_modal_and_q_quits_at_once()
{
    let mut state = lost();
    assert!(state.lost.is_some());
    let screen = text(&render(&state, 120, 34));
    assert!(
        screen.contains("the debugger lost the program: waiting for the program failed"),
        "{screen}"
    );
    assert!(screen.contains("r relaunch · q quit"), "{screen}");
    // Other keys are dropped while it is open.
    assert_eq!(state.update(key(KeyCode::Char('c'))), []);
    assert_eq!(state.update(key(KeyCode::Tab)), []);
    assert_eq!(state.focus, PaneId::Source);
    assert_eq!(state.update(key(KeyCode::Char('q'))), [Cmd::Quit]);
    assert!(state.take_flow().quit, "q quits without a question");
}

#[test]
fn r_on_the_lost_modal_relaunches_and_the_new_stop_closes_it()
{
    let mut state = lost();
    assert_eq!(state.update(key(KeyCode::Char('r'))), [Cmd::Relaunch]);
    assert_eq!(state.update(key(KeyCode::Char('r'))), [], "one relaunch at a time");
    assert!(state.lost.is_some(), "open until the relaunch stops");
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert!(state.lost.is_none());
    assert_eq!(state.model.run, RunState::Stopped);
}

#[test]
fn the_lost_modal_keeps_ctrl_l_and_ctrl_c_and_drops_clicks()
{
    let mut state = lost();
    state.update(key_with(KeyCode::Char('l'), KeyModifiers::CONTROL));
    assert!(state.take_flow().clear);
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(state.take_flow().interrupt, "the program may still run");
    assert_eq!(state.update(click(Position::new(10, 10))), []);
}

#[test]
fn an_attached_process_lost_offers_only_quit()
{
    let mut state = AppState::new("attached to process 4242");
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.status.ownership = Some(ferros_controller::ProcessOwnership::Attached);
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.update(Msg::Engine(Update::Lost("the controller thread has stopped".to_owned())));
    assert_eq!(state.update(key(KeyCode::Char('r'))), []);
    let screen = text(&render(&state, 120, 34));
    assert!(!screen.contains("r relaunch ·"), "{screen}");
    assert_eq!(state.update(key(KeyCode::Char('q'))), [Cmd::Quit]);
}

#[test]
fn snapshot_exited()
{
    snapshot_sizes!("exited", &mut exited(7));
}

#[test]
fn snapshot_lost_program()
{
    snapshot_sizes!("lost", &mut lost());
}

// ---- T1: stop history (#852) ----

/// A single-step stop on the main thread at `line` of `src/main.rs`.
fn step_stop(stop_generation: u64, line: u32) -> Update
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(stop_generation, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.event = Some(StopEvent::SingleStep { thread: MAIN_THREAD });
    snapshot.details.breakpoint = None;
    snapshot.details.position.line = Some(line);
    Update::Stopped(snapshot)
}

/// Stopped at breakpoint 1, then five steps to lines 207-211.
fn stepped_five_times() -> AppState
{
    let mut state = stopped();
    for (generation, line) in (2..).zip(207..=211) {
        state.update(Msg::Engine(Update::Running { thread: None }));
        state.update(Msg::Engine(step_stop(generation, line)));
    }
    state.take_flow();
    state
}

#[test]
fn after_five_steps_the_history_lists_five_stops_in_order()
{
    let mut state = stepped_five_times();
    let steps: Vec<String> = state
        .stops
        .stops()
        .filter(|record| record.reason == "step")
        .map(|record| format!("{} {}", record.number, record.row()))
        .collect();
    let expected: Vec<String> = (2..=6_u64)
        .zip(207..=211)
        .map(|(number, line)| format!("{number} {number:>4}     0:00  step  thread 1  dx_demo::main  src/main.rs:{line}"))
        .collect();
    assert_eq!(steps, expected);
    assert_eq!(state.stops.stops().len(), 6, "the breakpoint stop and the five steps");

    // `H` lists them, oldest first.
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    assert!(state.stops.is_open());
    let screen = text(&render(&state, 120, 34));
    let rows: Vec<usize> = (207..=211)
        .map(|line| {
            screen
                .find(&format!("step  thread 1  dx_demo::main  src/main.rs:{line}"))
                .unwrap_or_else(|| panic!("line {line} listed:\n{screen}"))
        })
        .collect();
    assert!(rows.is_sorted(), "in order:\n{screen}");
}

#[test]
fn enter_in_the_history_shows_that_stops_line_in_source_and_esc_closes_it()
{
    let mut state = stepped_five_times();
    state.update(key(KeyCode::Char('3')));
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    // Other keys are the overlay's: `c` does not continue.
    assert_eq!(state.update(key(KeyCode::Char('c'))), []);
    assert!(state.stops.is_open());
    state.update(key(KeyCode::Up));
    state.update(key(KeyCode::Up));
    assert_eq!(state.update(key(KeyCode::Enter)), []);
    assert!(!state.stops.is_open());
    assert_eq!(state.focus, PaneId::Source, "Enter shows the line in Source");
    assert_eq!(
        state.panes.get(PaneId::Source).breakpoint_line(&state.model),
        Some(("src/main.rs".to_owned(), 209))
    );
    assert_eq!(state.model.stop_generation, 6, "read-only: the current stop stays");

    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    state.update(key(KeyCode::Esc));
    assert!(!state.stops.is_open());
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    assert!(!state.stops.is_open(), "H closes it too");
}

#[test]
fn at_120_columns_every_history_row_ends_with_its_file_and_line()
{
    // A file outside the program's workspace keeps its long absolute path.
    let file = "/Users/someone/.t3/worktrees/ferros/t3-1459cba6-8800f4aa/tools/dx-walkthrough/demo/src/main.rs";
    let mut state = stopped();
    for (generation, line) in (2..).zip(225..=229) {
        let Update::Stopped(mut snapshot) = step_stop(generation, line) else {
            unreachable!()
        };
        snapshot.details.position.file = Some(file.to_owned());
        state.update(Msg::Engine(Update::Running { thread: None }));
        state.update(Msg::Engine(Update::Stopped(snapshot)));
    }
    state.take_flow();
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    let screen = text(&render(&state, 120, 34));
    for line in 225..=229 {
        let row = screen
            .lines()
            .find(|row| row.contains(&format!("main.rs:{line}")))
            .unwrap_or_else(|| panic!("line {line} listed:\n{screen}"));
        assert!(row.contains("dx_demo::main  …"), "start elided: {row}");
        assert!(row.contains(&format!("/dx-walkthrough/demo/src/main.rs:{line} ")), "{row}");
    }
}

#[test]
fn render_stop_history()
{
    let mut state = stepped_five_times();
    state.update(key_with(KeyCode::Char('H'), KeyModifiers::SHIFT));
    snapshot_sizes!("stop_history", &mut state);
}

// ---- startup notices ----

fn console_rows(state: &AppState) -> Vec<String>
{
    state
        .panes
        .get(PaneId::Console)
        .searchable()
        .expect("the Console is searchable")
        .search_rows(&state.model)
}

#[test]
fn startup_notices_go_to_the_console_and_the_first_warning_to_the_message_line()
{
    let mut state = AppState::new("launched process 4242");
    state.startup_notices(&[
        "note: debugging a re-signed copy of /bin/ls: /tmp/ferros-resign/ls".to_owned(),
        "error: config /home/u/.config/ferros/config.toml: a section with an error uses its defaults:\n  \
         session.step_filter: expected a boolean"
            .to_owned(),
        "warning: /usr/local/bin/ferros lacks com.apple.security.cs.debugger".to_owned(),
    ]);
    assert_eq!(
        console_rows(&state),
        [
            "note: debugging a re-signed copy of /bin/ls: /tmp/ferros-resign/ls",
            "error: config /home/u/.config/ferros/config.toml: a section with an error uses its defaults:",
            "  session.step_filter: expected a boolean",
            "warning: /usr/local/bin/ferros lacks com.apple.security.cs.debugger",
        ]
    );
    assert_eq!(
        state.message,
        Some(Message {
            text: "error: config /home/u/.config/ferros/config.toml: a section with an error uses its defaults; see Console"
                .to_owned(),
            role: Role::Error,
        }),
        "the first error or warning, pointing at the rest in the Console"
    );
    assert!(state.take_flow().redraw);
}

#[test]
fn a_startup_note_alone_goes_only_to_the_console()
{
    let mut state = AppState::new("launched process 4242");
    state.startup_notices(&["note: debugging a re-signed copy of /bin/ls: /tmp/ls".to_owned()]);
    assert_eq!(console_rows(&state), ["note: debugging a re-signed copy of /bin/ls: /tmp/ls"]);
    assert_eq!(state.message, None);
}

#[test]
fn a_startup_warning_keeps_a_tui_config_error_on_the_message_line()
{
    let mut state = AppState::new("launched process 4242");
    state.message = Some(Message::error("config: tui.layout: unknown layout"));
    state.startup_notices(&["warning: logging is disabled: denied".to_owned()]);
    assert_eq!(state.message, Some(Message::error("config: tui.layout: unknown layout")));
    assert_eq!(console_rows(&state), ["warning: logging is disabled: denied"]);
    let mut warned = AppState::new("launched process 4242");
    warned.startup_notices(&["warning: logging is disabled: denied".to_owned()]);
    assert_eq!(
        warned.message,
        Some(Message {
            text: "warning: logging is disabled: denied".to_owned(),
            role: Role::Warning,
        })
    );
}

#[test]
fn no_startup_notices_change_nothing()
{
    let mut state = AppState::new("launched process 4242");
    state.take_flow();
    state.startup_notices(&[]);
    assert_eq!(console_rows(&state), Vec::<String>::new());
    assert_eq!(state.message, None);
    assert!(!state.take_flow().redraw);
}
