//! T1 and T2 tests of the Images pane.

use std::path::Path;

use crossterm::event::KeyCode;
use ferros_controller::{Address, BuildIdentity, ImageRole, LoadedImage};
use ferros_core::BuildId;

use super::{EMPTY, NO_UUID, RUNNING, format_address, shorten};
use crate::tui::glyphs::Glyphs;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, key, render, text};
use crate::tui::theme::Theme;

const MAIN: u64 = 0x1_0000_0000;
const LIBSYSTEM: u64 = 0x1_8000_0000;
const PLUGIN: u64 = 0x1_0040_0000;

fn image(path: &str, load_address: u64, role: ImageRole) -> LoadedImage
{
    LoadedImage {
        path: path.into(),
        load_address: Address::new(load_address),
        build_id: BuildIdentity::Known(BuildId::from([0xab; 16])),
        role,
    }
}

fn startup() -> Vec<LoadedImage>
{
    vec![
        image("/work/dx-demo/target/debug/dx-demo", MAIN, ImageRole::MainExecutable),
        image("/usr/lib/libSystem.B.dylib", LIBSYSTEM, ImageRole::Library),
    ]
}

fn with_plugin() -> Vec<LoadedImage>
{
    let mut images = startup();
    let mut plugin = image("/work/dx-demo/target/debug/libplugin.dylib", PLUGIN, ImageRole::Library);
    plugin.build_id = BuildIdentity::Unknown;
    images.push(plugin);
    images
}

fn stop(stop_generation: u64, images: Vec<LoadedImage>) -> Msg
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(stop_generation, MAIN_THREAD) else {
        unreachable!("a stop")
    };
    snapshot.images = images;
    Msg::Engine(Update::Stopped(snapshot))
}

fn debug_info(stop_generation: u64, images: &[u64]) -> Msg
{
    Msg::Engine(Update::DebugInfoImages {
        stop_generation,
        images: Ok(images.to_vec()),
    })
}

fn asks(cmds: &[Cmd]) -> usize
{
    cmds.iter().filter(|cmd| matches!(cmd, Cmd::DebugInfoImages)).count()
}

fn row_of(screen: &str, name: &str) -> String
{
    screen
        .lines()
        .find(|line| line.contains(name) && line.contains("0x"))
        .unwrap_or_else(|| panic!("no {name} row:\n{screen}"))
        .to_owned()
}

/// A state stopped at stop 1 with Images opened and focused; what opening it asked for.
fn opened() -> (AppState, Vec<Cmd>)
{
    let mut state = AppState::new("dx-demo");
    state.resized(ratatui::layout::Size::new(120, 34));
    let cmds = state.update(stop(1, startup()));
    assert_eq!(asks(&cmds), 0, "an extra pane not opened reads nothing: {cmds:?}");
    let cmds = state.update(key(KeyCode::Char('0')));
    (state, cmds)
}

#[test]
fn opening_the_pane_asks_for_debug_info_once_per_stop()
{
    let (mut state, cmds) = opened();
    assert_eq!(asks(&cmds), 1, "{cmds:?}");
    assert_eq!(asks(&state.wants()), 0, "asked once");
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains("2 images · reading dbg"), "{screen}");

    let cmds = state.update(stop(2, startup()));
    assert_eq!(asks(&cmds), 1, "a new stop asks again: {cmds:?}");
}

#[test]
fn rows_show_the_load_address_the_path_and_the_debug_info_marker()
{
    let (mut state, _) = opened();
    state.update(debug_info(1, &[MAIN]));
    let screen = text(&render(&state, 120, 34));
    let main = row_of(&screen, "dx-demo/target/debug/dx-demo");
    assert!(main.contains("dbg 0x000100000000 "), "{screen}");
    let system = row_of(&screen, "libSystem.B.dylib");
    assert!(system.contains("    0x000180000000 "), "no dbg on libSystem:\n{screen}");
    assert!(screen.contains("2 images · 1 dbg"), "{screen}");
}

#[test]
fn an_answer_for_an_earlier_stop_is_dropped()
{
    let (mut state, _) = opened();
    state.update(stop(2, startup()));
    state.update(debug_info(1, &[MAIN]));
    let screen = text(&render(&state, 120, 34));
    assert!(!screen.contains("dbg 0x"), "{screen}");
    assert!(screen.contains("reading dbg"), "{screen}");
}

#[test]
fn an_image_loaded_since_the_last_stop_is_marked_for_that_stop()
{
    let (mut state, _) = opened();
    let screen = text(&render(&state, 120, 34));
    assert!(
        !row_of(&screen, "dx-demo/target/debug/dx-demo").contains('•'),
        "the first stop marks nothing:\n{screen}"
    );

    state.update(stop(2, with_plugin()));
    state.update(debug_info(2, &[MAIN, PLUGIN]));
    let screen = text(&render(&state, 120, 34));
    let plugin = row_of(&screen, "libplugin.dylib");
    assert!(plugin.contains("• dbg 0x000100400000 "), "{screen}");
    assert!(!row_of(&screen, "libSystem").contains('•'), "{screen}");

    // The mark is a glyph, so it carries without color and in ASCII.
    let mut ascii =
        std::mem::replace(&mut state, AppState::new("dx-demo")).styled(Theme::monochrome(), Glyphs::select(true));
    ascii.resized(ratatui::layout::Size::new(120, 34));
    let screen = text(&render(&ascii, 120, 34));
    assert!(row_of(&screen, "libplugin.dylib").contains("* dbg"), "{screen}");
    // The footer's separator too: nothing outside ASCII is drawn.
    assert!(screen.contains("images - 2 dbg"), "{screen}");
    assert!(screen.is_ascii(), "{screen}");

    // At the next stop it is no longer new.
    ascii.update(stop(3, with_plugin()));
    let screen = text(&render(&ascii, 120, 34));
    assert!(!row_of(&screen, "libplugin.dylib").starts_with("│* "), "{screen}");
    assert!(!row_of(&screen, "libplugin.dylib").contains("* "), "{screen}");
}

#[test]
fn shift_u_shows_each_images_uuid()
{
    let (mut state, _) = opened();
    state.update(stop(2, with_plugin()));
    // At 80x24 the pane has the terminal's width to itself.
    state.resized(ratatui::layout::Size::new(80, 24));
    let screen = text(&render(&state, 80, 24));
    assert!(!screen.contains("abababab"), "{screen}");

    state.update(key(KeyCode::Char('U')));
    let screen = text(&render(&state, 80, 24));
    let rows: Vec<&str> = screen.lines().collect();
    let main = rows
        .iter()
        .position(|row| row.contains("0x000100000000"))
        .unwrap_or_else(|| panic!("no main row:\n{screen}"));
    assert!(rows[main + 1].contains(&format!("  {}", "ab".repeat(16))), "{screen}");
    let plugin = rows
        .iter()
        .position(|row| row.contains("0x000100400000"))
        .unwrap_or_else(|| panic!("no plugin row:\n{screen}"));
    assert!(rows[plugin + 1].contains(NO_UUID), "an unknown id says so:\n{screen}");
    assert!(screen.contains("· uuid"), "{screen}");
}

#[test]
fn running_and_an_empty_list_show_placeholders()
{
    let (mut state, _) = opened();
    let cmds = state.update(Msg::Engine(Update::Running { thread: None }));
    assert_eq!(asks(&cmds), 0);
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains(&RUNNING[..28]), "{screen}");

    let cmds = state.update(stop(2, Vec::new()));
    assert_eq!(asks(&cmds), 0, "nothing to ask about: {cmds:?}");
    let screen = text(&render(&state, 120, 34));
    assert!(screen.contains(EMPTY), "{screen}");
}

#[test]
fn an_address_has_at_least_12_hex_digits()
{
    assert_eq!(format_address(0x1_0000_0000), "0x000100000000 ");
    assert_eq!(format_address(u64::MAX), "0xffffffffffffffff ");
}

#[test]
fn a_path_is_shortened_to_its_tail()
{
    let home = Path::new("/Users/me");
    let path = Path::new("/Users/me/work/target/debug/libplugin.dylib");
    assert_eq!(shorten(path, Some(home), 80, "…"), "~/work/target/debug/libplugin.dylib");
    assert_eq!(shorten(path, Some(home), 20, "…"), "…bug/libplugin.dylib");
    assert_eq!(shorten(path, None, 80, "…"), "/Users/me/work/target/debug/libplugin.dylib");
    assert_eq!(shorten(Path::new("/usr/lib/dyld"), Some(home), 80, "…"), "/usr/lib/dyld");
}

#[test]
fn snapshot_images_with_a_new_library()
{
    let (mut state, _) = opened();
    state.update(debug_info(1, &[MAIN]));
    state.update(stop(2, with_plugin()));
    state.update(debug_info(2, &[MAIN, PLUGIN]));
    crate::tui::test_util::snapshot_sizes!("images", &mut state);
}
