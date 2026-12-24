//! Pending breakpoints resolving when a shared library is loaded after launch via
//! `dlopen` (issue #599).
//!
//! Uses the `dlopen_lib` fixture (`fixtures/dlopen_lib/main.rs` + `lib.rs`): `main.rs`
//! does not link `libdlopen_lib.dylib` and loads it at runtime via `dlopen`, then calls
//! `dlopen_lib_entry` -> `dlopen_lib::loaded_fn`.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::backend::LaunchSpec;
use ferros_core::{BreakpointLocation, DebuggerError, Session, StopEvent};
use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LIBRARY_FILE: &str = "libdlopen_lib.dylib";

fn marker(file: &str, name: &str) -> u32
{
    fixture!("dlopen_lib").marker_line_in(&format!("dlopen_lib/{file}"), name)
}

fn launch_spec(fixture: &ferros_tests::Fixture, tag: &str) -> LaunchSpec
{
    LaunchSpec::new(fixture.path()).arg(tag)
}

/// Wait for the next stop event, collecting any `breakpoint_changes` delivered early
/// while the program kept running.
fn wait_for_stop(session: &mut ferros_core::Session) -> (StopEvent, Vec<ferros_core::LogicalBreakpoint>)
{
    let deadline = std::time::Instant::now() + STOP_TIMEOUT;
    let mut changes = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for stop");
        let stop = session.wait(Some(remaining)).expect("wait");
        changes.extend(session.take_breakpoint_changes());
        if let Some(stop) = stop {
            return (stop, changes);
        }
    }
}

/// A function breakpoint set before launch on a function in a `dlopen`'d library stays
/// pending at launch, resolves automatically when `dlopen` loads the library, queues a
/// breakpoint-changed record, and stops when the function is called.
#[test]
fn pending_function_breakpoint_resolves_and_stops_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut session = ferros_macos::new_session().expect("session");

        let id = session
            .set_breakpoint(BreakpointLocation::Function("dlopen_lib::loaded_fn".into()))
            .expect("set pending function breakpoint before launch");
        assert!(session.breakpoints()[0].pending.is_some());
        assert_eq!(session.breakpoints()[0].sites.len(), 0);

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");
        assert!(
            session.breakpoints()[0].pending.is_some(),
            "library is not loaded yet at launch stop"
        );

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");

        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);
        assert!(changes[0].pending.is_none(), "{changes:#?}");
        assert!(!changes[0].sites.is_empty(), "{changes:#?}");

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.function.as_deref(), Some("dlopen_lib::loaded_fn"));
        assert_eq!(hit.site.position.line, Some(in_loaded));
        let (owner, _) = session
            .file_address(hit.site.address)
            .expect("file_address")
            .expect("site in an image");
        assert!(owner.ends_with(LIBRARY_FILE), "site in {}", owner.display());

        session.delete_breakpoint(id).expect("delete breakpoint");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// A `file:line` breakpoint set before launch in a `dlopen`'d library's source file
/// resolves automatically when the library loads and stops at that line.
#[test]
fn pending_line_breakpoint_resolves_and_stops_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut session = ferros_macos::new_session().expect("session");

        let id = session
            .set_breakpoint(BreakpointLocation::Line {
                file: "dlopen_lib/lib.rs".into(),
                line: in_loaded,
            })
            .expect("set pending line breakpoint before launch");
        assert!(session.breakpoints()[0].pending.is_some());

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");
        assert!(session.breakpoints()[0].pending.is_some());

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(in_loaded));
        assert!(
            hit.site
                .position
                .file
                .as_deref()
                .is_some_and(|file| file.ends_with("fixtures/dlopen_lib/lib.rs")),
            "{hit:?}"
        );

        session.delete_breakpoint(id).expect("delete breakpoint");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// `Controller` publishes `ControllerEvent::BreakpointChanged` when a pending breakpoint
/// resolves on `dlopen`, before the `ControllerEvent::Stopped` event when it is hit.
#[test]
fn controller_publishes_breakpoint_changed_event_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let session = ferros_macos::new_session().expect("session");
        let controller = Controller::spawn(session, ControllerOptions::default()).expect("spawn");

        let pending = controller
            .set_breakpoint(BreakpointLocation::Function("dlopen_lib::loaded_fn".into()))
            .expect("set pending breakpoint");
        assert!(pending.pending.is_some());

        controller
            .start(Target::Launch(launch_spec(&fixture, tag.as_str())))
            .expect("start");
        controller.resume(ResumeMode::Continue).expect("resume");

        let mut resolved_event = None;
        let mut stopped_event = None;
        for _ in 0..16 {
            let Some(event) = controller.next_event(Some(STOP_TIMEOUT)).expect("next_event") else {
                break;
            };
            match event {
                ControllerEvent::BreakpointChanged(bp) => {
                    assert!(stopped_event.is_none(), "BreakpointChanged must precede Stopped");
                    resolved_event = Some(bp);
                }
                ControllerEvent::Stopped(stop) => {
                    stopped_event = Some(stop);
                    break;
                }
                ControllerEvent::Continued { .. } => {}
                other => panic!("unexpected controller event: {other:?}"),
            }
        }

        let bp = resolved_event.expect("expected ControllerEvent::BreakpointChanged");
        assert_eq!(bp.id, pending.id);
        assert!(bp.pending.is_none(), "{bp:?}");
        assert!(!bp.sites.is_empty(), "{bp:?}");
        assert!(
            matches!(stopped_event, Some(StopEvent::Breakpoint { .. })),
            "{stopped_event:?}"
        );

        controller.delete_breakpoint(pending.id).expect("delete");
        controller.resume(ResumeMode::Continue).expect("resume to exit");
        loop {
            match controller.next_event(Some(STOP_TIMEOUT)).expect("next_event") {
                Some(ControllerEvent::Exited(StopEvent::Exited { code: 0 })) => break,
                Some(ControllerEvent::Continued { .. }) => {}
                other => panic!("expected clean exit, got {other:?}"),
            }
        }
    });
}

/// DAP receives a `breakpoint` event with `reason: "changed"` and `verified: true` when a
/// pre-launch function breakpoint resolves on `dlopen`, then stops at it with its DAP id.
#[test]
fn dap_receives_verified_breakpoint_event_on_dlopen()
{
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut dap = DapClient::start();

        let init = dap.request("initialize", json!({"adapterID": "ferros"}));
        assert_eq!(init["success"], true, "{init}");

        let response = dap.request(
            "setFunctionBreakpoints",
            json!({"breakpoints": [{"name": "dlopen_lib::loaded_fn"}]}),
        );
        assert_eq!(response["success"], true, "{response}");
        let bps = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0]["verified"], false, "{bps:?}");
        let id = bps[0]["id"].as_i64().expect("dap breakpoint id");

        let launch = dap.request("launch", json!({"program": fixture.path(), "args": [tag.as_str()]}));
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        // Wait for a `breakpoint` event with `verified == true` (skipping any earlier
        // `verified == false` reason update at launch).
        let verified_event = loop {
            let event = dap.wait_event("breakpoint");
            assert_eq!(event["body"]["reason"], "changed", "{event}");
            assert_eq!(event["body"]["breakpoint"]["id"], id, "{event}");
            if event["body"]["breakpoint"]["verified"] == true {
                break event;
            }
        };
        assert_eq!(verified_event["body"]["breakpoint"]["line"], in_loaded, "{verified_event}");

        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
        assert_eq!(stopped["hitBreakpointIds"], json!([id]), "{stopped}");
        let thread_id = stopped["threadId"].as_i64().expect("threadId");

        assert_eq!(
            dap.request("setFunctionBreakpoints", json!({"breakpoints": []}))["success"],
            true
        );
        assert_eq!(dap.request("continue", json!({"threadId": thread_id}))["success"], true);
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// A function breakpoint set before launch on a statically linked shared library
/// (`shared_lib`) also resolves automatically at startup without needing an explicit
/// breakpoint in `main`.
#[test]
fn pending_function_breakpoint_resolves_for_linked_shared_library()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("shared_lib");
        let mut session = ferros_macos::new_session().expect("session");

        let id = session
            .set_breakpoint(BreakpointLocation::Function("shared_lib::exported_fn".into()))
            .expect("set pending breakpoint before launch");
        assert!(session.breakpoints()[0].pending.is_some());

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");
        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.function.as_deref(), Some("shared_lib::exported_fn"));

        session.delete_breakpoint(id).expect("delete");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// Without pending breakpoints, no image-load notifier trap is armed at launch, so
/// programs pay no extra stops.
#[test]
fn no_notifier_trap_is_armed_without_pending_breakpoints()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("hello");
        let mut session = ferros_macos::new_session().expect("session");
        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");
        assert!(
            session.address_traps().is_empty(),
            "no internal trap should be armed without pending breakpoints: {:?}",
            session.address_traps()
        );
        session.resume().expect("resume");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// Issue #706: a `file:line` breakpoint set AFTER launch (at entry stop, before linked
/// libraries are loaded) on a file no loaded image has yet stays pending, arms the
/// image-load hook, resolves when the linked shared library loads, and stops there.
#[test]
fn post_launch_line_breakpoint_stays_pending_and_resolves_for_linked_shared_library()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("shared_lib");
        let in_exported = fixture.marker_line_in("shared_lib/lib.rs", "in_exported");
        let mut session = ferros_macos::new_session().expect("session");

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");

        let id = session
            .set_breakpoint(BreakpointLocation::Line {
                file: "shared_lib/lib.rs".into(),
                line: in_exported,
            })
            .expect("unknown-file line breakpoint after launch stays pending");
        let bp = &session.breakpoints()[0];
        assert_eq!(bp.id, id);
        assert!(bp.pending.is_some(), "should stay pending until library loads: {bp:?}");
        assert!(bp.sites.is_empty(), "{bp:?}");

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);
        assert!(changes[0].pending.is_none(), "{changes:#?}");

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(in_exported));
        assert_eq!(hit.site.position.function.as_deref(), Some("shared_lib::exported_fn"));

        session.delete_breakpoint(id).expect("delete");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// Issue #706: a `file:line` breakpoint set AFTER launch on a `dlopen`'d library's source
/// file stays pending and resolves when `dlopen` loads the library.
#[test]
fn post_launch_line_breakpoint_stays_pending_and_resolves_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut session = ferros_macos::new_session().expect("session");

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");

        let id = session
            .set_breakpoint(BreakpointLocation::Line {
                file: "dlopen_lib/lib.rs".into(),
                line: in_loaded,
            })
            .expect("unknown-file line breakpoint after launch stays pending");
        assert!(session.breakpoints()[0].pending.is_some());

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);
        assert!(changes[0].pending.is_none(), "{changes:#?}");

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(in_loaded));
        assert_eq!(hit.site.position.function.as_deref(), Some("dlopen_lib::loaded_fn"));

        session.delete_breakpoint(id).expect("delete");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// Issue #706: DAP `setBreakpoints` after `launch` on a not-yet-loaded library's source
/// file returns `verified: false`, emits a `breakpoint` event with `verified: true` when
/// `dlopen` loads the library, and stops at that line.
#[test]
fn dap_post_launch_line_breakpoint_verifies_and_stops_on_dlopen()
{
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let lib_path = fixture.source_path().with_file_name("lib.rs");
        let mut dap = DapClient::start();

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        assert_eq!(
            dap.request("launch", json!({"program": fixture.path(), "args": [tag.as_str()]}))["success"],
            true
        );

        let response = dap.request(
            "setBreakpoints",
            json!({
                "source": {"path": lib_path},
                "breakpoints": [{"line": in_loaded}],
            }),
        );
        assert_eq!(response["success"], true, "{response}");
        let bps = response["body"]["breakpoints"].as_array().expect("breakpoints");
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0]["verified"], false, "{bps:?}");
        let id = bps[0]["id"].as_i64().expect("dap breakpoint id");

        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);

        let verified_event = loop {
            let event = dap.wait_event("breakpoint");
            assert_eq!(event["body"]["reason"], "changed", "{event}");
            assert_eq!(event["body"]["breakpoint"]["id"], id, "{event}");
            if event["body"]["breakpoint"]["verified"] == true {
                break event;
            }
        };
        assert_eq!(verified_event["body"]["breakpoint"]["line"], in_loaded, "{verified_event}");

        let stopped = dap.wait_event("stopped")["body"].clone();
        assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
        assert_eq!(stopped["hitBreakpointIds"], json!([id]), "{stopped}");
        let thread_id = stopped["threadId"].as_i64().expect("threadId");

        assert_eq!(
            dap.request("setBreakpoints", json!({"source": {"path": lib_path}, "breakpoints": []}),)["success"],
            true
        );
        assert_eq!(dap.request("continue", json!({"threadId": thread_id}))["success"], true);
        let exited = dap.wait_event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}

/// Issue #774: a function breakpoint set AFTER launch (at the entry stop) on a function in
/// a `dlopen`'d library stays pending with a reason that says it may resolve on load, arms
/// the image-load hook, resolves when `dlopen` loads the library, and stops there.
#[test]
fn post_launch_function_breakpoint_stays_pending_and_resolves_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut session = ferros_macos::new_session().expect("session");

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");

        let id = session
            .set_breakpoint(BreakpointLocation::Function("dlopen_lib::loaded_fn".into()))
            .expect("unknown function after launch stays pending");
        let bp = &session.breakpoints()[0];
        assert_eq!(bp.id, id);
        let reason = bp.pending.as_deref().expect("pending until the library loads");
        assert!(reason.contains("when a library loads"), "{bp:?}");
        assert!(bp.sites.is_empty(), "{bp:?}");

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);
        assert!(changes[0].pending.is_none(), "{changes:#?}");

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.function.as_deref(), Some("dlopen_lib::loaded_fn"));
        assert_eq!(hit.site.position.line, Some(in_loaded));
        let (owner, _) = session
            .file_address(hit.site.address)
            .expect("file_address")
            .expect("site in an image");
        assert!(owner.ends_with(LIBRARY_FILE), "site in {}", owner.display());

        session.delete_breakpoint(id).expect("delete");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// Issue #774: a function breakpoint set at the entry stop on a linked shared library that
/// dyld has not mapped yet stays pending and resolves when the library loads.
#[test]
fn post_launch_function_breakpoint_stays_pending_and_resolves_for_linked_shared_library()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("shared_lib");
        let mut session = ferros_macos::new_session().expect("session");

        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");

        let id = session
            .set_breakpoint(BreakpointLocation::Function("shared_lib::exported_fn".into()))
            .expect("unknown function after launch stays pending");
        assert!(session.breakpoints()[0].pending.is_some(), "{:?}", session.breakpoints());

        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "expected one breakpoint change: {changes:#?}");
        assert_eq!(changes[0].id, id);

        let hit = session.breakpoint_hit().expect("logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.function.as_deref(), Some("shared_lib::exported_fn"));

        session.delete_breakpoint(id).expect("delete");
        session.resume().expect("resume to exit");
        let exit = session.wait(Some(STOP_TIMEOUT)).expect("wait").expect("exit");
        assert!(matches!(exit, StopEvent::Exited { code: 0 }), "got {exit:?}");
    });
}

/// The images with source debug information (the TUI Images pane's `dbg` marker): at launch
/// the main executable and not the library, which is not loaded yet; once `dlopen` has
/// loaded it, the library too. A system library is never listed.
#[test]
fn images_with_debug_info_lists_a_dlopened_library_once_it_loads()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let in_loaded = marker("lib.rs", "in_loaded");
        let mut session = ferros_macos::new_session().expect("session");
        session.launch(&launch_spec(&fixture, tag.as_str())).expect("launch");

        let address_of = |images: &[ferros_core::backend::LoadedImage], name: &str| {
            images
                .iter()
                .find(|image| image.path.file_name().is_some_and(|file| file == name))
                .map(|image| image.load_address)
        };
        let images = session.images().expect("images at launch");
        let main = images
            .iter()
            .find(|image| image.role == ferros_core::backend::ImageRole::MainExecutable)
            .expect("main executable")
            .load_address;
        assert!(
            address_of(&images, LIBRARY_FILE).is_none(),
            "the library is not loaded at launch"
        );
        let with_debug_info = session.images_with_debug_info().expect("debug info at launch");
        assert_eq!(with_debug_info, [main], "only the main executable at launch");

        session
            .set_breakpoint(BreakpointLocation::Line {
                file: "dlopen_lib/lib.rs".into(),
                line: in_loaded,
            })
            .expect("pending line breakpoint");
        session.resume().expect("resume");
        let (stop, _) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");

        let images = session.images().expect("images after dlopen");
        let library = address_of(&images, LIBRARY_FILE).expect("the library is loaded");
        let system = address_of(&images, "libSystem.B.dylib").expect("libSystem is loaded");
        let with_debug_info = session.images_with_debug_info().expect("debug info after dlopen");
        assert!(with_debug_info.contains(&main), "{with_debug_info:?}");
        assert!(with_debug_info.contains(&library), "{with_debug_info:?}");
        assert!(!with_debug_info.contains(&system), "{with_debug_info:?}");

        session.kill().expect("kill");
    });
}

/// `dlopen_lib` without debug info in the program itself; the library it loads keeps its
/// own (issue #1390).
fn stripped_host() -> StrippedFixture
{
    StrippedFixture::new(&fixture!("dlopen_lib"), Path::new(env!("CARGO_TARGET_TMPDIR")))
}

/// The library's `in_loaded` line.
fn library_line() -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: "dlopen_lib/lib.rs".into(),
        line: marker("lib.rs", "in_loaded"),
    }
}

/// The library's function holding `in_loaded`.
fn library_function() -> BreakpointLocation
{
    BreakpointLocation::Function("dlopen_lib::loaded_fn".into())
}

/// Every breakpoint of `session` is pending, and says that `host` has no debug info, how to
/// get it, and that a library may still have the location.
fn assert_pending_for_host(session: &Session, host: &StrippedFixture)
{
    let missing = format!("No debug information for {}: ", host.fixture.path().display());
    for breakpoint in session.breakpoints() {
        let reason = breakpoint.pending.as_deref().expect("pending until the library loads");
        assert!(reason.starts_with(&missing), "{breakpoint:?}");
        assert!(reason.contains("Build with debug symbols"), "{breakpoint:?}");
        assert!(reason.contains("when a library loads"), "{breakpoint:?}");
        assert!(breakpoint.sites.is_empty(), "{breakpoint:?}");
    }
}

/// Resume to the library's `in_loaded` line, where every breakpoint resolved and was hit.
fn continue_into_library(session: &mut Session)
{
    session.resume().expect("resume");
    let (stop, changes) = wait_for_stop(session);
    assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
    assert_eq!(changes.len(), session.breakpoints().len(), "{changes:#?}");
    let in_loaded = marker("lib.rs", "in_loaded");
    for breakpoint in session.breakpoints() {
        assert_eq!(breakpoint.pending, None, "{breakpoint:?}");
        assert_eq!(breakpoint.hit_count, 1, "{breakpoint:?}");
        let [site] = breakpoint.sites.as_slice() else {
            panic!("expected one site: {breakpoint:?}");
        };
        assert_eq!(site.position.line, Some(in_loaded), "{site:?}");
        assert_eq!(site.position.function.as_deref(), Some("dlopen_lib::loaded_fn"), "{site:?}");
        assert!(
            site.image.as_deref().is_some_and(|image| image.ends_with(LIBRARY_FILE)),
            "{site:?}"
        );
    }
}

/// Issue #1390: with a program that has no debug info, a line and a function breakpoint in
/// a library it loads later are pending, set at the entry stop or before launch, and both
/// stop there once the library loads.
#[test]
fn breakpoints_under_a_stripped_host_resolve_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let host = stripped_host();
        for before_launch in [false, true] {
            let tag = t.tag();
            let mut session = ferros_macos::new_session().expect("session");
            if !before_launch {
                session.launch(&launch_spec(&host.fixture, tag.as_str())).expect("launch");
            }
            session.set_breakpoint(library_line()).expect("pending line breakpoint");
            session
                .set_breakpoint(library_function())
                .expect("pending function breakpoint");
            if before_launch {
                session.launch(&launch_spec(&host.fixture, tag.as_str())).expect("launch");
            }
            assert_eq!(session.breakpoints().len(), 2);
            assert_pending_for_host(&session, &host);

            continue_into_library(&mut session);

            // With the library loaded, a breakpoint in it is set at once.
            let id = session
                .set_breakpoint(library_line())
                .expect("breakpoint in the loaded library");
            assert_eq!(session.breakpoint(id).expect("listed").pending, None);
            session.kill().expect("kill");
        }
    });
}

/// Issue #1390: a hardware breakpoint resolves the same way as a software one.
#[test]
fn hardware_breakpoint_under_a_stripped_host_resolves_on_dlopen()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let host = stripped_host();
        let mut session = ferros_macos::new_session().expect("session");
        session.launch(&launch_spec(&host.fixture, tag.as_str())).expect("launch");
        session
            .set_hardware_breakpoint(library_line(), None)
            .expect("pending breakpoint");
        assert_pending_for_host(&session, &host);
        continue_into_library(&mut session);
        session.kill().expect("kill");
    });
}

/// Issue #1390: the source files and functions of a program without debug info are its
/// libraries'; while no image has any, the missing debug info is reported.
#[test]
fn listing_under_a_stripped_host_has_the_loaded_library()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let host = stripped_host();
        let mut session = ferros_macos::new_session().expect("session");
        session.launch(&launch_spec(&host.fixture, tag.as_str())).expect("launch");
        let names_host =
            |error: &DebuggerError| matches!(error, DebuggerError::NoDebugInfo { path, .. } if path == host.fixture.path());
        let error = session.source_files(None, 0, 1).expect_err("no image has source files");
        assert!(names_host(&error), "{error}");
        let error = session.functions(None, 0, 1).expect_err("no image has functions");
        assert!(names_host(&error), "{error}");

        session.set_breakpoint(library_function()).expect("pending breakpoint");
        continue_into_library(&mut session);
        let (total, files) = session
            .source_files(Some("dlopen_lib/lib.rs"), 0, 10)
            .expect("the library's files");
        assert_eq!((total, files.len()), (1, 1), "{files:?}");
        let (total, functions) = session.functions(Some("loaded_fn"), 0, 10).expect("the library's functions");
        assert_eq!((total, functions.len()), (1, 1), "{functions:?}");
        session.kill().expect("kill");
    });
}

/// Issue #1390: once the library with the file is loaded and has no code at the line, the
/// pending reason says that, and no longer blames the program's missing debug info.
#[test]
fn a_loaded_library_without_the_line_updates_the_pending_reason()
{
    harness::run(|t: &TestContext| {
        let tag = t.tag();
        let host = stripped_host();
        let mut session = ferros_macos::new_session().expect("session");
        session.launch(&launch_spec(&host.fixture, tag.as_str())).expect("launch");
        let past_the_end = session
            .set_breakpoint(BreakpointLocation::Line {
                file: "dlopen_lib/lib.rs".into(),
                line: 99_999,
            })
            .expect("pending breakpoint");
        assert_pending_for_host(&session, &host);

        session.set_breakpoint(library_line()).expect("pending breakpoint");
        session.resume().expect("resume");
        let (stop, changes) = wait_for_stop(&mut session);
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        assert_eq!(changes.len(), 1, "only the other breakpoint resolved: {changes:#?}");
        let breakpoint = session.breakpoint(past_the_end).expect("listed");
        let reason = breakpoint.pending.as_deref().expect("still pending");
        assert!(reason.contains("no code at or after line 99999"), "{reason}");
        assert!(!reason.contains("No debug information"), "{reason}");
        session.kill().expect("kill");
    });
}
