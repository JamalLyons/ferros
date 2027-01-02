//! Every other response and event payload.

use ferros_core::{ErrorCatchMode, ErrorCatchStatus, ErrorRecording as Engine, OwnCode};

use super::golden;
use super::objects::{SAMPLE_FRAME_JSON, VARIABLE_JSON, frame, variable};
use crate::breakpoint::{Breakpoint, BreakpointLocation};
use crate::hex::HexAddress;
use crate::notice::NoticeCode;
use crate::payloads::{
    Backtrace, BreakpointDeleted, BreakpointEvent, BreakpointEventReason, BreakpointToggled, BreakpointsList, BuildIdInfo,
    Catch, Continued, ErrorCatch, ErrorChains, ErrorRecording, ExitReason, Exited, FrameSelected, Globals, Help, HelpEntry,
    HiddenFrames, Image, ImageRole, ImagesList, Locals, Memory, Ownership, Print, Quit, QuitAction, RegisterSet,
    RegisterValue, Started, State, StaticEntry, Status, ThreadEntry, ThreadSelected, ThreadStop, ThreadsList,
    ValueChildrenPage,
};
use crate::stop::{Stop, StopReason};

pub(super) fn pending_breakpoint() -> Breakpoint
{
    Breakpoint {
        id: 1,
        location: BreakpointLocation::Line {
            file: "src/main.rs".into(),
            line: 4,
        },
        enabled: true,
        hit_count: 0,
        hit_condition: None,
        condition: None,
        log_message: None,
        collect: false,
        collect_where: None,
        pending: Some("no process".into()),
        sites: Vec::new(),
        hardware: false,
    }
}

pub(super) const PENDING_JSON: &str = r#"{"id":1,"location":{"kind":"line","file":"src/main.rs","line":4},"enabled":true,"hit_count":0,"pending":"no process","sites":[]}"#;

#[test]
fn started()
{
    golden(
        &Started {
            pid: 4242,
            pending_breakpoints: vec![pending_breakpoint()],
            notices: Vec::new(),
        },
        &format!(r#"{{"pid":4242,"pending_breakpoints":[{PENDING_JSON}]}}"#),
    );
}

#[test]
fn continued()
{
    golden(&Continued::all(), r#"{"all_threads":true,"thread_id":null}"#);
    golden(
        &Continued::thread(ferros_core::ThreadId::new(9)),
        r#"{"all_threads":false,"thread_id":9}"#,
    );
}

#[test]
fn exited()
{
    golden(
        &Exited {
            signal_name: None,
            reason: ExitReason::Exited,
            exit_code: Some(0),
            signal: None,
            detail: None,
        },
        r#"{"reason":"exited","exit_code":0,"signal":null}"#,
    );
    golden(
        &Exited {
            signal_name: None,
            reason: ExitReason::Killed,
            exit_code: None,
            signal: Some(9),
            detail: None,
        },
        r#"{"reason":"killed","exit_code":null,"signal":9}"#,
    );
    golden(
        &Exited {
            signal_name: None,
            reason: ExitReason::Killed,
            exit_code: None,
            signal: Some(5),
            detail: Some("why".into()),
        },
        r#"{"reason":"killed","exit_code":null,"signal":5,"detail":"why"}"#,
    );
}

#[test]
fn breakpoint_event()
{
    golden(
        &BreakpointEvent {
            reason: BreakpointEventReason::Changed,
            breakpoint: pending_breakpoint(),
        },
        &format!(r#"{{"reason":"changed","breakpoint":{PENDING_JSON}}}"#),
    );
    golden(&BreakpointEventReason::New, r#""new""#);
    golden(&BreakpointEventReason::Removed, r#""removed""#);
}

#[test]
fn status()
{
    golden(
        &Status {
            state: State::Stopped,
            pid: Some(4242),
            ownership: Some(Ownership::Attached),
            selected_thread: Some(259),
            at_entry: false,
            last_stop: Some(Stop {
                thread_id: Some(259),
                ..Stop::new(StopReason::SingleStep)
            }),
        },
        r#"{"state":"stopped","pid":4242,"ownership":"attached","selected_thread":259,"at_entry":false,"last_stop":{"reason":"single_step","terminal":false,"thread_id":259,"pc":null,"breakpoint_id":null,"signal":null,"suppressed":null,"fault_kind":null,"exit_code":null,"detail":null,"location":null,"source_line":null}}"#,
    );
    golden(
        &Status {
            state: State::NotStarted,
            pid: None,
            ownership: None,
            selected_thread: None,
            at_entry: false,
            last_stop: None,
        },
        r#"{"state":"not_started","pid":null,"ownership":null,"selected_thread":null,"at_entry":false,"last_stop":null}"#,
    );
    golden(&Ownership::Launched, r#""launched""#);
    golden(&State::Running, r#""running""#);
    golden(&State::Exited, r#""exited""#);
}

#[test]
fn quit()
{
    golden(
        &Quit {
            action: QuitAction::Killed,
            pid: Some(1),
        },
        r#"{"action":"killed","pid":1}"#,
    );
    golden(
        &Quit {
            action: QuitAction::None,
            pid: None,
        },
        r#"{"action":"none","pid":null}"#,
    );
    golden(&QuitAction::Detached, r#""detached""#);
    golden(&QuitAction::DetachedSuspended, r#""detached_suspended""#);
}

#[test]
fn breakpoint_edits()
{
    golden(&BreakpointDeleted { id: 3 }, r#"{"id":3}"#);
    golden(&BreakpointToggled { id: 3, enabled: false }, r#"{"id":3,"enabled":false}"#);
    golden(
        &BreakpointsList {
            breakpoints: vec![pending_breakpoint()],
        },
        &format!(r#"{{"breakpoints":[{PENDING_JSON}]}}"#),
    );
}

#[test]
fn registers()
{
    golden(
        &RegisterSet {
            thread_id: 259,
            architecture: "arm64".into(),
            pc: HexAddress(0x1000),
            sp: HexAddress(0x2000),
            fp: HexAddress(0x2010),
            lr: Some(HexAddress(0x1100)),
            status_name: "cpsr".into(),
            status: HexAddress(0x6000_0000),
            general: vec![RegisterValue {
                name: "x0".into(),
                value: HexAddress(0),
            }],
        },
        r#"{"thread_id":259,"architecture":"arm64","pc":"0x1000","sp":"0x2000","fp":"0x2010","lr":"0x1100","status_name":"cpsr","status":"0x60000000","general":[{"name":"x0","value":"0x0"}]}"#,
    );
}

#[test]
fn memory()
{
    golden(
        &Memory {
            address: HexAddress(0x1000),
            length: 3,
            hex: "00ff10".into(),
        },
        r#"{"address":"0x1000","length":3,"hex":"00ff10"}"#,
    );
}

#[test]
fn threads()
{
    golden(
        &ThreadsList {
            selected_thread: Some(5),
            threads: vec![
                ThreadEntry {
                    index: 0,
                    thread_id: 5,
                    selected: true,
                    name: None,
                    stop_reason: None,
                },
                ThreadEntry {
                    index: 1,
                    thread_id: 6,
                    selected: false,
                    name: Some("worker".into()),
                    stop_reason: Some(ThreadStop {
                        signal_name: None,
                        reason: StopReason::Breakpoint,
                        pc: Some(HexAddress(0x1000)),
                        breakpoint_id: Some(1),
                        signal: None,
                        queued: true,
                    }),
                },
            ],
        },
        r#"{"selected_thread":5,"threads":[{"index":0,"thread_id":5,"selected":true},{"index":1,"thread_id":6,"selected":false,"name":"worker","stop_reason":{"reason":"breakpoint","pc":"0x1000","breakpoint_id":1,"queued":true}}]}"#,
    );
    golden(
        &ThreadSelected {
            index: Some(1),
            thread_id: Some(6),
        },
        r#"{"index":1,"thread_id":6}"#,
    );
}

#[test]
fn frames()
{
    golden(
        &Backtrace {
            thread_id: 259,
            frames: vec![frame()],
            stop: None,
            hidden: None,
        },
        &format!(r#"{{"thread_id":259,"frames":[{SAMPLE_FRAME_JSON}]}}"#),
    );
    golden(
        &Backtrace {
            thread_id: 259,
            frames: vec![frame()],
            stop: Some(3),
            hidden: None,
        },
        &format!(r#"{{"thread_id":259,"frames":[{SAMPLE_FRAME_JSON}],"stop":3}}"#),
    );
    golden(
        &Backtrace {
            thread_id: 259,
            frames: vec![frame()],
            stop: Some(3),
            hidden: Some(HiddenFrames {
                std: 6,
                unknown: 1,
                ..HiddenFrames::default()
            }),
        },
        &format!(r#"{{"thread_id":259,"frames":[{SAMPLE_FRAME_JSON}],"stop":3,"hidden":{{"std":6,"unknown":1}}}}"#),
    );
    golden(&HiddenFrames::default(), "{}");
    golden(
        &FrameSelected { frame: frame() },
        &format!(r#"{{"frame":{SAMPLE_FRAME_JSON}}}"#),
    );
}

#[test]
fn images()
{
    golden(
        &ImagesList {
            images: vec![
                Image {
                    path: "/bin/demo".into(),
                    load_address: HexAddress(0x1_0000_0000),
                    role: ImageRole::MainExecutable,
                    build_id: BuildIdInfo::Known {
                        value: "00112233445566778899aabbccddeeff".into(),
                    },
                },
                Image {
                    path: "/lib/a".into(),
                    load_address: HexAddress(0x2000),
                    role: ImageRole::Library,
                    build_id: BuildIdInfo::Unknown,
                },
            ],
        },
        r#"{"images":[{"path":"/bin/demo","load_address":"0x100000000","role":"main_executable","build_id":{"kind":"known","value":"00112233445566778899aabbccddeeff"}},{"path":"/lib/a","load_address":"0x2000","role":"library","build_id":{"kind":"unknown"}}]}"#,
    );
    golden(&BuildIdInfo::Absent, r#"{"kind":"absent"}"#);
}

#[test]
fn help()
{
    golden(
        &Help {
            commands: vec![HelpEntry {
                name: "break".into(),
                aliases: vec!["b".into()],
                summary: "set a breakpoint".into(),
                help: None,
            }],
        },
        r#"{"commands":[{"name":"break","aliases":["b"],"summary":"set a breakpoint","help":null}]}"#,
    );
}

#[test]
fn values()
{
    golden(
        &Locals {
            frame_index: 0,
            variables: vec![variable()],
            stop: None,
            notices: Vec::new(),
        },
        &format!(r#"{{"frame_index":0,"variables":[{VARIABLE_JSON}]}}"#),
    );
    golden(
        &Locals {
            frame_index: 0,
            variables: vec![variable()],
            stop: Some(2),
            notices: Vec::new(),
        },
        &format!(r#"{{"frame_index":0,"variables":[{VARIABLE_JSON}],"stop":2}}"#),
    );
    golden(
        &Print {
            path: "items[0]".into(),
            is_static: false,
            static_name: None,
            variable: variable(),
            stop: None,
        },
        &format!(r#"{{"path":"items[0]","is_static":false,"static_name":null,"variable":{VARIABLE_JSON}}}"#),
    );
    golden(
        &Print {
            path: "items[0]".into(),
            is_static: false,
            static_name: None,
            variable: variable(),
            stop: Some(2),
        },
        &format!(r#"{{"path":"items[0]","is_static":false,"static_name":null,"variable":{VARIABLE_JSON},"stop":2}}"#),
    );
    golden(
        &Globals {
            filter: Some("COUNT".into()),
            statics: vec![StaticEntry {
                file_address: HexAddress(0x1_0000_8000),
                address: None,
                variable: variable(),
            }],
        },
        &format!(
            r#"{{"filter":"COUNT","statics":[{{"file_address":"0x100008000","address":null,"variable":{VARIABLE_JSON}}}]}}"#
        ),
    );
    golden(
        &ValueChildrenPage {
            handle: 4,
            start: 0,
            total: Some(3),
            children: vec![variable()],
            stop: None,
        },
        &format!(r#"{{"handle":4,"start":0,"total":3,"children":[{VARIABLE_JSON}]}}"#),
    );
    golden(
        &ValueChildrenPage {
            handle: 4,
            start: 0,
            total: Some(3),
            children: vec![variable()],
            stop: Some(2),
        },
        &format!(r#"{{"handle":4,"start":0,"total":3,"children":[{VARIABLE_JSON}],"stop":2}}"#),
    );
}

/// The answer of a ferros from before `catch err`, and what an older reader finds in a new one.
#[test]
fn catch_settings_are_additive()
{
    let old: Catch = serde_json::from_str(r#"{"panic":true}"#).unwrap();
    assert_eq!((old.panic, &old.err, old.notices.len()), (true, &None, 0));
    golden(&old, r#"{"panic":true}"#);
    for (mode, err, json) in [
        (ErrorCatchMode::Off, ErrorCatch::Off, r#"{"panic":false,"err":"off"}"#),
        (ErrorCatchMode::Stop, ErrorCatch::On, r#"{"panic":false,"err":"on"}"#),
        (
            ErrorCatchMode::Record,
            ErrorCatch::Record,
            r#"{"panic":false,"err":"record"}"#,
        ),
    ] {
        assert_eq!(ErrorCatch::from(mode), err);
        let settings = Catch {
            panic: false,
            err: Some(err),
            discarded_chains: None,
            notices: Vec::new(),
        };
        golden(&settings, json);
    }
    golden_from::<Catch>(r#"{"panic":false,"err":"record","discarded_chains":2}"#);
}

#[test]
fn error_chains()
{
    let list: ErrorChains = golden_from(
        r#"{"recording":"ended","total":9,"chains":[{"number":9,"thread_id":5,"error_chain":[{"error":"Low(1)","frames":[{"omitted_before":2,"function":"app::read","at":"src/main.rs:4"}]}],"omitted_locals":3}],"notices":[{"code":"error_capture_capped","message":"m"}]}"#,
    );
    assert_eq!(list.recording, ErrorRecording::Ended);
    golden_from::<ErrorChains>(r#"{"recording":"never","total":0,"chains":[],"empty_reason":"r"}"#);
}

fn golden_from<T: serde::Serialize + serde::de::DeserializeOwned>(json: &str) -> T
{
    let value: T = serde_json::from_str(json).unwrap();
    assert_eq!(serde_json::to_string(&value).unwrap(), json);
    value
}

/// An empty list never reads as "there was no error".
#[test]
fn an_empty_list_of_error_chains_says_what_became_of_the_recording()
{
    let list = |recording, mode, truncated| {
        let mut status = ErrorCatchStatus::default();
        (status.recording, status.mode, status.truncated) = (recording, mode, truncated);
        status.own_code = Some(OwnCode::Optimized);
        let list = ErrorChains::new(&status, &[], 5, &crate::agent::AgentViewOptions::default());
        assert_eq!((list.total, list.chains.len()), (0, 0));
        let codes: Vec<_> = list.notices.into_iter().map(|notice| notice.code).collect();
        (list.recording, list.empty_reason.expect("a reason"), codes)
    };
    let (off, on, record) = (ErrorCatchMode::Off, ErrorCatchMode::Stop, ErrorCatchMode::Record);
    let mut reasons = Vec::new();
    for (engine, mode, expected) in [
        (Engine::Never, off, ErrorRecording::Never),
        (Engine::Never, on, ErrorRecording::Never),
        (Engine::NotRun, record, ErrorRecording::NotRun),
        (Engine::NotRun, off, ErrorRecording::Off),
        (Engine::Ran, record, ErrorRecording::On),
        (Engine::Ran, on, ErrorRecording::Off),
    ] {
        let (recording, reason, codes) = list(engine, mode, false);
        assert_eq!(recording, expected, "{engine:?} {mode:?}");
        let warns = codes == [NoticeCode::ErrorChainUncertain];
        assert_eq!(warns, engine == Engine::Ran, "{engine:?} {mode:?}");
        reasons.push(reason);
    }
    let (recording, reason, _) = list(Engine::Ran, record, true);
    assert_eq!(recording, ErrorRecording::Ended);
    assert!(reason.contains("ended before"), "{reason}");
    assert_eq!(reasons[0], reasons[1]);
    reasons.push(reason);
    reasons.sort();
    reasons.dedup();
    assert_eq!(reasons.len(), 6);
}
