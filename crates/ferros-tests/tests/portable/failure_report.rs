//! The limit of a `failure_report` in tokens (issue #1532), counted with `o200k_base`, the
//! tokenizer of the token benchmark (`tests/native/token_budget.rs`). `ferros-protocol` has no
//! tokenizer: it keeps to an upper bound, and these tests hold the bound against the real count.

use std::sync::OnceLock;

use ferros_protocol::agent::{
    AgentDeltaChange, AgentDeltaChanges, AgentFrame, AgentOperands, AgentPin, AgentStop, AgentValue, AgentViewOptions,
};
use ferros_protocol::failure_report::{MAX_REPORT_TOKENS, estimated_tokens};
use ferros_protocol::payloads::{DeltaFallback, HiddenFrames};
use ferros_protocol::{
    AsyncTaskChains, AsyncTaskGroup, AsyncTaskState, BlockedThread, ErrorFrame, ErrorPropagation, FailureReport, FaultCause,
    FaultKind, HexAddress, Notice, NoticeCode, Stop, StopReason, TestOutcome, VariableScope, WatchpointHit,
};
use serde_json::json;
use tiktoken_rs::CoreBPE;

fn tokens(text: &str) -> usize
{
    static BPE: OnceLock<CoreBPE> = OnceLock::new();
    BPE.get_or_init(|| tiktoken_rs::o200k_base().expect("the tokenizer"))
        .encode_ordinary(text)
        .len()
}

/// Pseudo-random numbers, the same in every run.
struct Random(u64);

impl Random
{
    fn below(&mut self, limit: usize) -> usize
    {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 33).expect("31 bits") % limit
    }

    fn text(&mut self, letters: &[char], length: usize) -> String
    {
        (0..length).map(|_| letters[self.below(letters.len())]).collect()
    }
}

/// Letters that make texts expensive, each in a way of its own.
const HOSTILE: &[&str] = &[
    "\0",
    "\u{1b}[31m",
    "\"\\",
    "\u{1f980}\u{1f468}\u{200d}\u{1f469}",
    "\u{9f98}\u{fdfa}\u{e9}\u{301}",
    "qjxzQJXZ",
    "rslmvbtk",
    "1a!2b@3c#",
    " \t\n\r",
    "a",
];

/// Letters that the rules of the token bound treat differently.
const ALPHABETS: &[&str] = &[
    "abcdefghijklmnopqrstuvwxyz",
    " ab'sdtrvelm,.",
    "aZ_-./:\"\\{}[](),;<>= 19",
    "{\"}:,\\[]",
    "\u{e9}\u{4e2d}\u{1f980}\u{301}a b_\u{2028}",
    "'sl rexd",
    "ABCDEFGHIabc",
    "\n\r\t /a.-",
];

const HIDDEN: HiddenFrames = HiddenFrames {
    user: u64::MAX / 4,
    std: u64::MAX / 4,
    dependency: u64::MAX / 4,
    unknown: u64::MAX / 4,
};

/// Makes reports with `length` characters in every text and `count` entries in every list, but no
/// more than ten where one list is in another.
struct Fill<'a>
{
    random: &'a mut Random,
    letters: Vec<char>,
    length: usize,
    count: usize,
}

impl Fill<'_>
{
    fn text(&mut self) -> String
    {
        self.random.text(&self.letters, self.length)
    }

    fn list<T>(&mut self, count: usize, mut entry: impl FnMut(&mut Self) -> T) -> Vec<T>
    {
        (0..count).map(|_| entry(self)).collect()
    }

    fn inner(&self) -> usize
    {
        self.count.min(10)
    }

    fn notice(&mut self) -> Notice
    {
        Notice::new(NoticeCode::Unrecognized(self.text()), self.text())
    }

    fn value(&mut self) -> AgentValue
    {
        AgentValue {
            name: self.text(),
            value: self.text(),
            type_name: Some(self.text()),
            h: Some(self.text()),
            address: Some(HexAddress(u64::MAX)),
            scope: Some(VariableScope::Unrecognized(self.text())),
        }
    }

    fn frame(&mut self) -> AgentFrame
    {
        AgentFrame {
            index: usize::MAX,
            function: Some(self.text()),
            at: Some(self.text()),
        }
    }

    fn error(&mut self) -> ErrorPropagation
    {
        let places = self.list(self.inner(), |fill| {
            let mut place = ErrorFrame::new(Some(fill.text()), Some(fill.text()));
            place.omitted_before = usize::MAX;
            place
        });
        let error = ferros_core::FormattedValue::new(Some(self.text()), self.text());
        let mut entry = ErrorPropagation::new(&error, places);
        entry.locals = self.list(self.inner(), Self::value);
        entry
    }

    fn thread(&mut self) -> BlockedThread
    {
        let mut thread = BlockedThread::new(u64::MAX, Some(self.text()));
        thread.frames = Some(self.list(self.inner(), Self::frame));
        thread.bt_hidden = Some(HIDDEN);
        thread
    }

    fn task_group(&mut self) -> AsyncTaskGroup
    {
        AsyncTaskGroup {
            ids: vec![u64::MAX; self.count],
            state: AsyncTaskState::Unrecognized(self.text()),
            function: Some(self.text()),
            at: Some(self.text()),
            root: Some(self.text()),
        }
    }

    fn change(&mut self) -> AgentDeltaChange
    {
        AgentDeltaChange {
            path: self.text(),
            old: self.text(),
            new: self.text(),
            h: Some(self.text()),
        }
    }

    fn pin(&mut self) -> AgentPin
    {
        AgentPin {
            path: self.text(),
            value: self.text(),
            h: Some(self.text()),
        }
    }

    fn stop(&mut self) -> AgentStop
    {
        let count = self.count;
        AgentStop {
            reason: StopReason::Unrecognized(self.text()),
            thread_id: Some(u64::MAX),
            pc: Some(HexAddress(u64::MAX)),
            breakpoint_id: Some(u64::MAX),
            signal: Some(i32::MIN),
            suppressed: Some(false),
            fault_kind: Some(FaultKind::Unrecognized(self.text())),
            signal_name: Some(self.text()),
            fault_address: Some(HexAddress(u64::MAX)),
            fault_cause: Some(FaultCause::Unrecognized(self.text())),
            stack_overflow: true,
            exit_code: Some(i32::MIN),
            detail: Some(self.text()),
            function: Some(self.text()),
            at: Some(self.text()),
            line: Some(u32::MAX),
            source_line: Some(self.text()),
            watchpoint: Some(WatchpointHit {
                id: u64::MAX,
                expression: self.text(),
                hit_count: u64::MAX,
                old: self.text(),
                new: self.text(),
            }),
            stop: Some(u64::MAX),
            notices: self.list(count, Self::notice),
            operands: Some(AgentOperands(self.list(count, |fill| (fill.text(), fill.text())))),
            frames: Some(self.list(count, Self::frame)),
            bt_hidden: Some(HIDDEN),
            locals: Some(self.list(count, Self::value)),
            hidden: Some(self.list(count, Self::text)),
            base: Some(u64::MAX),
            changed: Some(AgentDeltaChanges(self.list(count, Self::change))),
            new: Some(self.list(count, Self::value)),
            gone: Some(self.list(count, Self::text)),
            same: Some(self.list(count, Self::text)),
            delta_fallback: Some(DeltaFallback::Unrecognized(self.text())),
            pins: Some(self.list(count, Self::pin)),
        }
    }

    fn report(&mut self, outcome: TestOutcome) -> FailureReport
    {
        let mut report = FailureReport::new(self.text(), outcome);
        report.exit_code = Some(i32::MIN);
        report.duration_ms = Some(u64::MAX);
        report.attempts = Some(u32::MAX);
        report.stop = Some(Box::new(self.stop()));
        report.error_chain = self.list(self.count, Self::error);
        report.threads = self.list(self.count, Self::thread);
        report.task_chains = Some(AsyncTaskChains {
            runtime: Some(self.text()),
            groups: self.list(self.count, Self::task_group),
            diagnostic: Some(self.text()),
            stop: Some(u64::MAX),
        });
        report.notices = self.list(self.count, Self::notice);
        // As from a client's JSON: what was left out before.
        let most = u64::MAX;
        let omitted = json!({
            "output": true, "chain_locals": most, "threads": most, "thread_frames": most, "task_groups": most,
            "tasks": most, "stop_frames": most, "stop_values": most, "notices": most,
        });
        report.omitted = serde_json::from_value(omitted).expect("counts");
        report.set_output(self.random.text(&self.letters, 10_000).as_bytes());
        report
    }
}

fn filled(random: &mut Random, outcome: TestOutcome, letters: &str, length: usize, count: usize) -> FailureReport
{
    let letters = letters.chars().collect();
    Fill {
        random,
        letters,
        length,
        count,
    }
    .report(outcome)
}

/// The tokens of the line `report` is written as, checked against the limit and the bound. The
/// line reads back as what [`FailureReport::truncate`] leaves, and that changes no more.
fn checked(report: &FailureReport, case: &str) -> usize
{
    let line = report.to_line();
    let count = tokens(&format!("{line}\n"));
    assert!(count <= MAX_REPORT_TOKENS, "{case}: {count} tokens in {line}");
    let bound = estimated_tokens(&line) + 1;
    assert!(count <= bound, "{case}: above the bound of {bound}: {line}");
    assert!(bound <= MAX_REPORT_TOKENS, "{case}: up to {bound} tokens in {line}");
    assert!(!line.contains('\n'), "{case}");
    let mut cut = report.clone();
    cut.truncate();
    let back: FailureReport = serde_json::from_str(&line).unwrap_or_else(|error| panic!("{case}: {error}: {line}"));
    assert_eq!(back, cut, "{case}");
    cut.truncate();
    assert_eq!(back, cut, "{case}: a second time changes nothing");
    let again = serde_json::to_string(&cut).expect("JSON");
    assert_eq!(again, line, "{case}: the same report, the same line");
    // What goes last is there, if only in part.
    assert_eq!(back.outcome.is_passed(), report.outcome.is_passed(), "{case}");
    assert!(!back.test.is_empty() || report.test.is_empty(), "{case}");
    assert_eq!(back.error_chain.is_empty(), report.error_chain.is_empty(), "{case}");
    assert_eq!(back.notices.len(), report.notices.len().min(8), "{case}");
    assert_eq!(back.truncated, report.truncated || &back != report, "{case}");
    count
}

fn outcomes() -> impl Iterator<Item = TestOutcome>
{
    TestOutcome::ALL
        .into_iter()
        .chain([TestOutcome::Unrecognized("added_later".to_owned())])
}

/// Every field at its worst: with each kind of expensive text, then for each outcome with the one
/// that cost most.
#[test]
fn the_worst_report_of_every_outcome_is_within_the_limit()
{
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut worst = |outcome: &TestOutcome, letters| {
        let report = filled(&mut random, outcome.clone(), letters, 300, 17);
        checked(&report, &format!("{outcome:?} {letters:?}"))
    };
    let costs = HOSTILE
        .iter()
        .map(|letters| (worst(&TestOutcome::TimedOut, letters), *letters));
    let (_, letters) = costs.max().expect("some letters");
    for outcome in outcomes() {
        // With `--no-capture`: the numbers of the pull request.
        println!("{outcome:?}: {} tokens with {letters:?}", worst(&outcome, letters));
    }
}

/// One text or list of any size does no harm.
#[test]
fn a_huge_text_in_every_place_is_within_the_limit()
{
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    for letters in ["a", "\0", "\u{1f980}"] {
        let report = filled(&mut random, TestOutcome::Crashed, letters, 20_000, 1);
        checked(&report, &format!("20,000 of {letters:?}"));
    }
    let mut report = filled(&mut random, TestOutcome::Crashed, "a", 1, 0);
    report.test = "a".to_owned();
    report.error_chain = vec![ErrorPropagation::new(
        &ferros_core::FormattedValue::new(None, "e".to_owned()),
        (0..100_000).map(|_| ErrorFrame::default()).collect(),
    )];
    checked(&report, "100,000 frames");
}

/// Reports of many shapes: each part there or not, and lists and texts of any length.
#[test]
fn generated_reports_are_within_the_limit()
{
    let mut random = Random(0x0d1b_54a3_2d19_2ed0);
    let outcomes: Vec<_> = outcomes().collect();
    let mut cut = 0;
    for case in 0..150 {
        let outcome = outcomes[random.below(outcomes.len())].clone();
        let letters = HOSTILE[random.below(HOSTILE.len())];
        let (length, count) = (random.below(60), random.below(6));
        let mut report = filled(&mut random, outcome, letters, length, count);
        if random.below(2) == 0 {
            report.stop = None;
        }
        if random.below(2) == 0 {
            report.threads.clear();
        }
        if random.below(2) == 0 {
            report.task_chains = None;
        }
        if random.below(2) == 0 {
            report.error_chain.clear();
        }
        if random.below(2) == 0 {
            report.notices.clear();
        }
        let size = random.below(1000);
        let letters: Vec<char> = letters.chars().collect();
        report.output_tail = random.text(&letters, size);
        (report.omitted, report.truncated) = Default::default();
        checked(&report, &format!("case {case}"));
        cut += usize::from(report.to_line().contains(r#""truncated":true"#));
    }
    assert!((30..140).contains(&cut), "{cut} of 150 were cut: some fit and some do not");
}

/// What the reports of ordinary failures cost. Exact, as the values never change: a new number
/// here is a change of every report, to be made on purpose.
#[test]
fn ordinary_reports_keep_their_size()
{
    let mut passed = FailureReport::new("storage::tests::commit_writes_pages", TestOutcome::Passed);
    passed.exit_code = Some(0);
    passed.duration_ms = Some(38);

    let mut failed = FailureReport::new("storage::tests::commit_rejects_overflow", TestOutcome::ReturnedErr);
    failed.exit_code = Some(101);
    failed.duration_ms = Some(412);
    let place = |function: &str, at: &str| ErrorFrame::new(Some(function.to_owned()), Some(at.to_owned()));
    let error = ferros_core::FormattedValue::new(
        Some("std::io::error::Error".to_owned()),
        "Error { kind: WriteZero, message: \"buffer full\" }".to_owned(),
    );
    let mut origin = ErrorPropagation::new(
        &error,
        vec![
            place("my_crate::storage::write_page", "src/storage.rs:94"),
            place("my_crate::storage::Storage::commit", "src/storage.rs:184"),
        ],
    );
    let local = |name: &str, value: &str| AgentValue {
        name: name.to_owned(),
        value: value.to_owned(),
        type_name: Some("usize".to_owned()),
        h: None,
        address: None,
        scope: None,
    };
    origin.locals = vec![local("pending_bytes", "8192"), local("limit", "4096")];
    failed.error_chain = vec![origin];
    failed.set_output(b"Error: Custom { kind: WriteZero, error: \"buffer full\" }\n");

    let mut hung = FailureReport::new("queue::tests::drains", TestOutcome::TimedOut);
    hung.duration_ms = Some(30_000);
    for id in 0..4 {
        let mut thread = BlockedThread::new(4_242_000 + id, Some(format!("worker-{id}")));
        thread.frames = Some(vec![
            AgentFrame {
                index: 5,
                function: Some("my_crate::queue::Queue::pop".to_owned()),
                at: Some("src/queue.rs:61".to_owned()),
            },
            AgentFrame {
                index: 6,
                function: Some("my_crate::queue::worker".to_owned()),
                at: Some("src/queue.rs:88".to_owned()),
            },
        ]);
        thread.bt_hidden = Some(HiddenFrames {
            std: 11,
            ..HiddenFrames::default()
        });
        hung.threads.push(thread);
    }

    let sizes = [&passed, &failed, &hung].map(|report| {
        let count = checked(report, "ordinary");
        let mut same = report.clone();
        same.truncate();
        assert_eq!(&same, report, "nothing is cut");
        count
    });
    assert_eq!(sizes, [36, 166, 332]);
}

/// The bound is never below the count: for all three ASCII characters in a row, and for random
/// text of letters that the rules treat differently.
#[test]
fn the_token_bound_holds_for_any_text()
{
    let check = |text: &str| {
        let (bound, count) = (estimated_tokens(text), tokens(text));
        assert!(count <= bound, "{text:?} has {count} tokens, not {bound}");
    };
    let ascii = || (0_u8..128).map(char::from);
    let mut text = String::new();
    for first in ascii() {
        for second in ascii() {
            for third in ascii() {
                text.clear();
                text.extend([first, second, third]);
                check(&text);
            }
        }
    }
    let mut random = Random(0x1234_5678_9abc_def1);
    for letters in ALPHABETS {
        let letters: Vec<char> = letters.chars().collect();
        for _ in 0..10_000 {
            let length = 1 + random.below(40);
            check(&random.text(&letters, length));
        }
    }
}

/// An agent reads the stop in a report as it reads any other.
#[test]
fn the_stop_of_a_report_is_the_agent_view()
{
    let mut stop = Stop::new(StopReason::Panic);
    stop.detail = Some("boom".to_owned());
    let stop = stop.into_agent_view(&AgentViewOptions::default());
    let mut report = FailureReport::new("t", TestOutcome::Panicked);
    report.stop.clone_from(&stop.agent);
    let value: serde_json::Value = serde_json::from_str(&report.to_line()).expect("JSON");
    assert_eq!(value["stop"], serde_json::to_value(&stop).expect("JSON"));
}
