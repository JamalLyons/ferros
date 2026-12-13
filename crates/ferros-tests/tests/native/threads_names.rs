//! Thread names (#846): `Backend::thread_name` reads the name `std::thread::Builder::name`
//! gave a thread, and the controller, the REPL `threads` text, `--json` and DAP `threads`
//! report it. The main thread is unnamed at the launch stop (the Rust runtime names it
//! `main` only once it runs): it reports none there, and its text line is unchanged.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::{BreakpointLocation, LaunchSpec};
use ferros_protocol::{Message, ResponseData};
use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, transcript};
use serde_json::{Value, json};

const WORKERS: [&str; 2] = ["fixture-worker-1", "fixture-worker-2"];
/// Every name at a worker stop, sorted: the Rust runtime names the main thread `main`.
const NAMED: [&str; 3] = ["fixture-worker-1", "fixture-worker-2", "main"];

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The `threads` rows of REPL text (`<marker> <index> thread <tid>...`).
fn rows(section: &str) -> Vec<&str>
{
    section
        .lines()
        .filter(|line| line.get(2..).is_some_and(|rest| rest.contains(" thread ")))
        .collect()
}

/// `names` are exactly [`NAMED`], each once, and no thread is unnamed.
fn assert_stop_names<'a>(names: impl IntoIterator<Item = Option<&'a str>>, context: &str)
{
    let mut sorted: Vec<&str> = names
        .into_iter()
        .map(|name| name.unwrap_or_else(|| panic!("an unnamed thread at a worker stop: {context}")))
        .collect();
    sorted.sort_unstable();
    assert_eq!(sorted, NAMED, "{context}");
}

/// The controller reports the main thread unnamed at the launch stop, and names both
/// workers (and `main`) at a worker stop.
#[test]
fn controller_names_unnamed_main_then_both_workers()
{
    harness::run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(
                LaunchSpec::new(fixture.path()).arg("0").arg("300").arg(tag.as_str()),
            ))
            .expect("launch");
        let (at_launch, main) = controller.named_threads().expect("threads at launch");
        let main = main.expect("the main thread");
        assert_eq!(at_launch, vec![(main, None)], "only the unnamed main thread at launch");

        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "threads.rs".into(),
                line: fixture.marker_line("worker_body"),
            })
            .expect("breakpoint");
        controller.resume(ResumeMode::Continue).expect("continue");
        loop {
            match controller
                .next_event(Some(Duration::from_secs(10)))
                .expect("controller alive")
            {
                Some(ControllerEvent::Stopped(_)) => break,
                Some(ControllerEvent::Continued { .. }) => {}
                other => panic!("expected a stop, got {other:?}"),
            }
        }

        let (threads, selected) = controller.named_threads().expect("threads at the stop");
        let context = format!("{threads:?}");
        assert_stop_names(threads.iter().map(|(_, name)| name.as_deref()), &context);
        let main_name = threads
            .iter()
            .find(|(thread, _)| *thread == main)
            .map(|(_, name)| name.as_deref());
        assert_eq!(main_name, Some(Some("main")), "{context}");
        let selected = selected.expect("the stopped worker is selected");
        let selected_name = threads
            .iter()
            .find(|(thread, _)| *thread == selected)
            .and_then(|(_, name)| name.as_deref());
        assert!(
            selected_name.is_some_and(|name| WORKERS.contains(&name)),
            "the stopped thread is a worker: {context}"
        );
        // `threads` keeps answering ids only, in the same order.
        let (ids, _) = controller.threads().expect("ids");
        assert_eq!(ids, threads.iter().map(|(thread, _)| *thread).collect::<Vec<_>>());
    });
}

/// REPL `threads` at the launch stop prints the unnamed main thread as
/// `* 0 thread <tid>`, as before names; at a worker stop each row ends with the thread's
/// quoted name. `--json` carries the same names as an optional `name`.
#[test]
fn repl_text_and_json_show_worker_names()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let brk = format!("break threads.rs:{}", fixture.marker_line("worker_body"));
        let commands = vec!["threads", brk.as_str(), "continue", "threads"];

        let text = transcript::launch_batch(&tag, &fixture, &["0", "300"], &commands);
        assert!(text.status.success(), "ferros failed: {text:?}");
        let (at_launch, at_stop) = text
            .stdout
            .split_once("stopped: ")
            .unwrap_or_else(|| panic!("no stop in:\n{}", text.stdout));
        let launch_rows = rows(at_launch);
        assert_eq!(launch_rows.len(), 1, "one thread at launch:\n{}", text.stdout);
        let tid = launch_rows[0]
            .strip_prefix("* 0 thread ")
            .unwrap_or_else(|| panic!("unexpected launch row {:?}", launch_rows[0]));
        assert!(
            tid.parse::<u64>().is_ok(),
            "the unnamed row ends with its tid: {:?}",
            launch_rows[0]
        );

        let stop_rows = rows(at_stop);
        assert_eq!(stop_rows.len(), NAMED.len(), "main and two workers:\n{}", text.stdout);
        for name in NAMED {
            let quoted = format!(" \"{name}\"");
            assert_eq!(
                stop_rows.iter().filter(|row| row.ends_with(&quoted)).count(),
                1,
                "one row names {name}:\n{}",
                text.stdout
            );
        }

        let json = transcript::launch_batch_with(&tag, &fixture, &["--json"], &["0", "300"], &commands, None);
        assert!(json.status.success(), "ferros --json failed: {json:?}");
        let lists: Vec<_> = json
            .stdout
            .lines()
            .filter_map(|line| Message::from_line(line).ok())
            .filter_map(|message| match message {
                Message::Response(response) => match response.data {
                    ResponseData::ThreadsList(list) => Some(list),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(lists.len(), 2, "two threads_list responses in:\n{}", json.stdout);
        assert_eq!(lists[0].threads.len(), 1, "{}", json.stdout);
        assert_eq!(lists[0].threads[0].name, None, "{}", json.stdout);
        let launch_line = json
            .stdout
            .lines()
            .find(|line| line.contains("threads_list"))
            .expect("the first threads_list line");
        assert!(
            !launch_line.contains("\"name\""),
            "an unnamed thread has no name key: {launch_line}"
        );
        assert_stop_names(lists[1].threads.iter().map(|entry| entry.name.as_deref()), &json.stdout);
    });
}

/// DAP `threads` shows the unnamed main thread at entry as `thread <tid>`, and at a
/// worker stop each thread by its name.
#[test]
fn dap_threads_use_thread_names()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("threads");
        let line = fixture.marker_line("worker_body");
        let mut dap = DapClient::start();
        let list = |dap: &mut DapClient| -> (Vec<(i64, String)>, String) {
            let threads = dap.request("threads", Value::Null);
            let listed = threads["body"]["threads"]
                .as_array()
                .expect("a thread list")
                .iter()
                .map(|thread| {
                    (
                        thread["id"].as_i64().expect("an id"),
                        thread["name"].as_str().expect("a name").to_owned(),
                    )
                })
                .collect();
            (listed, threads.to_string())
        };

        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let source = fixture.source_path().to_str().expect("utf-8 path").to_owned();
        let set = dap.request(
            "setBreakpoints",
            json!({"source": {"path": source}, "breakpoints": [{"line": line}]}),
        );
        assert_eq!(set["success"], true, "{set}");
        let launch = dap.request(
            "launch",
            json!({"program": fixture.path(), "args": ["0", "300", tag.as_str()], "stopOnEntry": true}),
        );
        assert_eq!(launch["success"], true, "{launch}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        let entry = dap.wait_event("stopped");
        assert_eq!(entry["body"]["reason"], "entry", "{entry}");
        let main = entry["body"]["threadId"].as_i64().expect("a thread id");

        let (at_entry, raw) = list(&mut dap);
        assert_eq!(at_entry, vec![(main, format!("thread {main}"))], "{raw}");

        let resumed = dap.request("continue", json!({"threadId": main}));
        assert_eq!(resumed["success"], true, "{resumed}");
        let hit = dap.wait_event("stopped");
        assert_eq!(hit["body"]["reason"], "breakpoint", "{hit}");
        let (at_stop, raw) = list(&mut dap);
        assert_stop_names(at_stop.iter().map(|(_, name)| Some(name.as_str())), &raw);
        assert!(
            at_stop.contains(&(main, "main".to_owned())),
            "the main thread keeps its id: {raw}"
        );

        assert_eq!(dap.request("terminate", Value::Null)["success"], true);
        dap.wait_event("terminated");
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}
