//! One notice of each place, attached by hand, through the REPL and `--json`. The request
//! loop's, the DAP server's and the terminal UI's are in `rpc/tests.rs`, `dap/tests.rs` and
//! `tui/driver/tests.rs`.

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use ferros_controller::{Notice, NoticeCode, NoticePlace, Requester};
use ferros_core::backend::mock::{MockBackend, MockStop};
use ferros_core::{LaunchSpec, StopEvent};
use serde_json::{Value, json};

use super::{Shown, lines};
use crate::repl::jobs::NoJobControl;
use crate::repl::tests::{RemoveOnDrop, TEST_TERMINAL_SIGNALS, THREAD, dwarf_session};
use crate::repl::{self, Debugger, Input, Target};
use crate::rpc::wire::Framing;

/// What each notice [`attach`] adds prints.
pub(crate) const PROCESS: &str = "note: not verified with rustc 1.999";
pub(crate) const STOP: &str = "note: main.rs changed after the build";
pub(crate) const FRAME: &str = "note: this build has no variable information";

/// Attach [`PROCESS`], [`STOP`] and [`FRAME`], as the checks for them would.
pub(crate) fn attach(requester: &Requester)
{
    let add = |place, code, text| {
        requester
            .add_notice(place, Notice::new(code, message(text)))
            .expect("add a notice");
    };
    add(NoticePlace::Process, NoticeCode::UnverifiedCompiler, PROCESS);
    add(NoticePlace::Stop, NoticeCode::SourceStale, STOP);
    add(NoticePlace::Frame, NoticeCode::NoVariableInfo, FRAME);
}

/// The message of a printed notice.
fn message(text: &str) -> &str
{
    text.strip_prefix("note: ").expect("a note line")
}

/// A session with `x` in scope that stops for a signal at each of `stops` resumes and exits
/// at the next; with every notice attached when `noted`.
fn debugger(stops: usize, noted: bool) -> (Debugger, MockBackend, RemoveOnDrop)
{
    let (session, mock, image) = dwarf_session();
    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let (debugger, _) = Debugger::start(session, target, TEST_TERMINAL_SIGNALS, None).expect("start");
    for _ in 0..stops {
        mock.script(MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 30,
        }));
    }
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    if noted {
        attach(&debugger.controller);
    }
    (debugger, mock, image)
}

/// The standard output of `commands` in the REPL, or as JSON lines.
fn run(debugger: &mut Debugger, commands: &[&str], json: bool) -> String
{
    let input = Input::<Cursor<Vec<u8>>>::Lines(commands.iter().map(|line| (*line).to_owned()).collect());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let flag = AtomicBool::new(false);
    let run = if json { repl::run_json } else { repl::run };
    assert!(
        run(debugger, input, &mut out, &mut err, &flag, &mut NoJobControl),
        "{}",
        String::from_utf8_lossy(&err)
    );
    String::from_utf8(out).expect("utf-8")
}

fn parse(text: &str) -> Vec<Value>
{
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect()
}

#[test]
fn each_notice_is_a_line_and_none_is_nothing()
{
    assert_eq!(lines(&[]), "");
    let notices = ["a", "b"].map(|text| Notice::new(NoticeCode::SourceStale, text));
    assert_eq!(lines(&notices), "note: a\nnote: b\n");
}

#[test]
fn a_transcript_says_each_notice_once()
{
    let notice = |text: &str| Notice::new(NoticeCode::SourceStale, text);
    let mut shown = Shown::default();
    assert_eq!(shown.new_lines(&vec![notice("a"); 2]), "note: a\n");
    assert_eq!(shown.new_lines(&[notice("b")]), "note: b\n");
    assert_eq!(shown.new_lines(&[notice("a")]), "");
    assert_eq!(shown.new_lines(&[notice("b")]), "");
}

const COMMANDS: &[&str] = &["continue", "status", "locals", "continue --show locals", "continue", "run"];

/// A note follows the message it belongs to, and is all that a notice changes.
#[test]
fn the_repl_prints_a_note_after_each_message()
{
    let (mut plain, _mock, _image) = debugger(2, false);
    assert_eq!(
        repl::output::started("launched process 42", &plain.process_notices()),
        "launched process 42\n"
    );
    let plain = run(&mut plain, COMMANDS, false);
    assert!(!plain.contains("note:"), "{plain}");

    let (mut noted, _mock, _image) = debugger(2, true);
    assert_eq!(
        repl::output::started("launched process 42", &noted.process_notices()),
        format!("launched process 42\n{PROCESS}\n")
    );
    let text = run(&mut noted, COMMANDS, false);
    let without: String = text.split_inclusive('\n').filter(|line| !line.starts_with("note:")).collect();
    assert_eq!(without, plain);

    let answers: Vec<&str> = text.split("(ferros) ").skip(1).collect();
    // Signal 30 has another name on Linux.
    let signal = ferros_protocol::stop::describe_signal(30, crate::platform::signal_name(30));
    let stopped = format!("stopped: {signal} (thread 7)\n{STOP}\n");
    assert_eq!(answers[0], format!("continue\n{stopped}"));
    assert_eq!(answers[1], format!("status\nstatus: stopped (pid 42, thread 7)\n  {stopped}"));
    assert_eq!(answers[2], format!("locals\nx: u8 = 7\n{FRAME}\n"));
    assert_eq!(
        answers[3],
        format!("continue --show locals\n{stopped}{FRAME}\nlocals:\n  x: u8 = 7\n"),
        "a stop that brings the locals says what `locals` would"
    );
    assert_eq!(answers[4], "continue\nprocess exited with status 0\n");
    assert!(
        answers[5].contains(&format!("address breakpoints were cleared)\n{PROCESS}\n")),
        "{text}"
    );
}

/// The wire form of a notice that prints as `text`.
pub(crate) fn wire(code: &str, text: &str) -> Value
{
    json!({"code": code, "message": message(text)})
}

#[test]
fn json_answers_carry_the_notices()
{
    const COMMANDS: &[&str] = &[
        "continue",
        "status",
        "locals",
        "continue --show locals",
        "continue --delta --view agent",
        "continue",
        "run",
    ];

    let stale = wire("source_stale", STOP);
    let no_info = wire("no_variable_info", FRAME);
    let process = json!([wire("unverified_compiler", PROCESS)]);
    let (mut noted, _mock, _image) = debugger(3, true);
    let answers = parse(&run(&mut noted, COMMANDS, true));
    let answers: Vec<&Value> = answers.iter().filter(|line| line["kind"] == "response").collect();
    assert_eq!(answers.len(), COMMANDS.len(), "{answers:#?}");
    assert_eq!(answers[0]["data"]["notices"], json!([stale]));
    assert_eq!(answers[1]["data"]["last_stop"]["notices"], json!([stale]));
    assert_eq!(answers[2]["data"]["notices"], json!([no_info]));
    assert_eq!(answers[3]["data"]["notices"], json!([stale, no_info]));
    assert_eq!(answers[4]["data"].get("terminal"), None, "the agent view");
    assert_eq!(answers[4]["data"]["notices"], json!([stale, no_info]));
    assert_eq!(answers[5]["data"].get("notices"), None, "an exit has none");
    assert_eq!(answers[6]["type"], "launched");
    assert_eq!(answers[6]["data"]["notices"], process);

    let (mut plain, _mock, _image) = debugger(3, false);
    let text = run(&mut plain, COMMANDS, true);
    assert!(!text.contains("notices"), "{text}");
}

#[test]
fn the_start_event_carries_the_notices_about_the_process()
{
    let (noted, _mock, _image) = debugger(0, true);
    for (launched, name) in [(true, "launched"), (false, "attached")] {
        let started = repl::json::started_event(launched, 42.into(), noted.process_notices());
        let started = parse(&Framing::JsonRpc.event(started)).remove(0);
        assert_eq!(started["method"], format!("event/{name}"));
        assert_eq!(started["params"]["notices"], json!([wire("unverified_compiler", PROCESS)]));
    }
}
