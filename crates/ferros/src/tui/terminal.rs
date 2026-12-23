//! Terminal setup and restore for the TUI.
//!
//! [`Tui::enter`] turns on raw mode, the alternate screen, bracketed paste and, unless
//! `--no-mouse`, mouse capture; [`Tui::set_mouse`] turns capture off or on later
//! (`:mouse off`). Every way out puts them back: [`Tui::restore`] on a normal quit, `Drop` on an
//! early return, and two chained panic hooks on a panic. `ratatui::try_init` installs the
//! first hook (raw mode off, alternate screen left); the hook installed after it turns off
//! mouse capture and bracketed paste and then calls ratatui's, which restores the screen
//! before the default hook prints the panic message on the normal screen.
//!
//! `Ctrl-Z` gives the terminal back for as long as ferros is stopped: [`Tui::suspend`]
//! restores it, stops ferros, and on `fg` takes it over again. `SIGTERM` and `SIGHUP` reach
//! the UI loop as messages ([`super::signals`]) and quit through [`Tui::restore`].

use std::io::{self, Write as _};
use std::mem::ManuallyDrop;
use std::panic::{self, PanicHookInfo};

use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{Clear, ClearType};
use ratatui::DefaultTerminal;
use ratatui::layout::Rect;

use super::marks::{self, Marks};
use super::signals;

/// The terminal while the TUI owns it.
pub struct Tui
{
    /// Never dropped: [`Tui`]'s own drop restores the terminal, and ratatui's would only show
    /// the cursor again, which on a hung-up terminal fails and panics in its `eprintln!`.
    terminal: ManuallyDrop<DefaultTerminal>,
    active: bool,
    /// Mouse capture is on (it is taken again after a suspend).
    mouse: bool,
    /// Tells a real-process test when the screen has settled; off in normal use.
    marks: Marks,
}

impl Tui
{
    /// Take over the terminal: raw mode, alternate screen, bracketed paste and, when `mouse`,
    /// mouse capture, with panic hooks that undo all of them. Without `mouse` no capture
    /// sequence is written (`--no-mouse`).
    ///
    /// # Errors
    ///
    /// A terminal setting could not be changed; whatever was already changed is restored.
    pub fn enter(mouse: bool) -> io::Result<Self>
    {
        // Installs the panic hook that leaves the alternate screen and raw mode.
        let terminal = ratatui::try_init().inspect_err(|_| ratatui::restore())?;
        // Installed after ratatui's, so it runs first.
        chain_panic_hook(|| {
            let _ = disable_extras();
        });
        let mut tui = Self {
            terminal: ManuallyDrop::new(terminal),
            active: true,
            mouse: false,
            marks: Marks::new(signals::debug_switch(marks::TEST_MARKS_ENV)),
        };
        // On an error, `tui`'s drop restores everything.
        // A plain clear: `Terminal::clear` asks the terminal for the cursor position, which
        // a terminal that never answers (a test pty) turns into an error.
        execute!(io::stdout(), EnableBracketedPaste, Clear(ClearType::All))?;
        tui.set_mouse(mouse)?;
        Ok(tui)
    }

    /// Turn mouse capture on or off (`:mouse on|off`). Capture blocks the terminal's own
    /// text selection; most terminals still select with `Shift`-drag.
    ///
    /// # Errors
    ///
    /// The terminal setting could not be changed.
    pub fn set_mouse(&mut self, on: bool) -> io::Result<()>
    {
        if on != self.mouse {
            self.marks.written();
            if on {
                execute!(io::stdout(), EnableMouseCapture)?;
            } else {
                execute!(io::stdout(), DisableMouseCapture)?;
            }
            self.mouse = on;
        }
        Ok(())
    }

    /// Whether mouse capture is on.
    pub const fn mouse(&self) -> bool
    {
        self.mouse
    }

    /// The terminal to draw on.
    pub fn terminal(&mut self) -> &mut DefaultTerminal
    {
        self.marks.written();
        &mut self.terminal
    }

    /// The test marks ([`super::marks`]).
    pub const fn marks(&mut self) -> &mut Marks
    {
        &mut self.marks
    }

    /// The loop is about to sleep with the screen up to date ([`Marks::sleeping`]).
    ///
    /// # Errors
    ///
    /// The mark could not be written.
    pub fn sleeping(&mut self, idle: bool) -> io::Result<()>
    {
        self.marks.sleeping(&mut io::stdout(), idle)
    }

    /// Clear the screen and draw everything again on the next draw (`Ctrl-L`).
    ///
    /// A resize to the current size clears the screen and resets ratatui's previous buffer
    /// without asking the terminal for the cursor position, which `Terminal::clear` does and
    /// a terminal that never answers turns into an error.
    ///
    /// # Errors
    ///
    /// The size could not be read or the screen could not be cleared.
    pub fn clear(&mut self) -> io::Result<()>
    {
        self.marks.written();
        let size = self.terminal.size()?;
        self.terminal.resize(Rect::from(size))
    }

    /// `Ctrl-Z`: give the terminal back, stop ferros with `suspend` (it returns after `fg`),
    /// then take the terminal over again and clear it, so the next draw paints everything.
    ///
    /// # Errors
    ///
    /// The terminal could not be restored or taken over again, or `suspend` failed (the
    /// terminal is taken over again first). A step a signal interrupted (`EINTR`, as a resize
    /// during `fg` can cause) is tried again, not reported.
    pub fn suspend(&mut self, suspend: impl FnMut() -> io::Result<()>) -> io::Result<()>
    {
        suspend_steps(self, Self::restore, suspend, Self::resume)
    }

    /// Take the terminal over again after [`restore`](Self::restore), with the same settings
    /// [`enter`](Self::enter) made, and clear it.
    fn resume(&mut self) -> io::Result<()>
    {
        retry_interrupted(crossterm::terminal::enable_raw_mode)?;
        self.active = true;
        retry_interrupted(|| {
            execute!(
                io::stdout(),
                crossterm::terminal::EnterAlternateScreen,
                EnableBracketedPaste,
                crossterm::cursor::Hide,
            )
        })?;
        if self.mouse {
            retry_interrupted(|| execute!(io::stdout(), EnableMouseCapture))?;
        }
        retry_interrupted(|| self.clear())
    }

    /// Give the terminal back: mouse capture and bracketed paste off, normal screen, raw mode
    /// off, cursor shown. Does nothing the second time.
    ///
    /// # Errors
    ///
    /// The first setting that could not be restored; the others are still attempted.
    pub fn restore(&mut self) -> io::Result<()>
    {
        if !std::mem::replace(&mut self.active, false) {
            return Ok(());
        }
        // Capture was never turned on with `--no-mouse`: nothing of it is written.
        // Each step is retried on its own: `active` is already off, so a second `restore`
        // would do nothing.
        let extras = if self.mouse {
            retry_interrupted(disable_extras)
        } else {
            retry_interrupted(|| execute!(io::stdout(), DisableBracketedPaste))
        };
        let screen = retry_interrupted(ratatui::try_restore);
        let cursor = retry_interrupted(|| self.terminal.show_cursor());
        let _ = io::stdout().flush();
        extras.and(screen).and(cursor)
    }
}

impl Drop for Tui
{
    fn drop(&mut self)
    {
        let _ = self.restore();
    }
}

/// The suspend sequence of [`Tui::suspend`] over `tui`: `restore`, `suspend`, `resume`, each
/// retried while a signal interrupts it. `resume` runs even when `suspend` failed.
fn suspend_steps<T>(
    tui: &mut T,
    mut restore: impl FnMut(&mut T) -> io::Result<()>,
    mut suspend: impl FnMut() -> io::Result<()>,
    mut resume: impl FnMut(&mut T) -> io::Result<()>,
) -> io::Result<()>
{
    retry_interrupted(|| restore(tui))?;
    let stopped = retry_interrupted(&mut suspend);
    retry_interrupted(|| resume(tui))?;
    stopped
}

/// Call `call` until it returns anything but [`io::ErrorKind::Interrupted`].
fn retry_interrupted<T>(mut call: impl FnMut() -> io::Result<T>) -> io::Result<T>
{
    loop {
        match call() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Turn off what `ratatui::try_restore` does not: mouse capture and bracketed paste.
fn disable_extras() -> io::Result<()>
{
    execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste)
}

/// Install a panic hook that calls `restore` and then the hook installed before it.
fn chain_panic_hook(restore: impl Fn() + Send + Sync + 'static)
{
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
        restore();
        previous(info);
    }));
}

#[cfg(test)]
mod tests
{
    use std::sync::{Arc, Mutex, PoisonError};

    use super::*;

    /// `EINTR` once, then `then`.
    fn interrupted_once(then: io::Result<()>) -> impl FnMut() -> io::Result<()>
    {
        let mut results = vec![then, Err(io::Error::from(io::ErrorKind::Interrupted))];
        move || results.pop().expect("called again after a result other than EINTR")
    }

    #[test]
    fn an_interrupted_suspend_is_retried_not_reported()
    {
        let mut calls = Vec::new();
        let suspend = interrupted_once(Ok(()));
        let result = suspend_steps(
            &mut calls,
            |calls| {
                calls.push("restore");
                Ok(())
            },
            suspend,
            |calls| {
                calls.push("resume");
                Ok(())
            },
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(calls, ["restore", "resume"]);
    }

    #[test]
    fn an_interrupted_restore_or_resume_is_retried_not_reported()
    {
        let mut restore = interrupted_once(Ok(()));
        let mut resume = interrupted_once(Ok(()));
        let result = suspend_steps(&mut (), |()| restore(), || Ok(()), |()| resume());
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn a_failed_suspend_is_reported_after_the_terminal_is_taken_back()
    {
        let mut resumed = false;
        let suspend = interrupted_once(Err(io::Error::from(io::ErrorKind::PermissionDenied)));
        let result = suspend_steps(
            &mut resumed,
            |_| Ok(()),
            suspend,
            |resumed| {
                *resumed = true;
                Ok(())
            },
        );
        assert_eq!(result.map_err(|e| e.kind()), Err(io::ErrorKind::PermissionDenied));
        assert!(resumed);
    }

    /// A later hook runs before the earlier one, so the terminal is restored before the
    /// panic message is printed. Nextest runs each test in its own process, so replacing
    /// the global hook here touches no other test.
    #[test]
    fn a_chained_panic_hook_runs_before_the_hooks_installed_earlier()
    {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = |name: &'static str| {
            let calls = Arc::clone(&calls);
            move || calls.lock().unwrap_or_else(PoisonError::into_inner).push(name)
        };

        let default = record("default hook prints the message");
        panic::set_hook(Box::new(move |_| default()));
        chain_panic_hook(record("ratatui restores the screen"));
        chain_panic_hook(record("mouse capture and paste off"));

        let result = panic::catch_unwind(|| panic!("in the UI loop"));
        let _ = panic::take_hook();

        assert!(result.is_err());
        assert_eq!(
            *calls.lock().unwrap_or_else(PoisonError::into_inner),
            [
                "mouse capture and paste off",
                "ratatui restores the screen",
                "default hook prints the message"
            ]
        );
    }
}
