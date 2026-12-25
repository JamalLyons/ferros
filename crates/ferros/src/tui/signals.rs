//! Process signals the TUI turns into messages, and the hidden forced-panic switch.
//!
//! Design: `docs/design/tui.md`, "Terminal restore". A signal handler may do almost nothing,
//! so the handlers only queue the signal; a watcher thread (`platform::watch_tui_signals`, the
//! CLI's only OS switch) sends each one to the UI thread as
//! [`Msg::Signal`](super::msg::Msg::Signal). The UI loop then does the work with the terminal
//! in hand:
//!
//! - `SIGTERM` and `SIGHUP` quit at once, without `q`'s question: restore the terminal, then release the process
//!   (kill a launch, detach an attach). The ferros-dev reaper and a closing terminal send them.
//! - `SIGTSTP` (`kill -TSTP`; the `Ctrl-Z` key arrives as a key in raw mode) suspends as
//!   `Ctrl-Z` does: interrupt a running program and wait for its stop, restore the terminal,
//!   stop ferros, and on `fg` re-enter raw mode and redraw everything.
//! - `SIGCONT` redraws everything, for a stop ferros did not ask for (`kill -STOP`).
//!
//! [`debug_switch`] reads the variables real-process tests set, which only a debug build
//! honors: `FERROS_TUI_TEST_PANIC=1` makes the UI loop panic, to prove the panic hooks restore
//! the terminal, and `FERROS_TUI_TEST_MARKS=1` marks when the screen has settled
//! ([`super::marks`]). [`hold_handoff`] holds the launcher's handoff open for a test.

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

/// The environment variable that makes a debug build's UI loop panic once it shows the
/// first stop.
pub const TEST_PANIC_ENV: &str = "FERROS_TUI_TEST_PANIC";

/// The message of the forced panic.
pub const TEST_PANIC_MESSAGE: &str = "FERROS_TUI_TEST_PANIC is set: forced panic in the TUI loop";

/// The environment variable that names a file with which a test holds the handoff from the
/// launcher to the debugging TUI open ([`hold_handoff`]).
const TEST_HANDOFF_ENV: &str = "FERROS_TUI_TEST_HANDOFF";

/// How long a handoff is held at most, for a test that died meanwhile.
const HANDOFF_LIMIT: Duration = Duration::from_secs(30);

/// A signal the TUI acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal
{
    /// `SIGTERM`: quit.
    Terminate,
    /// `SIGHUP`: the terminal went away; quit.
    Hangup,
    /// `SIGTSTP`: suspend, as `Ctrl-Z` does.
    Suspend,
    /// `SIGCONT`: ferros was continued; redraw everything.
    Continue,
}

/// Whether a test switch is on: its variable's `value` is `1` and this is a debug build
/// (`debug_build`). A release build ignores every switch.
#[must_use]
fn switched_on(value: Option<&OsStr>, debug_build: bool) -> bool
{
    debug_build && value == Some(OsStr::new("1"))
}

/// Whether the test switch `variable` ([`TEST_PANIC_ENV`],
/// [`TEST_MARKS_ENV`](super::marks::TEST_MARKS_ENV)) is on for this process and build.
#[must_use]
pub fn debug_switch(variable: &str) -> bool
{
    switched_on(std::env::var_os(variable).as_deref(), cfg!(debug_assertions))
}

/// In a debug build with [`TEST_HANDOFF_ENV`] set: create that file, then wait until the test
/// removes it. The real handoff is too short for a test to hit with a signal.
pub fn hold_handoff()
{
    let Some(gate) = std::env::var_os(TEST_HANDOFF_ENV).filter(|_| cfg!(debug_assertions)) else {
        return;
    };
    let gate = Path::new(&gate);
    let deadline = Instant::now() + HANDOFF_LIMIT;
    if std::fs::write(gate, []).is_ok() {
        while gate.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn only_a_debug_build_with_the_variable_set_to_1_turns_a_switch_on()
    {
        let one = Some(OsStr::new("1"));
        assert!(switched_on(one, true));
        assert!(!switched_on(one, false), "a release build ignores the variable");
        assert!(!switched_on(None, true));
        assert!(!switched_on(Some(OsStr::new("0")), true));
        assert!(!switched_on(Some(OsStr::new("")), true));
    }
}
