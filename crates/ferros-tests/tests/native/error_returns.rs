//! `catch err`: stopping at, or recording, each `?` that passes an error up (issue #1529).
#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::fs;
use std::time::Duration;

use ferros_controller::{Controller, ControllerOptions, ResumeMode, RunOutcome, Target};
use ferros_core::{
    BreakpointLocation, ErrorCatchMode, ErrorChain, HitCondition, LaunchSpec, LogMessage, MAX_ERROR_CHAIN_FRAMES,
    MAX_ERROR_HITS, MAX_ERROR_LOCALS, Path, Session, StopEvent, WatchAccess,
};
use ferros_protocol::agent::AgentViewOptions;
use ferros_protocol::{FailureReport, Stop, TestOutcome};
use ferros_tests::harness::{self, Debuggee, Tag, TestContext};
use ferros_tests::question_marks::QuestionMarks;
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(10);
const FROM_RESIDUAL: &str = "core::result::Result::from_residual";

/// A function of the program, the marker of its `?`, and the error there.
type Frame = (&'static str, &'static str, &'static str);

/// `steps`, the error of which goes up through three functions and is converted twice.
const STEPS: &[Frame] = &[
    ("read", "read", "app::Low(5)"),
    ("load", "load", "app::Low(5)"),
    ("open", "open", r#""High(Low(5))""#),
];

fn run_on(d: &mut Session) -> StopEvent
{
    d.resume().expect("resume");
    d.wait(Some(TIMEOUT)).expect("wait").expect("a stop")
}

/// Run `mode` of the program with `catch err` recording from before the launch.
fn record(t: &TestContext, program: &QuestionMarks, mode: &str) -> Debuggee
{
    let mut d = t.launch_with_args(&program.fixture, &[mode]);
    d.set_error_catch(ErrorCatchMode::Record).expect("record errors");
    assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
    d
}

/// Each chain as `function:marker = error`, from the first `?` outwards.
fn shown(chain: &ErrorChain) -> Vec<(String, u32, String)>
{
    let frames = chain.frames.iter().map(|frame| {
        let function = frame.position.function.clone().unwrap_or_default();
        let function = function.strip_prefix("app::").unwrap_or(&function).to_owned();
        (function, frame.position.line.unwrap_or_default(), frame.error.text.clone())
    });
    frames.collect()
}

fn expected(frames: &[Frame]) -> Vec<(String, u32, String)>
{
    let frames = frames
        .iter()
        .map(|&(function, marker, error)| (function.to_owned(), QuestionMarks::line(marker), error.to_owned()));
    frames.collect()
}

fn assert_chains(d: &Session, chains: &[&[Frame]])
{
    let found: Vec<_> = d.error_chains().iter().map(shown).collect();
    let wanted: Vec<_> = chains.iter().map(|chain| expected(chain)).collect();
    assert_eq!(found, wanted);
}

#[test]
fn each_question_mark_stops_in_the_programs_frame_with_the_error()
{
    const TYPES: &[&str] = &["app::Low", "app::Low", "alloc::string::String"];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        assert_eq!(d.error_catch(), ErrorCatchMode::Off);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        assert!(d.error_catch_status().sites > 10, "{:?}", d.error_catch_status());
        assert_eq!(d.error_catch_status().untrapped, 0);

        for (&(function, marker, error), ty) in STEPS.iter().zip(TYPES) {
            let stop = run_on(&mut d);
            let StopEvent::ErrorPropagated {
                thread,
                pc,
                error: shown,
            } = &stop
            else {
                panic!("{marker}: {stop:?}");
            };
            assert_eq!(shown.as_deref(), Some(error), "{marker}");
            assert_eq!(d.read_registers().expect("registers").pc, *pc);
            assert_eq!(d.selected_thread(), Some(*thread));
            let found = d.error_propagation().expect("the error of the stop").clone();
            assert_eq!(found.error.type_name.as_deref(), Some(*ty));
            let (index, position) = found.origin.expect("the program's frame");
            assert_eq!(position.function, Some(format!("app::{function}")));
            assert_eq!(position.line, Some(QuestionMarks::line(marker)));
            assert_eq!(d.selected_frame(), index, "{marker}: the program's frame is selected");
            let names: Vec<_> = d.selected_frame_variables().expect("variables");
            assert!(names.iter().any(|variable| variable.name == "n"), "{marker}: {names:?}");
        }
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.error_propagation().is_none());
        assert!(d.wait_for_stdout("true 2", TIMEOUT), "{}", d.stdout());
    });
}

/// `Ok`, `?` on an `Option` or in a function that returns a `Poll`, and errors returned without
/// `?`. Optimized code has `from_residual` in the middle of the function with the `?`, beside the
/// code for an `Ok`.
fn nothing_else_stops(opt_level: &'static str)
{
    harness::run(move |t| {
        let program = QuestionMarks::build(t, &[&format!("-Copt-level={opt_level}")]);
        let mut d = t.launch_with_args(&program.fixture, &["fine"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        assert!(d.error_catch_status().sites > 30, "{:?}", d.error_catch_status());
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert!(
            d.wait_for_stdout("(None, Err(Low(3)), Err(Low(4)))", TIMEOUT),
            "{}",
            d.stdout()
        );
    });
}

#[test]
fn nothing_else_stops_at_opt_level_0()
{
    nothing_else_stops("0");
}

#[test]
fn nothing_else_stops_at_opt_level_1()
{
    nothing_else_stops("1");
}

#[test]
fn nothing_else_stops_at_opt_level_3()
{
    nothing_else_stops("3");
}

#[test]
fn a_record_has_each_error_as_one_chain_with_the_first_functions_variables()
{
    const LOCALS: &[(&str, &str)] = &[("n", "5"), ("twice", "10")];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "steps");
        assert_chains(&d, &[STEPS]);
        let chain = &d.error_chains()[0];
        let locals: Vec<_> = chain
            .locals
            .iter()
            .map(|local| (local.name.as_str(), local.value.text.as_str()))
            .collect();
        assert_eq!(locals, LOCALS);
        assert_eq!(chain.omitted, 0);
        assert!(chain.frames.iter().all(|frame| frame.key.is_some()));
        let status = d.error_catch_status();
        assert_eq!((status.recorded, status.truncated, status.sites), (3, false, 0));
    });
}

#[test]
fn errors_of_awaited_functions_go_up_through_the_awaiting_ones()
{
    const CHAINS: &[&[Frame]] = &[&[
        ("fetch::{closure#0}", "fetch", "app::Low(4)"),
        ("serve::{closure#0}", "serve", "app::Low(4)"),
    ]];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "async");
        assert_chains(&d, CHAINS);
    });
}

/// The stack of one call is where the next one's is, so the frame of an error that was handled
/// looks like the frame of a later one.
#[test]
fn errors_that_were_handled_are_not_joined_to_later_ones()
{
    const CHAINS: &[&[Frame]] = &[
        &[("read", "read", "app::Low(20)")],
        &[("read", "read", "app::Low(21)")],
        &[("read", "read", "app::Low(1)")],
        &[("dropped", "dropped", "app::Low(1)")],
        &[("read", "read", "app::Low(1)")],
        &[("again", "again", "app::Low(2)")],
        &[("read", "read", "app::Low(8)")],
        &[("replaced", "replaced", "app::Low(9)")],
        &[("read", "read", "app::Low(9)"), ("through", "through", "app::Low(9)")],
        &[("read", "read", "app::Low(30)")],
        &[("instead_of", "instead_of", "app::Low(31)")],
        &[("read", "read", "app::Low(40)")],
        &[("instead_of_mapped", "instead_of_mapped", "app::Low(141)")],
        &[("read", "read", "app::Low(45)")],
        &[("recovered", "recovered", "app::Low(150)")],
        &[
            ("by_turns", "by_turns_first", "app::Low(60)"),
            ("by_turns", "by_turns", "app::Low(60)"),
            ("by_turns", "by_turns", "app::Low(60)"),
        ],
        &[("read", "read", "app::Low(70)")],
        &[("same_address", "same_address", "app::Low(70)")],
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "apart");
        assert_chains(&d, CHAINS);
        // Two of them have the same key, which is why that is not enough.
        let keys: HashSet<_> = d.error_chains()[..2].iter().map(|chain| &chain.frames[0].key).collect();
        assert_eq!(keys.len(), 1);
    });
}

/// What a conversion made of an error is not seen, so an error that was handled must not be taken
/// for the next one because that one's type fits.
#[test]
fn converted_errors_that_were_handled_are_not_joined_to_later_ones()
{
    const CHAINS: &[&[Frame]] = &[
        &[("<app::Store>::cached", "cached", "app::Low(1)")],
        &[("handle", "handle", "Disabled")],
        &[("<app::Store>::cached", "cached", "app::Low(2)")],
        &[("handle_or_else", "handle_or_else", "Disabled")],
        &[("<app::Store>::cached", "cached", "app::Low(3)")],
        &[("handle_ok_or", "handle_ok_or", "Disabled")],
        &[("<app::Store>::cached", "cached", "app::Low(4)")],
        &[("handle_match", "handle_match", "Disabled")],
        &[("<app::Store>::cached", "cached", "app::Low(5)")],
        &[("handle", "handle", "Disabled")],
        &[("handle_alike", "handle_alike", "Disabled")],
        &[("<app::Store>::cached_later::{closure#0}", "cached_later", "app::Low(6)")],
        &[("handle_later::{closure#0}", "handle_later", "Disabled")],
        &[("<app::Store>::cached_later::{closure#0}", "cached_later", "app::Low(7)")],
        &[("handle_replaced::{closure#0}", "handle_replaced", "Disabled")],
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "converted_apart");
        assert_chains(&d, CHAINS);
    });
}

/// Called as a method, mapped and awaited: the code shows that nothing else can have come.
fn converted_errors_stay_in_one_chain(flags: &'static [&'static str])
{
    const ENDS: &[Frame] = &[
        ("pass_on", "pass_on", "Cached(1)"),
        ("pass_on_mapped", "pass_on_mapped", r#""Cached(2)""#),
        ("pass_on_later", "pass_on_later", r#""Cached(3)""#),
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, flags);
        let d = record(t, &program, "converted_together");
        assert_eq!(d.error_chains().len(), ENDS.len(), "{:#?}", d.error_chains());
        for (chain, end) in d.error_chains().iter().zip(ENDS) {
            let mut shown = shown(chain);
            assert_eq!(shown.len(), 2, "{shown:?}");
            assert!(shown[0].0.contains("cached"), "{shown:?}");
            // The body of an `async fn` has the name of a closure in it, in one way or the other.
            let (function, ..) = &mut shown[1];
            function.truncate(function.find("::{").unwrap_or(function.len()));
            assert_eq!(shown[1..], expected(&[*end]));
        }
    });
}

#[test]
fn converted_errors_that_are_passed_on_stay_in_one_chain()
{
    converted_errors_stay_in_one_chain(&[]);
}

/// The mangling of names before Rust 1.97 does not say the types of an error.
#[test]
fn errors_stay_in_one_chain_with_the_older_name_mangling()
{
    const OLDER: &[&str] = &["-Zunstable-options", "-Csymbol-mangling-version=legacy"];
    converted_errors_stay_in_one_chain(OLDER);
}

#[test]
fn an_error_that_is_not_converted_stays_in_one_chain_with_the_older_name_mangling()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Zunstable-options", "-Csymbol-mangling-version=legacy"]);
        let d = record(t, &program, "steps");
        assert_chains(&d, &[STEPS]);
    });
}

/// Optimized code has the conversion inline at the place of the `?`, and one `?` at two places.
fn an_inlined_error_is_seen_once_in_the_function_with_the_question_mark(opt_level: &'static str)
{
    const ONCE: &[(&str, &str)] = &[
        ("app::by_choice", "by_choice_big"),
        ("app::by_choice", "by_choice_number"),
        ("app::number", "number"),
        ("app::two_ends", "two_ends"),
        ("app::number", "number"),
        ("app::two_ends", "two_ends"),
    ];
    harness::run(move |t| {
        let program = QuestionMarks::build(t, &[&format!("-Copt-level={opt_level}")]);
        let mut d = t.launch_with_args(&program.fixture, &["inlined"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let (mut functions, mut numbers) = (Vec::new(), Vec::new());
        loop {
            let stop = run_on(&mut d);
            if stop.is_terminal() {
                break;
            }
            assert!(matches!(stop, StopEvent::ErrorPropagated { .. }), "{stop:?}");
            let (index, position) = d.error_propagation().and_then(|found| found.origin.clone()).expect("a frame");
            assert_eq!(d.selected_frame(), index);
            let error = d.error_propagation().expect("the error").error.clone();
            if position.function.as_deref() == Some("app::number") {
                numbers.push(error.text);
            }
            functions.push((position.function.unwrap_or_default(), position.line.unwrap_or_default()));
        }
        let once: Vec<_> = ONCE
            .iter()
            .map(|&(function, marker)| (function.to_owned(), QuestionMarks::line(marker)))
            .collect();
        assert_eq!(functions, once);
        // Read from `from_residual`, which the conversion is inline in.
        assert_eq!(numbers, ["10", "11"]);

        let d = record(t, &program, "inlined");
        assert_eq!(d.error_catch_status().recorded, ONCE.len());
    });
}

#[test]
fn an_inlined_error_is_seen_once_at_opt_level_1()
{
    an_inlined_error_is_seen_once_in_the_function_with_the_question_mark("1");
}

#[test]
fn an_inlined_error_is_seen_once_at_opt_level_2()
{
    an_inlined_error_is_seen_once_in_the_function_with_the_question_mark("2");
}

/// A cleanup that fails the same way as what it cleans up after is not where the error is from.
/// The code shows which of the two was passed on, or there are two chains.
#[test]
fn an_error_that_was_dropped_is_not_where_the_next_one_is_from()
{
    const CHAINS: &[&[Frame]] = &[
        &[
            ("insert", "insert", "app::Low(1)"),
            ("guarded", "guarded", "app::Low(1)"),
            ("after_guard", "after_guard", "app::Low(1)"),
        ],
        &[("rollback", "rollback", "app::Low(1)")],
        &[("insert", "insert", "app::Low(2)"), ("inspected", "inspected", "app::Low(2)")],
        &[("rollback", "rollback", "app::Low(2)")],
        &[("insert", "insert", "app::Low(3)"), ("cleaned", "cleaned", "app::Low(3)")],
        &[("rollback", "rollback", "app::Low(3)")],
        &[("insert", "insert", "app::Low(4)")],
        &[("rollback", "rollback", "app::Low(4)")],
        &[("undone", "undone", "app::Low(4)")],
        &[("insert_later::{closure#0}", "insert_later", "app::Low(5)")],
        &[("rollback_later::{closure#0}", "rollback_later", "app::Low(5)")],
        &[("undone_later::{closure#0}", "undone_later", "app::Low(5)")],
        &[("rollback", "rollback", "app::Low(6)")],
        &[("checked", "checked", "app::Low(106)")],
        &[("rollback", "rollback", "app::Low(7)")],
        &[("unasked", "unasked", "app::Low(7)")],
        &[("insert", "insert", "app::Low(8)")],
        &[("unwrapped", "unwrapped", "app::Low(108)")],
        &[("insert", "insert", "app::Low(9)")],
        &[("mapped_twice", "mapped_twice", "app::Low(9)")],
        &[
            ("insert", "insert", "app::Low(10)"),
            ("mapped_once", "mapped_once", "app::Low(10)"),
        ],
        &[("insert", "insert", "app::Low(11)")],
        &[("after_replacing", "after_replacing", "app::Low(11)")],
        &[("insert", "insert", "app::Low(12)")],
        &[("after_holding", "after_holding", "app::Low(12)")],
        &[
            ("insert", "insert", "app::Low(13)"),
            ("after_raising", "after_raising", "app::Low(113)"),
        ],
        &[("insert", "insert", "app::Low(14)")],
        &[("after_resetting", "after_resetting", "app::Low(14)")],
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "cleanups");
        assert_chains(&d, CHAINS);
    });
}

/// Optimized code does not show which error was passed on, and the two read the same, so each
/// error is a chain.
#[test]
fn optimized_errors_are_not_joined()
{
    const CLEANUPS: &[(&str, &str)] = &[
        ("insert", "insert"),
        ("guarded", "guarded"),
        ("rollback", "rollback"),
        ("after_guard", "after_guard"),
        ("insert", "insert"),
        ("rollback", "rollback"),
        ("inspected", "inspected"),
        ("insert", "insert"),
        ("rollback", "rollback"),
        ("cleaned", "cleaned"),
        ("insert", "insert"),
        ("rollback", "rollback"),
        ("undone", "undone"),
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Copt-level=2"]);
        let d = record(t, &program, "cleanups");
        assert!(
            d.error_chains().iter().all(|chain| chain.frames.len() == 1),
            "{:#?}",
            d.error_chains()
        );
        let shown: Vec<_> = d.error_chains().iter().flat_map(shown).collect();
        let expected: Vec<_> = CLEANUPS
            .iter()
            .map(|&(name, marker)| (name.to_owned(), QuestionMarks::line(marker)))
            .collect();
        let places: Vec<_> = shown
            .iter()
            .take(expected.len())
            .map(|(name, line, _)| (name.clone(), *line))
            .collect();
        assert_eq!(places, expected);
        // That they read the same is no reason.
        assert!(shown[..3].iter().all(|(.., error)| error == "app::Low(1)"), "{shown:?}");
    });
    harness::run(|t| {
        const GONE: &str = "<unavailable: optimized out>";
        const CHAINS: &[&[Frame]] = &[
            &[("wide", "wide", "app::Low(5)")],
            &[("wider", "wider", "app::Low(5)")],
            &[("wide_big", "wide_big", GONE)],
            &[("wider_big", "wider_big", GONE)],
            &[("wide", "wide", "app::Low(70)")],
            &[("wider_same_address", "wider_same_address", "app::Low(70)")],
        ];
        let program = QuestionMarks::build(t, &["-Copt-level=1"]);
        let d = record(t, &program, "widened");
        assert_chains(&d, CHAINS);
    });
}

/// An optimized function between two that are not returns an error that is not the last one it
/// was returned: the one it had first. The registers of both look the same but for the payload.
#[test]
fn an_optimized_function_in_between_is_not_trusted()
{
    const CHAINS: &[&[Frame]] = &[
        &[("store::decimal", "decimal", "store::Digit(1)")],
        &[("store::hexadecimal", "hexadecimal", "store::Digit(2)")],
        &[("price", "price", "store::ParseError { offset: 1 }")],
        &[("store::decimal", "decimal", "store::Digit(1)")],
        &[
            ("plain", "plain", "store::ParseError { offset: 1 }"),
            ("total", "total", "app::Shop(store::ParseError { offset: 1 })"),
        ],
    ];
    for opt_level in ["1", "3", "s"] {
        harness::run(move |t| {
            let program = QuestionMarks::build_with_optimized_library(t, opt_level);
            let d = record(t, &program, "");
            assert_chains(&d, CHAINS);
        });
    }
}

/// The compiler did not store all of the error where the debug information says it is, so it
/// would read as an error the program does not have.
#[test]
fn an_error_that_may_not_be_stored_is_not_shown()
{
    harness::run(|t| {
        let program = QuestionMarks::build_with_stale_slot(t);
        let d = record(t, &program, "");
        let errors: Vec<_> = d
            .error_chains()
            .iter()
            .flat_map(|chain| &chain.frames)
            .map(|frame| &frame.error)
            .collect();
        assert_eq!(d.error_chains().len(), d.error_catch_status().recorded);
        assert_ne!(d.error_catch_status().recorded, 0);
        for error in errors {
            assert!(!error.is_available() || error.text.contains("at: 200"), "{}", error.text);
            assert_eq!(error.type_name.as_deref(), Some("app::Fail"));
        }
    });
}

#[test]
fn errors_without_a_size_stay_in_one_chain()
{
    const CHAINS: &[&[Frame]] = &[&[
        ("empty", "empty", "app::Empty {}"),
        ("after_empty", "after_empty", "app::Empty {}"),
        ("after_unit", "after_unit", "app::Empty {}"),
    ]];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "small");
        assert_chains(&d, CHAINS);
    });
}

/// The compiler copies a large error with calls of `memcpy`.
#[test]
fn large_errors_stay_in_one_chain()
{
    const PLACES: &[&[(&str, &str)]] = &[
        &[("huge", "huge"), ("huge_through", "huge_through")],
        &[
            ("huge", "huge"),
            ("huge_later::{closure#0}", "huge_later"),
            ("huge_awaited::{closure#0}", "huge_awaited"),
        ],
        &[("huge", "huge")],
        &[("huge_undone", "huge_undone")],
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "large");
        let places = |chain: &ErrorChain| {
            shown(chain)
                .into_iter()
                .map(|(name, line, _)| (name, line))
                .collect::<Vec<_>>()
        };
        let found: Vec<_> = d.error_chains().iter().map(places).collect();
        let place = |&(name, marker): &(&str, &str)| (name.to_owned(), QuestionMarks::line(marker));
        let expected: Vec<Vec<_>> = PLACES.iter().map(|chain| chain.iter().map(place).collect()).collect();
        assert_eq!(found, expected);
    });
}

/// A function that is inline does not return from the thread's frame, so the next error in the
/// same frame is another one when the thread left the copy, even if nothing is asked between.
#[test]
fn errors_of_copies_of_one_function_are_each_seen_once()
{
    const CHAINS: &[&[Frame]] = &[
        &[("always_fails", "unrolled_first", "app::Low(7)")],
        &[("always_fails", "unrolled_second", "8")],
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Copt-level=2"]);
        let d = record(t, &program, "unrolled");
        assert_chains(&d, CHAINS);
        // In one copy of such a function, two places are still one error.
        let d = record(t, &program, "inline_ends");
        assert_eq!(d.error_catch_status().recorded, 3, "{:#?}", d.error_chains());
    });
}

/// `finish` waits at the place of a `?`. The record fills up meanwhile, and a library loads.
#[test]
fn a_finish_that_returns_to_an_error_ends_there_when_a_full_record_gives_up_its_traps()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Copt-level=2"]);
        let directory = program.build_library();
        let mut d = t.launch_with_args(&program.fixture, &["finished", &directory]);
        let id = d
            .set_breakpoint(BreakpointLocation::Function("app::convert".to_owned()))
            .expect("break in convert");
        d.set_error_catch(ErrorCatchMode::Record).expect("record");
        assert!(matches!(run_on(&mut d), StopEvent::Breakpoint { .. }));
        d.delete_breakpoint(id).expect("delete");
        d.step_out().expect("finish");
        let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
        assert!(matches!(stop, StopEvent::SingleStep { .. }), "{stop:?}");
        let status = d.error_catch_status();
        assert_eq!((status.recorded, status.truncated, status.sites), (MAX_ERROR_HITS, true, 0));
        let function = d.stack_trace(8).expect("a stack");
        let function = function
            .iter()
            .find(|frame| !frame.is_inlined())
            .and_then(|frame| frame.symbol.clone());
        assert_eq!(function.expect("a function").display_name(), "app::finished");
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
    });
}

/// Other threads' errors wait while one thread steps, and are judged when the step starts and
/// again when they are reported.
#[test]
fn an_error_that_waited_for_a_step_is_counted_and_logged_once()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["threads"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let id = d
            .set_breakpoint(BreakpointLocation::Function(FROM_RESIDUAL.to_owned()))
            .expect("break on from_residual");
        let message = LogMessage::parse("hit").expect("a message");
        d.set_breakpoint_log_message(id, Some(message)).expect("log");
        let (mut errors, mut messages) = (0, 0);
        d.resume().expect("resume");
        loop {
            let stop = d.wait(Some(TIMEOUT)).expect("wait");
            messages += d.take_logpoint_messages().len();
            match stop {
                Some(StopEvent::ErrorPropagated { thread, .. }) => {
                    errors += 1;
                    d.step_instruction(thread).expect("step");
                }
                Some(stop) if stop.is_terminal() => break,
                Some(_) => d.resume().expect("resume"),
                None => {}
            }
        }
        assert_eq!(errors, 96);
        assert_eq!((d.breakpoint(id).expect("breakpoint").hit_count, messages), (96, 96));
    });
}

/// `?` inside `std` belongs to the program's call of `std`, and is no frame of its own beside
/// the program's `?` on the result.
#[test]
fn an_error_from_inside_std_is_shown_at_the_programs_call()
{
    const NOT_A_NUMBER: &str = "core::num::error::ParseIntError { kind: InvalidDigit }";
    const PARSED: &[Frame] = &[
        ("parse::{closure#0}", "parse_one", NOT_A_NUMBER),
        ("parse", "parse", NOT_A_NUMBER),
    ];
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "library");
        let chains = d.error_chains();
        assert_eq!(chains.len(), 2, "{chains:#?}");
        assert_eq!(shown(&chains[0]), expected(PARSED));
        let last = &chains[1];
        assert_eq!(last.frames.len(), 1, "{last:#?}");
        assert_eq!(last.frames[0].position.function.as_deref(), Some("app::missing"));
        assert_eq!(last.frames[0].position.line, Some(QuestionMarks::line("missing")));
        assert_eq!(last.frames[0].error.type_name.as_deref(), Some("core::io::error::Error"));
    });
}

#[test]
fn a_full_record_lets_the_program_run_on_without_traps()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["many"]);
        let (file, line) = program.location("many_done");
        d.set_breakpoint(BreakpointLocation::Line { file, line })
            .expect("break at the end");
        d.set_error_catch(ErrorCatchMode::Record).expect("record errors");
        let stop = run_on(&mut d);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "{stop:?}");
        let status = d.error_catch_status();
        assert_eq!((status.recorded, status.truncated), (MAX_ERROR_HITS, true));
        assert_eq!((status.sites, status.untrapped), (0, 0));
        assert_eq!(d.address_traps().len(), 1, "only the breakpoint is left");
        assert_eq!(d.error_chains().len(), MAX_ERROR_HITS);
        assert_eq!(d.error_chains()[255].frames[0].error.text, "app::Low(256)");
        // Asked for what it does already, it keeps what it has.
        d.set_error_catch(ErrorCatchMode::Record).expect("record on");
        assert_eq!(d.error_chains().len(), MAX_ERROR_HITS);
        // A new recording starts with room again.
        d.set_error_catch(ErrorCatchMode::Off).expect("off");
        assert_eq!(d.error_chains().len(), MAX_ERROR_HITS, "kept until the next recording");
        d.set_error_catch(ErrorCatchMode::Record).expect("record again");
        let status = d.error_catch_status();
        assert_eq!((status.recorded, status.truncated), (0, false));
        assert!(status.sites > 10 && d.error_chains().is_empty());
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("300 failed", TIMEOUT), "{}", d.stdout());
    });
}

#[test]
fn a_long_chain_keeps_its_last_frames_and_its_first_variables()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "deep");
        let [chain] = d.error_chains() else {
            panic!("{:#?}", d.error_chains());
        };
        assert_eq!(chain.frames.len(), MAX_ERROR_CHAIN_FRAMES);
        assert_eq!(chain.omitted, 13 - MAX_ERROR_CHAIN_FRAMES);
        assert!(
            shown(chain)
                .iter()
                .all(|frame| *frame == expected(&[("deep", "deep", "app::Low(3)")])[0])
        );
        assert!(chain.locals.iter().any(|local| local.name == "twice"), "{:?}", chain.locals);

        // A report says how many came before, and shows no variables of a function it lacks.
        let mut report = FailureReport::new("deep", TestOutcome::ReturnedErr);
        report.set_error_chain(chain, &AgentViewOptions::default());
        let [entry] = report.error_chain.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!((entry.error.as_str(), entry.frames.len()), ("app::Low(3)", 8));
        assert_eq!(entry.frames[0].omitted_before, chain.omitted);
        assert!(entry.frames[1..].iter().all(|frame| frame.omitted_before == 0));
        assert_eq!((entry.locals.len(), report.omitted.chain_locals), (0, chain.locals.len()));
        report.truncate();
        assert!(report.truncated);
    });
}

/// Issue #1532: what is not recorded is counted.
#[test]
fn a_function_with_many_variables_says_how_many_are_missing()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "crowded");
        let [chain] = d.error_chains() else {
            panic!("{:#?}", d.error_chains());
        };
        // `n` and 40 more, in the order in which they are declared.
        assert_eq!(
            (chain.locals.len(), chain.omitted_locals),
            (MAX_ERROR_LOCALS, 41 - MAX_ERROR_LOCALS)
        );
        assert_eq!(chain.locals[0].name, "n");
        let crowded = chain.clone();
        let mut report = FailureReport::new("crowded", TestOutcome::ReturnedErr);
        report.set_error_chain(chain, &AgentViewOptions::default());
        assert_eq!(report.omitted.chain_locals, chain.omitted_locals);
        report.truncate();
        let shown = report.error_chain[0].locals.len();
        assert_eq!(shown + report.omitted.chain_locals, 41);
        assert!(report.truncated);

        // Another chain takes its place, with nothing missing.
        let d = record(t, &program, "steps");
        report = FailureReport::new("steps", TestOutcome::ReturnedErr);
        report.set_error_chain(&crowded, &AgentViewOptions::default());
        report.set_error_chain(&d.error_chains()[0], &AgentViewOptions::default());
        assert!(report.omitted.is_empty());
    });
}

/// Issue #1532: the JSON of a stop at a real `?`, and of a recorded error in a report.
#[test]
fn a_stop_and_a_report_say_what_error_was_passed_up_and_where()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let (controller, _tag) = controlled(t, &program, "steps");
        controller.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let event = continue_controlled(&controller);
        let details = controller.stop_details(event.clone()).expect("details");
        let stop = Stop::from(&event).with_details(&details);
        let json = serde_json::to_value(&stop).expect("JSON");
        assert_eq!(
            (&json["reason"], &json["terminal"]),
            (&"error_propagated".into(), &false.into())
        );
        assert_eq!(json["error"], json!({"value": "app::Low(5)", "type_name": "app::Low"}));
        assert_eq!(json["detail"], "app::Low(5)");
        assert_eq!(json["location"]["function"], "app::read");
        assert_eq!(json["location"]["line"], QuestionMarks::line("read"));

        let d = record(t, &program, "steps");
        let (file, line) = program.location("read");
        let directory = std::path::Path::new(&file)
            .parent()
            .expect("a directory")
            .display()
            .to_string();
        let options = AgentViewOptions {
            full: false,
            base_dir: Some(directory),
        };
        let mut report = FailureReport::new("steps", TestOutcome::ReturnedErr);
        report.set_error_chain(&d.error_chains()[0], &options);
        let json: Value = serde_json::from_str(&report.to_line()).expect("JSON");
        let [low, high] = json["error_chain"].as_array().expect("the chain").as_slice() else {
            panic!("one entry for each error: {json}");
        };
        let name = std::path::Path::new(&file).file_name().expect("a file").to_string_lossy();
        let at = |marker| format!("{name}:{}", QuestionMarks::line(marker));
        assert_eq!(at("read"), format!("{name}:{line}"));
        assert_eq!((&low["error"], &low["type"]), (&"app::Low(5)".into(), &"app::Low".into()));
        assert_eq!(
            low["frames"],
            json!([
                {"function": "app::read", "at": at("read")},
                {"function": "app::load", "at": at("load")},
            ])
        );
        let locals = low["locals"].as_array().expect("the variables of `read`");
        assert!(!locals.is_empty(), "{low}");
        assert!(locals.iter().all(|local| local["type"].is_string()), "{low}");
        assert_eq!(high["error"], r#""High(Low(5))""#);
        assert_eq!(high["frames"], json!([{"function": "app::open", "at": at("open")}]));
        assert_eq!((high.get("locals"), json.get("truncated")), (None, None));
    });
}

#[test]
fn threads_that_fail_at_once_have_chains_of_their_own()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "threads");
        let chains = d.error_chains();
        assert_eq!(chains.len(), 32);
        assert_eq!(d.error_catch_status().recorded, 96);
        let mut seen = HashSet::new();
        for chain in chains {
            let number = chain.frames[0]
                .error
                .text
                .trim_start_matches("app::Low(")
                .trim_end_matches(')');
            let mut wanted = expected(STEPS);
            for (_, _, error) in &mut wanted {
                *error = error.replace('5', number);
            }
            assert_eq!(shown(chain), wanted);
            assert!(seen.insert(number.to_owned()), "{number} twice");
        }
        assert!(d.wait_for_stdout("joined", TIMEOUT), "{}", d.stdout());
    });
}

/// A breakpoint on `from_residual` has its trap where `catch err` has one.
#[test]
fn a_breakpoint_at_the_same_address_keeps_working()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        // One more than the places: the loader's, for libraries that come later.
        let traps = d.address_traps().len();
        assert_eq!(traps, d.error_catch_status().sites + 1);
        let id = d
            .set_breakpoint(BreakpointLocation::Function(FROM_RESIDUAL.to_owned()))
            .expect("break on from_residual");
        assert!(d.breakpoint(id).is_some_and(|breakpoint| breakpoint.sites.len() > 1));
        assert_eq!(d.address_traps().len(), traps, "the traps are shared");

        // Both: the error is reported, and the breakpoint counts.
        assert!(matches!(run_on(&mut d), StopEvent::ErrorPropagated { .. }));
        assert_eq!(d.breakpoint(id).expect("breakpoint").hit_count, 1);
        // The breakpoint alone.
        d.set_error_catch(ErrorCatchMode::Off).expect("off");
        let armed = d.breakpoint(id).expect("breakpoint").sites.len();
        assert_eq!(d.address_traps().iter().filter(|trap| trap.enabled).count(), armed);
        let stop = run_on(&mut d);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "{stop:?}");
        assert_eq!(d.breakpoint(id).expect("breakpoint").hit_count, 2);
        // `catch err` alone, once the breakpoint that had the trap first is gone.
        d.set_error_catch(ErrorCatchMode::Record).expect("record");
        d.disable_breakpoint(id).expect("disable");
        d.delete_breakpoint(id).expect("delete");
        assert_eq!(d.address_traps().iter().filter(|trap| trap.enabled).count(), traps);
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert_chains(&d, &[&[("open", "open", r#""High(Low(5))""#)]]);
    });
}

#[test]
fn a_recorded_error_still_stops_at_the_users_breakpoint()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        d.set_error_catch(ErrorCatchMode::Record).expect("record");
        let id = d
            .set_breakpoint(BreakpointLocation::Function(FROM_RESIDUAL.to_owned()))
            .expect("break on from_residual");
        for hits in 1..=3 {
            let stop = run_on(&mut d);
            assert!(matches!(stop, StopEvent::Breakpoint { .. }), "{stop:?}");
            assert_eq!(d.breakpoint(id).expect("breakpoint").hit_count, hits);
        }
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert_eq!(d.error_catch_status().recorded, 3);
        assert_eq!(d.error_chains().len(), 1);
    });
}

#[test]
fn a_library_loaded_later_is_covered()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let directory = program.build_library();
        let mut d = t.launch_with_args(&program.fixture, &["plugin", &directory]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let before = d.error_catch_status().sites;
        let stop = run_on(&mut d);
        let StopEvent::ErrorPropagated { error, .. } = &stop else {
            panic!("{stop:?}");
        };
        assert_eq!(error.as_deref(), Some(r#""library refuses 6""#));
        let origin = d.error_propagation().and_then(|found| found.origin.clone());
        let (_, position) = origin.expect("the library's frame");
        assert_eq!(position.function.as_deref(), Some("plugin::relay"));
        assert_eq!(position.line, Some(QuestionMarks::line("relay")));
        assert!(d.error_catch_status().sites > before);
        d.set_error_catch(ErrorCatchMode::Off).expect("off");
        assert!(d.address_traps().is_empty());
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert!(d.wait_for_stdout("77", TIMEOUT), "{}", d.stdout());
    });
}

/// Every stop, with its line, of `next`, `step` and `finish` from `marker` to the end.
fn stepped(t: &TestContext, program: &QuestionMarks, marker: &str, mode: ErrorCatchMode) -> Vec<(StopEvent, Option<u32>)>
{
    type Step = fn(&mut Session) -> ferros_core::Result<()>;
    const OVER: Step = Session::step_over;
    const INTO: Step = Session::step_into;
    const OUT: Step = Session::step_out;
    const WALKS: &[&[Step]] = &[
        &[OVER, OVER, OVER, OVER, OVER],
        &[OVER, OUT, OVER, OVER, OVER],
        &[INTO, OVER, OVER, OVER, OVER],
        &[INTO, INTO, OVER, OVER, OVER],
        &[OUT, OVER, OVER, OVER, OVER],
    ];
    let mut stops = Vec::new();
    let mut recorded = Vec::new();
    for walk in WALKS {
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        d.set_error_catch(mode).expect("catch errors");
        let (file, line) = program.location(marker);
        let id = d.set_breakpoint(BreakpointLocation::Line { file, line }).expect("break");
        assert!(matches!(run_on(&mut d), StopEvent::Breakpoint { .. }));
        d.delete_breakpoint(id).expect("delete");
        for step in *walk {
            step(&mut d).expect("step");
            let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
            let StopEvent::SingleStep { .. } = stop else {
                panic!("{marker}: {stop:?}");
            };
            let pc = d.read_registers().expect("registers").pc;
            stops.push((
                StopEvent::SingleStep { thread: 0.into() },
                d.source_position(pc).expect("position").line,
            ));
        }
        stops.push((run_on(&mut d), None));
        if mode == ErrorCatchMode::Record {
            recorded.push(d.error_chains().iter().map(shown).collect::<Vec<_>>());
        }
    }
    // As in a run without steps: none is missed, and none is there twice.
    if mode == ErrorCatchMode::Record {
        let whole: Vec<_> = record(t, program, "steps").error_chains().iter().map(shown).collect();
        assert!(whole.iter().any(|chain| !chain.is_empty()));
        assert_eq!(recorded, vec![whole; WALKS.len()], "{marker}");
    }
    stops
}

/// Traps in the middle of stepped lines, in called functions and where a call returns.
fn steps_are_the_same_while_recording(opt_level: &'static str, marker: &'static str)
{
    harness::run(move |t| {
        let program = QuestionMarks::build(t, &[&format!("-Copt-level={opt_level}")]);
        let plain = stepped(t, &program, marker, ErrorCatchMode::Off);
        assert_eq!(stepped(t, &program, marker, ErrorCatchMode::Record), plain);
    });
}

#[test]
fn steps_are_the_same_while_recording_at_opt_level_0()
{
    steps_are_the_same_while_recording("0", "load");
}

#[test]
fn steps_are_the_same_while_recording_at_opt_level_1()
{
    steps_are_the_same_while_recording("1", "before");
}

#[test]
fn steps_through_an_inlined_error_are_the_same_while_recording()
{
    steps_are_the_same_while_recording("1", "open");
}

/// An optimized build has the code of `?` on the line that is stepped.
#[test]
fn a_step_over_an_inlined_error_stops_at_it()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Copt-level=1"]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        let (file, line) = program.location("open");
        d.set_breakpoint(BreakpointLocation::Line { file, line }).expect("break");
        assert!(matches!(run_on(&mut d), StopEvent::Breakpoint { .. }));
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let mut stop = StopEvent::SingleStep { thread: 0.into() };
        for _ in 0..8 {
            d.step_over().expect("next");
            stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
            if !matches!(stop, StopEvent::SingleStep { .. }) {
                break;
            }
        }
        assert!(matches!(stop, StopEvent::ErrorPropagated { .. }), "{stop:?}");
        let origin = d.error_propagation().and_then(|found| found.origin.clone());
        assert_eq!(
            origin.and_then(|(_, position)| position.function).as_deref(),
            Some("app::open")
        );
    });
}

/// Two errors at one address, and a breakpoint there that never stops.
#[test]
fn each_stop_has_its_own_error_and_counts_once()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["many"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let never = Some(HitCondition::Equal(1_000_000));
        let id = d
            .set_breakpoint_with_condition(BreakpointLocation::Function(FROM_RESIDUAL.to_owned()), never)
            .expect("break on from_residual");
        for count in 1..=3 {
            let stop = run_on(&mut d);
            let StopEvent::ErrorPropagated { error, .. } = &stop else {
                panic!("{stop:?}");
            };
            assert_eq!(error.as_deref(), Some(format!("app::Low({count})").as_str()));
            assert_eq!(d.breakpoint(id).expect("breakpoint").hit_count, count);
        }
    });
}

#[test]
fn a_step_over_a_call_that_fails_stops_at_the_error()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        let (file, line) = program.location("call_open");
        d.set_breakpoint(BreakpointLocation::Line { file, line }).expect("break");
        assert!(matches!(run_on(&mut d), StopEvent::Breakpoint { .. }));
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        d.step_over().expect("next");
        let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
        assert!(matches!(stop, StopEvent::ErrorPropagated { .. }), "{stop:?}");
        // `finish` leaves the selected frame, which is the program's, not `from_residual`.
        d.set_error_catch(ErrorCatchMode::Off).expect("off");
        d.step_out().expect("finish");
        let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
        assert!(matches!(stop, StopEvent::SingleStep { .. }), "{stop:?}");
        let pc = d.read_registers().expect("registers").pc;
        let position = d.source_position(pc).expect("position");
        assert_eq!(position.function.as_deref(), Some("app::load"));
    });
}

#[test]
fn a_watchpoint_stops_as_before_while_recording()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = t.launch_with_args(&program.fixture, &["watched"]);
        let (file, line) = program.location("watched");
        let id = d.set_breakpoint(BreakpointLocation::Line { file, line }).expect("break");
        assert!(matches!(run_on(&mut d), StopEvent::Breakpoint { .. }));
        d.delete_breakpoint(id).expect("delete");
        d.set_error_catch(ErrorCatchMode::Record).expect("record");
        let watched = d.static_variable("app::WATCHED").expect("statics").expect("the static");
        let path = Path::parse("WATCHED").expect("a path");
        d.set_watchpoint(&watched.variable, &path, WatchAccess::Write).expect("watch");
        for count in 1..=3 {
            let stop = run_on(&mut d);
            assert!(matches!(stop, StopEvent::Watchpoint { .. }), "{stop:?}");
            assert_eq!(d.error_catch_status().recorded, count * 3);
        }
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert_eq!(d.error_chains().len(), 3);
    });
}

#[test]
fn an_interrupt_and_a_detach_leave_a_recorded_program_running_well()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let gate = program.gate();
        let mut process = t.spawn(&program.fixture, &["busy", &gate]);
        let mut d = t.session();
        d.attach(process.pid()).expect("attach");
        d.set_error_catch(ErrorCatchMode::Record).expect("record");
        for _ in 0..5 {
            d.resume().expect("resume");
            assert_eq!(d.wait(Some(Duration::from_millis(30))).expect("wait"), None);
            d.interrupt().expect("interrupt");
            let stop = d.wait(Some(TIMEOUT)).expect("wait").expect("a stop");
            assert!(matches!(stop, StopEvent::Interrupted { .. }), "{stop:?}");
        }
        assert!(d.error_catch_status().recorded > 0);
        d.detach().expect("detach");
        assert_eq!(d.error_catch(), ErrorCatchMode::Record);
        assert!(
            !d.error_chains().is_empty(),
            "the record outlives the session with the program"
        );
        fs::remove_file(&gate).expect("open the gate");
        let deadline = std::time::Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = process.try_wait().expect("wait for the program") {
                break status;
            }
            assert!(std::time::Instant::now() < deadline, "the program did not end");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success(), "a trap was left in the program: {status}");
    });
}

/// A forked child has a copy of the traps, and no debugger.
#[test]
fn a_forked_child_runs_past_the_traps()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let d = record(t, &program, "forked");
        assert!(d.wait_for_stdout("child 0xb00, parent true", TIMEOUT), "{}", d.stdout());
        assert_chains(&d, &[&[("read", "read", "app::Low(12)")]]);
    });
}

#[test]
fn a_new_launch_is_covered_and_starts_a_new_record()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let mut d = record(t, &program, "steps");
        assert_eq!(d.error_chains().len(), 1);
        let spec = ferros_core::LaunchSpec::new(program.fixture.path()).arg("async").arg(d.tag());
        d.launch(&spec).expect("launch again");
        assert_eq!(d.error_chains(), []);
        assert!(d.error_catch_status().sites > 10);
        assert_eq!(run_on(&mut d), StopEvent::Exited { code: 0 });
        assert_eq!(d.error_chains().len(), 1);
        assert_eq!(d.error_chains()[0].frames.len(), 2);
    });
}

/// An optimized build says where some errors are and not others. What is shown is right or
/// said to be missing, and the type and the place are known either way.
#[test]
fn an_optimized_program_shows_the_right_error_or_none()
{
    harness::run(|t| {
        let program = ferros_tests::residual::Residual::build(t, "2");
        let mut d = t.launch(&program.fixture);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let mut shown = Vec::new();
        loop {
            let stop = run_on(&mut d);
            if stop.is_terminal() {
                assert_eq!(stop, StopEvent::Exited { code: 0 });
                break;
            }
            let StopEvent::ErrorPropagated { error, .. } = stop else {
                panic!("{stop:?}");
            };
            let found = d.error_propagation().expect("the error").clone();
            let function = found.origin.and_then(|(_, position)| position.function);
            shown.push((
                function.unwrap_or_default(),
                found.error.type_name.unwrap_or_default(),
                error,
                found.error.unavailable,
            ));
        }
        assert_eq!(shown.len(), 2, "{shown:?}");
        let (function, ty, error, missing) = &shown[0];
        assert_eq!((function.as_str(), ty.as_str()), ("app::open", "u32"));
        assert_eq!((error.as_deref(), missing.as_deref()), (Some("5"), None));
        let (function, ty, error, missing) = &shown[1];
        assert_eq!((function.as_str(), ty.as_str()), ("app::load", "app::Fail"));
        assert_eq!((error.as_deref(), missing.as_deref()), (None, Some("optimized out")));
    });
}

/// Without variable information the error's type still comes from the function's name.
#[test]
fn a_program_with_line_tables_only_shows_the_place_and_the_type()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &["-Cdebuginfo=line-tables-only"]);
        let mut d = t.launch_with_args(&program.fixture, &["steps"]);
        d.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        let stop = run_on(&mut d);
        assert!(matches!(stop, StopEvent::ErrorPropagated { error: None, .. }), "{stop:?}");
        let found = d.error_propagation().expect("the error").clone();
        assert_eq!(found.error.type_name.as_deref(), Some("app::Low"));
        assert_eq!(found.error.unavailable.as_deref(), Some("no variable information"));
        let (_, position) = found.origin.expect("the program's frame");
        assert_eq!(position.line, Some(QuestionMarks::line("read")));

        // The code shows that it is one error. What `map_err` is given has no type to compare.
        let d = record(t, &program, "steps");
        let functions: Vec<Vec<_>> = d
            .error_chains()
            .iter()
            .map(|chain| chain.frames.iter().filter_map(|frame| frame.position.line).collect())
            .collect();
        let line = QuestionMarks::line;
        assert_eq!(functions, [vec![line("read"), line("load")], vec![line("open")]]);
    });
}

/// `mode` of the program under a controller, stopped at its entry. The tag ends the program with the test.
fn controlled(t: &TestContext, program: &QuestionMarks, mode: &str) -> (Controller, Tag)
{
    let tag = t.tag();
    let session = ferros_macos::new_session().expect("session");
    let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");
    let spec = LaunchSpec::new(program.fixture.path()).arg(mode).arg(tag.as_str());
    controller.start(Target::Launch(spec)).expect("launch");
    (controller, tag)
}

fn continue_controlled(controller: &Controller) -> StopEvent
{
    controller
        .continue_and_wait(Some(TIMEOUT))
        .expect("continue")
        .expect("a stop")
}

/// Issue #1531.
#[test]
fn a_controller_stops_at_each_error_in_the_programs_frame()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let (controller, _tag) = controlled(t, &program, "steps");
        controller.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
        for (function, marker, _) in STEPS {
            let stop = continue_controlled(&controller);
            let StopEvent::ErrorPropagated { error, pc, .. } = &stop else {
                panic!("{stop:?}");
            };
            let details = controller.stop_details(stop.clone()).expect("details");
            assert_eq!(details.pc, Some(*pc));
            assert_eq!(details.position.line, Some(QuestionMarks::line(marker)), "{details:?}");
            let found = details.error.expect("the error");
            assert_eq!(error.as_ref(), Some(&found.error.text));
            let (index, position) = found.origin.expect("the program's frame");
            assert_eq!(position, details.position);
            // The frame that variables are then read from.
            assert!(index > 0);
            assert_eq!(controller.status().expect("status").selected_frame, index);
            let selected = controller.selected_frame().expect("the frame");
            let name = selected.symbol.expect("a symbol").to_string();
            assert!(name.contains(&format!("app::{function}")), "{name}");
        }
        assert_eq!(continue_controlled(&controller), StopEvent::Exited { code: 0 });
    });
}

#[test]
fn a_controller_reads_a_recording_after_the_exit_and_records_the_next_run()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let (controller, _tag) = controlled(t, &program, "steps");
        controller.set_error_catch(ErrorCatchMode::Record).expect("record errors");
        for _ in 0..2 {
            assert_eq!(controller.error_chains(0, MAX_ERROR_HITS).expect("chains"), (0, Vec::new()));
            assert_eq!(continue_controlled(&controller), StopEvent::Exited { code: 0 });
            let (total, chains) = controller.error_chains(0, MAX_ERROR_HITS).expect("chains");
            let found: Vec<_> = chains.iter().map(shown).collect();
            assert_eq!((total, found), (1, vec![expected(STEPS)]));
            let status = controller.error_catch_status().expect("status");
            assert_eq!((status.recorded, status.truncated, status.untrapped), (STEPS.len(), false, 0));
            controller.relaunch().expect("relaunch");
        }
    });
}

/// Each program's errors are read before the next one runs, whether or not the run to the
/// `exec` has a deadline.
#[test]
fn a_controller_reads_the_old_programs_recording_at_an_exec()
{
    harness::run(|t| {
        let program = QuestionMarks::build(t, &[]);
        for deadline in [false, true] {
            let (controller, _tag) = controlled(t, &program, "replaced");
            controller.set_error_catch(ErrorCatchMode::Record).expect("record errors");
            let stop = if deadline {
                let outcome = controller.run_until_stop_or_deadline(ResumeMode::Continue, TIMEOUT);
                match outcome.expect("the run ends") {
                    RunOutcome::Stopped(stop) => stop,
                    other => panic!("{other:?}"),
                }
            } else {
                continue_controlled(&controller)
            };
            assert!(matches!(stop, StopEvent::Exec { .. }), "{stop:?}");
            let chains = |expected: &[Vec<(String, u32, String)>]| {
                let (total, chains) = controller.error_chains(0, MAX_ERROR_HITS).expect("chains");
                let found: Vec<_> = chains.iter().map(shown).collect();
                assert_eq!((total, found.as_slice()), (expected.len(), expected));
                controller.error_catch_status().expect("status")
            };
            let status = chains(&[expected(&[("read", "read", "app::Low(1)")])]);
            assert_eq!((status.recorded, status.truncated, status.untrapped), (1, false, 0));
            assert!(status.sites > 10, "the new program is covered: {status:?}");
            assert_eq!(continue_controlled(&controller), StopEvent::Exited { code: 0 });
            let status = chains(&[expected(STEPS)]);
            assert_eq!(status.recorded, STEPS.len());
        }
    });
}

/// `std` is optimized in each of them, which does not count.
#[test]
fn a_program_says_whether_its_own_code_is_optimized()
{
    harness::run(|t| {
        let cases = vec![
            (QuestionMarks::build(t, &[]), Some(false)),
            (QuestionMarks::build(t, &["-Cdebuginfo=line-tables-only"]), Some(false)),
            (QuestionMarks::build(t, &["-Copt-level=1"]), Some(true)),
            (
                QuestionMarks::build(t, &["-Copt-level=s", "-Cdebuginfo=line-tables-only"]),
                Some(true),
            ),
            (QuestionMarks::build(t, &["-Cdebuginfo=0"]), None),
            (QuestionMarks::build_with_optimized_library(t, "3"), Some(true)),
            (QuestionMarks::build_with_optimized_library(t, "0"), Some(false)),
        ];
        for (index, (program, expected)) in cases.into_iter().enumerate() {
            let (controller, _tag) = controlled(t, &program, "steps");
            let optimized = controller.is_own_code_optimized().expect("an answer");
            assert_eq!(optimized, expected, "case {index}");
        }
    });
}
