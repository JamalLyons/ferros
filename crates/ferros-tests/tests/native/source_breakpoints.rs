//! Source-level breakpoints, by `file:line` and by function name, against real fixture
//! processes (issue #37).
//!
//! `Session::set_breakpoint` resolves a location through the main executable's debug info
//! into one logical breakpoint with one site per address; a stop reports the logical id
//! and the site's function and source line. The last tests drive the same through the
//! `ferros` binary.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::time::Duration;

use ferros_controller::{Controller, ControllerOptions, Target};
use ferros_core::backend::StdioSpec;
use ferros_core::symbols::SourceLookupError;
use ferros_core::{
    Address, BreakpointHit, BreakpointLocation, DebuggerError, LaunchSpec, LogicalBreakpointId, ResolvedLocation, Session,
    SessionState, StopEvent,
};
use ferros_tests::arm64::TRAP;
use ferros_tests::cargo_program::CargoProgram;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::line_tables::LineTables;
use ferros_tests::relative_paths::{self, Member, RelativePaths};
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::symbols::function_address;
use ferros_tests::transcript::{self, Interactive, normalize};
use ferros_tests::{Fixture, fixture};

/// How long a test waits for one stop after resuming.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The fixture's source file name, matched as a path suffix (`loop_counter.rs`).
fn source_name(fixture: &Fixture) -> String
{
    format!("{}.rs", fixture.name())
}

/// A `file:line` location at `marker` of `fixture`.
fn at_marker(fixture: &Fixture, marker: &str) -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: source_name(fixture),
        line: fixture.marker_line(marker),
    }
}

/// A function-name location.
fn function(name: &str) -> BreakpointLocation
{
    BreakpointLocation::Function(name.to_owned())
}

fn set(session: &mut Session, location: BreakpointLocation) -> LogicalBreakpointId
{
    let shown = location.to_string();
    session
        .set_breakpoint(location)
        .unwrap_or_else(|err| panic!("set_breakpoint at {shown}: {err}"))
}

/// Resume and wait for the next stop, which must be at a logical breakpoint.
fn continue_to_hit(session: &mut Session) -> BreakpointHit
{
    session.resume().expect("resume");
    let event = session
        .wait(Some(STOP_TIMEOUT))
        .expect("wait")
        .unwrap_or_else(|| panic!("no stop within {STOP_TIMEOUT:?}"));
    assert!(
        matches!(event, StopEvent::Breakpoint { .. }),
        "expected a breakpoint stop, got {event:?}"
    );
    session
        .breakpoint_hit()
        .unwrap_or_else(|| panic!("the stop {event:?} belongs to no logical breakpoint"))
}

fn sites(session: &Session, id: LogicalBreakpointId) -> Vec<ferros_core::BreakpointSite>
{
    session
        .breakpoints()
        .iter()
        .find(|breakpoint| breakpoint.id == id)
        .expect("the breakpoint")
        .sites
        .clone()
}

/// The raw bytes of the instruction at `address`, traps included.
/// `Session::read_memory` hides traps; the backend does not.
fn raw_bytes(session: &mut Session, address: Address) -> Vec<u8>
{
    session
        .backend_mut()
        .read_memory(address, 4)
        .unwrap_or_else(|err| panic!("raw read at {address}: {err}"))
}

/// Whether a lookup error is the expected variant.
type IsExpected = fn(&SourceLookupError) -> bool;

/// The crate path of a fixture function: `ferros_fixture_<name>::<function>`.
fn qualified(fixture: &Fixture, function: &str) -> String
{
    format!("ferros_fixture_{}::{function}", fixture.name())
}

/// `break loop_counter.rs:<tick_body>` stops at that line in `tick` on every iteration,
/// and the hit count follows. AC1 (engine side).
#[test]
fn file_line_breakpoint_hits_on_every_iteration()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["5"]);
        let line = fixture.marker_line("tick_body");
        let id = set(&mut d, at_marker(&fixture, "tick_body"));
        let [site] = sites(&d, id).try_into().expect("one site");
        assert_eq!(site.position.line, Some(line));
        assert!(
            site.position
                .file
                .as_deref()
                .is_some_and(|file| file.ends_with("/fixtures/loop_counter.rs")),
            "{site:?}"
        );
        assert_eq!(site.position.function.as_deref(), Some(qualified(&fixture, "tick").as_str()));

        // The fixture runs `tick` five times: every call stops, and nothing stops after.
        for iteration in 1..=5 {
            let hit = continue_to_hit(&mut d);
            assert_eq!(hit.id, id);
            assert_eq!(hit.site, site, "iteration {iteration}");
            assert_eq!(d.breakpoints()[0].hit_count, iteration);
        }
        d.resume().expect("resume after the last hit");
        let end = d.wait(Some(STOP_TIMEOUT)).expect("wait for exit");
        assert!(
            matches!(end, Some(StopEvent::Exited { code: 0 })),
            "expected a clean exit, got {end:?}"
        );
    });
}

/// `break level_c` stops in `level_c` after its prologue, not at its first instruction,
/// at the `in_c` line. AC2.
#[test]
fn function_breakpoint_stops_after_the_prologue()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        let entry = function_address(&mut d, &fixture, "level_c");
        let id = set(&mut d, function("level_c"));
        let [site] = sites(&d, id).try_into().expect("one site");
        assert!(site.address > entry, "{site:?} is not after the entry {entry}");

        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.address, site.address);
        assert_eq!(
            hit.site.position.function.as_deref(),
            Some(qualified(&fixture, "level_c").as_str())
        );
        assert_eq!(hit.site.position.line, Some(fixture.marker_line("in_c")));
        assert_eq!(d.read_registers().expect("registers").pc, site.address);
    });
}

/// A generic function with two instantiations gives one breakpoint with two sites, and
/// the program stops at both, each counted on the same breakpoint.
#[test]
fn generic_function_stops_at_both_instantiations()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let id = set(&mut d, function("generic_identity"));
        let sites = sites(&d, id);
        assert_eq!(sites.len(), 2, "{sites:?}");

        let mut hit_addresses = vec![continue_to_hit(&mut d).site.address, continue_to_hit(&mut d).site.address];
        hit_addresses.sort_unstable();
        assert_eq!(hit_addresses, sites.iter().map(|site| site.address).collect::<Vec<_>>());
        assert_eq!(d.breakpoints()[0].hit_count, 2);
        assert_eq!(d.breakpoints().len(), 1);

        // Disable and delete act on both sites at once.
        d.disable_breakpoint(id).expect("disable");
        assert!(d.address_traps().iter().all(|info| !info.enabled));
        d.delete_breakpoint(id).expect("delete");
        assert_eq!(d.address_traps().len(), 0);
        assert_eq!(d.breakpoints().len(), 0);
    });
}

/// `shapes::area` starts with inlined `wrapping_mul`, whose rows are in a std file; the
/// stop still reports `fixtures/symbols.rs` at the `in_module` line. AC6.
#[test]
fn function_with_inlined_std_reports_its_own_source_line()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let id = set(&mut d, function("shapes::area"));
        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.id, id);
        let file = hit.site.position.file.clone().unwrap_or_default();
        assert!(file.ends_with("/fixtures/symbols.rs"), "{:?}", hit.site);
        assert_eq!(hit.site.position.line, Some(fixture.marker_line("in_module")));
        assert_eq!(
            hit.site.position.function.as_deref(),
            Some(qualified(&fixture, "shapes::area").as_str())
        );
    });
}

/// The comment line in `with_gap` has no code: the breakpoint reports the next line with
/// code (`after_gap`), and the stop is there. AC3.
#[test]
fn line_without_code_reports_the_line_used()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let comment = fixture.marker_line("before_gap") + 1;
        let after_gap = fixture.marker_line("after_gap");
        assert!(comment < after_gap);
        let id = set(
            &mut d,
            BreakpointLocation::Line {
                file: source_name(&fixture),
                line: comment,
            },
        );
        let [site] = sites(&d, id).try_into().expect("one site");
        assert_eq!(site.position.line, Some(after_gap));
        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.site.position.line, Some(after_gap));
    });
}

/// Issue #785: a breakpoint on the doc comment above `after_doc_comment` (a line between
/// functions) fails with `NoCodeInEnclosingFunction` and adds no trap, instead of sliding
/// into the function below.
#[test]
fn line_between_functions_is_rejected()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let doc = fixture.marker_line("in_after_doc_comment") - 4;
        let result = d.set_breakpoint(BreakpointLocation::Line {
            file: source_name(&fixture),
            line: doc,
        });
        assert!(
            matches!(
                result,
                Err(DebuggerError::SourceLookup(SourceLookupError::NoCodeInEnclosingFunction { line, .. })) if line == doc
            ),
            "{result:?}"
        );
        assert_eq!(d.breakpoints().len(), 0);
        assert_eq!(d.address_traps().len(), 0);
    });
}

/// Ambiguous files and functions keep their `SourceLookupError` variant, add no bad
/// traps, and leave the session usable; an unknown `file:line` (#706) or function (#774)
/// is kept pending for libraries loaded later, with a reason that says so. AC4, AC7.
#[test]
fn lookup_errors_are_typed_and_leave_the_session_usable()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let unknown = vec![
            BreakpointLocation::Line {
                file: "no_such_file.rs".into(),
                line: 1,
            },
            function("no_such_function"),
        ];
        for location in unknown {
            let shown = location.to_string();
            let pending_id = d.set_breakpoint(location).expect("unknown location stays pending");
            let pending_bp = d
                .breakpoints()
                .iter()
                .find(|bp| bp.id == pending_id)
                .expect("pending breakpoint");
            let reason = pending_bp.pending.as_deref().unwrap_or_default();
            assert!(reason.contains("when a library loads"), "{shown}: {pending_bp:?}");
            assert!(pending_bp.sites.is_empty(), "{shown}: {pending_bp:?}");
            d.delete_breakpoint(pending_id).expect("delete pending breakpoint");
        }

        let cases: Vec<(BreakpointLocation, IsExpected)> = vec![
            (
                BreakpointLocation::Line {
                    file: "twin.rs".into(),
                    line: 1,
                },
                |error| matches!(error, SourceLookupError::AmbiguousFile { .. }),
            ),
            (
                BreakpointLocation::Line {
                    file: source_name(&fixture),
                    line: 100_000,
                },
                |error| matches!(error, SourceLookupError::NoCodeAtOrAfterLine { .. }),
            ),
            (function("twin"), |error| {
                matches!(error, SourceLookupError::AmbiguousFunction { .. })
            }),
        ];
        for (location, expected) in cases {
            let shown = location.to_string();
            match d.set_breakpoint(location) {
                Err(DebuggerError::SourceLookup(error)) if expected(&error) => {}
                other => panic!("{shown}: unexpected {other:?}"),
            }
        }
        assert_eq!(d.breakpoints().len(), 0);
        assert_eq!(d.address_traps().len(), 0);

        // The session still works: a good breakpoint is set and hit.
        let id = set(&mut d, function("Counter::bump"));
        assert_eq!(continue_to_hit(&mut d).id, id);
    });
}

/// Issue #705: in the optimized `inlined_calls` fixture, lines whose code exists only as
/// inlined call sites (`before_call`, `call_scaled`, `in_scaled`, `after_call`) resolve
/// directly to those sites instead of sliding to the next line-table row, and stop there
/// with the expected function and source line.
#[test]
fn line_breakpoints_resolve_through_inlined_call_sites()
{
    harness::run(|t| {
        const CASES: &[(&str, &str)] = &[
            ("before_call", "inlined_calls::caller"),
            ("call_scaled", "inlined_calls::caller"),
            ("in_scaled", "inlined_calls::scaled"),
            ("after_call", "inlined_calls::caller"),
        ];
        let fixture = fixture!("inlined_calls");
        for &(marker, expected_fn) in CASES {
            let mut d = t.launch(&fixture);
            let line = fixture.marker_line(marker);
            let id = set(
                &mut d,
                BreakpointLocation::Line {
                    file: "inlined_calls.rs".into(),
                    line,
                },
            );
            let resolved = sites(&d, id);
            assert_eq!(resolved.len(), 1, "{marker}: expected one site, got {resolved:?}");
            assert_eq!(
                resolved[0].position.line,
                Some(line),
                "{marker}: breakpoint slid away from line {line}: {resolved:?}"
            );
            assert_eq!(
                resolved[0].position.function.as_deref(),
                Some(expected_fn),
                "{marker}: {resolved:?}"
            );

            let hit = continue_to_hit(&mut d);
            assert_eq!(hit.id, id, "{marker}");
            assert_eq!(hit.site.position.line, Some(line), "{marker}: {hit:?}");
            assert_eq!(hit.site.position.function.as_deref(), Some(expected_fn), "{marker}: {hit:?}");

            d.delete_breakpoint(id).expect("delete");
            d.resume().expect("resume to exit");
            let end = d.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
            assert!(matches!(end, StopEvent::Exited { code: 0 }), "{marker}: {end:?}");
        }
    });
}

/// Issue #766: a line with two `is_stmt` rows in one function (`step_targets`' call line
/// `call_add`, one before the call and one after it returns) gets one site, at the first,
/// and stops once before the program runs to exit.
#[test]
fn line_with_two_statement_rows_in_one_function_stops_once()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        let line = fixture.marker_line("call_add");
        let id = set(&mut d, at_marker(&fixture, "call_add"));
        let resolved = sites(&d, id);
        assert_eq!(resolved.len(), 1, "expected one site, got {resolved:?}");
        assert_eq!(resolved[0].position.line, Some(line), "{resolved:?}");

        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(line), "{hit:?}");

        d.resume().expect("resume to exit");
        let end = d.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(
            matches!(end, StopEvent::Exited { code: 0 }),
            "a second stop on the line: {end:?}"
        );
    });
}

/// The file a breakpoint resolved to is exactly the file its stop reports, and equals the
/// spelling of the line index (`line_addresses`). AC8.
#[test]
fn resolved_file_equals_the_file_reported_at_the_stop()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        let by_line = set(&mut d, at_marker(&fixture, "in_b"));
        let by_name = set(&mut d, function("level_a"));
        let line_file = sites(&d, by_line)[0].position.file.clone().expect("file");
        let name_file = sites(&d, by_name)[0].position.file.clone().expect("file");
        assert_eq!(line_file, name_file);

        let first = continue_to_hit(&mut d);
        assert_eq!(first.id, by_name);
        assert_eq!(first.site.position.file.as_deref(), Some(name_file.as_str()));
        let second = continue_to_hit(&mut d);
        assert_eq!(second.id, by_line);
        assert_eq!(second.site.position.file.as_deref(), Some(line_file.as_str()));
        // The stop's own symbolication agrees too.
        let pc = d.read_registers().expect("registers").pc;
        let position = d.source_position(pc).expect("source position");
        assert_eq!(position.file.as_deref(), Some(line_file.as_str()));
        assert_eq!(position.line, Some(fixture.marker_line("in_b")));
    });
}

/// Breakpoints set with no process are pending, are resolved at the first stop of the
/// launched process, and are hit; address breakpoints are refused with no process.
#[test]
fn breakpoint_set_before_launch_is_resolved_at_entry()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let tag = t.tag();
        let mut session = ferros_macos::new_session().expect("backend");
        let id = set(&mut session, function("tick"));
        assert!(session.breakpoints()[0].pending.is_some());
        assert_eq!(sites(&session, id).len(), 0);
        assert!(matches!(
            session.set_breakpoint(BreakpointLocation::Address(ferros_core::Address::new(0x1000))),
            Err(DebuggerError::NotAttached)
        ));

        launch_tagged(&mut session, &fixture, &tag);
        assert_eq!(session.state(), SessionState::Stopped);
        let breakpoint = session.breakpoints()[0].clone();
        assert_eq!(breakpoint.pending, None, "{breakpoint:?}");
        assert_eq!(breakpoint.sites.len(), 1);
        let hit = continue_to_hit(&mut session);
        assert_eq!(hit.id, id);
        assert_eq!(
            hit.site.position.function.as_deref(),
            Some(qualified(&fixture, "tick").as_str())
        );

        // The breakpoint outlives the process and is resolved again in the next one.
        session.kill().expect("kill");
        assert!(session.breakpoints()[0].pending.is_some());
        launch_tagged(&mut session, &fixture, &tag);
        assert_eq!(continue_to_hit(&mut session).id, id);
        session.kill().expect("kill");
    });
}

/// Launch `fixture` (looping long enough for the test) with the harness tag, so the
/// harness kills it if the test fails first.
fn launch_tagged(session: &mut Session, fixture: &Fixture, tag: &harness::Tag)
{
    let spec = LaunchSpec::new(fixture.path())
        .arg("100000")
        .arg(tag.as_str())
        .stdin(StdioSpec::Null)
        .stdout(StdioSpec::Null)
        .stderr(StdioSpec::Null);
    session.launch(&spec).expect("launch");
}

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (see `cli.rs`).
fn run_cli<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// One batch transcript through the `ferros` binary: a `file:line` breakpoint set before
/// `run`, a function breakpoint, a stop banner with the location and the source text, a
/// list, disable, an unknown function (kept pending, #774), and delete. AC1, AC4, AC5.
#[test]
fn batch_transcript_with_source_breakpoints()
{
    run_cli(|t| {
        let fixture = fixture!("nested_calls");
        let in_b = fixture.marker_line("in_b");
        let in_c = fixture.marker_line("in_c");
        let source = std::fs::read_to_string(fixture.source_path()).expect("fixture source");
        let line_text = |line: u32| source.lines().nth(line as usize - 1).expect("line").trim_end().to_owned();
        let file = fixture.source_path().display().to_string();

        let tag = t.tag();
        let commands = vec![
            format!("break nested_calls.rs:{in_b}"),
            "break level_c".to_owned(),
            "break no_such_function".to_owned(),
            "breakpoints".to_owned(),
            "run".to_owned(),
            "disable 1".to_owned(),
            "continue".to_owned(),
            "delete 2".to_owned(),
            "breakpoints".to_owned(),
        ];
        let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let pending = "no function matching `no_such_function` in the loaded images; it may resolve when a library loads";

        let level_b = qualified(&fixture, "level_b");
        let level_c = qualified(&fixture, "level_c");
        let b_text = line_text(in_b);
        let c_text = line_text(in_c);
        let expected = vec![
            "launched process <pid>".to_owned(),
            format!("(ferros) break nested_calls.rs:{in_b}"),
            format!("breakpoint 1 at 0x<hex>: {level_b} at {file}:{in_b}"),
            "(ferros) break level_c".to_owned(),
            format!("breakpoint 2 at 0x<hex>: {level_c} at {file}:{in_c}"),
            "(ferros) break no_such_function".to_owned(),
            format!("breakpoint 3 at no_such_function (pending: {pending})"),
            "(ferros) breakpoints".to_owned(),
            format!("1 nested_calls.rs:{in_b} enabled hits=0"),
            format!("  0x<hex>: {level_b} at {file}:{in_b}"),
            "2 level_c enabled hits=0".to_owned(),
            format!("  0x<hex>: {level_c} at {file}:{in_c}"),
            "3 no_such_function enabled hits=0".to_owned(),
            format!("  pending: {pending}"),
            "(ferros) run".to_owned(),
            "stopped: breakpoint 1 at 0x<hex> (thread <tid>)".to_owned(),
            format!("  {level_b} at {file}:{in_b}"),
            format!("  {in_b}  {b_text}"),
            "(ferros) disable 1".to_owned(),
            "disabled breakpoint 1".to_owned(),
            "(ferros) continue".to_owned(),
            "stopped: breakpoint 2 at 0x<hex> (thread <tid>)".to_owned(),
            format!("  {level_c} at {file}:{in_c}"),
            format!("  {in_c}  {c_text}"),
            "(ferros) delete 2".to_owned(),
            "deleted breakpoint 2".to_owned(),
            "(ferros) breakpoints".to_owned(),
            format!("1 nested_calls.rs:{in_b} disabled hits=1"),
            format!("  0x<hex>: {level_b} at {file}:{in_b}"),
            "3 no_such_function enabled hits=0".to_owned(),
            format!("  pending: {pending}"),
            "killed process <pid>".to_owned(),
        ]
        .into_iter()
        .map(|line| line + "\n")
        .collect::<String>();
        assert_eq!(normalize(&run.stdout), expected, "{run:?}");
    });
}

/// Interactive `break <file>:<line>` in `loop_counter`: `continue` stops there on every
/// iteration, and `enable` re-arms it after `disable`.
#[test]
fn interactive_file_line_breakpoint_in_loop()
{
    run_cli(|t| {
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("tick_body");
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &fixture, &["100000"]);
        let reply = ferros.send(&format!("break loop_counter.rs:{line}"));
        assert!(reply.starts_with("breakpoint 1 at 0x"), "{reply:?}");
        assert!(reply.ends_with(&format!("loop_counter.rs:{line}\n")), "{reply:?}");
        for _ in 0..2 {
            let reply = ferros.send("continue");
            assert!(reply.starts_with("stopped: breakpoint 1 at "), "{reply:?}");
            assert!(reply.contains(&format!("loop_counter.rs:{line}\n")), "{reply:?}");
        }
        assert_eq!(ferros.send("disable 1"), "disabled breakpoint 1\n");
        assert_eq!(ferros.send("enable 1"), "enabled breakpoint 1\n");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("breakpoints");
        assert!(
            reply.starts_with(&format!("1 loop_counter.rs:{line} enabled hits=3\n")),
            "{reply:?}"
        );
        let (status, _) = ferros.finish();
        assert!(status.success(), "{status}");
    });
}

/// Two breakpoints on one function share its trap. Disabled and then deleted, they leave
/// no trap entry, and a new breakpoint there traps again.
#[test]
fn shared_site_is_released_by_the_last_delete()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        let by_name = set(&mut d, function("level_c"));
        let by_path = set(&mut d, function(&qualified(&fixture, "level_c")));
        assert_eq!(sites(&d, by_name), sites(&d, by_path));
        assert_eq!(d.address_traps().len(), 1);
        let [site] = sites(&d, by_name).try_into().expect("one site");
        let original = d.read_memory(site.address, 4).expect("session read before disabling");
        assert_eq!(raw_bytes(&mut d, site.address), TRAP, "armed trap");
        d.disable_breakpoint(by_name).expect("disable");
        // The other owner still wants the trap: it stays enabled and the raw bytes stay armed.
        let enabled = |d: &Session, id| {
            d.breakpoints()
                .iter()
                .find(|breakpoint| breakpoint.id == id)
                .expect("the breakpoint")
                .enabled
        };
        assert!(!enabled(&d, by_name), "the disabled owner");
        assert!(enabled(&d, by_path), "the other owner stays enabled");
        assert_eq!(
            raw_bytes(&mut d, site.address),
            TRAP,
            "trap released while another owner is enabled"
        );
        assert_eq!(d.address_traps().len(), 1, "the shared trap entry stays");
        d.disable_breakpoint(by_path).expect("disable");
        assert_ne!(
            raw_bytes(&mut d, site.address),
            TRAP,
            "trap left after the last owner disabled"
        );
        assert_eq!(raw_bytes(&mut d, site.address), original, "original instruction restored");
        d.delete_breakpoint(by_name).expect("delete");
        d.delete_breakpoint(by_path).expect("delete");
        assert_eq!(d.address_traps().len(), 0);

        let again = set(&mut d, function("level_c"));
        assert_eq!(continue_to_hit(&mut d).id, again);
    });
}

/// `break symbols.rs:<in_inlined>` is a line of the `#[inline(always)]` function
/// `always_inlined`, which only exists inlined into `main`. Every site names
/// `always_inlined` (the function whose source holds that line), not `main`, and the stop
/// reports the same position. Issue #108.
#[test]
fn line_in_an_inlined_function_names_that_function()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let line = fixture.marker_line("in_inlined");
        let id = set(&mut d, at_marker(&fixture, "in_inlined"));
        let sites = sites(&d, id);
        assert!(sites.len() >= 2, "one site per inlined copy: {sites:?}");
        let expected = qualified(&fixture, "always_inlined");
        for site in &sites {
            assert_eq!(site.position.function.as_deref(), Some(expected.as_str()), "{site:?}");
            assert_eq!(site.position.line, Some(line), "{site:?}");
            assert!(
                site.position
                    .file
                    .as_deref()
                    .is_some_and(|file| file.ends_with("/fixtures/symbols.rs")),
                "{site:?}"
            );
        }
        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.id, id);
        assert!(sites.contains(&hit.site), "{:?} not in {sites:?}", hit.site);
    });
}

/// Issue #923: `break always_inlined` names a function that exists only as inlined copies
/// (two calls in `main`). It resolves to the start of each copy instead of staying
/// pending, every site names `always_inlined`, and the program stops at both calls in
/// order, on `always_inlined`'s line.
#[test]
fn function_breakpoint_on_an_inline_only_function_stops_at_every_call()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let mut d = t.launch(&fixture);
        let id = set(&mut d, function("always_inlined"));
        let breakpoint = d.breakpoints().iter().find(|bp| bp.id == id).expect("breakpoint").clone();
        assert!(breakpoint.pending.is_none(), "{breakpoint:?}");
        let sites = sites(&d, id);
        assert_eq!(sites.len(), 2, "one site per inlined call: {sites:?}");
        let expected = qualified(&fixture, "always_inlined");
        let line = fixture.marker_line("in_inlined");
        for site in &sites {
            assert_eq!(site.position.function.as_deref(), Some(expected.as_str()), "{site:?}");
            assert_eq!(site.position.line, Some(line), "{site:?}");
        }
        for site in &sites {
            let hit = continue_to_hit(&mut d);
            assert_eq!(hit.id, id);
            assert_eq!(&hit.site, site, "the calls run in address order");
            d.select_frame_at(&hit.site.position).expect("select the hit's frame");
            let frame = d.selected_stack_frame().expect("selected frame");
            assert!(frame.is_inlined(), "{frame:?}");
            assert_eq!(
                frame.symbol.as_ref().map(ferros_core::SymbolName::display_name),
                Some(expected.as_str())
            );
        }
        d.delete_breakpoint(id).expect("delete");
        d.resume().expect("resume to exit");
        let end = d.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(end, StopEvent::Exited { code: 0 }), "{end:?}");
    });
}

/// Iterations for a `loop_counter` that must outlive the test (10 ms each).
const LONG_LOOP: &str = "100000";

/// The process exists and is not stopped, sampled over a few `tick` calls: a trap left
/// in `tick` would stop or kill it.
fn assert_running(pid: u32, what: &str)
{
    for _ in 0..5 {
        let state = harness::process_state(pid);
        assert!(
            !state.is_empty() && !state.starts_with('T') && !state.starts_with('Z'),
            "{what}: the process is stopped or gone (state {state:?})"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn new_session() -> Session
{
    ferros_macos::new_session().expect("MacOSBackend::new")
}

/// A function breakpoint set with no process is resolved when the session attaches to a
/// running `loop_counter`, and the process stops there. Issue #110.
#[test]
fn breakpoint_set_before_attach_is_resolved_at_attach()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let target = t.spawn(&fixture, &[LONG_LOOP]);
        let mut session = new_session();
        let id = set(&mut session, function("tick"));
        assert!(session.breakpoints()[0].pending.is_some());

        session.attach(target.pid()).expect("attach");
        assert_eq!(session.state(), SessionState::Stopped);
        let breakpoint = session.breakpoints()[0].clone();
        assert_eq!(breakpoint.pending, None, "{breakpoint:?}");
        assert_eq!(breakpoint.sites.len(), 1, "{breakpoint:?}");

        let hit = continue_to_hit(&mut session);
        assert_eq!(hit.id, id);
        assert_eq!(hit.site, breakpoint.sites[0]);
        assert_eq!(
            hit.site.position.function.as_deref(),
            Some(qualified(&fixture, "tick").as_str())
        );
    });
}

/// Detaching from a process with a source breakpoint leaves it running without traps and
/// the breakpoint pending; attaching again resolves it and stops there. Issue #110.
#[test]
fn source_breakpoint_survives_detach_and_reattach()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut target = t.spawn(&fixture, &[LONG_LOOP]);
        let mut session = new_session();
        session.attach(target.pid()).expect("attach");
        let id = set(&mut session, at_marker(&fixture, "tick_body"));
        let [site] = sites(&session, id).try_into().expect("one site");
        assert_eq!(continue_to_hit(&mut session).site, site);

        session.detach().expect("detach");
        assert_eq!(session.state(), SessionState::NotStarted);
        let breakpoint = session.breakpoints()[0].clone();
        assert!(breakpoint.pending.is_some(), "{breakpoint:?}");
        assert!(breakpoint.sites.is_empty(), "{breakpoint:?}");
        assert!(breakpoint.enabled);
        // `tick` runs every 10 ms: a trap left in it would stop or kill the process.
        assert_running(target.pid().raw(), "after detach");
        assert_eq!(target.try_wait().expect("try_wait"), None, "the process ended");

        session.attach(target.pid()).expect("attach again");
        let breakpoint = session.breakpoints()[0].clone();
        assert_eq!(breakpoint.pending, None, "{breakpoint:?}");
        assert_eq!(breakpoint.sites, vec![site.clone()], "same address in the same process");
        let hit = continue_to_hit(&mut session);
        assert_eq!(hit.id, id);
        assert_eq!(hit.site, site);
        assert_eq!(session.breakpoints()[0].hit_count, 2);
    });
}

/// A process started as `./program` from its own directory is attached from a different
/// working directory: dyld lists the main executable under that relative path, and its
/// symbols still load, so a function breakpoint resolves and stops there. Issue #784.
#[test]
fn attach_resolves_breakpoint_when_target_started_with_relative_path()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let path = fixture.path();
        let directory = path.parent().expect("fixture directory");
        let name = path.file_name().expect("fixture file name");
        assert_ne!(
            std::env::current_dir().expect("cwd"),
            directory,
            "the test must attach from another directory"
        );
        let tag = t.tag();
        let mut child = std::process::Command::new(std::path::Path::new(".").join(name))
            .current_dir(directory)
            .args([LONG_LOOP, tag.as_str()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn fixture by relative path");
        let mut session = new_session();
        let id = set(&mut session, function("tick"));

        session.attach(ferros_core::ProcessId::from(child.id())).expect("attach");
        let breakpoint = session.breakpoints()[0].clone();
        assert_eq!(breakpoint.pending, None, "{breakpoint:?}");
        assert_eq!(breakpoint.sites.len(), 1, "{breakpoint:?}");
        assert_eq!(continue_to_hit(&mut session).id, id);

        drop(session);
        let _ = child.kill();
        let _ = child.wait();
    });
}

/// Issue #804: `Controller::resolve_location` answers where a breakpoint would land without
/// setting one. A line without code slides to the next line with code, the same site
/// `set_breakpoint` then sets; any number of resolve calls leaves the breakpoint list
/// unchanged.
#[test]
fn resolve_location_previews_the_site_without_setting_a_breakpoint()
{
    harness::run(|t| {
        let fixture = fixture!("symbols");
        let tag = t.tag();
        let controller = Controller::spawn(new_session(), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        let comment = fixture.marker_line("before_gap") + 1;
        let after_gap = fixture.marker_line("after_gap");
        let location = BreakpointLocation::Line {
            file: source_name(&fixture),
            line: comment,
        };

        for _ in 0..3 {
            let resolved = controller.resolve_location(location.clone()).expect("resolve");
            let ResolvedLocation::Sites(sites) = resolved else {
                panic!("expected sites, got {resolved:?}");
            };
            let [site] = sites.as_slice() else {
                panic!("expected one site, got {sites:?}");
            };
            assert_eq!(site.position.line, Some(after_gap), "{site:?}");
            assert_eq!(controller.breakpoints().expect("breakpoints"), Vec::new());
        }

        let preview = controller.resolve_location(location.clone()).expect("resolve");
        let set = controller.set_breakpoint(location).expect("set");
        assert_eq!(preview, ResolvedLocation::Sites(set.sites));
        let before = controller.breakpoints().expect("breakpoints");
        controller
            .resolve_location(function("Counter::bump"))
            .expect("resolve function");
        assert_eq!(controller.breakpoints().expect("breakpoints"), before);
    });
}

/// Issue #804: a file only a library loaded later has resolves to the pending reason a
/// breakpoint there would get, and creates no pending breakpoint.
#[test]
fn resolve_location_in_an_unloaded_library_is_pending_and_sets_nothing()
{
    harness::run(|t| {
        let fixture = fixture!("dlopen_lib");
        let in_loaded = fixture.marker_line_in("dlopen_lib/lib.rs", "in_loaded");
        let tag = t.tag();
        let controller = Controller::spawn(new_session(), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg(tag.as_str())))
            .expect("launch");
        let location = BreakpointLocation::Line {
            file: "dlopen_lib/lib.rs".into(),
            line: in_loaded,
        };

        let resolved = controller.resolve_location(location.clone()).expect("resolve");
        let ResolvedLocation::Pending(reason) = &resolved else {
            panic!("expected pending, got {resolved:?}");
        };
        assert!(reason.contains("when a library loads"), "{reason}");
        assert_eq!(controller.breakpoints().expect("breakpoints"), Vec::new());

        let set = controller.set_breakpoint(location).expect("set");
        assert_eq!(set.pending.as_deref(), Some(reason.as_str()));
    });
}

/// Issue #1019: a `file:line` breakpoint on a function's signature (`fn add(...)`) lands
/// after its prologue — the same address as `break add` — so arguments are already stored
/// and readable at the stop instead of garbage.
#[test]
fn line_breakpoint_on_function_signature_advances_past_prologue()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);
        let in_add = fixture.marker_line("in_add");
        let fn_line = in_add - 2;
        let entry = function_address(&mut d, &fixture, "add");
        let by_name = set(&mut d, function(&qualified(&fixture, "add")));
        let [by_name_site] = sites(&d, by_name).try_into().expect("one function site");
        d.delete_breakpoint(by_name).expect("delete function breakpoint");

        let id = set(
            &mut d,
            BreakpointLocation::Line {
                file: source_name(&fixture),
                line: fn_line,
            },
        );
        let [site] = sites(&d, id).try_into().expect("one line site");
        assert!(site.address > entry, "{site:?} did not advance past entry {entry}");
        assert_eq!(site.address, by_name_site.address, "{site:?} vs {by_name_site:?}");
        assert_eq!(site.position.line, Some(in_add), "{site:?}");

        let hit = continue_to_hit(&mut d);
        assert_eq!(hit.id, id);
        assert_eq!(hit.site, site);
        let vars = d.selected_frame_variables().expect("add arguments");
        let a = vars.iter().find(|var| var.name == "a").expect("argument a");
        let b = vars.iter().find(|var| var.name == "b").expect("argument b");
        assert_eq!(a.value.bytes.as_deref(), Ok(3_i32.to_le_bytes().as_slice()), "{a:?}");
        assert_eq!(b.value.bytes.as_deref(), Ok(4_i32.to_le_bytes().as_slice()), "{b:?}");
    });
}

/// Issue #1019: a `file:line` breakpoint on a closure's `|...| {` line or a single-line
/// closure advances the closure's site past its prologue while leaving the enclosing
/// function's site in place, so the closure's arguments are readable at the stop.
#[test]
fn line_breakpoint_on_closure_header_advances_past_prologue()
{
    harness::run(|t| {
        let fixture = fixture!("step_targets");
        let mut d = t.launch(&fixture);

        // Multi-line closure: `let closure = move |value: u64| {` is one line before
        // `in_closure`. The closure's site moves past its prologue to `in_closure`.
        let in_closure = fixture.marker_line("in_closure");
        let header_line = in_closure - 1;
        let multi = set(
            &mut d,
            BreakpointLocation::Line {
                file: source_name(&fixture),
                line: header_line,
            },
        );
        let multi_sites = sites(&d, multi);
        let closure_site = multi_sites
            .iter()
            .find(|site| site.position.function.as_deref().is_some_and(|name| name.contains("closure")))
            .unwrap_or_else(|| panic!("no closure site in {multi_sites:?}"))
            .clone();
        assert_eq!(closure_site.position.line, Some(in_closure), "{closure_site:?}");

        let mut hit = continue_to_hit(&mut d);
        if hit.site.address != closure_site.address {
            hit = continue_to_hit(&mut d);
        }
        assert_eq!(hit.id, multi);
        assert_eq!(hit.site, closure_site);
        let vars = d.selected_frame_variables().expect("multi-line closure locals");
        let value = vars.iter().find(|var| var.name == "value").expect("closure argument value");
        assert_eq!(value.value.bytes.as_deref(), Ok(3_u64.to_le_bytes().as_slice()), "{value:?}");
        d.delete_breakpoint(multi).expect("delete multi-line closure breakpoint");

        // Single-line closure: `values.iter().map(|value| value + 1).sum()` (`call_map`).
        // The outer `total` site stays on `call_map`; the closure site advances past its
        // prologue so `*value` reads the first element (`1`) instead of garbage.
        let call_map = fixture.marker_line("call_map");
        let single = set(&mut d, at_marker(&fixture, "call_map"));
        let single_sites = sites(&d, single);
        assert_eq!(single_sites.len(), 2, "outer and closure sites: {single_sites:?}");
        let map_closure_site = single_sites
            .iter()
            .find(|site| site.position.function.as_deref().is_some_and(|name| name.contains("closure")))
            .unwrap_or_else(|| panic!("no closure site in {single_sites:?}"))
            .clone();
        assert_eq!(map_closure_site.position.line, Some(call_map), "{map_closure_site:?}");

        let first = continue_to_hit(&mut d);
        assert_eq!(first.id, single);
        assert_ne!(first.site.address, map_closure_site.address, "outer site hits first");
        let second = continue_to_hit(&mut d);
        assert_eq!(second.id, single);
        assert_eq!(second.site, map_closure_site);
        let vars = d.selected_frame_variables().expect("single-line closure locals");
        let value_ref = vars.iter().find(|var| var.name == "value").expect("closure argument value");
        let pointer_bytes: [u8; 8] = value_ref
            .value
            .bytes
            .as_deref()
            .expect("value pointer bytes")
            .try_into()
            .expect("8-byte pointer");
        let pointee = d
            .read_memory(Address::new(u64::from_le_bytes(pointer_bytes)), 8)
            .expect("read *value");
        assert_eq!(pointee, 1_u64.to_le_bytes(), "bad *value at {map_closure_site:?}");
    });
}

/// Issue #1390: under a program without debug info, `break <library file>:<line>` says why
/// it is pending, then stops in the library the program loads, with its locals.
#[test]
fn stripped_host_stops_in_loaded_library()
{
    run_cli(|t| {
        let built = fixture!("dlopen_lib");
        let line = built.marker_line_in("dlopen_lib/lib.rs", "in_loaded");
        let host = StrippedFixture::new(&built, Path::new(env!("CARGO_TARGET_TMPDIR")));
        let tag = t.tag();
        let set = format!("break dlopen_lib/lib.rs:{line}");
        let run = transcript::launch_batch(&tag, &host.fixture, &[], &[&set, "continue", "locals"]);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let pending = format!(
            "breakpoint 1 at dlopen_lib/lib.rs:{line} (pending: No debug information for {}: ",
            host.fixture.path().display()
        );
        assert!(run.stdout.contains(&pending), "{run:?}");
        assert!(run.stdout.contains("set `debug = 2`"), "{run:?}");
        assert!(run.stdout.contains("stopped: breakpoint 1 at "), "{run:?}");
        assert!(run.stdout.contains("dlopen_lib::loaded_fn at "), "{run:?}");
        assert!(
            run.stdout.contains("input: u64 = 5\n") || run.stdout.contains("input = 5\n"),
            "{run:?}"
        );
    });
}

/// Issue #1451: when the debug info records `src/main.rs`, as a `trim-paths` build does,
/// `break /abs/src/main.rs:<line>` stops there. Of two crates that both have a
/// `src/main.rs`, the longest recorded path the query ends in is the one. An absolute path
/// to a file the program does not have stays pending with the usual reason.
#[test]
fn absolute_path_matches_a_relative_debug_info_path()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        let (main, in_main) = built.location("src/main.rs", "in_main");
        let (member, in_member) = built.location("member/src/main.rs", "in_member");
        let missing = built.directory.join("src/missing.rs").display().to_string();
        let breaks =
            [(&main, in_main), (&member, in_member), (&missing, 1)].map(|(file, line)| format!("break {file}:{line}"));
        let mut commands: Vec<&str> = breaks.iter().map(String::as_str).collect();
        commands.extend(["continue"; 3]);
        let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        assert!(
            run.stdout.contains(&format!(
                "breakpoint 3 at {missing}:1 (pending: no source file matching `{missing}` has line information in the \
                 loaded images; it may resolve when a library loads)"
            )),
            "{run:?}"
        );
        // Each stop banner is followed by its position.
        let lines: Vec<&str> = run.stdout.lines().collect();
        let stops: Vec<(&str, &str)> = lines
            .windows(2)
            .filter(|pair| pair[0].starts_with("stopped: "))
            .map(|pair| (pair[0], pair[1].trim()))
            .collect();
        let [first, second] = stops[..] else {
            panic!("expected two stops: {run:?}");
        };
        assert!(first.0.starts_with("stopped: breakpoint 2 at "), "{run:?}");
        assert_eq!(first.1, format!("member_add at member/src/main.rs:{in_member}"), "{run:?}");
        assert!(second.0.starts_with("stopped: breakpoint 1 at "), "{run:?}");
        assert_eq!(second.1, format!("app::main at src/main.rs:{in_main}"), "{run:?}");
        assert!(run.stdout.contains("process exited with status 0"), "{run:?}");
    });
}

/// Issue #1451: an equal absolute path wins over a relative path that also fits. Both
/// files are in one program: `<dir>/member/src/main.rs` and `src/main.rs`.
#[test]
fn equal_absolute_path_wins_over_a_relative_one()
{
    harness::run(|t| {
        let built = RelativePaths::build(t, Member::Absolute);
        let (file, line) = built.location("member/src/main.rs", "in_member");
        let mut d = t.launch(&built.fixture);
        let id = set(
            &mut d,
            BreakpointLocation::Line {
                file: file.clone(),
                line,
            },
        );
        let [site] = sites(&d, id).try_into().expect("one site");
        assert_eq!(site.position.file, Some(file));
        assert_eq!(site.position.line, Some(line));
        assert_eq!(continue_to_hit(&mut d).id, id);
    });
}

/// Issue #1451: the longest recorded path wins across images too. The program records
/// `src/main.rs` and the library it loads `member/src/main.rs`; both fit the absolute path
/// of the library's file, which is the library's alone. Set in `main`: before the library
/// loads, only the program's file fits.
#[test]
fn absolute_path_picks_the_longest_relative_path_across_images()
{
    harness::run(|t| {
        let built = RelativePaths::build(t, Member::SharedLibrary);
        let (file, line) = built.location("member/src/main.rs", "in_member");
        let mut d = t.launch(&built.fixture);
        let in_main = set(&mut d, function("app::main"));
        assert_eq!(continue_to_hit(&mut d).id, in_main);
        let id = set(&mut d, BreakpointLocation::Line { file, line });
        let [site] = sites(&d, id).try_into().expect("one site");
        assert_eq!(site.position.file.as_deref(), Some("member/src/main.rs"));
        assert_eq!(site.position.line, Some(line));
        assert_eq!(site.image, Some(built.directory.join("libmember.dylib")));
        assert_eq!(continue_to_hit(&mut d).id, id);
    });
}

/// The text of a run's stops and notices without what differs between runs: `<position>`, the
/// source line and `note: ` lines under each `stopped: `.
fn shown_at_stops(run: &transcript::Transcript) -> Vec<&str>
{
    let mut shown = Vec::new();
    let mut in_stop = false;
    for line in run.stdout.lines() {
        in_stop = line.starts_with("stopped: ") || in_stop && (line.starts_with("  ") || line.starts_with("note: "));
        if in_stop && !line.starts_with("stopped: ") {
            shown.push(line.trim());
        }
    }
    shown
}

/// Issue #1406: with the map Cargo writes for `trim-paths` beside the program, a stop shows
/// its source, in the program's crate and in another, and every path is the local file's. An
/// absolute path is then compared with that file: a symbolic link to it is the same file, and
/// a file of another project that ends in the same components is not.
#[test]
fn trimmed_paths_show_source()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        built.write_map("app", &built.directory, Path::new("/no/rust-src"));
        let (main, in_main) = built.location("src/main.rs", "in_main");
        let (member, in_member) = built.location("member/src/main.rs", "in_member");
        let link = built.directory.join("link");
        std::os::unix::fs::symlink(&built.directory, &link).expect("link to the workspace");
        let linked = format!("{}/src/main.rs:{in_main}", link.display());
        let inside = format!("member/src/main.rs:{in_member}");
        let other = format!("/other/project/src/main.rs:{in_main}");
        let breaks = [&linked, &inside, &other].map(|place| format!("break {place}"));
        let mut commands: Vec<&str> = breaks.iter().map(String::as_str).collect();
        commands.extend(["continue", "bt", "continue"]);
        let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            shown_at_stops(&run),
            vec![
                format!("member_add at {member}:{in_member}"),
                format!("{in_member}      std::hint::black_box(value) + 1 // BREAK: in_member"),
                format!("app::main at {main}:{in_main}"),
                format!("{in_main}      println!(\"sum {{sum}}\"); // BREAK: in_main"),
            ],
            "{run:?}"
        );
        assert!(run.stdout.contains(&format!("in app::main at {main}:")), "{run:?}");
        assert!(run.stdout.contains("breakpoint 3 at /other/project/src/main.rs"), "{run:?}");
        assert!(
            run.stdout.contains("no source file matching `/other/project/src/main.rs`"),
            "{run:?}"
        );
    });
}

/// Issue #1406: when no source is found, the first stop in a file says which path was tried,
/// and the next one does not repeat it. A map that is absent, out of date or damaged changes
/// nothing else: breakpoints work as without one, by an absolute path too.
#[test]
fn a_source_not_found_says_which_path_was_tried()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        let (main, in_main) = built.location("src/main.rs", "in_main");
        let map = built.map_path("app").display().to_string();
        let run = |options: &[&str]| {
            let commands = [format!("break {main}:{in_main}"), "break app::main".to_owned()];
            let commands = vec![&*commands[0], &*commands[1], "continue", "continue"];
            let run = transcript::launch_batch_with(&t.tag(), &built.fixture, options, &[], &commands, None);
            assert!(run.status.success(), "{run:?}");
            let shown = shown_at_stops(&run);
            let [first, note, second] = shown[..] else {
                panic!("expected two stops and one note: {run:?}");
            };
            assert!(first.starts_with("app::main at src/main.rs:"), "{run:?}");
            assert_eq!(second, format!("app::main at src/main.rs:{in_main}"), "{run:?}");
            note.to_owned()
        };
        let hint = "name the directory it is in with --source-map .=DIR";
        let no_map = format!("there is no {map}, Cargo's map of the directories it removed; {hint}");
        assert_eq!(
            run(&[]),
            format!("note: no source for src/main.rs: the build removed its directory; {no_map}")
        );
        assert_eq!(
            run(&["--source-map", ".=/no/such/place"]),
            format!("note: no source for src/main.rs: tried /no/such/place/src/main.rs; {no_map}")
        );
        built.write_map("app", Path::new("/moved/away"), Path::new("/no/rust-src"));
        assert_eq!(
            run(&[]),
            format!("note: no source for src/main.rs: tried /moved/away/src/main.rs; {hint}")
        );
        built.write_map_text("app", "{\"v\":1,\"remaps\":[{\"from\"");
        let damaged = run(&[]);
        let start =
            format!("note: no source for src/main.rs: the build removed its directory; cannot use {map}: it is not JSON: ");
        assert!(damaged.starts_with(&start), "{damaged}");
    });
}

/// Issue #1406: a program copied without its map shows source with `--source-map`, or with
/// config `[source.map]`. The flag goes over the map beside the program, and that over the
/// config, each only where it leads to a file.
#[test]
fn a_source_map_can_be_given_for_a_copied_program()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        let (main, _) = built.location("src/main.rs", "in_main");
        let elsewhere = |name: &str| {
            let root = built.directory.join(name);
            std::fs::create_dir_all(root.join("src")).expect("create a source directory");
            std::fs::copy(&main, root.join("src/main.rs")).expect("copy the source");
            root.display().to_string()
        };
        let (flag, config) = (elsewhere("flag"), elsewhere("config"));
        let home = built.directory.join("home");
        std::fs::create_dir_all(home.join("ferros")).expect("create a config directory");
        std::fs::write(
            home.join("ferros/config.toml"),
            format!("[source.map]\n\".\" = \"{config}\"\n"),
        )
        .expect("write the config file");
        // The root of the file the stop in `main` shows.
        let root = |fixture: &Fixture, with_config: bool, options: &[&str]| {
            let mut command = transcript::ferros_command();
            if with_config {
                command.env("XDG_CONFIG_HOME", &home);
            }
            let output = command
                .args(["launch", "-c", "break app::main"])
                .args(["-c", "continue"])
                .args(options)
                .arg(fixture.path())
                .arg(t.tag().as_str())
                .stdin(std::process::Stdio::null())
                .output()
                .expect("run ferros");
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(text.contains("      let sum = member_add(2);\n"), "{text}");
            let position = text
                .lines()
                .find_map(|line| line.strip_prefix("  app::main at "))
                .unwrap_or_else(|| panic!("no stop: {text}"));
            let (root, _) = position.split_once("/src/main.rs:").unwrap_or_else(|| panic!("{text}"));
            root.to_owned()
        };
        let copied = built.copied();
        let from_flag = format!(".={flag}");
        assert_eq!(root(&copied, false, &["--source-map", &from_flag]), flag);
        assert_eq!(root(&copied, true, &[]), config);
        assert_eq!(root(&copied, true, &["--source-map", &from_flag]), flag);
        assert_eq!(root(&copied, true, &["--source-map", ".=/no/such/place"]), config);

        built.write_map("app", &built.directory, Path::new("/no/rust-src"));
        let own = built.directory.display().to_string();
        assert_eq!(root(&built.fixture, true, &[]), own);
        assert_eq!(root(&built.fixture, true, &["--source-map", &from_flag]), flag);
    });
}

/// Issue #1406: a library's paths are mapped by the file beside the library. Here it was built
/// in another directory than the program, which has the same relative path to a file of its own.
#[test]
fn a_library_has_a_map_of_its_own()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::SharedLibrary);
        let (member, in_member) = built.location("member/src/main.rs", "in_member");
        let library = built.directory.join("library");
        let moved = library.join("member/src/main.rs");
        std::fs::create_dir_all(moved.parent().expect("a parent")).expect("create a directory");
        std::fs::copy(&member, &moved).expect("copy the library's source");
        built.write_map("app", &built.directory, Path::new("/no/rust-src"));
        built.write_map("libmember.dylib", &library, Path::new("/no/rust-src"));
        let commands = ["break member_add", "continue", "bt"];
        let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            shown_at_stops(&run)[..2],
            [
                format!("member_add at {}:{in_member}", moved.display()),
                format!("{in_member}      std::hint::black_box(value) + 1 // BREAK: in_member"),
            ],
            "{run:?}"
        );
        let (main, _) = built.location("src/main.rs", "in_main");
        assert!(run.stdout.contains(&format!("in app::main at {main}:")), "{run:?}");
    });
}

/// Issue #1406: Cargo's map leads from `/rustc/<commit>` to the toolchain's `rust-src`. With
/// it a frame of the standard library has the local path, without it the recorded one.
#[test]
fn a_standard_library_frame_is_mapped_when_its_source_is_installed()
{
    run_cli(|t| {
        let built = RelativePaths::build(t, Member::Relative);
        let source = built.directory.join("rust");
        built.write_map("app", &built.directory, &source);
        let (_, recorded) = relative_paths::toolchain_source();
        let frame = |root: &str| {
            let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &["break app::main", "continue", "bt"]);
            let found = run.stdout.lines().any(|line| {
                line.contains(" in std::rt::lang_start::<()> at ")
                    && line.contains(&format!(" at {root}/library/std/src/rt.rs:"))
            });
            assert!(found, "no frame under {root}: {run:?}");
        };
        frame(&recorded);
        std::fs::create_dir_all(source.join("library/std/src")).expect("create rust-src");
        std::fs::write(source.join("library/std/src/rt.rs"), "").expect("write rust-src");
        frame(source.to_str().expect("UTF-8 path"));
    });
}

/// Set breakpoints in the program's own code by line and by name, and one at a misspelled
/// name, and return the pending reason of each: `None` for one that resolved.
fn pending_reasons(t: &TestContext, built: &CargoProgram, names: [&str; 3]) -> [Option<String>; 3]
{
    let breaks = names.map(|name| format!("break {name}"));
    let commands: Vec<&str> = breaks.iter().map(String::as_str).collect();
    let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
    assert!(run.status.success(), "{run:?}");
    [1, 2, 3].map(|id| {
        let line = run
            .stdout
            .lines()
            .find(|line| line.starts_with(&format!("breakpoint {id} at ")))
            .unwrap_or_else(|| panic!("breakpoint {id} was not set: {run:?}"));
        let (_, reason) = line.split_once("(pending: ")?;
        Some(reason.strip_suffix(')').expect("a closed parenthesis").to_owned())
    })
}

/// Issue #1402: rustc deletes the object files that hold the debug information with
/// `split-debuginfo = "off"`. The pending reason says that they are gone and names the
/// setting, on the first launch and when the debug-info cache answers. It is the same
/// whether or not the toolchain's own crates have line tables.
#[test]
fn pending_reason_names_split_debuginfo_off()
{
    run_cli(|t| {
        let built = CargoProgram::build(t, &[], &["profile.dev.split-debuginfo=\"off\""]);
        let line = format!("main.rs:{}", CargoProgram::line_in_work());
        for _ in 0..2 {
            for reason in pending_reasons(t, &built, [&line, "app::inner::work", "wrok"]) {
                let reason = reason.expect("the program's own code has no line information");
                assert!(reason.contains(&built.fixture.path().display().to_string()), "{reason}");
                assert!(reason.contains("object files that hold it are gone"), "{reason}");
                assert!(reason.contains("split-debuginfo = \"off\""), "{reason}");
                assert!(reason.contains("Rebuild with split-debuginfo = \"packed\""), "{reason}");
                assert!(!reason.contains("debug = 2"), "that setting would not help: {reason}");
            }
        }
    });
}

/// Issue #1402: a dSYM made after the object files were deleted lacks the program's own code,
/// as one of a Cranelift build does. Nothing tells the two apart, so the reason names the
/// setting for each and blames neither. Homebrew's Rust has no line tables of its own, so
/// that dSYM is empty and the reason is the one without it.
#[test]
fn pending_reason_after_a_late_dsym_does_not_blame_cranelift()
{
    run_cli(|t| {
        // Without its dependency's debug information too, as for a program without one.
        let config = ["profile.dev.split-debuginfo=\"off\"", "profile.dev.package.dep.debug=0"];
        let built = CargoProgram::build(t, &[], &config);
        let output = std::process::Command::new("dsymutil")
            .arg(built.fixture.path())
            .output()
            .expect("run dsymutil");
        assert!(output.status.success(), "{output:?}");
        let line = format!("main.rs:{}", CargoProgram::line_in_work());
        for reason in pending_reasons(t, &built, [&line, "app::inner::work", "wrok"]) {
            let reason = reason.expect("the program's own code has no line information");
            assert!(reason.contains("split-debuginfo = \"packed\" or \"unpacked\""), "{reason}");
            assert!(!reason.contains("debug = 2"), "that setting would not help: {reason}");
            if reason.contains("cranelift") {
                assert!(
                    reason.contains("If that was linked after the object files were deleted"),
                    "{reason}"
                );
                assert!(
                    reason.contains("If the Cargo profile has `codegen-backend = \"cranelift\"`"),
                    "{reason}"
                );
            } else {
                assert!(reason.contains("object files that hold it are gone"), "{reason}");
            }
        }
    });
}

/// Issue #1402: a default `cargo build --release` has no debug information of its own. The
/// pending reason names the setting that adds it, also when the toolchain's crates have
/// line tables, as rustup's do and Homebrew's do not.
#[test]
fn pending_reason_names_the_debug_setting_of_a_release_build()
{
    run_cli(|t| {
        let built = CargoProgram::build(t, &["--release"], &[]);
        let line = format!("main.rs:{}", CargoProgram::line_in_work());
        for reason in pending_reasons(t, &built, [&line, "app::inner::work", "main"]) {
            let reason = reason.expect("the program's own code has no line information");
            assert!(reason.contains(&built.fixture.path().display().to_string()), "{reason}");
            assert!(reason.contains("`debug = 2`"), "{reason}");
            assert!(reason.contains("[profile.release]"), "{reason}");
            assert!(!reason.contains("split-debuginfo"), "that setting would not help: {reason}");
        }
    });
}

/// Issue #1402: a program with debug information keeps the plain pending reason for a
/// misspelled name, and for a dependency built without debug information, which nothing in
/// the program records. The object files of a `packed` build are gone too, but it has a dSYM.
#[test]
fn a_build_with_debug_info_keeps_the_plain_pending_reason()
{
    run_cli(|t| {
        for config in [
            &["profile.dev.package.dep.debug=0"][..],
            &["profile.dev.split-debuginfo=\"packed\""],
        ] {
            let built = CargoProgram::build(t, &[], config);
            let line = format!("main.rs:{}", CargoProgram::line_in_work());
            let without_info = if config[0].contains("dep") { "dep::double" } else { "wrok" };
            let [own, file, function] = pending_reasons(t, &built, [&line, "mian.rs:1", without_info]);
            assert_eq!(own, None, "{config:?}");
            let hint = "in the loaded images; it may resolve when a library loads";
            assert_eq!(
                file,
                Some(format!("no source file matching `mian.rs` has line information {hint}")),
                "{config:?}"
            );
            assert_eq!(
                function,
                Some(format!("no function matching `{without_info}` {hint}")),
                "{config:?}"
            );
        }
    });
}

/// What a program with line tables only is debugged with.
const LINE_TABLES_COMMANDS: &[&str] = &["break app::inner::work", "break app::nowhere", "continue", "bt", "finish"];

/// What [`LINE_TABLES_COMMANDS`] print of the breakpoint, the pending one, both stops and the backtrace.
const LINE_TABLES_PRINTED: &[&str] = &[
    ": app::inner::work at ",
    "no function matching `app::nowhere`",
    "\n  app::inner::work at ",
    " in app::inner::work at ",
    " in app::main at ",
    "\n  app::main at ",
];

/// Issue #1400: what `ferros` prints for a program with line tables only.
#[test]
fn line_tables_only_names_reach_the_command_line()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let built = LineTables::build(t, "line-tables-only", &[]);
        let output = transcript::launch_batch(&t.tag(), &built.fixture, &[], LINE_TABLES_COMMANDS).stdout;
        for expected in LINE_TABLES_PRINTED {
            assert!(output.contains(expected), "no {expected:?}: {output}");
        }
    });
}
