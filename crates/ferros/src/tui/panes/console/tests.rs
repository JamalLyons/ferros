//! T1 and T2 tests of the Console pane and the `:` line that feeds it.

use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::*;
use crate::tui::cmdline::CommandLine;
use crate::tui::glyphs::UNICODE;
use crate::tui::msg::{Cmd, Msg};
use crate::tui::pane;
use crate::tui::state::{AppState, RunState};
use crate::tui::test_util::{MAIN_THREAD, assert_style, breakpoint_stop, find, key, key_with, render, text};
use crate::tui::theme::Theme;

fn entry(input: &str, output: &str) -> Update
{
    Update::Console(ConsoleText {
        input: Some(input.to_owned()),
        output: output.to_owned(),
        error: None,
        hint: None,
    })
}

fn draw(console: &ConsolePane, width: u16, height: u16) -> Buffer
{
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let model = Model::default();
    let view = View {
        model: &model,
        theme: Theme::color(),
        glyphs: &UNICODE,
        focused: true,
        signals: crate::tui::statusbar::no_signal_names,
    };
    let block = pane::frame(PaneId::Console, None, true, Theme::color(), &UNICODE);
    pane::draw(console, &view, block, area, &mut buf);
    buf
}

fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

fn type_line(state: &mut AppState, line: &str) -> Vec<Cmd>
{
    state.update(key(KeyCode::Char(':')));
    for c in line.chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter))
}

#[test]
fn an_entry_shows_the_prompt_line_then_its_output_and_an_error_in_the_error_role()
{
    let mut console = ConsolePane::new();
    assert!(console.engine(&entry("print x", "x: u8 = 7\n")));
    assert!(console.engine(&Update::Console(ConsoleText {
        input: Some("bogus".to_owned()),
        output: String::new(),
        error: Some("unknown command 'bogus' (try 'help')".to_owned()),
        hint: None,
    })));
    assert_eq!(
        console.lines(),
        [
            "(ferros) print x",
            "x: u8 = 7",
            "(ferros) bogus",
            "error: unknown command 'bogus' (try 'help')"
        ]
    );
    assert!(!console.engine(&Update::Message("other".to_owned())), "only Console updates");

    let buf = draw(&console, 60, 8);
    let screen = text(&buf);
    assert!(screen.contains("(ferros) print x"), "{screen}");
    assert!(screen.contains("follow"), "{screen}");
    let at = find(&buf, "error: unknown").expect("the error line");
    assert_style(&buf, at, 6, Theme::color().style(Role::Error));
}

#[test]
fn an_empty_console_says_how_to_run_a_command()
{
    let screen = text(&draw(&ConsolePane::new(), 40, 5));
    assert!(screen.contains("(press : to run a command)"), "{screen}");
}

#[test]
fn the_transcript_follows_the_tail_and_scrolling_up_pauses_it()
{
    let mut console = ConsolePane::new();
    let output: String = (0..20).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
    console.engine(&entry("help", &output));
    let screen = text(&draw(&console, 40, 6));
    assert!(screen.contains("line 19"), "follows the tail:\n{screen}");

    let model = Model::default();
    console.handle_key(KeyEvent::from(KeyCode::Char('g')), &model);
    let screen = text(&draw(&console, 40, 6));
    assert!(screen.contains("(ferros) help"), "g goes to the top:\n{screen}");
    assert!(!screen.contains("follow"), "{screen}");

    console.handle_key(KeyEvent::from(KeyCode::Char('G')), &model);
    let screen = text(&draw(&console, 40, 6));
    assert!(screen.contains("line 19") && screen.contains("follow"), "{screen}");
}

#[test]
fn the_transcript_keeps_the_newest_lines_up_to_its_capacity()
{
    let mut console = ConsolePane::new();
    let output: String = (0..CAPACITY + 10).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
    console.engine(&entry("help", &output));
    let lines = console.lines();
    assert_eq!(lines.len(), CAPACITY);
    assert_eq!(lines.last(), Some(&(CAPACITY + 9).to_string().as_str()));
}

#[test]
fn control_characters_in_output_are_shown_never_run()
{
    let mut console = ConsolePane::new();
    console.engine(&entry("print s", "s = \"\x1b[2J\tx\"\n"));
    assert_eq!(console.lines()[1], "s = \"?[2J    x\"");
}

// ---- the `:` line ----

#[test]
fn colon_opens_the_line_enter_sends_it_to_the_driver_and_esc_cancels()
{
    let mut state = stopped();
    assert_eq!(type_line(&mut state, "print x"), [Cmd::RunCommand("print x".to_owned())]);
    assert_eq!(state.command_line, None, "Enter closes the line");

    state.update(key(KeyCode::Char(':')));
    state.update(key(KeyCode::Char('q')));
    assert_eq!(
        state.command_line.as_ref().map(CommandLine::text),
        Some("q"),
        "q types, it does not quit"
    );
    let screen = text(&render(&state, 120, 34));
    assert!(screen.lines().any(|line| line.starts_with(":q")), "{screen}");
    assert_eq!(
        crate::tui::test_util::without_disassembly(state.update(key(KeyCode::Esc))),
        []
    );
    assert_eq!(state.command_line, None);
    assert!(!state.take_flow().quit);
}

#[test]
fn backspace_edits_the_line_and_closes_it_when_empty()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char(':')));
    state.update(key(KeyCode::Char('c')));
    state.update(key(KeyCode::Char('x')));
    state.update(key(KeyCode::Backspace));
    assert_eq!(state.command_line.as_ref().map(CommandLine::text), Some("c"));
    state.update(key(KeyCode::Backspace));
    state.update(key(KeyCode::Backspace));
    assert_eq!(state.command_line, None);
}

#[test]
fn colon_quit_quits_as_q_does_and_a_blank_line_sends_nothing()
{
    let mut state = stopped();
    assert_eq!(type_line(&mut state, "   "), []);
    assert_eq!(type_line(&mut state, "quit"), [Cmd::Quit]);
    assert!(state.take_flow().quit);
}

#[test]
fn ctrl_c_still_reaches_the_global_keymap_while_the_line_is_open()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char(':')));
    state.update(key_with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(state.model.run, RunState::Stopped);
    assert!(state.message.is_some(), "Ctrl-C shows how to quit");
    assert_eq!(
        state.command_line.as_ref().map(CommandLine::text),
        Some(""),
        "the line stays open"
    );
}

#[test]
fn a_failed_command_shows_its_error_on_the_message_line_and_in_the_console()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Console(ConsoleText {
        input: Some("frame 9".to_owned()),
        output: String::new(),
        error: Some("no frame 9".to_owned()),
        hint: None,
    })));
    let message = state.message.clone().expect("a message");
    assert_eq!(message.text, "error: no frame 9");
    assert_eq!(message.role, Role::Error);
    let screen = text(&render(&state, 200, 50));
    assert!(
        screen.contains("(ferros) frame 9"),
        "Console is on screen at 200x50:\n{screen}"
    );
}

#[test]
fn a_failed_entry_with_a_remedy_shows_the_hint_line_after_the_error()
{
    let mut console = ConsolePane::new();
    console.engine(&Update::Console(ConsoleText {
        input: Some("delete 9".to_owned()),
        output: String::new(),
        error: Some("no breakpoint 9".to_owned()),
        hint: Some("Run `breakpoints` to list the breakpoint ids.".to_owned()),
    }));
    assert_eq!(
        console.lines(),
        [
            "(ferros) delete 9",
            "error: no breakpoint 9",
            "hint: Run `breakpoints` to list the breakpoint ids."
        ]
    );
    let buf = draw(&console, 70, 6);
    let at = find(&buf, "hint: Run").expect("the hint line");
    assert_style(&buf, at, 5, Theme::color().style(Role::Normal));
}

/// A long error wraps across rows instead of being cut, and its hint stays on screen
/// below it while the pane follows the tail.
#[test]
fn a_long_error_wraps_and_keeps_its_hint_on_screen()
{
    let mut console = ConsolePane::new();
    console.engine(&entry("help", "line 0\nline 1\nline 2\nline 3\nline 4\nline 5\n"));
    let error = "cannot read the value: the memory at 0x16fdff000 is not mapped in the stopped process".to_owned();
    console.engine(&Update::Console(ConsoleText {
        input: Some("print *p".to_owned()),
        output: String::new(),
        error: Some(error),
        hint: Some("The handle is from an earlier stop. Run `locals` or `backtrace` again.".to_owned()),
    }));
    // 30 columns minus the border: the error and the hint take several rows each.
    let screen = text(&draw(&console, 30, 12));
    for word in [
        "error: cannot read the",
        "0x16fdff000",
        "stopped process",
        "hint: The handle is",
        "again.",
    ] {
        assert!(screen.contains(word), "`{word}` is on screen:\n{screen}");
    }
}

#[test]
fn wrap_breaks_at_spaces_indents_continuations_and_cuts_long_words()
{
    assert_eq!(wrap("short", 10), ["short"]);
    assert_eq!(wrap("short", 0), ["short"]);
    assert_eq!(wrap("error: one two three", 12), ["error: one", "  two three"]);
    assert_eq!(wrap("abcdefghij", 4), ["abcd", "  ef", "  gh", "  ij"]);
    // A space early in the row is no break: the long word after it fills the row.
    assert_eq!(wrap("ab cdefghijkl", 8), ["ab cdefg", "  hijkl"]);
    for row in wrap("hint: Run `breakpoints` to list the breakpoint ids.", 12) {
        assert!(row.width() <= 12, "`{row}` fits");
    }
}
