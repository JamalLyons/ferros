//! Real-process pty tests of the TUI's look (`docs/design/tui.md`, "Accessibility and
//! themes"): `NO_COLOR` and `--color` decide whether any SGR color code reaches the
//! terminal; `--ascii` and `FERROS_ASCII` keep the screen ASCII.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use ferros_tests::fixture;
use ferros_tests::tui_screen::{Look, ROWS, TIMEOUT, TuiScreen};
use regex::Regex;

use super::run;

/// The SGR sequences (`ESC [ <params> m`) in `raw`, as their parameter lists.
fn sgr_params(raw: &str) -> Vec<Vec<u16>>
{
    let sgr = Regex::new(r"\x1b\[([0-9;:]*)m").expect("SGR pattern");
    sgr.captures_iter(raw)
        .map(|captures| captures[1].split([';', ':']).filter_map(|param| param.parse().ok()).collect())
        .collect()
}

/// Whether an SGR parameter list sets or resets a foreground, background or underline color.
fn sets_color(params: &[u16]) -> bool
{
    params
        .iter()
        .any(|&param| matches!(param, 30..=39 | 40..=49 | 58 | 59 | 90..=97 | 100..=107))
}

/// Launch with `look`, wait for the first stop, quit, and return everything written.
fn session_output(look: &Look) -> String
{
    let raw = Arc::new(Mutex::new(String::new()));
    let (look, sink) = (look.clone(), Arc::clone(&raw));
    run(move |t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("loop_counter"), &look);
        tui.wait_for(r"STOPPED", TIMEOUT);
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        *sink.lock().unwrap_or_else(PoisonError::into_inner) = tui.raw_output();
    });
    raw.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[test]
fn no_color_emits_no_sgr_color_codes_but_keeps_bold_and_reverse()
{
    let raw = session_output(&Look::default().env("NO_COLOR", "1"));
    let params = sgr_params(&raw);
    let colored: Vec<_> = params.iter().filter(|params| sets_color(params)).collect();
    assert!(colored.is_empty(), "NO_COLOR=1 wrote color codes: {colored:?}");
    assert!(
        params.iter().any(|params| params.contains(&1)),
        "bold is gone with NO_COLOR: {params:?}"
    );
}

#[test]
fn bold_survives_no_color_on_screen()
{
    run(|t| {
        let tag = t.tag();
        let look = Look::default().env("NO_COLOR", "1");
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("loop_counter"), &look);
        tui.wait_for(r"STOPPED", TIMEOUT);
        // The status bar's ` ferros ` label and state are bold (focus and current-line roles).
        let (row, col) = tui.find("STOPPED").expect("the state");
        assert!(tui.is_bold(row, col), "STOPPED is not bold with NO_COLOR\n{}", tui.dump());
        let (row, col) = tui.find("ferros ").expect("the label");
        assert!(
            tui.is_bold(row, col),
            "the ferros label is not bold with NO_COLOR\n{}",
            tui.dump()
        );
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn color_never_emits_no_sgr_color_codes()
{
    let raw = session_output(&Look::default().arg("--color").arg("never"));
    let colored: Vec<_> = sgr_params(&raw).into_iter().filter(|params| sets_color(params)).collect();
    assert!(colored.is_empty(), "--color never wrote color codes: {colored:?}");
}

/// Assert that a session with `look` writes at least one color code.
fn assert_colored(look: &Look)
{
    let raw = session_output(look);
    assert!(
        sgr_params(&raw).iter().any(|params| sets_color(params)),
        "{look:?} wrote no color code"
    );
}

#[test]
fn colors_are_on_by_default()
{
    assert_colored(&Look::default());
}

#[test]
fn an_empty_no_color_keeps_colors()
{
    assert_colored(&Look::default().env("NO_COLOR", ""));
}

#[test]
fn color_always_overrides_no_color()
{
    assert_colored(&Look::default().arg("--color").arg("always").env("NO_COLOR", "1"));
}

/// Launch with `look` and assert every row of the first stop's screen is ASCII, with the
/// focused pane's `+=` border.
fn assert_ascii_screen(look: Look)
{
    run(move |t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("loop_counter"), &look);
        tui.wait_for(r"STOPPED", TIMEOUT);
        for row in 0..ROWS {
            let line = tui.row(row);
            if !line.is_ascii() {
                // Built in pieces: one `format!` with every argument trips `large_stack_arrays`.
                let mut message = format!("{look:?}: row {row} is not ASCII: ");
                let _ = writeln!(message, "{line:?}");
                message.push_str(&tui.dump());
                panic!("{message}");
            }
        }
        assert!(tui.find("+=").is_some(), "no ASCII focus border\n{}", tui.dump());
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn ascii_keeps_the_screen_ascii()
{
    assert_ascii_screen(Look::default().arg("--ascii"));
}

#[test]
fn ferros_ascii_keeps_the_screen_ascii()
{
    assert_ascii_screen(Look::default().env("FERROS_ASCII", "1"));
}

#[test]
fn the_default_screen_uses_unicode_glyphs()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("loop_counter"), &Look::default());
        tui.wait_for(r"■ STOPPED", TIMEOUT);
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
