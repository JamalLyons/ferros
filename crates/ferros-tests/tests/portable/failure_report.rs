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
    // Numerals, of which only some are ASCII.
    "1\u{7c0}23",
    "4\u{b2}5\u{2167}",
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
    "\n\t /a.-",
    "0123\u{7c0}\u{661}\u{b2}\u{2167}\u{1d7d8}a ",
    "ab'\u{17f}\u{212a}stlS ",
    "a \u{a0}\u{85}\u{2003}.1",
];

/// What to put around a character that could decide how a text is split.
const MORE_AROUND: &[[&str; 2]] = &[
    ["", "1"],
    ["", "1234"],
    ["12", "345"],
    ["123", "4567"],
    ["a", "12a34"],
    [" ", " 12"],
    ["a", "b"],
    ["a'", "ab"],
    ["ab'", " ab"],
    ["'", "ll"],
    [" ", " a"],
    ["  ", "a  b"],
    ["::", "::"],
    ["a_", "_b"],
    ["\"", "\",\""],
    ["/", "/a"],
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

/// Each text of a report, one at a time: a long one is cut and says so, and nothing else goes.
#[test]
fn every_text_has_a_limit_of_its_own()
{
    const LONG: &str = "module::";
    let mut random = Random(0x5bd1_e995_9d4c_3b2f);
    let mut report = filled(&mut random, TestOutcome::Unrecognized("x".to_owned()), "ab", 3, 1);
    report.output_tail = "x".to_owned();
    report.omitted = ferros_protocol::failure_report::Omitted::default();
    report.truncate();
    assert!(!report.truncated || report.error_chain[0].frames[0].omitted_before > 0);
    let whole = serde_json::to_value(&report).expect("JSON");
    let mut places = Vec::new();
    texts(&whole, "", &mut places);
    assert!(places.len() > 50, "{places:?}");
    for place in places {
        let mut value = whole.clone();
        *value.pointer_mut(&place).expect("a text") = LONG.repeat(2000).into();
        let mut report: FailureReport = serde_json::from_value(value).expect("a report");
        report.truncate();
        let cut = serde_json::to_value(&report).expect("JSON");
        let text = cut.pointer(&place).and_then(serde_json::Value::as_str).unwrap_or_default();
        assert!(text.contains(" bytes cut] ") && text.len() < 500, "{place}: {text}");
        assert!(report.truncated, "{place}");
    }
}

/// The place of each text in `value`, but those with values of their own or another limit.
fn texts(value: &serde_json::Value, at: &str, found: &mut Vec<String>)
{
    match value {
        serde_json::Value::Object(fields) => {
            for (name, value) in fields {
                // Addresses, and a change as `old->new`, are no free text.
                let is_fixed = ["kind", "output_tail", "address", "pc", "fault_address"].contains(&name.as_str());
                if !is_fixed {
                    texts(value, &format!("{at}/{name}"), found);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                texts(item, &format!("{at}/{index}"), found);
            }
        }
        serde_json::Value::String(_) => found.push(at.to_owned()),
        _ => {}
    }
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

// ---- Reports as they are ----

fn place(function: &str, at: &str) -> ErrorFrame
{
    ErrorFrame::new(Some(function.to_owned()), Some(at.to_owned()))
}

fn own_frame(index: usize, function: &str, at: &str) -> AgentFrame
{
    AgentFrame {
        index,
        function: Some(function.to_owned()),
        at: Some(at.to_owned()),
    }
}

fn variable(name: &str, type_name: &str, value: &str) -> AgentValue
{
    AgentValue {
        name: name.to_owned(),
        value: value.to_owned(),
        type_name: Some(type_name.to_owned()),
        h: None,
        address: None,
        scope: None,
    }
}

/// At least 4 KiB of `lines`, each with its number.
fn output(line: impl Fn(usize) -> String) -> String
{
    let mut output = String::new();
    for number in 0.. {
        if output.len() > 5000 {
            break;
        }
        output.push_str(&line(number));
        output.push('\n');
    }
    output
}

fn log(number: usize) -> String
{
    format!(
        "2027-01-01T12:00:{:02}.{:06}Z DEBUG queue::worker: polled shard={} pending={} waited={}us",
        number % 60,
        number * 7919 % 1_000_000,
        number % 8,
        number * 31 % 977,
        number * 53 % 5003
    )
}

/// Eight threads that wait for each other, and the tasks they run.
fn hung(log_lines: bool) -> FailureReport
{
    let mut report = FailureReport::new("queue::tests::drains_all_shards", TestOutcome::TimedOut);
    report.duration_ms = Some(30_004);
    for id in 0..8 {
        let mut thread = BlockedThread::new(4_242_117 + id, Some(format!("worker-{id}")));
        thread.frames = Some(vec![
            own_frame(6, "my_crate::queue::Shard::lock", "src/queue.rs:61"),
            own_frame(7, "my_crate::queue::Queue::pop", "src/queue.rs:104"),
            own_frame(8, "my_crate::worker::Worker::next_job", "src/worker.rs:48"),
            own_frame(9, "my_crate::worker::Worker::run", "src/worker.rs:88"),
            own_frame(12, "my_crate::worker::spawn::{closure#0}", "src/worker.rs:31"),
        ]);
        thread.bt_hidden = Some(HiddenFrames {
            std: 14,
            ..HiddenFrames::default()
        });
        report.threads.push(thread);
    }
    let group = |index: u64| AsyncTaskGroup {
        ids: vec![index + 3, index + 11],
        state: AsyncTaskState::Idle,
        function: Some(format!("my_crate::server::handle_{index}")),
        at: Some(format!("src/server.rs:{}", 40 + index)),
        root: Some("my_crate::server::serve".to_owned()),
    };
    report.task_chains = Some(AsyncTaskChains {
        runtime: Some("tokio".to_owned()),
        groups: (0..6).map(group).collect(),
        diagnostic: None,
        stop: Some(3),
    });
    if log_lines {
        report.set_output(output(log).as_bytes());
    } else {
        report.set_output(b"running 1 test\n");
    }
    report
}

fn panicked() -> FailureReport
{
    let mut report = FailureReport::new("storage::tests::commit_writes_all_pages", TestOutcome::Panicked);
    report.exit_code = Some(101);
    report.duration_ms = Some(412);
    let mut stop = Stop::new(StopReason::Panic);
    stop.detail = Some("assertion `left == right` failed: page was not written\n  left: 8192\n right: 4096".to_owned());
    stop.source_line = Some("assert_eq!(written, page.len(), \"page was not written\");".to_owned());
    let mut stop = *stop.into_agent_view(&AgentViewOptions::default()).agent.expect("a record");
    stop.function = Some("storage::Storage::commit".to_owned());
    stop.at = Some("src/storage.rs:184".to_owned());
    stop.operands = Some(AgentOperands(vec![
        ("written".to_owned(), "8192".to_owned()),
        ("page".to_owned(), "Page { id: 7, dirty: true }".to_owned()),
    ]));
    stop.locals = Some(vec![
        variable("written", "usize", "8192"),
        variable("page", "&Page", "Page { id: 7, dirty: true }"),
        variable("self", "&mut Storage", "Storage { pages: [..], limit: 4096 }"),
        variable("retries", "u32", "3"),
    ]);
    stop.frames = Some(vec![
        own_frame(5, "storage::Storage::commit", "src/storage.rs:184"),
        own_frame(6, "storage::tests::write_pages", "src/storage.rs:402"),
        own_frame(7, "storage::tests::commit_writes_all_pages", "src/storage.rs:431"),
    ]);
    stop.bt_hidden = Some(HiddenFrames {
        std: 21,
        ..HiddenFrames::default()
    });
    report.stop = Some(Box::new(stop));
    let backtrace = |number: usize| {
        format!(
            "  {number:>2}: core::ops::function::FnOnce::call_once::<{{closure#{number}}}>\n             at \
             /rustc/0ef1bc386059596dada8fb65b50425aab2ea637a/library/core/src/ops/function.rs:{}:5",
            250 + number
        )
    };
    report.set_output(output(backtrace).as_bytes());
    report
}

fn chained() -> FailureReport
{
    let mut report = FailureReport::new("config::tests::loads_the_profile", TestOutcome::ReturnedErr);
    report.exit_code = Some(101);
    report.duration_ms = Some(38);
    let error = |ty: &str, text: &str| ferros_core::FormattedValue::new(Some(ty.to_owned()), text.to_owned());
    let mut origin = ErrorPropagation::new(
        &error("core::num::error::ParseIntError", "ParseIntError { kind: InvalidDigit }"),
        vec![
            place("my_crate::config::parse_limit", "src/config.rs:31"),
            place("my_crate::config::parse_entry", "src/config.rs:58"),
        ],
    );
    origin.locals = (0..10)
        .map(|index| variable(&format!("field_{index}"), "&str", &format!("\"value of field {index}\"")))
        .collect();
    let names = [
        "parse_table",
        "parse_file",
        "load",
        "load_profile",
        "Profile::open",
        "loads_the_profile",
    ];
    let outer = names.iter().enumerate();
    let outer = outer.map(|(index, name)| {
        place(
            &format!("my_crate::config::{name}"),
            &format!("src/config.rs:{}", 90 + index * 23),
        )
    });
    let outer = ErrorPropagation::new(
        &error(
            "my_crate::config::ConfigError",
            "BadLimit { line: 14, source: ParseIntError { kind: InvalidDigit } }",
        ),
        outer.collect(),
    );
    report.error_chain = vec![origin, outer];
    report.set_output(b"running 1 test\nError: BadLimit { line: 14, source: ParseIntError { kind: InvalidDigit } }\n");
    report
}

/// A hang with eight threads fits in real tokens, so no thread is lost: one that is missing can be
/// the one that holds the lock.
#[test]
fn a_hang_keeps_its_threads()
{
    let report = hung(false);
    checked(&report, "hung");
    let mut cut = report.clone();
    cut.truncate();
    assert_eq!((cut.threads.len(), cut.omitted.threads), (8, 0));
    for (thread, whole) in cut.threads.iter().zip(&report.threads) {
        let (frames, whole) = (
            thread.frames.as_ref().expect("frames"),
            whole.frames.as_ref().expect("frames"),
        );
        assert_eq!(frames.first(), whole.first(), "the innermost one");
    }
    assert!(cut.task_chains.expect("tasks").groups.len() >= 3);

    // A log takes some of the room, and is cut first.
    let mut cut = hung(true);
    cut.truncate();
    assert!(cut.threads.len() >= 7, "{}", cut.threads.len());
    assert!(
        cut.threads
            .iter()
            .all(|thread| !thread.frames.as_ref().expect("frames").is_empty())
    );
    assert!(cut.output_tail.len() > 300, "{}", cut.output_tail);
}

/// With `--no-capture`: the table of the pull request.
#[test]
fn realistic_reports_lose_little()
{
    for (name, report) in [
        ("panic, 4 KiB backtrace", Box::new(panicked())),
        ("hang, 8 threads", Box::new(hung(false))),
        ("hang, 8 threads, 4 KiB log", Box::new(hung(true))),
        ("error chain, 8 frames, 10 variables", Box::new(chained())),
    ] {
        let before = tokens(&serde_json::to_string(&*report).expect("JSON"));
        let after = checked(&report, name);
        let mut cut = report.clone();
        cut.truncate();
        println!(
            "{name}: {before} -> {after}, output {} -> {} bytes, {:?}",
            report.output_tail.len(),
            cut.output_tail.len(),
            cut.omitted
        );
        // What failed is there as it was.
        assert_eq!(cut.test, report.test);
        assert_eq!(
            cut.stop.as_ref().map(|stop| &stop.detail),
            report.stop.as_ref().map(|stop| &stop.detail)
        );
        assert_eq!(cut.error_chain.len(), report.error_chain.len());
        assert_eq!(cut.stop, report.stop, "{name}");
    }
}

/// Every character that is not ASCII, in every place where the class of a neighbour could change how
/// ASCII ones are split: numerals, white space, marks, letters whose lower case is ASCII, and all
/// others.
#[test]
fn the_token_bound_holds_beside_every_character()
{
    const AROUND: &[[&str; 2]] = &[["1", "34"], ["a'", "bc"], ["a ", "::a_b"]];
    let parts = 4;
    std::thread::scope(|scope| {
        for part in 0..parts {
            scope.spawn(move || {
                let mut text = String::new();
                for letter in ('\u{80}'..=char::MAX).skip(part).step_by(parts) {
                    // Above are ideographs, tags and what has no character yet.
                    let more: &[[&str; 2]] = if letter <= '\u{1ffff}' { MORE_AROUND } else { &[] };
                    for [before, after] in AROUND.iter().chain(more) {
                        text.clear();
                        text.push_str(before);
                        text.push(letter);
                        text.push_str(after);
                        let (bound, count) = (estimated_tokens(&text), tokens(&text));
                        assert!(count <= bound, "{text:?} has {count} tokens, not {bound}");
                    }
                }
            });
        }
    });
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
