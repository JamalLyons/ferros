//! T1 and T2 tests of the Registers pane.

use crossterm::event::KeyCode;
use ferros_controller::{Address, ThreadId};
use ferros_core::backend::mock::arm64_registers;

use super::{READING, RUNNING, Register, thread_registers};
use crate::tui::glyphs::Glyphs;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, key, render, text};
use crate::tui::theme::Theme;

fn registers(pc: u64, sp: u64) -> Vec<Register>
{
    let mut registers = vec![Register::new("pc", pc), Register::new("sp", sp), Register::new("fp", 0x7000)];
    registers.push(Register::new("x0", 42));
    registers
}

fn read(stop_generation: u64, frame: usize, registers: Vec<Register>) -> Msg
{
    Msg::Engine(Update::Registers {
        stop_generation,
        thread: MAIN_THREAD,
        frame,
        registers: Ok(registers),
    })
}

fn asks(cmds: &[Cmd]) -> Vec<&Cmd>
{
    cmds.iter().filter(|cmd| matches!(cmd, Cmd::Registers { .. })).collect()
}

/// A state stopped at stop 1 with Registers opened and focused; the read it asked for.
fn opened() -> (AppState, Vec<Cmd>)
{
    let mut state = AppState::new("dx-demo");
    state.resized(ratatui::layout::Size::new(120, 34));
    let cmds = state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    assert!(asks(&cmds).is_empty(), "an extra pane not opened reads nothing: {cmds:?}");
    let cmds = state.update(key(KeyCode::Char('8')));
    (state, cmds)
}

/// The rows of the screen that name `register` in the Registers pane's format.
fn row_of(screen: &str, register: &str) -> String
{
    screen
        .lines()
        .find(|line| line.contains(&format!(" {register} ")) && line.contains("0x"))
        .unwrap_or_else(|| panic!("no {register} row:\n{screen}"))
        .to_owned()
}

#[test]
fn opening_the_pane_asks_for_the_selected_frame_once()
{
    let (mut state, cmds) = opened();
    assert_eq!(
        asks(&cmds),
        [&Cmd::Registers {
            thread: MAIN_THREAD,
            frame: 0
        }]
    );
    assert!(asks(&state.wants()).is_empty(), "asked once");
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains(READING), "{screen}");
}

#[test]
fn a_read_lists_the_registers_in_hex_and_x_switches_to_decimal()
{
    let (mut state, _) = opened();
    state.update(read(1, 0, registers(0x1_0000_3f2c, 0x8000)));
    let screen = text(&render(&state, 120, 34));
    assert!(row_of(&screen, "pc").contains("pc 0x0000000100003f2c"), "{screen}");
    assert!(screen.contains(" hex "), "the footer names the base:\n{screen}");

    state.update(key(KeyCode::Char('x')));
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("pc 4294983468"), "{screen}");
    assert!(screen.contains("x0 42"), "{screen}");
    assert!(screen.contains(" dec "), "{screen}");
}

#[test]
fn a_register_changed_since_the_last_stop_is_marked_with_a_glyph()
{
    let (mut state, _) = opened();
    state.update(read(1, 0, registers(0x1000, 0x8000)));
    let screen = text(&render(&state, 120, 34));
    assert!(
        !row_of(&screen, "pc").contains('•'),
        "the first stop marks nothing:\n{screen}"
    );

    let cmds = state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert_eq!(asks(&cmds).len(), 1, "a new stop reads again: {cmds:?}");
    state.update(read(2, 0, registers(0x1004, 0x8000)));
    let screen = text(&render(&state, 120, 34));
    assert!(row_of(&screen, "pc").contains("• pc"), "{screen}");
    assert!(!row_of(&screen, "sp").contains('•'), "sp did not change:\n{screen}");

    // The mark is a glyph, so it carries without color and in ASCII.
    let mut ascii =
        std::mem::replace(&mut state, AppState::new("dx-demo")).styled(Theme::monochrome(), Glyphs::select(true));
    ascii.resized(ratatui::layout::Size::new(120, 34));
    let screen = text(&render(&ascii, 120, 34));
    assert!(row_of(&screen, "pc").contains("* pc"), "{screen}");
}

#[test]
fn a_read_of_an_earlier_stop_is_dropped()
{
    let (mut state, _) = opened();
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    state.update(read(1, 0, registers(0x1000, 0x8000)));
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains(READING), "{screen}");
}

#[test]
fn a_caller_frame_is_asked_for_and_named_in_the_footer()
{
    let (mut state, _) = opened();
    state.update(read(1, 0, registers(0x1000, 0x8000)));
    let cmds = state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    assert_eq!(
        asks(&cmds),
        [&Cmd::Registers {
            thread: MAIN_THREAD,
            frame: 1
        }]
    );
    state.update(read(1, 1, vec![Register::new("pc", 0x2000)]));
    let screen = text(&render(&state, 120, 34));
    assert!(row_of(&screen, "pc").contains("0x0000000000002000"), "{screen}");
    assert!(screen.contains("frame 1 · hex"), "{screen}");
}

#[test]
fn running_shows_a_placeholder_and_asks_for_nothing()
{
    let (mut state, _) = opened();
    let cmds = state.update(Msg::Engine(Update::Running { thread: None }));
    assert_eq!(asks(&cmds), Vec::<&Cmd>::new());
    let screen = text(&render(&state, 120, 34));
    // The placeholder wraps in the narrow pane: look for its start.
    assert!(screen.contains(&RUNNING[..28]), "{screen}");
}

#[test]
fn thread_registers_are_named_as_the_repl_names_them()
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(0x1234);
    let listed = thread_registers(ThreadId::new(1), &registers);
    let names: Vec<&str> = listed.iter().map(|register| register.name.as_str()).collect();
    assert_eq!(names[..5], ["pc", "sp", "fp", "lr", "cpsr"]);
    assert_eq!(names[5], "x0");
    assert_eq!(names.last(), Some(&"x28"));
    assert_eq!(listed[0].value, 0x1234);
}

#[test]
fn snapshot_registers_with_a_changed_register()
{
    let (mut state, _) = opened();
    state.update(read(1, 0, registers(0x1000, 0x8000)));
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    state.update(read(2, 0, registers(0x1004, 0x8000)));
    crate::tui::test_util::snapshot_sizes!("registers", &mut state);
}
