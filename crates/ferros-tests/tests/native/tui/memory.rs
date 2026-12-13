//! Real-process pty tests for Pane 9 (Memory): `m` on a `&str` local shows its bytes in hex
//! and ASCII, `m` on a `Vec`, `String` or `Box` shows the data it owns, and an unreadable
//! page shows `??` without an error.

use ferros_tests::fixture;
use ferros_tests::harness::Tag;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// Stop `values_misc` at its `inspect` marker, where `text` is `"hi there"` and `null_slice`
/// is a null `*mut [u8]`.
fn at_inspect(tag: &Tag) -> TuiScreen
{
    let fixture = fixture!("values_misc");
    let line = fixture.marker_line("inspect");
    let tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break values_misc.rs:{line}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui
}

/// Select `path` in Variables, then press `m` there.
fn memory_of(tui: &mut TuiScreen, path: &str)
{
    tui.send_keys(format!(":expand {path}\r").as_bytes());
    tui.wait_for(r"\[2 Variables\]", TIMEOUT);
    tui.send_keys(b"m");
    tui.wait_for(r"\[9 Memory\]", TIMEOUT);
}

/// The bytes of the Memory rows from screen row `row` on (16 a row, hex column only).
fn shown_bytes(tui: &TuiScreen, row: u16) -> Vec<u8>
{
    (row..row + 2)
        .flat_map(|n| {
            let line = tui.row(n);
            let hex: String = line.trim_start_matches('┃').chars().skip(14).take(48).collect();
            hex.split_whitespace()
                .filter_map(|byte| u8::from_str_radix(byte, 16).ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Stop `values_std` at its `inspect` marker, where `bytes` is a `Vec<u8>` of 1, 2, 3,
/// `owned` the `String` `"naïve\n"` and `point` a `Box<Point>` of -7 and 12.
fn at_std_inspect(tag: &Tag) -> TuiScreen
{
    let fixture = fixture!("values_std");
    let line = fixture.marker_line("inspect");
    let tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break values_std.rs:{line}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui
}

/// Wait for the Memory pane to show `path`'s data and assert it starts with `expected`.
fn assert_shows(tui: &TuiScreen, path: &str, expected: &[u8])
{
    let (_, message) = tui.wait_for(&format!(r"memory at {path}: 0x[0-9a-f]+"), TIMEOUT);
    let address = message
        .trim()
        .rsplit("0x")
        .next()
        .map(|hex| u64::from_str_radix(hex.trim(), 16));
    let Some(Ok(address)) = address else {
        panic!("no address in {message:?}\n{}", tui.dump());
    };
    // Rows start at a multiple of 16: the data starts at the address's offset in the first.
    let first = format!("{:012x}  ", address - address % 16);
    let (row, _) = tui.wait_for(&format!("┃{first}[0-9a-f]{{2}}"), TIMEOUT);
    let bytes = shown_bytes(tui, row);
    let offset = usize::try_from(address % 16).expect("an offset in a row");
    assert_eq!(
        bytes.get(offset..offset + expected.len()),
        Some(expected),
        "the bytes of {path} from {address:#x}\n{}",
        tui.dump()
    );
}

#[test]
fn m_on_a_vec_string_or_box_shows_the_data_it_owns()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_std_inspect(&tag);
        memory_of(&mut tui, "bytes");
        assert_shows(&tui, "bytes", &[1, 2, 3]);
        assert!(tui.find("cannot show memory").is_none(), "{}", tui.dump());

        tui.send_keys(b":memory owned\r");
        assert_shows(&tui, "owned", "naïve\n".as_bytes());

        let mut point = (-7_i32).to_le_bytes().to_vec();
        point.extend_from_slice(&12_i32.to_le_bytes());
        tui.send_keys(b":memory point\r");
        assert_shows(&tui, "point", &point);
    });
}

#[test]
fn m_on_a_str_local_shows_its_bytes_in_hex_and_ascii()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_inspect(&tag);
        memory_of(&mut tui, "text");
        let (_, message) = tui.wait_for(r"memory at text: 0x[0-9a-f]+", TIMEOUT);
        let address = message
            .trim()
            .rsplit("0x")
            .next()
            .map(|hex| u64::from_str_radix(hex.trim(), 16));
        let Some(Ok(address)) = address else {
            panic!("no address in {message:?}\n{}", tui.dump());
        };
        // Rows start at a multiple of 16: `hi there` starts at the address's offset in the first.
        let first = format!("{:012x}  ", address - address % 16);
        let (row, _) = tui.wait_for(&format!("┃{first}[0-9a-f]{{2}}"), TIMEOUT);
        let bytes = shown_bytes(&tui, row);
        let offset = usize::try_from(address % 16).expect("an offset in a row");
        assert_eq!(
            bytes.get(offset..offset + 8),
            Some(&b"hi there"[..]),
            "the bytes from {address:#x}\n{}",
            tui.dump()
        );
    });
}

#[test]
fn an_unreadable_page_shows_question_marks_without_an_error()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = at_inspect(&tag);
        // A null slice pointer: page zero is never mapped.
        memory_of(&mut tui, "null_slice");
        tui.wait_for(r"000000000000  \?\? \?\? \?\? \?\? \?\? \?\? \?\? \?\?  \?\?", TIMEOUT);
        tui.wait_for(r"000000000010  \?\? \?\?", TIMEOUT);
        assert!(tui.find("error").is_none(), "an error was shown\n{}", tui.dump());
        assert!(tui.find("lost the program").is_none(), "{}", tui.dump());

        // `:memory <path>` moves to mapped memory: the pane shows bytes again.
        tui.send_keys(b":memory text\r");
        tui.wait_for(r"memory at text: 0x", TIMEOUT);
        tui.wait_for(r"┃[0-9a-f]{12}  [0-9a-f]{2} [0-9a-f]{2} ", TIMEOUT);
        assert!(tui.find("error").is_none(), "{}", tui.dump());
    });
}
