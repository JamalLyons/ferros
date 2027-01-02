//! `:` lines on the driver over a scripted `MockBackend` controller (design doc T3).

use std::sync::mpsc::Receiver;

use ferros_core::backend::mock::{MockCallKind, MockStop};
use ferros_core::{Session, StopEvent};
use ferros_protocol::payloads::QuitAction;

use crate::repl::tests::{THREAD, batch, dwarf_session};
use crate::tui::driver::Driver;
use crate::tui::driver::tests::{drive, label, mock, next, session, until};
use crate::tui::msg::{Cmd, ConsoleText, Msg, Update};

/// A driver past its start stop.
fn started(session: Session) -> (Driver, Receiver<Msg>)
{
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(_) = next(&rx) else {
        panic!("the start stop comes first")
    };
    (driver, rx)
}

/// Run `line` and return its Console entry.
fn console(driver: &Driver, rx: &Receiver<Msg>, line: &str) -> ConsoleText
{
    assert!(driver.send(Cmd::RunCommand(line.to_owned())));
    match next(rx) {
        Update::Console(entry) => entry,
        other => panic!("`{line}`: expected the Console entry, got {other:?}"),
    }
}

/// The REPL's text for `help break` is the Console's, line for line.
#[test]
fn help_break_shows_exactly_what_the_repl_prints()
{
    let repl = batch(&mock(), &["help break"]);
    assert!(repl.ok, "{}", repl.err);
    let repl_text = repl
        .out
        .strip_prefix("(ferros) help break\n")
        .and_then(|rest| rest.split("killed process").next())
        .expect("the REPL echoes the line, prints the page, then the release");

    let (driver, rx) = started(session(&mock()));
    let entry = console(&driver, &rx, "help break");
    assert_eq!(entry.input.as_deref(), Some("help break"));
    assert_eq!(entry.error, None);
    assert!(entry.output.starts_with("break "), "{}", entry.output);
    assert_eq!(entry.output, repl_text);
    driver.quit().expect("release");
}

#[test]
fn an_unknown_command_and_a_failing_one_answer_with_the_repl_error()
{
    let (driver, rx) = started(session(&mock()));
    let entry = console(&driver, &rx, "bogus 1");
    assert_eq!(entry.error.as_deref(), Some("unknown command 'bogus' (try 'help')"));
    assert_eq!(entry.hint.as_deref(), Some("Run `help` to list the commands."));
    let entry = console(&driver, &rx, "status extra");
    assert_eq!(entry.error.as_deref(), Some("'status' takes no arguments"));
    assert_eq!(entry.hint, None, "invalid_argument has no remedy");
    assert_eq!(entry.output, "");

    // A blank line or a comment runs nothing and answers nothing.
    assert!(driver.send(Cmd::RunCommand("  # note".to_owned())));
    assert_eq!(label(&console_or(&driver, &rx)), "console", "only the next line answers");
    driver.quit().expect("release");
}

/// Send a `status` after whatever was sent, and return the next update.
fn console_or(driver: &Driver, rx: &Receiver<Msg>) -> Update
{
    assert!(driver.send(Cmd::RunCommand("status".to_owned())));
    next(rx)
}

/// `:frame 1` selects frame 1 in the panes (an `Update::Frame`), and prints nothing.
#[test]
fn frame_n_selects_the_frame_for_the_panes_instead_of_printing_it()
{
    let (session, _mock, _image) = dwarf_session();
    let (driver, rx) = started(session);
    let entry = console(&driver, &rx, "frame 1");
    assert_eq!((entry.output.as_str(), entry.error), ("", None));
    let Update::Frame { index, .. } = next(&rx) else {
        panic!("the panes get the frame")
    };
    assert_eq!(index, 1);

    // `down` from there selects frame 0 the same way; plain `frame` prints as the REPL does.
    console(&driver, &rx, "down");
    let Update::Frame { index, .. } = next(&rx) else {
        panic!("the panes get the frame")
    };
    assert_eq!(index, 0);
    let entry = console(&driver, &rx, "frame");
    assert!(
        entry.output.starts_with("#0 ") && entry.output.contains(" * in function"),
        "{:?}",
        entry.output
    );

    let entry = console(&driver, &rx, "frame 99");
    assert!(entry.error.is_some(), "an out-of-range frame is the REPL's error");
    driver.quit().expect("release");
}

/// `:continue` answers at once with its line; the stop then arrives as a snapshot for the
/// panes and the REPL's stop lines for the Console.
#[test]
fn continue_answers_at_once_and_its_stop_reaches_the_panes_and_the_console()
{
    let (session, mock, _image) = dwarf_session();
    let (driver, rx) = started(session);
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let entry = console(&driver, &rx, "c");
    assert_eq!((entry.input.as_deref(), entry.output.as_str()), (Some("c"), ""));
    let updates = until(&rx, |update| matches!(update, Update::Console(_)));
    assert_eq!(
        updates.iter().map(label).collect::<Vec<_>>(),
        ["running", "stopped", "console"]
    );
    let Some(Update::Console(stop)) = updates.last() else {
        unreachable!()
    };
    assert_eq!(stop.input, None);
    assert!(stop.output.starts_with("stopped: signal 30"), "{:?}", stop.output);

    // A key's resume is not a `:` line's: its stop adds nothing to the Console.
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    assert!(driver.send(Cmd::Resume(ferros_controller::ResumeMode::Continue)));
    let updates = until(&rx, |update| matches!(update, Update::Stopped(_)));
    assert_eq!(updates.iter().map(label).collect::<Vec<_>>(), ["running", "stopped"]);
    assert_eq!(label(&console_or(&driver, &rx)), "console");
    driver.quit().expect("release");
}

/// A `:continue` into the exit reports the exit to the panes and the REPL's exit line.
#[test]
fn continue_to_the_exit_shows_the_exit_line()
{
    let mock = mock();
    let (driver, rx) = started(session(&mock));
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    console(&driver, &rx, "continue");
    let updates = until(&rx, |update| matches!(update, Update::Console(_)));
    assert_eq!(
        updates.iter().map(label).collect::<Vec<_>>(),
        ["running", "exited", "console"]
    );
    let Some(Update::Console(exit)) = updates.last() else {
        unreachable!()
    };
    assert_eq!(exit.output, "process exited with status 3\n");
    driver.quit().expect("release");
}

/// A breakpoint edit typed at `:` prints the REPL's line and refreshes the Breakpoints pane.
#[test]
fn a_breakpoint_edit_prints_and_refreshes_the_breakpoints()
{
    let (session, _mock, _image) = dwarf_session();
    let (driver, rx) = started(session);
    let entry = console(&driver, &rx, "break function");
    assert!(entry.output.starts_with("breakpoint 1 "), "{:?}", entry.output);
    let Update::Breakpoints(breakpoints) = next(&rx) else {
        panic!("the Breakpoints pane is refreshed")
    };
    assert_eq!(breakpoints.len(), 1);

    // It is no setting of the panes (issue #1534): the next update is that of `catch panic`.
    let entry = console(&driver, &rx, "catch err record");
    assert!(entry.output.starts_with("catch err: record\n"), "{:?}", entry.output);
    let entry = console(&driver, &rx, "catch err chains");
    assert!(entry.output.starts_with("no error chains: "), "{:?}", entry.output);
    let entry = console(&driver, &rx, "catch panic");
    assert_eq!((entry.output.as_str(), entry.error), ("catch panic: on\n", None));
    let Update::BreakOnPanic(true) = next(&rx) else {
        panic!("catch panic reaches the panes")
    };
    driver.quit().expect("release");
}

/// `:detach` releases the process and ends the session as the REPL's does; quitting
/// afterwards releases nothing again.
#[test]
fn detach_releases_the_process_and_ends_the_session()
{
    let mock = mock();
    let (driver, rx) = started(session(&mock));
    let entry = console(&driver, &rx, "detach");
    assert_eq!(entry.output, "detached from process 42\n");
    let Update::Released(quit) = next(&rx) else {
        panic!("the release ends the TUI")
    };
    assert_eq!(quit.action, QuitAction::Detached);
    let released = driver.quit().expect("release");
    assert_eq!(released.action, QuitAction::Detached, "the detach is the release");
    let detaches = mock
        .calls()
        .iter()
        .filter(|call| matches!(call.kind(), MockCallKind::Detach | MockCallKind::Kill))
        .count();
    assert_eq!(detaches, 1, "released once");
}

/// A failing line whose error code has a remedy carries the REPL's `hint:` text, line for
/// line what the REPL prints after `error:`.
#[test]
fn a_failing_command_with_a_remedy_carries_the_repl_hint()
{
    let repl = batch(&mock(), &["delete 9"]);
    assert!(!repl.ok);
    let (driver, rx) = started(session(&mock()));
    let entry = console(&driver, &rx, "delete 9");
    let error = entry.error.expect("delete 9 fails");
    let hint = entry.hint.expect("breakpoint_not_found has a remedy");
    assert!(repl.err.contains(&format!("error: {error}\nhint: {hint}\n")), "{}", repl.err);
    driver.quit().expect("release");
}
