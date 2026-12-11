//! Global keys and the routing of a key to them or to the focused pane.
//!
//! Design: `docs/design/tui.md`, "Keymap (normal mode)". A key goes to the focused pane
//! first when it is taking text (a search box); otherwise the global keys below win, and
//! every other key goes to the focused pane. Run-control keys (`c`, `n`, `s` …) are added
//! here by their own task.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::pane::{Help, PaneId};

/// What a global key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action
{
    /// Focus the next pane (`Tab`).
    FocusNext,
    /// Focus the previous pane (`Shift-Tab`).
    FocusPrevious,
    /// Focus a pane by number (`1`-`7`).
    Focus(PaneId),
    /// Back out of whatever is open (`Esc`).
    Back,
    /// Zoom the focused pane to the whole body, or restore the layout (`z`).
    Zoom,
    /// Quit (`q`).
    Quit,
    /// Select the caller of the selected frame (`u`).
    Caller,
    /// Select the callee of the selected frame (`d`).
    Callee,
    /// Redraw the whole screen (`Ctrl-L`).
    Redraw,
    /// `Ctrl-C`: never ends ferros.
    Interrupt,
    /// `Ctrl-Z`: give the terminal back and stop ferros until `fg`.
    Suspend,
    /// Turn stopping on a panic on or off (`P`).
    CatchPanic,
    /// Toggle a breakpoint on the Source cursor line, or the selected frame's line when
    /// Source shows no file (`b`, `F9`).
    ToggleBreakpoint,
    /// Open the command line (`:`).
    CommandLine,
    /// Open the search line for the focused pane (`/`).
    Search,
    /// Go to the next match of the search (`]`).
    NextMatch,
    /// Go to the previous match of the search (`[`).
    PreviousMatch,
}

/// Where a key goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route
{
    /// A global key.
    Global(Action),
    /// The focused pane.
    Pane,
}

/// The global keys, for the help overlay and the hints line.
pub const HELP: &[Help] = &[
    Help {
        keys: "Tab/S-Tab",
        action: "next / previous pane",
    },
    Help {
        keys: "1-7",
        action: "jump to pane",
    },
    Help {
        keys: "z",
        action: "zoom pane",
    },
    Help {
        keys: "Esc",
        action: "back out",
    },
    Help {
        keys: "Ctrl-L",
        action: "redraw",
    },
    Help {
        keys: "q",
        action: "quit",
    },
    Help {
        keys: "u/d",
        action: "caller / callee",
    },
    Help {
        keys: "/",
        action: "search",
    },
    Help {
        keys: "]/[",
        action: "match",
    },
];

/// The global action of `key`, if it has one.
#[must_use]
pub fn global(key: KeyEvent) -> Option<Action>
{
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Tab if !ctrl && !alt => Some(Action::FocusNext),
        KeyCode::BackTab if !ctrl && !alt => Some(Action::FocusPrevious),
        KeyCode::Esc => Some(Action::Back),
        KeyCode::Char('l') if ctrl => Some(Action::Redraw),
        KeyCode::Char('c') if ctrl => Some(Action::Interrupt),
        KeyCode::Char('z') if ctrl => Some(Action::Suspend),
        KeyCode::F(9) if !ctrl && !alt => Some(Action::ToggleBreakpoint),
        _ if ctrl || alt => None,
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('z') => Some(Action::Zoom),
        KeyCode::Char('u') => Some(Action::Caller),
        KeyCode::Char('d') => Some(Action::Callee),
        KeyCode::Char('P') => Some(Action::CatchPanic),
        KeyCode::Char('b') => Some(Action::ToggleBreakpoint),
        KeyCode::Char(':') => Some(Action::CommandLine),
        KeyCode::Char('/') => Some(Action::Search),
        KeyCode::Char(']') => Some(Action::NextMatch),
        KeyCode::Char('[') => Some(Action::PreviousMatch),
        KeyCode::Char(digit @ '1'..='7') => {
            let number = u8::try_from(digit).ok()? - b'0';
            PaneId::from_number(number).map(Action::Focus)
        }
        _ => None,
    }
}

/// Where `key` goes when the focused pane is (`captures_text`) or is not taking text.
///
/// A pane taking text gets every key except `Ctrl-C`, `Ctrl-L` and `Ctrl-Z`, which never type.
#[must_use]
pub fn route(key: KeyEvent, captures_text: bool) -> Route
{
    match global(key) {
        Some(action @ (Action::Interrupt | Action::Redraw | Action::Suspend)) => Route::Global(action),
        Some(_) if captures_text => Route::Pane,
        Some(action) => Route::Global(action),
        None => Route::Pane,
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent
    {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn the_global_keys_map_to_their_actions()
    {
        let none = KeyModifiers::NONE;
        assert_eq!(global(key(KeyCode::Tab, none)), Some(Action::FocusNext));
        assert_eq!(
            global(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Some(Action::FocusPrevious)
        );
        assert_eq!(global(key(KeyCode::Esc, none)), Some(Action::Back));
        assert_eq!(global(key(KeyCode::Char('q'), none)), Some(Action::Quit));
        assert_eq!(global(key(KeyCode::Char('z'), none)), Some(Action::Zoom));
        assert_eq!(global(key(KeyCode::Char('u'), none)), Some(Action::Caller));
        assert_eq!(global(key(KeyCode::Char('d'), none)), Some(Action::Callee));
        assert_eq!(global(key(KeyCode::Char('P'), KeyModifiers::SHIFT)), Some(Action::CatchPanic));
        assert_eq!(global(key(KeyCode::Char('b'), none)), Some(Action::ToggleBreakpoint));
        assert_eq!(global(key(KeyCode::F(9), none)), Some(Action::ToggleBreakpoint));
        assert_eq!(global(key(KeyCode::Char(':'), none)), Some(Action::CommandLine));
        assert_eq!(global(key(KeyCode::Char('/'), none)), Some(Action::Search));
        assert_eq!(global(key(KeyCode::Char(']'), none)), Some(Action::NextMatch));
        assert_eq!(global(key(KeyCode::Char('['), none)), Some(Action::PreviousMatch));
        assert_eq!(global(key(KeyCode::Char('l'), KeyModifiers::CONTROL)), Some(Action::Redraw));
        assert_eq!(
            global(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(Action::Interrupt)
        );
        assert_eq!(global(key(KeyCode::Char('z'), KeyModifiers::CONTROL)), Some(Action::Suspend));
        for id in PaneId::ALL {
            let digit = char::from(b'0' + id.number());
            assert_eq!(global(key(KeyCode::Char(digit), none)), Some(Action::Focus(id)));
        }
    }

    #[test]
    fn other_keys_and_modified_letters_are_not_global()
    {
        let none = KeyModifiers::NONE;
        assert_eq!(global(key(KeyCode::Char('0'), none)), None);
        assert_eq!(global(key(KeyCode::Char('8'), none)), None);
        assert_eq!(global(key(KeyCode::Char('j'), none)), None);
        assert_eq!(global(key(KeyCode::Char('u'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::Char('d'), KeyModifiers::ALT)), None);
        assert_eq!(global(key(KeyCode::Char('q'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::Char('1'), KeyModifiers::ALT)), None);
        assert_eq!(global(key(KeyCode::Char('l'), none)), None);
        assert_eq!(global(key(KeyCode::Char('b'), KeyModifiers::CONTROL)), None, "tmux's prefix");
        assert_eq!(global(key(KeyCode::F(9), KeyModifiers::CONTROL)), None);
    }

    #[test]
    fn a_pane_taking_text_gets_every_key_but_ctrl_c_ctrl_l_and_ctrl_z()
    {
        let none = KeyModifiers::NONE;
        for code in [KeyCode::Char('q'), KeyCode::Char('3'), KeyCode::Tab, KeyCode::Esc] {
            assert_eq!(route(key(code, none), true), Route::Pane, "{code:?}");
            assert!(matches!(route(key(code, none), false), Route::Global(_)), "{code:?}");
        }
        let ctrl_c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(route(ctrl_c, true), Route::Global(Action::Interrupt));
        let ctrl_z = key(KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(route(ctrl_z, true), Route::Global(Action::Suspend));
        assert_eq!(route(key(KeyCode::Char('j'), none), false), Route::Pane);
    }
}
