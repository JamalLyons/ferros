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
//! [`test_panic_requested`] is the switch behind `FERROS_TUI_TEST_PANIC=1`, which makes the UI
//! loop panic so a real-process test can prove the panic hooks restore the terminal. Only a
//! debug build honors it.

use std::ffi::OsStr;

/// The environment variable that makes a debug build's UI loop panic once it shows the
/// first stop.
pub const TEST_PANIC_ENV: &str = "FERROS_TUI_TEST_PANIC";

/// The message of the forced panic.
pub const TEST_PANIC_MESSAGE: &str = "FERROS_TUI_TEST_PANIC is set: forced panic in the TUI loop";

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

/// Whether the UI loop should panic on purpose: `value` (of [`TEST_PANIC_ENV`]) is `1` and
/// this is a debug build (`debug_build`). A release build never panics on request.
#[must_use]
pub fn test_panic_requested(value: Option<&OsStr>, debug_build: bool) -> bool
{
    debug_build && value == Some(OsStr::new("1"))
}

/// [`test_panic_requested`] for this process and build.
#[must_use]
pub fn test_panic_from_env() -> bool
{
    test_panic_requested(std::env::var_os(TEST_PANIC_ENV).as_deref(), cfg!(debug_assertions))
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn only_a_debug_build_with_the_variable_set_to_1_panics_on_request()
    {
        let one = Some(OsStr::new("1"));
        assert!(test_panic_requested(one, true));
        assert!(!test_panic_requested(one, false), "a release build ignores the variable");
        assert!(!test_panic_requested(None, true));
        assert!(!test_panic_requested(Some(OsStr::new("0")), true));
        assert!(!test_panic_requested(Some(OsStr::new("")), true));
    }
}
