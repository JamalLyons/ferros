use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use super::drive::{FirstStop, checklist, judge};
use super::projects::{Expect, PROJECTS, Program, Source};
use super::{Artifacts, Folders, MARKER, Options, Outcome, fresh_checkout, git, is_checkout_of, row};
use crate::scratch;
use crate::script::Line;

fn line(value: Value) -> Line
{
    Line {
        at: Duration::ZERO,
        value,
    }
}

fn stop(reason: &str, function: &str) -> Value
{
    let data = json!({"reason": reason, "terminal": reason == "exited", "exit_code": 0,
        "location": {"function": function, "file": "/x/src/main.rs", "line": 8}});
    json!({"kind": "response", "command": "continue", "type": "stop", "data": data})
}

fn response(command: &str, data: &Value) -> Value
{
    json!({"kind": "response", "command": command, "data": data})
}

fn expect() -> Expect
{
    Expect {
        first: "src/main.rs:8",
        function: "app::run",
        locals: &[("x", "Set { key: 1 }")],
        frames: 2,
        steps: &["next"],
        then: &["later"],
        tasks: true,
        ..PROJECTS[0].expect
    }
}

/// A run that shows everything [`expect`] asks for.
fn good() -> Vec<Value>
{
    vec![
        stop("exec", ""),
        stop("breakpoint", "app::run"),
        response("backtrace", &json!({"frames": [{}, {}]})),
        response(
            "locals",
            &json!({"variables": [{"name": "x", "available": true, "value": "app::Set { key: 1 }"}]}),
        ),
        response("tasks", &json!({"tasks": [{}]})),
        stop("single_step", "app::run"),
        stop("breakpoint", "app::later"),
        stop("exited", ""),
    ]
}

fn problems(run: Vec<Value>) -> Vec<String>
{
    judge(&run.into_iter().map(line).collect::<Vec<_>>(), &expect())
}

#[test]
fn a_run_that_shows_everything_passes()
{
    assert_eq!(problems(good()), Vec::<String>::new());
}

#[test]
fn each_missing_answer_fails_the_row()
{
    let unavailable = json!({"variables": [{"name": "x", "available": false, "value": "<unavailable: optimized out>"}]});
    let garbage = json!({"variables": [{"name": "x", "available": true, "value": "<garbage 0xdead>"}]});
    for (index, other, problem) in [
        (1, stop("breakpoint", "app::main"), "the first stop is in app::main"),
        (1, stop("signal", "app::run"), "the first stop is "),
        (
            2,
            response("backtrace", &json!({"frames": [{}]})),
            "1 frames, expected at least 2",
        ),
        (3, response("locals", &json!({"variables": []})), "no local x"),
        (3, response("locals", &unavailable), "x is <unavailable: optimized out>"),
        (3, response("locals", &garbage), "x is <garbage 0xdead>, without Set"),
        (4, response("tasks", &json!({"tasks": []})), "no Tokio task listed"),
        (5, stop("exited", ""), "the program ended while stepping"),
        (6, stop("signal", "app::later"), "no stop at later"),
        (7, stop("signal", ""), "the program ended with"),
        (
            0,
            json!({"kind": "error", "command": "bt", "error": {"code": "internal", "message": "no"}}),
            "internal",
        ),
    ] {
        let mut run = good();
        run[index] = other;
        let found = problems(run);
        assert!(found.iter().any(|found| found.contains(problem)), "{problem}: {found:?}");
    }
}

/// `judge` counts stops, so the commands must ask for as many as it expects.
#[test]
fn the_checklist_resumes_once_per_expected_stop()
{
    let resumes = checklist(&expect())
        .iter()
        .filter(|command| ["continue", "next", "step", "finish"].contains(&command.as_str()))
        .count();
    assert_eq!(resumes, 4);
}

#[test]
fn every_row_is_pinned_and_has_a_lock_file()
{
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let mut names = BTreeSet::new();
    for project in PROJECTS {
        assert!(names.insert(project.name), "{} is listed twice", project.name);
        assert!(!project.expect.first.is_empty() && !project.expect.function.is_empty());
        let lock = match project.source {
            Source::Git {
                repository,
                commit,
                locked,
            } => {
                assert!(commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
                let name = repository.rsplit('/').next().unwrap();
                (!locked).then(|| folder.join(format!("locks/{name}.lock")))
            }
            Source::ProcMacroDemo => Some(folder.join("proc_macro_demo/Cargo.lock")),
        };
        assert!(lock.is_none_or(|lock| lock.is_file()), "{} has no lock file", project.name);
        // `stop` cannot time a program that waits for a request nobody sends.
        assert_eq!(
            project.request.is_some(),
            project.expect.exit.is_none() && project.name != "egui",
            "{}",
            project.name
        );
    }
    assert!(PROJECTS.iter().any(|project| matches!(project.program, Program::UnitTests)));
}

#[test]
fn options_pick_rows_by_name()
{
    let parse = |arguments: &[&str]| Options::parse(&arguments.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(parse(&[]).unwrap().projects.len(), PROJECTS.len());
    let options = parse(&["--offline", "--only", "just,bat"]).unwrap();
    let names: Vec<&str> = options.projects.iter().map(|project| project.name).collect();
    assert_eq!((names.as_slice(), options.offline), (["just", "bat"].as_slice(), true));
    for wrong in [&["--only", "nothing"][..], &["--only"], &["--fast"]] {
        assert!(parse(wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn artifacts_are_found_in_cargos_messages()
{
    let messages = [
        json!({"reason": "compiler-artifact", "profile": {"test": false}, "target": {"kind": ["custom-build"]},
            "manifest_path": "/w/app/Cargo.toml", "filenames": ["/t/build_script_build"], "executable": null}),
        json!({"reason": "compiler-artifact", "profile": {"test": false}, "target": {"kind": ["proc-macro"]},
            "filenames": ["/t/libmy_macro-1.dylib"], "executable": null}),
        json!({"reason": "compiler-artifact", "profile": {"test": true}, "target": {"kind": ["lib"]},
            "filenames": ["/t/heapless-1"], "executable": "/t/heapless-1"}),
        json!({"reason": "build-finished", "success": true}),
    ];
    let text: Vec<String> = messages.iter().map(ToString::to_string).collect();
    let artifacts = Artifacts::parse(&text.join("\n"));
    assert_eq!(artifacts.build_script("app").unwrap(), Path::new("/t/build_script_build"));
    assert_eq!(artifacts.build_script("other"), None);
    assert_eq!(artifacts.library("libmy_macro").unwrap(), Path::new("/t/libmy_macro-1.dylib"));
    assert_eq!(artifacts.unit_tests().unwrap(), Path::new("/t/heapless-1"));
}

#[test]
fn a_row_shows_times_only_when_it_passed()
{
    let first = FirstStop {
        cold: Duration::from_millis(9620),
        warm: Duration::from_millis(3700),
    };
    let passed = row("bat", 37_500_000, Duration::from_secs(22), &Outcome::Passed(first));
    assert_eq!(passed, "bat              ok          38 MB     22s   9.62s   3.70s");
    let not_run = row(
        "bat",
        0,
        Duration::ZERO,
        &Outcome::NotRun("Rust 1.95.0 is not installed".to_owned()),
    );
    assert_eq!(
        not_run,
        "bat              not run         -      0s       -       -  Rust 1.95.0 is not installed"
    );
}

/// A run killed during a checkout leaves `index.lock`, which stops every later one.
#[test]
fn a_checkout_recovers_from_a_killed_run()
{
    let folder = scratch::create_dir("ferros-corpus-test");
    let (origin, source) = (folder.join("origin"), folder.join("src"));
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join("main.rs"), "fn main() {}\n").unwrap();
    git(&origin, &["init", "--quiet"]).unwrap();
    git(&origin, &["add", "main.rs"]).unwrap();
    let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(&origin, &[&author[..], &["commit", "--quiet", "-m", "one"]].concat()).unwrap();
    let commit = git(&origin, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
    let url = origin.to_str().unwrap();

    assert!(!is_checkout_of(&source, &commit, true));
    fresh_checkout(&source, url, &commit).unwrap();
    assert!(is_checkout_of(&source, &commit, true));

    fs::remove_file(source.join("main.rs")).unwrap();
    fs::write(source.join(".git/index.lock"), "").unwrap();
    assert!(!is_checkout_of(&source, &commit, true));
    assert!(
        git(&source, &["checkout", "--force", "HEAD"]).is_err(),
        "the lock has no effect"
    );
    fresh_checkout(&source, url, &commit).unwrap();
    assert!(is_checkout_of(&source, &commit, true));
    fs::remove_dir_all(&folder).unwrap();
}

/// It deletes folders by name below its directory, so that must be its own.
#[test]
fn a_directory_with_other_files_is_refused()
{
    let folder = scratch::create_dir("ferros-corpus-test");
    let own = folder.join("new");
    assert!(Folders::at(own.clone()).is_ok());
    assert!(own.join(MARKER).is_file());
    assert!(Folders::at(own).is_ok(), "its own directory, again");

    let other = folder.join("other");
    fs::create_dir_all(other.join("src/just")).unwrap();
    let message = Folders::at(other.clone()).err().unwrap();
    assert!(message.contains("was not made by this command"), "{message}");
    assert_eq!(fs::read_dir(&other).unwrap().count(), 1, "nothing was added");
    fs::remove_dir_all(&folder).unwrap();
}
