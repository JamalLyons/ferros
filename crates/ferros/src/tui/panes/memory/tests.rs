//! T1 and T2 tests of the Memory pane: `:memory`, `m` in Variables, paged reads of the rows
//! on screen, unreadable rows and the row width.

use crossterm::event::KeyCode;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::*;
use crate::tui::glyphs::UNICODE;
use crate::tui::msg::{Msg, Update};
use crate::tui::pane;
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, key, render, text};
use crate::tui::theme::Theme;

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

fn reads(cmds: &[Cmd]) -> Vec<(u64, usize)>
{
    cmds.iter()
        .filter_map(|cmd| match cmd {
            Cmd::ReadMemory { address, len } => Some((*address, *len)),
            _ => None,
        })
        .collect()
}

/// The answer to a read of `rows` rows at `address`: row `i` holds bytes `i*16..i*16+16`
/// of `hi there` repeated, or is unreadable where `unreadable(i)`.
fn answer(stop_generation: u64, address: u64, rows: usize, unreadable: impl Fn(usize) -> bool) -> Msg
{
    let text = b"hi there";
    Msg::Engine(Update::Memory {
        stop_generation,
        address,
        rows: (0..rows)
            .map(|i| (!unreadable(i)).then(|| (0..16).map(|b| text[b % text.len()]).collect()))
            .collect(),
    })
}

fn draw(memory: &MemoryPane, model: &Model, width: u16, height: u16) -> Buffer
{
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let view = View {
        model,
        theme: Theme::color(),
        glyphs: &UNICODE,
        focused: true,
        signals: crate::tui::statusbar::no_signal_names,
    };
    let block = pane::frame(PaneId::Memory, None, true, Theme::color(), &UNICODE);
    pane::draw(memory, &view, block, area, &mut buf);
    buf
}

#[test]
fn memory_at_an_address_focuses_the_pane_and_reads_only_the_rows_on_screen()
{
    let mut state = stopped();
    let cmds = type_line(&mut state, "memory 0x1000");
    assert_eq!(state.focus, PaneId::Memory);
    // Before the first draw the pane reads its default height.
    assert_eq!(reads(&cmds), vec![(0x1000, 16 * 16)]);
    assert!(state.wants().is_empty(), "a row is asked for once");

    // Drawn, the pane knows its height: it asks only for the rows not asked yet.
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("9 Memory"), "{screen}");
    let more = reads(&state.wants());
    let height = state.panes.get(PaneId::Memory).footprint();
    assert!(more.iter().all(|&(address, _)| address >= 0x1000 + 16 * 16), "{more:?}");
    assert!(height >= 16, "{height}");
}

#[test]
fn read_rows_show_hex_and_ascii_and_unreadable_rows_show_question_marks()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x1000");
    state.update(answer(1, 0x1000, 16, |i| i == 1));
    let screen = text(&render(&state, 120, 34));
    assert!(
        screen.contains("000000001000  68 69 20 74 68 65 72 65  68 69 20 74 68 65 72 65  hi therehi there"),
        "{screen}"
    );
    assert!(
        screen.contains("000000001010  ?? ?? ?? ?? ?? ?? ?? ??  ?? ?? ?? ?? ?? ?? ?? ??  ????????????????"),
        "{screen}"
    );
    // No error for an unreadable row.
    assert!(state.message.is_none(), "{:?}", state.message);
}

#[test]
fn a_new_stop_drops_every_read_and_a_read_of_an_earlier_stop_is_dropped()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x1000");
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    // The answer to the first stop's read arrives after the second stop.
    state.update(answer(1, 0x1000, 16, |_| false));
    let screen = text(&render(&state, 120, 34));
    assert!(!screen.contains("68 69"), "{screen}");
    // The new stop asked for its rows again.
    assert!(state.panes.get(PaneId::Memory).footprint() >= 16);
    state.update(answer(2, 0x1000, 16, |_| false));
    assert!(text(&render(&state, 120, 34)).contains("hi therehi there"));
}

#[test]
fn a_new_stop_asks_for_the_rows_on_screen_again()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x1000");
    state.update(answer(1, 0x1000, 16, |_| false));
    let cmds = state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert_eq!(reads(&cmds).first().map(|read| read.0), Some(0x1000), "{cmds:?}");
}

#[test]
fn scrolling_down_asks_only_for_the_new_row()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x1000");
    let cmds = state.update(key(KeyCode::Char('j')));
    assert_eq!(reads(&cmds), vec![(0x1000 + 16 * 16, 16)]);
    let cmds = state.update(key(KeyCode::Char('k')));
    assert!(reads(&cmds).is_empty(), "{cmds:?}");
    // Home goes back to the address.
    state.update(key(KeyCode::PageDown));
    state.update(key(KeyCode::Home));
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("000000001000  "), "{screen}");
}

#[test]
fn g_opens_the_command_line_with_memory_typed()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x1000");
    state.update(key(KeyCode::Char('g')));
    assert_eq!(state.command_line.as_ref().map(CommandLine::text), Some("memory "));
    let cmds = type_line_rest(&mut state, "0x2000");
    assert_eq!(reads(&cmds).first().map(|read| read.0), Some(0x2000));
}

use crate::tui::cmdline::CommandLine;

fn type_line_rest(state: &mut AppState, rest: &str) -> Vec<Cmd>
{
    for c in rest.chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter))
}

#[test]
fn memory_of_a_path_asks_the_driver_and_its_answer_shows_the_address()
{
    let mut state = stopped();
    let cmds = type_line(&mut state, "memory text");
    assert_eq!(cmds, vec![Cmd::MemoryOf("text".to_owned())]);
    let cmds = state.update(Msg::Engine(Update::MemoryAddress {
        path: Some("text".to_owned()),
        address: 0x4000,
    }));
    assert_eq!(state.focus, PaneId::Memory);
    assert_eq!(reads(&cmds).first().map(|read| read.0), Some(0x4000));
    assert_eq!(
        state.message.as_ref().map(|message| message.text.as_str()),
        Some("memory at text: 0x4000")
    );
}

#[test]
fn memory_with_a_length_is_the_repl_hexdump_and_no_argument_is_a_usage_error()
{
    let mut state = stopped();
    let cmds = type_line(&mut state, "memory 0x1000 32");
    assert_eq!(cmds, vec![Cmd::RunCommand("memory 0x1000 32".to_owned())]);
    assert_eq!(state.focus, PaneId::Source);
    let cmds = type_line(&mut state, "memory");
    assert_eq!(cmds, []);
    assert!(
        state
            .message
            .as_ref()
            .is_some_and(|message| message.text.contains("usage: memory <address or path>")),
        "{:?}",
        state.message
    );
}

#[test]
fn m_on_a_variables_row_asks_for_the_memory_its_value_points_at()
{
    let mut state = stopped();
    state.update(key(KeyCode::Char('2')));
    let cmds = state.update(key(KeyCode::Char('m')));
    assert_eq!(cmds, vec![Cmd::MemoryOf("maybe_len".to_owned())]);
}

#[test]
fn a_narrow_pane_shows_eight_bytes_a_row_and_an_empty_pane_says_how_to_start()
{
    let mut memory = MemoryPane::new();
    let model = Model::default();
    let screen = text(&draw(&memory, &model, 70, 6));
    assert!(EMPTY.iter().all(|line| screen.contains(line)), "{screen}");

    memory.engine(&Update::MemoryAddress {
        path: None,
        address: 0x1003,
    });
    let screen = text(&draw(&memory, &model, 60, 6));
    assert!(screen.contains("000000001000  "), "{screen}");
    assert!(screen.contains("000000001008  "), "{screen}");
    assert_eq!(memory.width.get(), 8);
    let screen = text(&draw(&memory, &model, 90, 6));
    assert!(screen.contains("000000001010  "), "{screen}");
    assert_eq!(memory.width.get(), 16);
}

#[test]
fn the_row_widths_fit_the_columns_they_are_chosen_for()
{
    assert_eq!(line_width(16, 12), 80);
    assert_eq!(row_width_for(80, 12), 16);
    assert_eq!(row_width_for(79, 12), 8);
    assert_eq!(row_width_for(u16::try_from(line_width(8, 12)).expect("fits"), 12), 8);
    assert_eq!(row_width_for(20, 12), 4);
}

#[test]
fn scrolling_stays_inside_the_address_space()
{
    let mut memory = MemoryPane::new();
    let model = Model::default();
    memory.engine(&Update::MemoryAddress { path: None, address: 8 });
    memory.handle_key(KeyEvent::from(KeyCode::Up), &model);
    assert_eq!(memory.first_row(), 0);
    memory.engine(&Update::MemoryAddress {
        path: None,
        address: u64::MAX,
    });
    memory.handle_key(KeyEvent::from(KeyCode::PageDown), &model);
    assert!(memory.first_row() <= u64::MAX - 15, "{:#x}", memory.first_row());
    assert!(memory.rows_on_screen().all(|address| address % ROW == 0));
}

/// With 8-byte rows and the view starting mid-[`ROW`] (`:memory 0x8`), the reads still cover
/// the last row on screen: found by #861, where the bottom row kept its address and no bytes.
#[test]
fn a_narrow_view_that_starts_mid_row_reads_every_row_on_screen()
{
    let mut memory = MemoryPane::new();
    let model = Model::default();
    memory.engine(&Update::MemoryAddress { path: None, address: 8 });
    // Six bordered lines inside: four rows of eight bytes, 0x8 to 0x27.
    draw(&memory, &model, 60, 6);
    assert_eq!((memory.width.get(), memory.height.get()), (8, 4));
    let reads: Vec<u64> = memory.rows_on_screen().collect();
    assert_eq!(
        reads,
        [0x0, 0x10, 0x20],
        "rows 0x8..0x28 need 16-byte reads at 0x0, 0x10 and 0x20"
    );
}

#[test]
fn memory_in_a_tab_group_shows_its_address_after_the_tabs()
{
    let mut state = stopped();
    type_line(&mut state, "memory 0x16d9aa2f0");
    assert_eq!(state.focus, PaneId::Memory);
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("[9 Memory] 0x16d9aa2f0"), "{screen}");
    insta::assert_snapshot!("memory_in_group@120x34", screen);
}
