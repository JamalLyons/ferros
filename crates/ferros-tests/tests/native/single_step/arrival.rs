//! A thread that an interrupt leaves at a breakpoint before its trap ran (issue #1515): the
//! next command reports the hit, once.

use std::time::{Duration, Instant};

use ferros_core::values::ValueCondition;
use ferros_core::{BreakpointLocation, HitCondition, LogMessage, StopEvent};
use ferros_macos::MacOSBackend;
use ferros_tests::symbols::function_address;
use ferros_tests::{fixture, harness};

use super::helpers::*;
use super::late_step::interrupt_a_step;
use super::late_trap::{Release, first_of_two_calls, interrupt, run_to, wait_until};

const COMMANDS: &[&str] = &["continue", "next", "step", "stepi", "finish"];

/// The step that brings the thread to the breakpoint is interrupted, with its completion held
/// back, so the thread is at the trap and has not run it. Each case has a process of its own.
fn next_command_reports_the_hit(hardware: bool)
{
    harness::run(move |t| {
        for &command in COMMANDS {
            let case = format!("{command}, hardware: {hardware}");
            let fixture = fixture!("hot_loop");
            let debugger = MacOSBackend::new().expect("backend");
            let faults = debugger.reply_fault_injector();
            let _release = Release(faults.clone());
            let mut d = t.launch_with_backend(&fixture, &["one-line"], debugger);
            let line = BreakpointLocation::Line {
                file: "hot_loop.rs".into(),
                line: fixture.marker_line("spin_line"),
            };
            let call = first_of_two_calls(&mut d, line);
            // `finish` needs a caller it can return to: `spin_site`, which `call` enters.
            let (at, before) = if command == "finish" {
                let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call));
                d.step_instruction(thread).expect("into the call");
                assert_eq!(
                    d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                    Some(StopEvent::SingleStep { thread })
                );
                let entry = d.read_registers_for(thread).expect("registers").pc;
                (entry + 4, entry)
            } else {
                (call, call - 4)
            };
            let (thread, _) = run_to(&mut d, BreakpointLocation::Address(before));
            let location = BreakpointLocation::Address(at);
            let id = if hardware {
                d.set_hardware_breakpoint(location, None)
            } else {
                d.set_breakpoint(location)
            }
            .expect("breakpoint");
            let next = d
                .set_breakpoint(BreakpointLocation::Address(at + 4))
                .expect("the one after it");
            let pc = interrupt_a_step(&mut d, &faults, thread, |d| d.step_instruction(thread));
            assert_eq!(pc, at, "{case}: the interrupt left the thread at the breakpoint");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 0, "{case}");
            faults.release_stop_publication();
            wait_until("the completion was never published", || faults.has_pending_stop());
            assert_eq!(
                d.wait(Some(Duration::ZERO)).expect("the step's own completion"),
                Some(StopEvent::SingleStep { thread }),
                "{case}"
            );

            match command {
                "continue" => d.resume(),
                "next" => d.step_over(),
                "step" => d.step_into(),
                "stepi" => d.step_instruction(thread),
                _ => d.step_out(),
            }
            .expect("the next command");
            let hit = |pc| Some(StopEvent::Breakpoint { thread, pc });
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit(at), "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
            // Going on does not report it again: the next one is reached first.
            d.resume().expect("continue");
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit(at + 4), "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
            assert_eq!(d.breakpoint(next).expect("listed").hit_count, 1, "{case}");
        }
    });
}

#[test]
fn an_interrupt_at_a_software_breakpoint_loses_no_hit()
{
    next_command_reports_the_hit(false);
}

#[test]
fn an_interrupt_at_a_hardware_breakpoint_loses_no_hit()
{
    next_command_reports_the_hit(true);
}

/// An empty loop is one instruction that branches to itself (review of PR #1540): each time it
/// runs, the thread is back at the breakpoint and hits it again.
#[test]
fn a_breakpoint_on_an_empty_loop_is_hit_every_time()
{
    harness::run(|t| {
        for hardware in [false, true] {
            let case = format!("hardware: {hardware}");
            let fixture = fixture!("hot_loop");
            let debugger = MacOSBackend::new().expect("backend");
            let faults = debugger.reply_fault_injector();
            let _release = Release(faults.clone());
            let mut d = t.launch_with_backend(&fixture, &["empty-loop"], debugger);
            let entry = function_address(&mut d, &fixture, "spin_in_place");
            let at = d
                .disassemble(entry, 8)
                .expect("the empty loop's code")
                .iter()
                .find(|instruction| instruction.branch_target == Some(instruction.address))
                .expect("a branch to itself in spin_in_place")
                .address;
            let location = BreakpointLocation::Address(at);
            let id = if hardware {
                d.set_hardware_breakpoint(location, None)
            } else {
                d.set_breakpoint(location)
            }
            .expect("breakpoint");
            d.resume().expect("continue");
            let Some(StopEvent::Breakpoint { thread, pc }) = d.wait(Some(STOP_TIMEOUT)).expect("wait") else {
                panic!("{case}: expected a breakpoint stop, got {:?}", d.last_stop());
            };
            assert_eq!(pc, at, "{case}");
            let hit = Some(StopEvent::Breakpoint { thread, pc });
            let stepped = Some(StopEvent::SingleStep { thread });
            for hits in 2..5 {
                d.step_instruction(thread).expect("stepi");
                assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), stepped, "{case}");
                assert_eq!(d.breakpoint(id).expect("listed").hit_count, hits - 1, "{case}");
                d.step_instruction(thread).expect("stepi");
                assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit, "{case}");
                assert_eq!(d.breakpoint(id).expect("listed").hit_count, hits, "{case}");
            }

            // An interrupt beats the completion of the step off the breakpoint.
            faults.pause_next_stop_publication();
            d.step_instruction(thread).expect("stepi");
            wait_until("the step never completed", || faults.stop_publication_is_paused());
            interrupt(&mut d);
            faults.release_stop_publication();
            wait_until("the completion was never published", || faults.has_pending_stop());
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), stepped, "{case}");
            d.step_instruction(thread).expect("stepi");
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit, "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 5, "{case}");
        }
    });
}

/// `finish` to a return address the user has a breakpoint on: its hit, once.
#[test]
fn finish_hits_a_breakpoint_at_its_return_address()
{
    harness::run(|t| {
        for hardware in [false, true] {
            let case = format!("hardware: {hardware}");
            let fixture = fixture!("hot_loop");
            let mut d = t.launch_with_args(&fixture, &["one-line"]);
            let line = BreakpointLocation::Line {
                file: "hot_loop.rs".into(),
                line: fixture.marker_line("spin_line"),
            };
            let call = first_of_two_calls(&mut d, line);
            let (thread, _) = run_to(&mut d, BreakpointLocation::Address(call));
            d.step_instruction(thread).expect("into the call");
            assert_eq!(
                d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                Some(StopEvent::SingleStep { thread }),
                "{case}"
            );
            let location = BreakpointLocation::Address(call + 4);
            let id = if hardware {
                d.set_hardware_breakpoint(location, None)
            } else {
                d.set_breakpoint(location)
            }
            .expect("breakpoint");
            let around = d.set_breakpoint(BreakpointLocation::Address(call)).expect("the call");
            d.step_out().expect("finish");
            let hit = |pc| Some(StopEvent::Breakpoint { thread, pc });
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit(call + 4), "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
            d.resume().expect("continue");
            assert_eq!(d.wait(Some(STOP_TIMEOUT)).expect("wait"), hit(call), "{case}");
            assert_eq!(d.breakpoint(id).expect("listed").hit_count, 1, "{case}");
            // With both deleted nothing is left to stop at, the trap of `finish` included.
            for id in [id, around] {
                d.delete_breakpoint(id).expect("delete");
            }
            assert!(d.address_traps().is_empty(), "{case}");
            d.resume().expect("continue");
            assert_eq!(d.wait(Some(Duration::from_millis(50))).expect("wait"), None, "{case}");
            interrupt(&mut d);
        }
    });
}

/// A breakpoint that does not stop, where a call returns to and the next line starts: `next`
/// over the call, or `finish` out of it, comes to it once, and it is counted, judged and
/// logged once (second review of PR #1540).
#[test]
fn a_breakpoint_after_a_call_is_judged_once()
{
    harness::run_with_timeout(Duration::from_secs(60), |t| {
        for hardware in [false, true] {
            for kind in ["hit count", "value", "log"] {
                for command in ["next", "finish"] {
                    judged_once(t, hardware, kind, command);
                }
            }
        }
    });
}

fn judged_once(t: &harness::TestContext, hardware: bool, kind: &str, command: &str)
{
    let case = format!("{command}, {kind}, hardware: {hardware}");
    let fixture = fixture!("hot_loop");
    let mut d = t.launch_with_args(&fixture, &["void-calls"]);
    let line = |marker| BreakpointLocation::Line {
        file: "hot_loop.rs".into(),
        line: fixture.marker_line(marker),
    };
    let call = d.set_breakpoint(line("void_call")).expect("the call");
    let id = if hardware {
        d.set_hardware_breakpoint(line("after_void_call"), None)
    } else {
        d.set_breakpoint(line("after_void_call"))
    }
    .expect("the line after it");
    match kind {
        "hit count" => d.set_breakpoint_hit_condition(id, Some(HitCondition::Equal(2))),
        "value" => d.set_breakpoint_condition(id, Some(ValueCondition::parse("round == 2").expect("condition"))),
        _ => d.set_breakpoint_log_message(id, Some(LogMessage::parse("round {round}").expect("message"))),
    }
    .expect("clause");
    let after = d.breakpoint(id).expect("listed").sites[0].address;
    for round in 1..=2 {
        d.resume().expect("continue");
        let Some(StopEvent::Breakpoint { thread, .. }) = d.wait(Some(STOP_TIMEOUT)).expect("wait") else {
            panic!("{case}: expected the call's breakpoint, got {:?}", d.last_stop());
        };
        assert_eq!(d.breakpoint_hit().expect("hit").id, call, "{case}, round {round}");
        assert_eq!(
            d.breakpoint(id).expect("listed").hit_count,
            round - 1,
            "{case}, round {round}"
        );
        if command == "next" {
            d.step_over().expect("next");
        } else {
            d.step_into().expect("step");
            assert_eq!(
                d.wait(Some(STOP_TIMEOUT)).expect("wait"),
                Some(StopEvent::SingleStep { thread }),
                "{case}, round {round}"
            );
            d.step_out().expect("finish");
        }
        let expected = if round == 2 && kind != "log" {
            StopEvent::Breakpoint { thread, pc: after }
        } else {
            StopEvent::SingleStep { thread }
        };
        assert_eq!(
            d.wait(Some(STOP_TIMEOUT)).expect("wait"),
            Some(expected),
            "{case}, round {round}"
        );
        assert_eq!(
            d.read_registers_for(thread).expect("registers").pc,
            after,
            "{case}: the call returns to the start of the line"
        );
        assert_eq!(d.breakpoint(id).expect("listed").hit_count, round, "{case}, round {round}");
        let logged: Vec<String> = d.take_logpoint_messages().into_iter().map(|message| message.text).collect();
        let wanted: Vec<String> = (kind == "log").then(|| format!("round {round}")).into_iter().collect();
        assert_eq!(logged, wanted, "{case}, round {round}");
    }
}

const THREADS: usize = 4;

/// What a run of `count_hits` saw at the breakpoint that stays.
#[derive(Debug, Default)]
struct Count
{
    hits: u64,
    missed: u64,
    repeated: u64,
    edits: u64,
}

/// Four threads call one function without a pause, while the program is interrupted and
/// another breakpoint set and deleted. Each thread counts its own calls after the breakpoint,
/// so at every hit its count says how many hits there must have been.
fn count_hits(hardware: bool, duration: Duration) -> Count
{
    let (sender, receiver) = std::sync::mpsc::channel();
    harness::run_with_timeout(duration + Duration::from_secs(30), move |t| {
        let fixture = fixture!("hot_loop");
        let mut d = t.launch_with_args(&fixture, &[&THREADS.to_string(), "--code-writes"]);
        let kept = function_address(&mut d, &fixture, "counted_site");
        let edited = function_address(&mut d, &fixture, "counted_site_alternate");
        d.resume().expect("continue");
        assert!(
            d.wait_for_stdout("\n", STOP_TIMEOUT),
            "the fixture never printed its counters"
        );
        interrupt(&mut d);
        let stdout = d.stdout();
        let calls = stdout.trim().rsplit("calls=0x").next().expect("calls=<address>");
        let calls = u64::from_str_radix(calls, 16).expect("a hexadecimal address");
        let location = BreakpointLocation::Address(kept);
        if hardware {
            d.set_hardware_breakpoint(location, None)
        } else {
            d.set_breakpoint(location)
        }
        .expect("the breakpoint that stays");

        let mut count = Count::default();
        // The first hit of each thread says where its count starts.
        let mut expected = vec![None; THREADS];
        let mut other = None;
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            d.resume().expect("continue");
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // The interrupt races the threads' next hits.
            let go = Instant::now() + Duration::from_micros(seed % 40);
            while Instant::now() < go {
                std::hint::spin_loop();
            }
            d.interrupt().expect("interrupt");
            match d.wait(Some(STOP_TIMEOUT)).expect("wait").expect("a stop") {
                StopEvent::Breakpoint { thread, pc } if pc == kept => {
                    let counter = d.read_registers_for(thread).expect("registers").general[0];
                    let slot = usize::try_from((counter - calls) / 8).expect("slot");
                    let bytes = d.read_memory(counter.into(), 8).expect("the thread's count");
                    let done = u64::from_le_bytes(bytes.try_into().expect("eight bytes"));
                    let before = expected[slot].unwrap_or(done);
                    count.hits += 1;
                    count.missed += done.saturating_sub(before);
                    count.repeated += before.saturating_sub(done);
                    expected[slot] = Some(done + 1);
                }
                StopEvent::Breakpoint { pc, .. } if pc == edited => {}
                StopEvent::Interrupted { .. } => {
                    count.edits += 1;
                    match other.take() {
                        Some(id) => d.delete_breakpoint(id).expect("delete"),
                        None => other = Some(d.set_breakpoint(BreakpointLocation::Address(edited)).expect("set")),
                    }
                }
                event => panic!("unexpected {event:?}"),
            }
        }
        assert!(expected.iter().all(Option::is_some), "a thread never hit: {expected:?}");
        sender.send(count).expect("the test waits");
    });
    receiver.recv().expect("a count")
}

#[test]
fn every_call_is_hit_once_while_another_breakpoint_is_edited()
{
    let _load = harness::spinner_load();
    for hardware in [false, true] {
        let count = count_hits(hardware, Duration::from_millis(1500));
        assert!(count.hits > 100 && count.edits > 10, "hardware: {hardware}, {count:?}");
        assert_eq!((count.missed, count.repeated), (0, 0), "hardware: {hardware}, {count:?}");
    }
}
