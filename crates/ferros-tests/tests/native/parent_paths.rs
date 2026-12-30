//! Breakpoints in sources that debug info names through `..`, such as `<dir>/app/../main.rs`
//! (issue #1545), by the paths that editors and people use for them.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use ferros_core::{BreakpointLocation, LogicalBreakpoint, LogicalBreakpointId, ResolvedLocation, Session, StopEvent};
use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::parent_paths::{PLACES, ParentPaths};
use ferros_tests::relative_paths::rustc;
use ferros_tests::transcript::{self, JsonSession, Transcript};
use ferros_tests::{Fixture, scratch};
use serde_json::{Value, json};

/// How long a test waits for one stop after resuming.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run_cli<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

fn line_of(file: String, line: u32) -> BreakpointLocation
{
    BreakpointLocation::Line { file, line }
}

/// The file, line and function of each site a breakpoint at `file:line` would get, or its
/// pending reason.
fn preview(session: &mut Session, file: &str, line: u32) -> Result<Vec<(String, u32, String)>, String>
{
    match session.preview_location(&line_of(file.to_owned(), line)) {
        Ok(ResolvedLocation::Sites(sites)) => Ok(sites
            .into_iter()
            .map(|site| {
                let position = site.position;
                (
                    position.file.expect("a file"),
                    position.line.expect("a line"),
                    position.function.expect("a function"),
                )
            })
            .collect()),
        Ok(ResolvedLocation::Pending(reason)) => Err(reason),
        Err(error) => panic!("{file}:{line}: {error}"),
    }
}

fn breakpoint(session: &Session, id: LogicalBreakpointId) -> &LogicalBreakpoint
{
    let found = session.breakpoints().iter().find(|breakpoint| breakpoint.id == id);
    found.expect("the breakpoint")
}

/// Continue to a breakpoint and return its id.
fn continue_to_hit(session: &mut Session) -> LogicalBreakpointId
{
    session.resume().expect("resume");
    // A wait ends without a stop when a library loads and a pending breakpoint resolves in it.
    let deadline = Instant::now() + STOP_TIMEOUT;
    let event = loop {
        if let Some(event) = session.wait(Some(STOP_TIMEOUT)).expect("wait") {
            break event;
        }
        assert!(Instant::now() < deadline, "no stop within {STOP_TIMEOUT:?}");
    };
    assert!(matches!(event, StopEvent::Breakpoint { .. }), "{event:?}");
    session.breakpoint_hit().expect("a logical breakpoint").id
}

/// Launch the program and stop in `main`, after its library loaded.
fn stopped_in_main(t: &TestContext, built: &ParentPaths) -> harness::Debuggee
{
    let mut d = t.launch(&built.fixture);
    let in_main = d
        .set_breakpoint(BreakpointLocation::Function("app::main".to_owned()))
        .expect("a breakpoint in main");
    assert_eq!(continue_to_hit(&mut d), in_main);
    d
}

/// A breakpoint by the absolute path of a file is set for a program built with
/// `[[bin]] path = "../main.rs"`, a module beside that file, `#[path = "../..."] mod`,
/// `include!("../...")` and a C file. One in a library is pending until that loads. The path
/// is the same in the site, in the stop's frame and in the list of source files. `real.rs`
/// is reached by a `..` after a symbolic link, and the text of its recorded path names another
/// file, which has code on the same line.
#[test]
fn absolute_paths_find_files_recorded_through_a_parent_directory()
{
    harness::run(|t| {
        let built = ParentPaths::build(t, false);
        let mut d = t.launch(&built.fixture);
        let mut ids = Vec::new();
        for (file, marker, _) in PLACES {
            let (path, line) = built.location(file, marker);
            let id = d.set_breakpoint(line_of(path, line)).expect("set a breakpoint");
            let breakpoint = breakpoint(&d, id);
            assert_eq!(breakpoint.pending.is_some(), file == "member.rs", "{breakpoint:?}");
            ids.push(id);
        }
        // `top.rs` is two modules, each with a spelling of its own, and one file.
        let top_again = (ids[1], "top.rs", "in_top", "app::top_again::top");
        let mut expected: Vec<_> = ids
            .into_iter()
            .zip(PLACES)
            .map(|(id, (file, marker, function))| (id, file, marker, function))
            .collect();
        expected.insert(5, top_again);
        for (id, file, marker, function) in expected {
            assert_eq!(continue_to_hit(&mut d), id, "{file}");
            let frame = d.stack_trace(1).expect("a frame").remove(0);
            assert_eq!(frame.symbol.expect("a symbol").display_name(), function);
            let location = frame.location.expect("a location");
            let (path, line) = built.location(file, marker);
            assert_eq!((location.file, location.line), (path.clone(), Some(line)));
            let sites = &breakpoint(&d, id).sites;
            assert_eq!(sites.len(), if file == "top.rs" { 2 } else { 1 }, "{sites:?}");
            assert!(
                sites.iter().all(|site| site.position.file.as_deref() == Some(path.as_str())),
                "{sites:?}"
            );
        }
        let (_, listed) = d.source_files(None, 0, 10_000).expect("list the source files");
        let own: Vec<&str> = listed
            .iter()
            .filter_map(|file| file.path.strip_prefix(&built.path("")))
            .collect();
        let others = [
            "main.rs",
            "alias/shared.rs",
            "common/shared.rs",
            "alias/twice.rs",
            "common/twice.rs",
        ];
        let mut files: Vec<&str> = PLACES.iter().map(|place| place.0).chain(others).collect();
        files.sort_unstable();
        assert_eq!(own, files);
    });
}

/// The other names of the same files: the end of the path with a folder, the recorded
/// spelling, whole or its end, a path through a symbolic link to the workspace, and other
/// letter case where the disk ignores it. The bare name of two different files stays
/// ambiguous, and a path of a file that does not exist or is not in the program finds none.
#[test]
fn other_names_of_a_file_recorded_through_a_parent_directory()
{
    harness::run(|t| {
        let built = ParentPaths::build(t, false);
        let workspace = built.path("workspace");
        std::os::unix::fs::symlink(&built.directory, &workspace).expect("link to the workspace");
        let folder = built.directory.file_name().and_then(|name| name.to_str()).expect("a name");
        let mut d = stopped_in_main(t, &built);
        for (file, marker, _) in PLACES {
            let (path, line) = built.location(file, marker);
            let by_path = preview(&mut d, &path, line);
            let sites = by_path.as_ref().expect("resolved");
            assert!(sites.iter().all(|site| (&site.0, site.1) == (&path, line)), "{sites:?}");
            assert_eq!(preview(&mut d, &format!("{folder}/{file}"), line), by_path);
            assert_eq!(preview(&mut d, &format!("{workspace}/{file}"), line), by_path);
            let upper = built.path(&file.to_uppercase());
            if Path::new(&upper).exists() {
                assert_eq!(preview(&mut d, &upper, line), by_path);
            }
        }
        let (top, line) = built.location("top.rs", "in_top");
        let by_path = preview(&mut d, &top, line);
        for spelling in ["app/../app/src/../../top.rs", "app/src/../../top.rs"] {
            assert_eq!(preview(&mut d, &built.path(spelling), line), by_path, "{spelling}");
        }
        for spelling in ["src/../../top.rs", "../top.rs", "top.rs"] {
            assert_eq!(preview(&mut d, spelling, line), by_path, "{spelling}");
        }

        let (real, line) = built.location("deep/real.rs", "in_real");
        let decoy = built.path("real.rs");
        let by_path = preview(&mut d, &real, line);
        assert_eq!(preview(&mut d, &built.path("linked/../real.rs"), line), by_path);
        let error = d
            .preview_location(&line_of("real.rs".to_owned(), line))
            .expect_err("two files");
        assert_eq!(
            error.to_string(),
            format!(
                "`real.rs` matches more than one source file:\n  {real}\n  {decoy}\nuse a longer path, such as \
                 `deep/real.rs`"
            )
        );

        // A copy of the program's file elsewhere is another file.
        std::fs::copy(&top, built.path("deep/top.rs")).expect("copy a source");
        for other in ["deep/top.rs", "app/src/top.rs"] {
            let other = built.path(other);
            assert_eq!(
                preview(&mut d, &other, 4),
                Err(format!(
                    "no source file matching `{other}` has line information in the loaded images; it may resolve when a \
                     library loads"
                ))
            );
        }
    });
}

/// Without the source file its plain path still finds it, as long as the directories are
/// there. Without them nobody can say what `..` meant: the breakpoint is pending with the
/// recorded path in the reason, and that path and the bare name find the file.
#[test]
fn a_file_recorded_through_a_missing_directory()
{
    harness::run(|t| {
        let built = ParentPaths::build(t, false);
        let (beside, in_beside) = built.location("beside.rs", "in_beside");
        let (top, in_top) = built.location("app/included.rs", "in_included");
        std::fs::remove_file(&beside).expect("remove a source");
        std::fs::remove_dir_all(built.directory.join("app/src")).expect("remove a directory");
        let mut d = stopped_in_main(t, &built);
        let site = |path: &str, line, function: &str| Ok(vec![(path.to_owned(), line, function.to_owned())]);
        assert_eq!(
            preview(&mut d, &beside, in_beside),
            site(&beside, in_beside, "app::beside::beside")
        );
        let recorded = built.path("app/../app/src/../included.rs");
        assert_eq!(
            preview(&mut d, &top, in_top),
            Err(format!(
                "no source file matching `{top}` has line information in the loaded images: `{recorded}` has, but a \
                 directory in it is unknown on this machine, so ferros cannot tell whether that is the same file; if it \
                 is, use that path; or, if the code is in a library, it may resolve when that loads"
            ))
        );
        for spelling in [&recorded, "included.rs", "src/../included.rs"] {
            assert_eq!(
                preview(&mut d, spelling, in_top),
                site(&recorded, in_top, "app::part::included"),
                "{spelling}"
            );
        }
    });
}

/// What a typed path means is asked for each breakpoint: after a symbolic link in it leads
/// elsewhere, it finds the new file, which has code on the same line, and after the link is
/// removed it finds none.
#[test]
fn a_repointed_link_leads_to_its_new_file()
{
    harness::run(|t| {
        let built = ParentPaths::build(t, false);
        let link = |target: &str, name: &str| {
            let _ = std::fs::remove_file(built.path(name));
            std::os::unix::fs::symlink(built.path(target), built.path(name)).expect("link to a directory");
        };
        let mut d = stopped_in_main(t, &built);
        let (real, line) = built.location("deep/real.rs", "in_real");
        let decoy = built.path("real.rs");
        let typed = [built.path("current/real.rs"), built.path("inner/../real.rs")];
        link("deep", "current");
        link("deep/directory", "inner");
        for path in &typed {
            let site = (real.clone(), line, "app::real::real".to_owned());
            assert_eq!(preview(&mut d, path, line), Ok(vec![site]), "{path}");
        }
        link("", "current");
        link("app", "inner");
        for path in &typed {
            let site = (decoy.clone(), line, "app::decoy::decoy".to_owned());
            assert_eq!(preview(&mut d, path, line), Ok(vec![site]), "{path}");
        }
        for name in ["current", "inner"] {
            std::fs::remove_file(built.path(name)).expect("remove a link");
        }
        for path in &typed {
            let reason = preview(&mut d, path, line).expect_err("the link is gone");
            assert!(
                reason.starts_with(&format!("no source file matching `{path}` has")),
                "{reason}"
            );
        }
    });
}

/// A file that the debug info names in two ways, one through a symbolic link, is one file: in
/// one image its breakpoint has the sites of both names, and a library that has the file under
/// the other name does not take the breakpoint from the main executable when it loads.
#[test]
fn a_file_with_two_names_is_one_file()
{
    harness::run(|t| {
        let built = ParentPaths::build(t, false);
        let (twice, in_twice) = built.location("common/twice.rs", "in_twice");
        let (shared, in_shared) = built.location("common/shared.rs", "in_shared");
        let names = [
            "common/shared.rs",
            "alias/shared.rs",
            "app/../common/shared.rs",
            "alias/../common/shared.rs",
        ];
        let in_main = Ok(vec![(
            built.path("alias/shared.rs"),
            in_shared,
            "app::shared::shared".to_owned(),
        )]);

        let mut d = t.launch(&built.fixture);
        for name in names {
            assert_eq!(preview(&mut d, &built.path(name), in_shared), in_main, "{name} at entry");
        }
        let id = d.set_breakpoint(line_of(shared, in_shared)).expect("set a breakpoint");
        let before = breakpoint(&d, id).sites.clone();
        let main = d
            .set_breakpoint(BreakpointLocation::Function("app::main".to_owned()))
            .expect("a breakpoint in main");
        assert_eq!(continue_to_hit(&mut d), main);
        assert_eq!(breakpoint(&d, id).sites, before);
        for name in names {
            assert_eq!(preview(&mut d, &built.path(name), in_shared), in_main, "{name} in main");
        }

        for name in ["common/twice.rs", "alias/twice.rs"] {
            let mut sites = preview(&mut d, &built.path(name), in_twice).expect("resolved");
            sites.sort();
            let site = |file: &str, function: &str| (built.path(file), in_twice, function.to_owned());
            assert_eq!(
                sites,
                [
                    site("alias/twice.rs", "app::once::twice"),
                    site("common/twice.rs", "app::twice::twice")
                ],
                "{name}"
            );
        }
        let id = d.set_breakpoint(line_of(twice, in_twice)).expect("set a breakpoint");
        let hits: Vec<_> = (0..3).map(|_| continue_to_hit(&mut d)).collect();
        assert_eq!(hits[1..], [id, id], "after `shared`");
    });
}

/// In a build without its directory, a path with `..` can end in two recorded relative paths of
/// the same length: as it is, and as the file system resolves it. They are two files, so the
/// breakpoint is refused with both.
#[test]
fn two_relative_paths_that_fit_equally_are_ambiguous()
{
    harness::run(|t| {
        let directory = scratch::create_dir("ferros-parent-ties");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let module = "#[inline(never)]\npub fn f() -> u32\n{\n    std::hint::black_box(1)\n}\n";
        let main = "#[path = \"b/c/../x.rs\"]\nmod one;\n#[path = \"z/a/b/x.rs\"]\nmod two;\nfn main()\n{\n    \
                    println!(\"{}\", one::f() + two::f());\n}\n";
        for (path, text) in [("main.rs", main), ("b/x.rs", module), ("z/a/b/x.rs", module)] {
            let path = directory.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("create a directory");
            std::fs::write(path, text).expect("write a source");
        }
        for path in ["b/c", "z/a/b/c"] {
            std::fs::create_dir_all(directory.join(path)).expect("create a directory");
        }
        let remap = format!("--remap-path-prefix={}=.", directory.display());
        rustc(&directory, "app", "main.rs", "bin", &[&remap]);
        let program = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("parent_ties", Box::leak(program.into_boxed_str()));
        let mut d = t.launch(&fixture);
        let typed = format!("{}/z/a/b/c/../x.rs", directory.display());
        let error = d.preview_location(&line_of(typed.clone(), 4)).expect_err("two files");
        assert_eq!(
            error.to_string(),
            format!("`{typed}` matches more than one source file:\n  b/c/../x.rs\n  z/a/b/x.rs\nuse one of these paths")
        );
    });
}

/// The stops of `run`, each `<function> at <file>:<line>`.
fn stops(run: &Transcript) -> Vec<&str>
{
    let lines: Vec<&str> = run.stdout.lines().collect();
    lines
        .windows(2)
        .filter(|pair| pair[0].starts_with("stopped: breakpoint"))
        .map(|pair| pair[1].trim())
        .collect()
}

/// In the REPL: an edit of such a file after the build is noticed under the path that the stop
/// shows. With its directory removed from the debug info (`trim-paths`), a source map gives
/// the same path; without one the reason names the recorded path.
#[test]
fn commands_show_the_plain_path()
{
    run_cli(|t| {
        let built = ParentPaths::build(t, false);
        let (top, line) = built.location("top.rs", "in_top");
        std::fs::File::options()
            .write(true)
            .open(&top)
            .and_then(|file| file.set_modified(SystemTime::now() + Duration::from_secs(60)))
            .expect("an edit");
        let break_at = format!("break {top}:{line}");
        let commands = [break_at.as_str(), "continue"];
        let run = transcript::launch_batch(&t.tag(), &built.fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        let expected = vec![format!("app::part::top::top at {top}:{line}")];
        assert_eq!(stops(&run), expected, "{run:?}");
        assert!(run.stdout.contains(&format!("note: {top} changed after ")), "{run:?}");

        let trimmed = ParentPaths::build(t, true);
        let (top, line) = trimmed.location("top.rs", "in_top");
        let break_at = format!("break {top}:{line}");
        let commands = [break_at.as_str(), "continue"];
        let map = format!(".={}", trimmed.path("").trim_end_matches('/'));
        let options = ["--source-map", map.as_str()];
        let run = transcript::launch_batch_with(&t.tag(), &trimmed.fixture, &options, &[], &commands, None);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(stops(&run), [format!("app::part::top::top at {top}:{line}")], "{run:?}");

        let run = transcript::launch_batch(&t.tag(), &trimmed.fixture, &[], &commands);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(stops(&run), Vec::<&str>::new(), "{run:?}");
        assert!(
            run.stdout.contains("/../top.rs` has, but a directory in it is unknown"),
            "{run:?}"
        );
    });
}

/// `ferros rpc`: the same through its `break` and the stop's location.
#[test]
fn rpc_finds_a_file_recorded_through_a_parent_directory()
{
    run_cli(|t| {
        let built = ParentPaths::build(t, false);
        let (path, line) = built.location("app/included.rs", "in_included");
        let mut session = JsonSession::launch(t.tag(), &built.fixture, &["rpc", "launch"], &[]);
        session.next_line();
        let place = format!("{path}:{line}");
        session.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "break", "params": {"args": place}}).to_string());
        session.send(&json!({"jsonrpc": "2.0", "id": 2, "method": "continue", "params": {"args": ""}}).to_string());
        let mut read = |wanted: &dyn Fn(&Value) -> bool| loop {
            let message: Value = serde_json::from_str(&session.next_line()).expect("JSON");
            assert!(message.get("error").is_none(), "{message}");
            if wanted(&message) {
                break message;
            }
        };
        let set = read(&|message| message["id"] == 1).to_string();
        assert!(set.contains(&format!("\"file\":\"{path}\"")), "{set}");
        assert!(!set.contains("\"pending\":\""), "{set}");
        let stop = read(&|message| message["method"] == "event/stopped");
        assert_eq!(stop["params"]["location"]["file"], path, "{stop}");
        assert_eq!(stop["params"]["location"]["line"], line, "{stop}");
        session.send(&json!({"jsonrpc": "2.0", "id": 3, "method": "quit", "params": {"args": ""}}).to_string());
        let (status, _) = session.finish();
        assert!(status.success(), "{status}");
    });
}

/// `ferros dap`: an editor's absolute path is verified, in the library once that loads, and
/// `stackTrace` names the same path, so that the editor does not open the file twice.
#[test]
fn dap_finds_files_recorded_through_a_parent_directory()
{
    run_cli(|t| {
        let tag = t.tag();
        let built = ParentPaths::build(t, false);
        let mut dap = DapClient::start();
        assert_eq!(dap.request("initialize", json!({"adapterID": "ferros"}))["success"], true);
        let launch = json!({"program": built.fixture.path(), "args": [tag.as_str()]});
        assert_eq!(dap.request("launch", launch)["success"], true);
        let places = PLACES.map(|(file, marker, _)| built.location(file, marker));
        for (path, line) in &places {
            let set = dap.request(
                "setBreakpoints",
                json!({"source": {"path": path}, "breakpoints": [{"line": line}]}),
            );
            let breakpoint = &set["body"]["breakpoints"][0];
            assert_eq!(breakpoint["verified"], !path.ends_with("/member.rs"), "{set}");
            assert_eq!(breakpoint["source"]["path"], *path, "{set}");
        }
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        // The second module of `top.rs` runs after `real.rs`.
        for at in (0..=4).chain([1, 5, 6]) {
            let (path, line) = &places[at];
            let thread = dap.wait_event("stopped")["body"]["threadId"].clone();
            let stack = dap.request("stackTrace", json!({"threadId": thread}));
            let frames = stack["body"]["stackFrames"].as_array().expect("frames");
            assert_eq!(frames[0]["source"]["path"], *path, "{stack}");
            assert_eq!(frames[0]["line"], *line, "{stack}");
            assert!(
                frames
                    .iter()
                    .any(|frame| frame["name"].as_str().is_some_and(|name| name.contains("app::main"))
                        && frame["source"]["path"] == built.path("main.rs")),
                "{stack}"
            );
            assert_eq!(dap.request("continue", json!({"threadId": thread}))["success"], true);
        }
        assert_eq!(dap.wait_event("exited")["body"]["exitCode"], 0);
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}
