//! The `failure_report` record: its wire form, and what its limits take out of it.
//!
//! The limit of the whole in tokens of the real tokenizer is checked in `ferros-tests`
//! (`tests/portable/failure_report.rs`), which has one.

use ferros_core::FormattedValue;

use super::golden;
use crate::agent::{
    AgentDeltaChange, AgentDeltaChanges, AgentFrame, AgentOperands, AgentPin, AgentStop, AgentValue, AgentViewOptions,
};
use crate::async_task::{AsyncTaskChains, AsyncTaskGroup, AsyncTaskState};
use crate::failure_report::{
    BlockedThread, ErrorFrame, ErrorPropagation, FailureReport, MAX_CHAIN_FRAMES, MAX_OUTPUT_TAIL_BYTES, MAX_REPORT_TOKENS,
    Omitted, TestOutcome, estimated_tokens,
};
use crate::hex::{HexAddress, HexFrameId};
use crate::notice::{Notice, NoticeCode};
use crate::payloads::HiddenFrames;
use crate::stop::{Stop, StopReason};
use crate::{Frame, FrameKind, FrameLocation, FrameOrigin, FrameStatus, Message};

fn failed() -> FailureReport
{
    FailureReport::new("t", TestOutcome::ReturnedErr)
}

fn truncated(mut report: FailureReport) -> FailureReport
{
    report.truncate();
    let once = report.clone();
    report.truncate();
    assert_eq!(report, once, "a second time changes nothing");
    assert_eq!(
        report.to_line(),
        serde_json::to_string(&report).unwrap(),
        "and so does writing it"
    );
    report
}

fn error(text: &str) -> FormattedValue
{
    FormattedValue::new(None, text.to_owned())
}

fn place(name: usize) -> ErrorFrame
{
    ErrorFrame::new(Some(format!("f{name}")), None)
}

fn local(name: impl Into<String>) -> AgentValue
{
    AgentValue {
        name: name.into(),
        value: "1".into(),
        type_name: None,
        h: None,
        address: None,
        scope: None,
    }
}

fn frames(count: usize) -> Vec<AgentFrame>
{
    let frame = |index| AgentFrame {
        index,
        function: Some(format!("app::level_{index}")),
        at: Some(format!("src/main.rs:{index}")),
    };
    (0..count).map(frame).collect()
}

fn agent_stop() -> AgentStop
{
    *Stop::new(StopReason::Panic)
        .into_agent_view(&AgentViewOptions::default())
        .agent
        .unwrap()
}

/// `function (+omitted)` of each frame of each entry.
fn shown(report: &FailureReport) -> Vec<Vec<String>>
{
    let frame = |frame: &ErrorFrame| {
        let function = frame.function.as_deref().unwrap_or("?");
        match frame.omitted_before {
            0 => function.to_owned(),
            count => format!("+{count} {function}"),
        }
    };
    let entries = report.error_chain.iter();
    entries.map(|entry| entry.frames.iter().map(frame).collect()).collect()
}

// ---- Wire form ----

#[test]
fn a_passing_report_is_one_compact_line()
{
    let mut report = FailureReport::new("storage::tests::ok_case", TestOutcome::Passed);
    report.exit_code = Some(0);
    report.duration_ms = Some(38);
    let line = r#"{"version":1,"kind":"failure_report","test":"storage::tests::ok_case","outcome":"passed","exit_code":0,"duration_ms":38}"#;
    golden(&report, line);
    assert_eq!(report.to_line(), line);
}

#[test]
fn a_full_report_keeps_its_names_and_order()
{
    let mut report = FailureReport::new("storage::tests::commit", TestOutcome::ReturnedErr);
    report.exit_code = Some(101);
    report.duration_ms = Some(412);
    report.attempts = Some(2);
    report.stop = Some(Box::new(agent_stop()));
    let mut origin = ErrorPropagation::new(
        &FormattedValue::new(Some("app::Low".into()), "Low(5)".into()),
        vec![
            ErrorFrame::new(Some("app::read".into()), Some("src/a.rs:4".into())),
            ErrorFrame::new(Some("app::load".into()), None),
        ],
    );
    origin.locals = vec![local("x")];
    report.error_chain = vec![origin, ErrorPropagation::new(&error("High"), vec![ErrorFrame::default()])];
    let hidden = HiddenFrames {
        std: 2,
        ..HiddenFrames::default()
    };
    report.threads = vec![
        BlockedThread::new(7, Some("worker".into())).with_frames(&[frame()], hidden, &options()),
        BlockedThread::new(8, Some(String::new())),
    ];
    report.task_chains = Some(AsyncTaskChains {
        runtime: Some("tokio".into()),
        groups: Vec::new(),
        diagnostic: None,
        stop: None,
    });
    report.set_output(b"Error: High\n");
    report.notices = vec![Notice::new(NoticeCode::ErrorCaptureCapped, "m")];
    report.omitted.threads = 3;
    report.truncated = true;
    let line = concat!(
        r#"{"version":1,"kind":"failure_report","test":"storage::tests::commit","outcome":"returned_err","#,
        r#""exit_code":101,"duration_ms":412,"attempts":2,"stop":{"reason":"panic"},"#,
        r#""error_chain":[{"error":"Low(5)","type":"app::Low","#,
        r#""frames":[{"function":"app::read","at":"src/a.rs:4"},{"function":"app::load"}],"#,
        r#""locals":[{"name":"x","value":"1"}]},{"error":"High","frames":[{}]}],"#,
        r#""threads":[{"thread_id":7,"name":"worker","#,
        r#""frames":[{"index":3,"function":"app::wait","at":"src/main.rs:9"}],"bt_hidden":{"std":2}},"#,
        r#"{"thread_id":8,"frames":null}],"#,
        r#""task_chains":{"runtime":"tokio","groups":[]},"output_tail":"Error: High\n","#,
        r#""notices":[{"code":"error_capture_capped","message":"m"}],"omitted":{"threads":3},"truncated":true}"#,
    );
    golden(&report, line);
    assert_eq!(report.to_line(), line, "nothing is too long");
}

fn options() -> AgentViewOptions
{
    AgentViewOptions {
        full: false,
        base_dir: Some("/work".into()),
    }
}

fn frame() -> Frame
{
    Frame {
        id: HexFrameId(1),
        index: 3,
        thread_id: 7,
        kind: FrameKind::Physical,
        physical_frame_id: None,
        inline_depth: None,
        pc: HexAddress(1),
        sp: HexAddress(1),
        fp: HexAddress(1),
        return_address: None,
        function: Some("app::wait".into()),
        symbol_source: None,
        language: None,
        location: Some(FrameLocation {
            file: "/work/src/main.rs".into(),
            line: Some(9),
            column: None,
        }),
        status: FrameStatus::Complete,
        origin: FrameOrigin::User,
        selected: false,
    }
}

/// What is not known says so: no 0, no empty text, no pass.
#[test]
fn what_is_not_known_is_null_or_absent()
{
    golden(
        &FailureReport::new("t", TestOutcome::TimedOut),
        r#"{"version":1,"kind":"failure_report","test":"t","outcome":"timed_out","exit_code":null,"duration_ms":null}"#,
    );
    let alone = BlockedThread::new(7, None).with_frames(&[], HiddenFrames::default(), &options());
    golden(&alone, r#"{"thread_id":7,"frames":[]}"#);
    let unread = ErrorPropagation::new(&FormattedValue::unavailable(None, "optimized out"), vec![]);
    assert_eq!(unread.error, "<unavailable: optimized out>");
}

#[test]
fn outcomes_have_their_names_and_an_unknown_one_is_no_pass()
{
    let names = [
        "passed",
        "panicked",
        "returned_err",
        "timed_out",
        "crashed",
        "no_test_matched",
    ];
    for (outcome, name) in TestOutcome::ALL.iter().zip(names) {
        golden(outcome, &format!("\"{name}\""));
        assert_eq!(outcome.is_passed(), name == "passed");
    }
    assert!(!TestOutcome::Unrecognized("skipped".into()).is_passed());
    for name in ["null", "3", "{}"] {
        assert!(serde_json::from_str::<TestOutcome>(name).is_err(), "{name}");
    }
}

/// A report from a newer ferros: unknown fields are ignored, an unknown outcome keeps its text,
/// and a missing one is an error, not a default.
#[test]
fn a_newer_report_can_be_read()
{
    let line = r#"{"version":1,"kind":"failure_report","test":"t","outcome":"skipped","exit_code":null,"duration_ms":1,"added_later":{"a":1},"threads":[{"thread_id":1,"frames":null,"waits_for":2}],"omitted":{"pages":4}}"#;
    let report: FailureReport = serde_json::from_str(line).unwrap();
    assert_eq!(report.outcome, TestOutcome::Unrecognized("skipped".into()));
    assert_eq!(report.threads, [BlockedThread::new(1, None)]);
    assert!(report.to_line().contains(r#""outcome":"skipped""#));
    assert!(serde_json::from_str::<FailureReport>(&line.replace(r#""outcome":"skipped","#, "")).is_err());
    assert!(serde_json::from_str::<FailureReport>(&line.replace("failure_report", "response")).is_err());
    assert!(Message::from_line(line).is_err(), "it is no message of a session");
}

// ---- The output ----

#[test]
fn the_output_is_its_last_bytes_and_whole_characters()
{
    let max = MAX_OUTPUT_TAIL_BYTES;
    let digits = |count: usize| "7".repeat(count);
    for (output, tail) in [
        (String::new(), String::new()),
        (digits(max), digits(max)),
        (format!("x{}", digits(max)), digits(max)),
        // The cut is one, two and three bytes into a character of four.
        (format!("\u{1f980}{}", digits(max - 1)), digits(max - 1)),
        (format!("\u{1f980}{}", digits(max - 2)), digits(max - 2)),
        (format!("\u{1f980}{}", digits(max - 3)), digits(max - 3)),
        (
            format!("\u{1f980}{}", digits(max - 4)),
            format!("\u{1f980}{}", digits(max - 4)),
        ),
        (
            format!("{}end", "ab".repeat(100_000)),
            format!("b{}end", "ab".repeat(max / 2 - 2)),
        ),
    ] {
        let mut report = failed();
        report.set_output(output.as_bytes());
        assert_eq!(report.output_tail, tail);
        let is_cut = output.len() > tail.len();
        assert_eq!(report.omitted.output, is_cut);
        assert!(truncated(report).truncated || !is_cut);
    }
}

/// The last one counts, and what another part says stays.
#[test]
fn a_new_output_takes_the_place_of_the_old_one()
{
    let mut report = failed();
    report.set_output(&[b'a'; 9000]);
    assert!(report.omitted.output);
    report.set_output(b"short");
    assert!(report.omitted.is_empty());
    assert!(!truncated(report.clone()).truncated);
    // As after a recording that ended early.
    report.truncated = true;
    report.omitted.threads = 2;
    report.set_output(&[b'a'; 9000]);
    report.set_output(b"short");
    assert!(report.truncated && !report.omitted.output);
    assert_eq!(report.omitted.threads, 2);
}

/// Bytes that are not UTF-8 are replaced, which makes them longer. The limit holds for the result.
#[test]
fn output_that_is_not_utf8_is_marked_and_stays_within_the_limit()
{
    let mut report = failed();
    report.set_output(b"a\xff\xfeb\xf0\x9f\xa6");
    assert_eq!(report.output_tail, "a\u{fffd}\u{fffd}b\u{fffd}");
    assert!(!report.truncated);
    report.set_output(&[0xff; MAX_OUTPUT_TAIL_BYTES]);
    assert_eq!(report.output_tail.len(), MAX_OUTPUT_TAIL_BYTES / 3 * 3);
    assert!(report.output_tail.chars().all(|letter| letter == '\u{fffd}'));
    assert!(report.omitted.output, "1,365 of 4,096");
    // The rest of a character before the window is no invalid byte.
    let mut output = "\u{1f980}".repeat(2000).into_bytes();
    output.extend(b"ab");
    report.set_output(&output);
    assert!(!report.output_tail.contains('\u{fffd}'));
}

/// Escapes count with what they are on the line, and the end stays.
#[test]
fn an_output_that_is_long_as_json_is_cut_further()
{
    for text in ["\u{1b}[31m", "\0", "\"\\", "\u{1f980}", "qjxz"] {
        let mut report = failed();
        report.set_output(format!("{}the end", text.repeat(4096)).as_bytes());
        let report = truncated(report);
        assert!(report.output_tail.ends_with("the end"), "{text:?}");
        assert!(report.output_tail.len() > 200, "{text:?}: {}", report.output_tail.len());
        assert!(report.omitted.output && report.truncated);
        let tokens = estimated_tokens(&report.to_line());
        assert!((MAX_REPORT_TOKENS - 20..MAX_REPORT_TOKENS).contains(&tokens), "{tokens}");
    }
}

// ---- The error chain ----

#[test]
fn a_long_chain_keeps_its_origin_and_its_outer_end()
{
    for (count, wanted) in [
        (MAX_CHAIN_FRAMES, vec!["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7"]),
        (MAX_CHAIN_FRAMES + 1, vec!["f0", "+1 f2", "f3", "f4", "f5", "f6", "f7", "f8"]),
        (30, vec!["f0", "+22 f23", "f24", "f25", "f26", "f27", "f28", "f29"]),
    ] {
        let mut report = failed();
        let mut entry = ErrorPropagation::new(&error("e"), (0..count).map(place).collect());
        entry.locals = vec![local("x")];
        report.error_chain = vec![entry];
        let report = truncated(report);
        assert_eq!(shown(&report), [wanted]);
        assert_eq!(report.truncated, count > MAX_CHAIN_FRAMES);
        assert_eq!(report.error_chain[0].locals.len(), 1, "they are of `f0`");
    }
}

/// An error that only frames in the gap had goes with them. What was missing before counts too.
#[test]
fn a_gap_can_go_over_several_errors()
{
    let mut report = failed();
    for first in [0, 3, 6, 9] {
        let text = format!("e{first}");
        report
            .error_chain
            .push(ErrorPropagation::new(&error(&text), (first..first + 3).map(place).collect()));
    }
    report.error_chain[1].frames[1].omitted_before = 5;
    let report = truncated(report);
    // Frames 1 to 4 and the five before frame 4.
    assert_eq!(
        shown(&report),
        [vec!["f0"], vec!["+9 f5"], vec!["f6", "f7", "f8"], vec!["f9", "f10", "f11"]]
    );
    assert!(report.truncated);

    let mut report = failed();
    report.error_chain = (0..20)
        .map(|name| ErrorPropagation::new(&error(&format!("e{name}")), vec![place(name)]))
        .collect();
    let report = truncated(report);
    let errors: Vec<&str> = report.error_chain.iter().map(|entry| entry.error.as_str()).collect();
    assert_eq!(errors, ["e0", "e13", "e14", "e15", "e16", "e17", "e18", "e19"]);
    assert_eq!(shown(&report)[1], ["+12 f13"]);
}

// ---- Lists and texts ----

#[test]
fn lists_keep_their_first_entries_and_count_the_rest()
{
    let mut report = FailureReport::new("t", TestOutcome::TimedOut);
    report.threads = (0..20).map(|id| BlockedThread::new(id, None)).collect();
    report.threads[0].frames = Some(frames(11));
    report.task_chains = Some(AsyncTaskChains {
        runtime: None,
        groups: (0..14)
            .map(|first| AsyncTaskGroup {
                ids: (first..first + 20).collect(),
                state: AsyncTaskState::Idle,
                function: None,
                at: None,
                root: None,
            })
            .collect(),
        diagnostic: None,
        stop: None,
    });
    report.notices = (0..9)
        .map(|index| Notice::new(NoticeCode::SourceStale, index.to_string()))
        .collect();
    let report = truncated(report);
    assert!(report.truncated);
    assert_eq!((report.threads.len(), report.omitted.threads), (16, 4));
    let frames = report.threads[0].frames.as_ref().unwrap();
    assert_eq!((frames.len(), report.omitted.thread_frames), (8, 3));
    assert_eq!((frames[0].index, frames[7].index), (0, 7), "the innermost ones");
    let groups = &report.task_chains.as_ref().unwrap().groups;
    assert_eq!((groups.len(), report.omitted.task_groups), (12, 2));
    assert_eq!(groups[0].ids.len(), 16);
    assert_eq!(report.omitted.tasks, 2 * 20 + 12 * 4);
    assert_eq!((report.notices.len(), report.omitted.notices), (8, 1));
}

/// Counts come from JSON too, so they can be as large as they like.
#[test]
fn counts_do_not_overflow()
{
    let mut report = failed();
    report.error_chain = vec![ErrorPropagation::new(&error("e"), (0..20).map(place).collect())];
    for frame in &mut report.error_chain[0].frames {
        frame.omitted_before = usize::MAX;
    }
    report.threads = (0..20).map(|id| BlockedThread::new(id, None)).collect();
    report.omitted.threads = usize::MAX;
    let report = truncated(report);
    assert_eq!(report.omitted.threads, usize::MAX);
    assert_eq!(report.error_chain[0].frames[1].omitted_before, usize::MAX);
}

/// A loss in any one list is a loss.
#[test]
fn each_list_alone_makes_the_report_truncated()
{
    type Fill = fn(&mut FailureReport);
    let fills: &[(Fill, Omitted)] = &[
        (
            |report| report.error_chain[0].locals = vec![local("x"); 17],
            omitted(|omitted| omitted.chain_locals = 1),
        ),
        (
            |report| report.threads = vec![BlockedThread::new(1, None); 17],
            omitted(|omitted| omitted.threads = 1),
        ),
        (
            |report| {
                let mut thread = BlockedThread::new(1, None);
                thread.frames = Some(frames(9));
                report.threads = vec![thread];
            },
            omitted(|omitted| omitted.thread_frames = 1),
        ),
        (
            |report| report.task_chains = Some(tasks(1, 17)),
            omitted(|omitted| omitted.tasks = 1),
        ),
        (
            |report| report.task_chains = Some(tasks(13, 1)),
            omitted(|omitted| (omitted.task_groups, omitted.tasks) = (1, 1)),
        ),
        (
            |report| report.notices = vec![Notice::new(NoticeCode::SourceStale, "m"); 9],
            omitted(|omitted| omitted.notices = 1),
        ),
        (
            |report| stop_of(report).notices = vec![Notice::new(NoticeCode::SourceStale, "m"); 9],
            omitted(|omitted| omitted.notices = 1),
        ),
        (
            |report| stop_of(report).frames = Some(frames(13)),
            omitted(|omitted| omitted.stop_frames = 1),
        ),
        (
            |report| stop_of(report).locals = Some(vec![local("x"); 25]),
            omitted(|omitted| omitted.stop_values = 1),
        ),
        (
            |report| stop_of(report).new = Some(vec![local("x"); 25]),
            omitted(|omitted| omitted.stop_values = 1),
        ),
        (
            |report| stop_of(report).same = Some(vec!["x".into(); 25]),
            omitted(|omitted| omitted.stop_values = 1),
        ),
        (
            |report| stop_of(report).operands = Some(AgentOperands(vec![("a".into(), "1".into()); 25])),
            omitted(|omitted| omitted.stop_values = 1),
        ),
        (
            |report| {
                let change = AgentDeltaChange {
                    path: "x".into(),
                    old: "1".into(),
                    new: "2".into(),
                    h: None,
                };
                stop_of(report).changed = Some(AgentDeltaChanges(vec![change; 25]));
            },
            omitted(|omitted| omitted.stop_values = 1),
        ),
        (
            |report| {
                let pin = AgentPin {
                    path: "x".into(),
                    value: "1".into(),
                    h: None,
                };
                stop_of(report).pins = Some(vec![pin; 25]);
            },
            omitted(|omitted| omitted.stop_values = 1),
        ),
    ];
    for (index, (fill, left_out)) in fills.iter().enumerate() {
        let mut report = failed();
        report.error_chain = vec![ErrorPropagation::new(&error("e"), vec![place(0)])];
        report.stop = Some(Box::new(agent_stop()));
        fill(&mut report);
        let report = truncated(report);
        assert_eq!((&report.omitted, report.truncated), (left_out, true), "{index}");
    }
}

fn omitted(set: impl FnOnce(&mut Omitted)) -> Omitted
{
    let mut omitted = Omitted::default();
    set(&mut omitted);
    omitted
}

fn stop_of(report: &mut FailureReport) -> &mut AgentStop
{
    report.stop.as_deref_mut().expect("a stop")
}

fn tasks(groups: usize, ids: usize) -> AsyncTaskChains
{
    let group = AsyncTaskGroup {
        ids: vec![1; ids],
        state: AsyncTaskState::Idle,
        function: None,
        at: None,
        root: None,
    };
    AsyncTaskChains {
        runtime: None,
        groups: vec![group; groups],
        diagnostic: None,
        stop: None,
    }
}

/// 100 KB in any place is cut in the middle, and says how much is gone.
#[test]
fn a_long_text_loses_its_middle_and_says_so()
{
    let long = |start: &str, end: &str| format!("{start}{}{end}", "ab".repeat(50_000));
    let mut report = FailureReport::new(long("tests::", "::last"), TestOutcome::Crashed);
    let mut entry = ErrorPropagation::new(
        &FormattedValue::new(Some(long("app::", "Error")), long("Io(", ")")),
        vec![ErrorFrame::new(
            Some(long("app::", "::read")),
            Some(long("/work/", "/main.rs:94")),
        )],
    );
    entry.locals = vec![local(long("x", "y"))];
    report.error_chain = vec![entry];
    let report = truncated(report);
    assert!(report.truncated);
    let entry = &report.error_chain[0];
    for (text, start, end) in [
        (&report.test, "tests::", "::last"),
        (&entry.error, "Io(", ")"),
        (entry.type_name.as_ref().unwrap(), "app::", "Error"),
        (entry.frames[0].function.as_ref().unwrap(), "app::", "::read"),
        (entry.frames[0].at.as_ref().unwrap(), "/work/", "/main.rs:94"),
        (&entry.locals[0].name, "x", "y"),
    ] {
        assert!(text.starts_with(start) && text.ends_with(end), "{text}");
        assert!(text.contains(" bytes cut] ") && text.len() < 600, "{text}");
        let (head, rest) = text.split_once(" [").unwrap();
        let (cut, tail) = rest.split_once(" bytes cut] ").unwrap();
        let cut: usize = cut.parse().unwrap();
        assert!(head.len() + cut + tail.len() > 100_000, "{text}");
    }
    assert!(estimated_tokens(&report.to_line()) < MAX_REPORT_TOKENS);
}

/// The one mark in `text` that says how many bytes of `original` are missing there, or `None` when
/// it does not say. Everything else of `text` is from `original`.
#[track_caller]
fn missing(text: &str, original: &str) -> Option<usize>
{
    let fits = |start: &str, mark: &str| {
        let end = text.strip_prefix(start)?.strip_prefix(mark)?;
        (original.starts_with(start) && original.ends_with(end)).then(|| original.len() - start.len() - end.len())
    };
    for (at, _) in text.match_indices(" [") {
        let (start, rest) = text.split_at(at);
        if fits(start, " [some bytes cut] ").is_some() {
            return None;
        }
        let digits: String = rest.chars().skip(2).take_while(char::is_ascii_digit).collect();
        let Some(gone) = fits(start, &format!(" [{digits} bytes cut] ")) else {
            continue;
        };
        if digits.parse() == Ok(gone) {
            return Some(gone);
        }
    }
    panic!("no true mark in {text:?}");
}

/// A text that is cut to one limit and then to a smaller one says what is missing of the whole.
#[test]
fn a_text_that_is_cut_twice_has_the_true_number()
{
    let long = "a word and ".repeat(1100);
    let name = "module::".repeat(900);
    let mut report = failed();
    report.error_chain = vec![ErrorPropagation::new(&error(&long), (0..8).map(place).collect())];
    for frame in &mut report.error_chain[0].frames {
        (frame.function, frame.at) = (Some(name.clone()), Some(name.clone()));
    }
    report.stop = Some(Box::new(AgentStop {
        detail: Some(long.clone()),
        source_line: Some(long.clone()),
        locals: Some(
            (0..24)
                .map(|index| AgentValue {
                    value: long.clone(),
                    ..local(format!("v{index}"))
                })
                .collect(),
        ),
        ..agent_stop()
    }));
    report.notices = vec![Notice::new(NoticeCode::SourceStale, long.clone()); 8];
    let report = truncated(report);
    let stop = report.stop.as_deref().unwrap();
    let frames = report.error_chain.iter().flat_map(|entry| &entry.frames);
    let names: Vec<_> = frames
        .flat_map(|frame| [frame.function.as_ref().unwrap(), frame.at.as_ref().unwrap()])
        .collect();
    assert!(names.len() >= 4);
    for text in names {
        assert!(missing(text, &name).unwrap() > 7000, "{text}");
    }
    let notices = report.notices.iter().map(|notice| &notice.message);
    let texts = notices.chain([
        stop.detail.as_ref().unwrap(),
        stop.source_line.as_ref().unwrap(),
        &report.error_chain[0].error,
    ]);
    for text in texts {
        assert!(missing(text, &long).unwrap() > 11_000, "{text}");
    }
}

#[test]
fn a_variable_that_is_cut_twice_has_the_true_number()
{
    let long = "some words ".repeat(1091);
    let mut report = failed();
    let mut stop = agent_stop();
    stop.locals = Some(vec![
        AgentValue {
            value: long.clone(),
            ..local("x")
        };
        20
    ]);
    report.stop = Some(Box::new(stop));
    let report = truncated(report);
    let locals = report.stop.as_deref().unwrap().locals.as_ref().unwrap();
    assert_ne!(locals.as_slice(), []);
    for local in locals {
        assert!(local.value.len() < 100, "cut to the second limit: {}", local.value);
        assert!(missing(&local.value, &long).unwrap() > 11_900, "{}", local.value);
    }
}

/// A program can write what looks like a mark. Wherever it is, the number is true or there is none,
/// and no half of it is left that reads as another number.
#[test]
fn a_text_with_a_mark_of_its_own_claims_no_wrong_number()
{
    let own = "[1234567 bytes cut]";
    let mut counted = 0;
    for before in 0..320 {
        let original = format!("{}{own}{}", "ab ".repeat(before), "cd ".repeat(320 - before));
        let report = truncated(FailureReport::new(original.clone(), TestOutcome::Panicked));
        let number = missing(&report.test, &original);
        counted += usize::from(number.is_some());
        // It is whole there, or gone and not counted.
        assert_eq!(report.test.contains(own), number.is_some(), "{}", report.test);
        let rest = report.test.replace(own, "").replace("[some bytes cut]", "");
        let marks = rest.matches("bytes cut]").count();
        assert_eq!(marks, usize::from(number.is_some()), "{}", report.test);
    }
    assert!((40..300).contains(&counted), "{counted}");
    // Not a mark, so it counts as any text.
    for text in ["[ bytes cut]", "[5 bytes cut", "[5bytes cut]", "[x5 bytes cut]", "["] {
        let original = format!("{}{text}{}", "ab ".repeat(160), "cd ".repeat(160));
        let report = truncated(FailureReport::new(original.clone(), TestOutcome::Panicked));
        assert!(missing(&report.test, &original).is_some(), "{}", report.test);
    }
}

/// Read from JSON, the whole text is gone. What is cut out again has an unknown number.
#[test]
fn a_report_that_was_read_and_is_cut_again_claims_no_wrong_number()
{
    let long = "some words ".repeat(1091);
    let row = |name: String| AgentValue {
        value: long.clone(),
        ..local(name)
    };
    let mut report = failed();
    report.stop = Some(Box::new(AgentStop {
        locals: Some(vec![row("first".into())]),
        ..agent_stop()
    }));
    let mut report: FailureReport = serde_json::from_str(&report.to_line()).unwrap();
    let locals = stop_of(&mut report).locals.as_mut().unwrap();
    assert!(missing(&locals[0].value, &long).is_some());
    locals.extend((0..20).map(|index| row(format!("v{index}"))));
    let report = truncated(report);
    let locals = report.stop.as_deref().unwrap().locals.as_ref().unwrap();
    assert!(locals[0].value.len() < 100, "{}", locals[0].value);
    assert_eq!(missing(&locals[0].value, &long), None, "{}", locals[0].value);
    assert!(missing(&locals[1].value, &long).is_some(), "this one was whole");
}

/// As keys of an object, of two equal ones a reader would see one.
#[test]
fn paths_that_a_cut_makes_equal_are_counted()
{
    let path = |middle: &str| format!("{}{middle}{}", "a.".repeat(1000), ".b".repeat(1000));
    let change = |path: String| AgentDeltaChange {
        path,
        old: "1".into(),
        new: "2".into(),
        h: None,
    };
    let paths = ["x", "y", "z"].map(path);
    let mut report = failed();
    report.stop = Some(Box::new(AgentStop {
        operands: Some(AgentOperands(
            paths
                .iter()
                .map(|path| (path.clone(), path.chars().filter(|letter| "xyz".contains(*letter)).collect()))
                .collect(),
        )),
        changed: Some(AgentDeltaChanges(paths.iter().cloned().map(change).collect())),
        ..agent_stop()
    }));
    stop_of(&mut report)
        .operands
        .as_mut()
        .unwrap()
        .0
        .push(("short".into(), "1".into()));
    let report = truncated(report);
    let stop = report.stop.as_deref().unwrap();
    let operands = &stop.operands.as_ref().unwrap().0;
    let values: Vec<&str> = operands.iter().map(|(_, value)| value.as_str()).collect();
    assert_eq!(values, ["x", "1"]);
    assert_eq!(missing(&operands[0].0, &paths[0]), missing(&operands[0].0, &paths[1]));
    assert_eq!(stop.changed.as_ref().unwrap().0.len(), 1);
    assert_eq!(report.omitted.stop_values, 4);

    // The same path twice is the program's line, and no cut made it so.
    let mut report = failed();
    report.stop = Some(Box::new(AgentStop {
        operands: Some(AgentOperands(vec![("a".into(), "1".into()); 2])),
        detail: Some(path("x")),
        ..agent_stop()
    }));
    let report = truncated(report);
    assert_eq!(report.stop.as_deref().unwrap().operands.as_ref().unwrap().0.len(), 2);
}

#[test]
fn a_long_function_or_path_of_a_frame_is_cut()
{
    let long = "module::".repeat(900);
    let frame = || AgentFrame {
        index: 0,
        function: Some(long.clone()),
        at: Some(long.clone()),
    };
    let mut report = failed();
    let mut thread = BlockedThread::new(1, None);
    thread.frames = Some(vec![frame()]);
    report.threads = vec![thread];
    report.stop = Some(Box::new(AgentStop {
        frames: Some(vec![frame()]),
        ..agent_stop()
    }));
    let report = truncated(report);
    let of_stop = report.stop.as_deref().unwrap().frames.as_ref().unwrap();
    let of_thread = report.threads[0].frames.as_ref().unwrap();
    for frame in [&of_stop[0], &of_thread[0]] {
        for text in [&frame.function, &frame.at] {
            assert!(missing(text.as_ref().unwrap(), &long).is_some());
        }
    }
}

#[test]
fn a_cut_never_splits_a_character()
{
    for count in 380..400 {
        let mut report = FailureReport::new("\u{1f980}".repeat(count), TestOutcome::Passed);
        report.truncate();
        assert!(report.test.starts_with('\u{1f980}') && report.test.ends_with('\u{1f980}'));
        assert!(!report.test.contains('\u{fffd}'));
    }
}

/// `truncated` says that something is missing, whoever left it out.
#[test]
fn truncated_is_set_only_for_a_loss_and_never_cleared()
{
    assert!(!truncated(failed()).truncated);
    let mut report = failed();
    report.truncated = true;
    let report = truncated(report);
    assert!(report.truncated && report.omitted.is_empty());
    assert!(report.to_line().ends_with(r#""truncated":true}"#));
}

// ---- The whole ----

/// A report with much in every list and short texts.
fn crowded() -> FailureReport
{
    let mut report = failed();
    report.exit_code = Some(101);
    report.error_chain = vec![ErrorPropagation::new(&error("the error"), (0..8).map(place).collect())];
    report.error_chain[0].locals = (0..16).map(|index| local(format!("chain_{index}"))).collect();
    report.threads = (0..16).map(|id| BlockedThread::new(id, Some("worker".into()))).collect();
    for thread in &mut report.threads {
        thread.frames = Some(frames(8));
    }
    report.stop = Some(Box::new(AgentStop {
        operands: Some(AgentOperands(vec![("a".into(), "1".into()); 10])),
        locals: Some((0..24).map(|index| local(format!("stop_{index}"))).collect()),
        same: Some(vec!["unchanged".into(); 24]),
        frames: Some(frames(12)),
        detail: Some("a message of a panic. ".repeat(14)),
        ..agent_stop()
    }));
    report.notices = vec![Notice::new(NoticeCode::ErrorChainUncertain, "a warning")];
    report.set_output("line of output\n".repeat(400).as_bytes());
    report
}

/// What says least goes first, and what goes last is all there.
#[test]
fn a_crowded_report_loses_output_then_variables_then_callers()
{
    let report = truncated(crowded());
    assert!(estimated_tokens(&report.to_line()) < MAX_REPORT_TOKENS);
    assert!(report.truncated && report.omitted.output);
    assert!(report.output_tail.ends_with("line of output\n"));
    let stop = report.stop.as_deref().unwrap();
    assert_eq!((&stop.same, &stop.locals, &stop.operands), (&None, &None, &None));
    assert_eq!(report.omitted.stop_values, 24 + 24 + 10);
    assert_eq!((report.error_chain[0].locals.len(), report.omitted.chain_locals), (0, 16));
    // Sixteen threads are too many, also with nothing but their innermost frame.
    assert!(report.threads.len() >= 3);
    assert_eq!(report.threads.len() + report.omitted.threads, 16);
    for thread in &report.threads {
        let frames = thread.frames.as_ref().unwrap();
        assert_eq!((frames.len(), frames[0].index), (1, 0));
    }
    assert_eq!(stop.frames.as_ref().unwrap().len(), 12, "before those of the stop");
    assert_eq!(shown(&report)[0].len(), 8);
    assert_eq!(report.error_chain[0].error, "the error");
    assert_eq!(
        stop.detail,
        crowded().stop.unwrap().detail,
        "a panic's message is the failure"
    );
    assert_eq!(report.notices, crowded().notices);
}

/// Notices are shortened before the error, a panic's message and the test's name.
#[test]
fn the_error_and_the_name_outlast_the_notices()
{
    let words = |count: usize| "a word and ".repeat(count);
    let mut report = FailureReport::new(words(18), TestOutcome::Panicked);
    report.error_chain = vec![ErrorPropagation::new(&error(&words(35)), (0..8).map(place).collect())];
    report.stop = Some(Box::new(AgentStop {
        detail: Some(words(35)),
        source_line: Some(words(12)),
        frames: Some(frames(12)),
        notices: vec![Notice::new(NoticeCode::SourceStale, "m")],
        ..agent_stop()
    }));
    report.notices = vec![Notice::new(NoticeCode::ErrorCaptureCapped, words(24)); 8];
    let whole = report.clone();
    let report = truncated(report);
    assert!(report.truncated);
    assert_eq!(
        (&report.test, &report.error_chain[0].error),
        (&whole.test, &whole.error_chain[0].error)
    );
    let stop = report.stop.as_deref().unwrap();
    assert_eq!(stop.detail, whole.stop.unwrap().detail);
    assert!(stop.source_line.as_ref().unwrap().contains(" bytes cut] "));
    assert_eq!((stop.notices.len(), report.omitted.notices), (0, 1));
    assert_eq!((&stop.frames, report.omitted.stop_frames), (&None, 12), "not an empty list");
    assert_eq!(shown(&report), [["f0", "+6 f7"]]);
    assert_eq!(report.notices.len(), 8);
    for notice in &report.notices {
        assert_eq!(notice.code, NoticeCode::ErrorCaptureCapped);
        assert!(
            notice.message.starts_with("a wo") && notice.message.contains(" bytes cut] "),
            "{notice}"
        );
    }
}

/// Fewer things are lost when less is there, and none that would have fitted.
#[test]
fn no_more_goes_than_has_to()
{
    let mut report = crowded();
    report.threads.clear();
    report.error_chain[0].locals.clear();
    report.omitted = Omitted::default();
    report.set_output(b"short");
    let stop = report.stop.as_deref_mut().unwrap();
    stop.same = None;
    for local in stop.locals.as_mut().unwrap() {
        local.value = "a value that is not short, but not cut".into();
    }
    let report = truncated(report);
    let stop = report.stop.as_deref().unwrap();
    assert_eq!(stop.operands.as_ref().unwrap().0.len(), 10);
    let locals = stop.locals.as_ref().unwrap();
    assert_eq!(locals.first().unwrap().name, "stop_0");
    assert_eq!(locals.len() + report.omitted.stop_values, 24);
    assert_eq!((stop.frames.as_ref().unwrap().len(), shown(&report)[0].len()), (12, 8));
    let tokens = estimated_tokens(&report.to_line());
    assert!((MAX_REPORT_TOKENS - 60..MAX_REPORT_TOKENS).contains(&tokens), "{tokens}");
}
