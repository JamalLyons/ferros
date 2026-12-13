//! Global keys and the routing of a key to them or to the focused pane.
//!
//! Design: `docs/design/tui.md`, "Keymap (normal mode)". A key goes to the focused pane
//! first when it is taking text (a search box); otherwise the global keys below win, and
//! every other key goes to the focused pane. Run-control keys follow gdb's `SingleKey` mode and
//! lldb's `gui`, with F-key alternates (VS Code, Xcode); what they do is in
//! [`super::actions::run`]. None uses `Ctrl-A`, `Ctrl-B`, `Ctrl-S` or `Ctrl-Q`, or needs the
//! kitty keyboard protocol, and kill is `:kill` only.
//!
//! The help overlay and the hints line ([`super::help`]) are built from [`SECTIONS`] and
//! [`help`], whose `match` has an arm per [`Action`]: a new action does not compile until it
//! has a help line, and a test checks that every key [`global`] binds is in a section.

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
    /// Focus a pane by number (`1`-`9`, `0`): an extra pane (`8`, `9`, `0`) joins its tab
    /// group the first time.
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
    /// `Ctrl-C` or `F6`: interrupt a running program; never ends ferros.
    Interrupt,
    /// Continue, or run from the entry stop (`c`, `F5`).
    Continue,
    /// Step over one source line (`n`, `F10`).
    StepOver,
    /// Step into one source line (`s`, `F11`).
    StepInto,
    /// Run to the caller (`f`, `Shift-F11`).
    StepOut,
    /// Execute one instruction (`i`).
    StepInstruction,
    /// Relaunch the program (`r`): at once after it exited, after a confirmation while it lives.
    Relaunch,
    /// `Ctrl-Z`: give the terminal back and stop ferros until `fg`.
    Suspend,
    /// Turn stopping on a panic on or off (`P`).
    CatchPanic,
    /// Toggle a breakpoint on the Source cursor line, or the selected frame's line when
    /// Source shows no file (`b`, `F9`).
    ToggleBreakpoint,
    /// Open or close the help overlay (`?`).
    Help,
    /// Open or close the stop history (`H`).
    History,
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

/// A titled group of global keys in the help overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section
{
    /// The group's title (`Navigate`).
    pub title: &'static str,
    /// Its actions, in overlay order. [`Action::Focus`] of a first-release pane stands for
    /// `1`-`7`, of an extra pane for `8`, `9` and `0`.
    pub actions: &'static [Action],
}

/// Every global action, grouped as the help overlay shows them.
pub const SECTIONS: &[Section] = &[
    Section {
        title: "Run",
        actions: &[
            Action::Continue,
            Action::StepOver,
            Action::StepInto,
            Action::StepOut,
            Action::StepInstruction,
            Action::Interrupt,
            Action::Relaunch,
        ],
    },
    Section {
        title: "Navigate",
        actions: &[
            Action::FocusNext,
            Action::FocusPrevious,
            Action::Focus(PaneId::Source),
            Action::Focus(PaneId::Registers),
            Action::Zoom,
            Action::Caller,
            Action::Callee,
        ],
    },
    Section {
        title: "Breakpoints",
        actions: &[Action::ToggleBreakpoint, Action::CatchPanic],
    },
    Section {
        title: "Other",
        actions: &[
            Action::CommandLine,
            Action::Help,
            Action::History,
            Action::Back,
            Action::Redraw,
            Action::Suspend,
            Action::Quit,
        ],
    },
    Section {
        title: "Search",
        actions: &[Action::Search, Action::NextMatch, Action::PreviousMatch],
    },
];

/// The keys and description of `action`, for the help overlay and the hints line.
#[must_use]
pub const fn help(action: Action) -> Help
{
    let (keys, action) = match action {
        Action::FocusNext => ("Tab", "next pane"),
        Action::FocusPrevious => ("S-Tab", "previous pane"),
        Action::Focus(id) if id.is_extra() => ("8/9/0", "extra panes"),
        Action::Focus(_) => ("1-7", "jump to pane"),
        Action::Back => ("Esc", "back out"),
        Action::Zoom => ("z", "zoom pane"),
        Action::Quit => ("q", "quit"),
        Action::Caller => ("u", "caller frame"),
        Action::Callee => ("d", "callee frame"),
        Action::Redraw => ("Ctrl-L", "redraw"),
        Action::Interrupt => ("Ctrl-C/F6", "interrupt"),
        Action::Continue => ("c/F5", "continue"),
        Action::StepOver => ("n/F10", "next"),
        Action::StepInto => ("s/F11", "step"),
        Action::StepOut => ("f/S-F11", "finish"),
        Action::StepInstruction => ("i", "stepi"),
        Action::Relaunch => ("r", "relaunch"),
        Action::Suspend => ("Ctrl-Z", "suspend"),
        Action::CatchPanic => ("P", "catch panic"),
        Action::ToggleBreakpoint => ("b/F9", "breakpoint"),
        Action::Help => ("?", "help"),
        Action::History => ("H", "stop history"),
        Action::CommandLine => (":", "command"),
        Action::Search => ("/", "search"),
        Action::NextMatch => ("]", "next match"),
        Action::PreviousMatch => ("[", "previous match"),
    };
    Help { keys, action }
}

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
        // Not Shift-F9: tmux re-encodes the F19 Terminal.app sends for Shift-F11 as
        // Shift-F9, which must not toggle a breakpoint.
        KeyCode::F(9) if !ctrl && !alt && !key.modifiers.contains(KeyModifiers::SHIFT) => Some(Action::ToggleBreakpoint),
        KeyCode::F(5) if !ctrl && !alt => Some(Action::Continue),
        KeyCode::F(6) if !ctrl && !alt => Some(Action::Interrupt),
        KeyCode::F(10) if !ctrl && !alt => Some(Action::StepOver),
        KeyCode::F(11) if !ctrl && !alt && key.modifiers.contains(KeyModifiers::SHIFT) => Some(Action::StepOut),
        KeyCode::F(11) if !ctrl && !alt => Some(Action::StepInto),
        // Some terminals send Shift-F11 as F23 (xterm, kitty, VS Code) or F19 (Terminal.app).
        KeyCode::F(19 | 23) if !ctrl && !alt => Some(Action::StepOut),
        _ if ctrl || alt => None,
        KeyCode::Char('c') => Some(Action::Continue),
        KeyCode::Char('n') => Some(Action::StepOver),
        KeyCode::Char('s') => Some(Action::StepInto),
        KeyCode::Char('f') => Some(Action::StepOut),
        KeyCode::Char('i') => Some(Action::StepInstruction),
        KeyCode::Char('r') => Some(Action::Relaunch),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('z') => Some(Action::Zoom),
        KeyCode::Char('u') => Some(Action::Caller),
        KeyCode::Char('d') => Some(Action::Callee),
        KeyCode::Char('P') => Some(Action::CatchPanic),
        KeyCode::Char('b') => Some(Action::ToggleBreakpoint),
        KeyCode::Char('?') => Some(Action::Help),
        KeyCode::Char('H') => Some(Action::History),
        KeyCode::Char(':') => Some(Action::CommandLine),
        KeyCode::Char('/') => Some(Action::Search),
        KeyCode::Char(']') => Some(Action::NextMatch),
        KeyCode::Char('[') => Some(Action::PreviousMatch),
        KeyCode::Char(digit @ '0'..='9') => {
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
        assert_eq!(global(key(KeyCode::Char('?'), KeyModifiers::SHIFT)), Some(Action::Help));
        assert_eq!(global(key(KeyCode::Char('H'), KeyModifiers::SHIFT)), Some(Action::History));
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
        assert_eq!(global(key(KeyCode::Char('8'), none)), Some(Action::Focus(PaneId::Registers)));
        assert_eq!(global(key(KeyCode::Char('9'), none)), Some(Action::Focus(PaneId::Memory)));
        assert_eq!(global(key(KeyCode::Char('0'), none)), Some(Action::Focus(PaneId::Images)));
    }

    #[test]
    fn the_first_release_panes_share_one_help_line_and_the_extra_panes_another()
    {
        for id in PaneId::ALL {
            let expected = if id.is_extra() { "8/9/0" } else { "1-7" };
            assert_eq!(help(Action::Focus(id)).keys, expected, "{id:?}");
        }
    }

    #[test]
    fn the_run_keys_and_their_f_key_alternates_map_to_their_actions()
    {
        let none = KeyModifiers::NONE;
        let pairs = [
            (KeyCode::Char('c'), KeyCode::F(5), Action::Continue),
            (KeyCode::Char('n'), KeyCode::F(10), Action::StepOver),
            (KeyCode::Char('s'), KeyCode::F(11), Action::StepInto),
        ];
        for (letter, fkey, action) in pairs {
            assert_eq!(global(key(letter, none)), Some(action), "{letter:?}");
            assert_eq!(global(key(fkey, none)), Some(action), "{fkey:?}");
        }
        assert_eq!(global(key(KeyCode::Char('f'), none)), Some(Action::StepOut));
        assert_eq!(global(key(KeyCode::F(11), KeyModifiers::SHIFT)), Some(Action::StepOut));
        assert_eq!(global(key(KeyCode::F(23), none)), Some(Action::StepOut));
        // Terminal.app sends Shift-F11 as F19; tmux passes that on as Shift-F9.
        assert_eq!(global(key(KeyCode::F(19), none)), Some(Action::StepOut));
        assert_eq!(global(key(KeyCode::F(9), KeyModifiers::SHIFT)), None);
        assert_eq!(global(key(KeyCode::Char('i'), none)), Some(Action::StepInstruction));
        assert_eq!(global(key(KeyCode::Char('r'), none)), Some(Action::Relaunch));
        assert_eq!(global(key(KeyCode::F(6), none)), Some(Action::Interrupt));
        // Kill is `:kill` only; `k` stays a movement key.
        assert_eq!(global(key(KeyCode::Char('k'), none)), None);
        // No run key takes a modifier: `Ctrl-S` and `Ctrl-Q` are flow control.
        for letter in ['c', 'n', 's', 'f', 'i', 'r'] {
            assert_eq!(global(key(KeyCode::Char(letter), KeyModifiers::ALT)), None, "Alt-{letter}");
        }
        assert_eq!(global(key(KeyCode::Char('s'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::Char('n'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::F(5), KeyModifiers::CONTROL)), None);
    }

    #[test]
    fn other_keys_and_modified_letters_are_not_global()
    {
        let none = KeyModifiers::NONE;
        assert_eq!(global(key(KeyCode::Char('j'), none)), None);
        assert_eq!(global(key(KeyCode::Char('u'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::Char('d'), KeyModifiers::ALT)), None);
        assert_eq!(global(key(KeyCode::Char('q'), KeyModifiers::CONTROL)), None);
        assert_eq!(global(key(KeyCode::Char('1'), KeyModifiers::ALT)), None);
        assert_eq!(global(key(KeyCode::Char('8'), KeyModifiers::ALT)), None);
        assert_eq!(global(key(KeyCode::Char('0'), KeyModifiers::CONTROL)), None);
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
