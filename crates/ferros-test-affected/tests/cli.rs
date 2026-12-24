//! `just test-affected` from outside: a copy of a small repository, a hand-written map, and a
//! stub `just` that logs its arguments, so nothing is built.

#![cfg(unix)]
#![allow(clippy::large_stack_arrays, reason = "argument lists of git are arrays of a few words")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const ENGINE: &str = "crates/ferros-core/src/engine.rs";
const TUI: &str = "crates/ferros/src/tui/mod.rs";
const STEPPING: &str = "crates/ferros-tests/tests/native/stepping.rs";
/// Both functions start a region where the map in [`Repo::new`] says so.
const SOURCE: &str = "pub fn step() -> u8\n{\n    1\n}\n\npub fn read() -> u8\n{\n    2\n}\n";

struct Repo
{
    dir: PathBuf,
}

struct Output
{
    code: Option<i32>,
    text: String,
    /// The calls of `just`, one per line, each argument in `<>`.
    log: String,
}

impl Output
{
    fn line(&self, start: &str) -> &str
    {
        self.text
            .lines()
            .find_map(|line| line.strip_prefix(start))
            .unwrap_or_else(|| panic!("no {start:?} in {}", self.text))
    }

    fn runs_everything(&self) -> bool
    {
        self.line("unit: ") == "all" && self.line("integration: ") == "all"
    }

    fn runs_nothing(&self) -> bool
    {
        self.line("unit: ") == "none" && self.line("integration: ") == "none"
    }
}

impl Repo
{
    fn new(name: &str) -> Self
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}"));
        let _ = fs::remove_dir_all(&dir);
        let repo = Self { dir };
        fs::create_dir_all(repo.dir.join("bin")).unwrap();
        repo.write(
            "bin/just",
            "#!/bin/sh\nprintf '%s' \"$1\" >>\"$JUST_LOG\"\nshift\nfor arg; do printf ' <%s>' \"$arg\" >>\"$JUST_LOG\"; \
             done\necho >>\"$JUST_LOG\"\nexit \"${STUB_JUST_STATUS:-0}\"\n",
        );
        fs::set_permissions(repo.dir.join("bin/just"), fs::Permissions::from_mode(0o755)).unwrap();
        repo.git(&["init", "-q", "-b", "trunk"]);
        repo.write(".gitignore", "/bin\n/log\n");
        repo.write(ENGINE, SOURCE);
        repo.write(TUI, "pub fn draw() {}\n");
        repo.write(STEPPING, "#[test]\nfn one() {}\n");
        repo.commit("base");
        repo.record(&[
            "test\tferros-core\tsession::a",
            "test\tferros-tests::native\tstepping::one",
            "test\tferros-tests::native\tstepping::two",
            "test\tferros-tests::native\tdap::one",
            "set\t0-1",
            "set\t3",
            &format!("file\t{ENGINE}"),
            "0\t0",
            "31\t1",
        ]);
        repo.git(&["checkout", "-q", "-b", "work"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String
    {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&self.dir)
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, path: &str, text: &str)
    {
        let path = self.dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn commit(&self, message: &str)
    {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
    }

    fn maps(&self) -> PathBuf
    {
        self.dir.join(".git/ferros/test-affected")
    }

    /// Writes a map of HEAD.
    fn record(&self, lines: &[&str])
    {
        fs::create_dir_all(self.maps()).unwrap();
        let text = format!("test-affected map 2\n{}\n", lines.join("\n"));
        fs::write(
            self.maps().join(format!("{}.regions", self.git(&["rev-parse", "HEAD"]))),
            text,
        )
        .unwrap();
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output
    {
        let log = self.dir.join("log");
        let _ = fs::remove_file(&log);
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        let output = Command::new(env!("CARGO_BIN_EXE_ferros-test-affected"))
            .args(args)
            .current_dir(&self.dir)
            .env("PATH", path)
            .env("JUST_LOG", &log)
            .env_remove("FERROS_TEST_AFFECTED_MAX_DRIFT")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        Output {
            code: output.status.code(),
            text: String::from_utf8(text).unwrap(),
            log: fs::read_to_string(log).unwrap_or_default(),
        }
    }

    fn run(&self, args: &[&str]) -> Output
    {
        self.run_with(args, &[])
    }

    /// The plan with `text` in a file, undone afterwards.
    fn plan(&self, path: &str, text: &str) -> Output
    {
        self.write(path, text);
        let output = self.run(&["--plan"]);
        self.git(&["reset", "-q", "--hard"]);
        self.git(&["clean", "-qfd"]);
        output
    }
}

#[test]
fn an_engine_change_runs_the_tests_that_reached_it()
{
    let repo = Repo::new("engine");
    let step = repo.plan(ENGINE, &SOURCE.replace("    1\n", "    3\n"));
    assert_eq!(step.line("unit: "), "1 of 1 tests: binary_id(=ferros-core)");
    assert_eq!(
        step.line("integration: "),
        "1 of 3 tests: (binary_id(=ferros-tests::native) & test(/^(stepping::one)$/))"
    );
    let read = repo.plan(ENGINE, &SOURCE.replace("    2\n", "    3\n"));
    assert_eq!(read.line("unit: "), "none");
    assert_eq!(
        read.line("integration: "),
        "1 of 3 tests: (binary_id(=ferros-tests::native) & test(/^(dap)::/))",
        "a whole area"
    );
    assert!(repo.plan(ENGINE, &format!("// Why.\n{SOURCE}")).runs_nothing());
}

#[test]
fn a_new_test_runs_although_the_map_does_not_have_it()
{
    let repo = Repo::new("new-test");
    let output = repo.plan(STEPPING, "#[test]\nfn one() {}\n\n#[test]\nfn three() {}\n");
    assert_eq!(
        output.line("integration: "),
        "0 of 3 tests: (package(=ferros-tests) & test(/(^|::)three$/))"
    );
    // Also one that came to trunk after the map was recorded.
    repo.git(&["checkout", "-q", "trunk"]);
    repo.write(STEPPING, "#[test]\nfn one() {}\n\n#[test]\nfn three() {}\n");
    repo.commit("another test");
    repo.git(&["checkout", "-q", "-B", "work"]);
    let output = repo.plan(ENGINE, &SOURCE.replace("    1\n", "    3\n"));
    assert!(output.line("integration: ").contains("three$"), "{}", output.text);
}

#[test]
fn an_unknown_path_and_a_missing_or_old_map_run_everything()
{
    let repo = Repo::new("everything");
    let unknown = repo.plan("brand/new.path", "x");
    assert!(unknown.runs_everything());
    assert_eq!(unknown.line("full suites: "), "brand/new.path");
    assert!(repo.plan("Cargo.lock", "x").runs_everything());

    let edited = SOURCE.replace("    1\n", "    3\n");
    for number in 0..3 {
        repo.write(ENGINE, &format!("{SOURCE}// {number}\n"));
        repo.commit("drift");
    }
    repo.git(&["branch", "-qf", "trunk", "HEAD"]);
    assert!(
        !repo.plan(ENGINE, &edited).runs_everything(),
        "a map a few merges old is used"
    );
    repo.write(ENGINE, &edited);
    let old = repo.run_with(&["--plan"], &[("FERROS_TEST_AFFECTED_MAX_DRIFT", "2")]);
    assert!(old.runs_everything());
    assert!(old.line("full suites: ").contains("3 merges old"), "{}", old.text);

    fs::remove_dir_all(repo.maps()).unwrap();
    let missing = repo.run(&["--plan"]);
    assert!(missing.runs_everything());
    assert!(
        missing.line("full suites: ").contains("just test-affected-map"),
        "{}",
        missing.text
    );
    // The command line has rows of its own for that.
    repo.git(&["reset", "-q", "--hard"]);
    let tui = repo.plan(TUI, "pub fn draw() { log(); }\n");
    assert_eq!(tui.line("unit: "), "0 of 0 tests: package(=ferros)");
}

#[test]
fn a_map_of_another_history_or_version_is_not_used()
{
    let repo = Repo::new("other-map");
    let edited = SOURCE.replace("    1\n", "    3\n");
    let map = repo.maps().join(format!("{}.regions", repo.git(&["rev-parse", "HEAD"])));
    fs::rename(&map, repo.maps().join("0123456789012345678901234567890123456789.regions")).unwrap();
    assert!(repo.plan(ENGINE, &edited).runs_everything());
    fs::write(&map, "test-affected map 3\n").unwrap();
    assert!(repo.plan(ENGINE, &edited).runs_everything());
}

#[test]
fn committed_staged_and_moved_changes_count_from_the_newer_trunk()
{
    let repo = Repo::new("changed");
    assert!(repo.run(&["--plan"]).runs_nothing());
    let edited = SOURCE.replace("    2\n", "    3\n");
    repo.write(ENGINE, &edited);
    repo.git(&["add", "-A"]);
    repo.write(ENGINE, SOURCE);
    assert_eq!(
        repo.run(&["--plan"]).line("test-affected: ").split(' ').next(),
        Some("1"),
        "a change only in the index"
    );
    repo.write(ENGINE, &edited);
    repo.commit("edit");
    assert!(repo.run(&["--plan"]).line("integration: ").contains("dap"));
    assert!(repo.run(&["--plan", "HEAD"]).runs_nothing(), "BASE replaces the default");
    repo.git(&["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
    assert!(repo.run(&["--plan"]).runs_nothing(), "origin/trunk is newer than trunk");
    repo.git(&["update-ref", "-d", "refs/remotes/origin/trunk"]);
    repo.git(&["mv", "crates/ferros-core/src/engine.rs", "crates/ferros-core/src/moved.rs"]);
    let moved = repo.run(&["--plan"]);
    assert_eq!(
        moved.line("unit: "),
        "1 of 1 tests: binary_id(=ferros-core)",
        "a moved function counts as changed"
    );
}

#[test]
fn the_choice_reaches_just_as_one_argument_and_its_failure_comes_back()
{
    let repo = Repo::new("runs");
    let nothing = repo.run(&[]);
    assert_eq!((nothing.code, nothing.log.as_str()), (Some(0), ""));
    repo.write(ENGINE, &SOURCE.replace("    1\n", "    3\n"));
    let native = "(binary_id(=ferros-tests::native) & test(/^(stepping::one)$/))";
    assert_eq!(
        repo.run(&[""]).log,
        format!("test <binary_id(=ferros-core)>\ntest-integration <{native}>\n"),
        "an empty BASE"
    );
    let failed = repo.run_with(&[], &[("STUB_JUST_STATUS", "7")]);
    assert_eq!((failed.code, failed.log.lines().count()), (Some(7), 1));
    repo.write("unmapped", "x");
    assert_eq!(repo.run(&[]).log, "test\ntest-integration\n", "no filter runs everything");
}

#[test]
fn a_failed_test_outside_the_choice_is_named()
{
    let repo = Repo::new("missed");
    repo.write(ENGINE, &SOURCE.replace("    1\n", "    3\n"));
    repo.write(
        "log/failed",
        "        FAIL [   0.157s] ( 580/1147) ferros-tests::native stepping::one\n     TIMEOUT [ 150.001s] ( 581/1147) \
         ferros-tests::native dap::one\n        FAIL [   0.157s] (   1/9) ferros-lints::platform_boundary core\n",
    );
    let missed = |log: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_ferros-test-affected"))
            .args(["--missed", log])
            .current_dir(&repo.dir)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        missed("log/failed"),
        "test-affected would have skipped this failing test: ferros-tests::native dap::one\n"
    );
    repo.write(
        "log/passed",
        "        PASS [   0.157s] ( 580/1147) ferros-tests::native dap::one\n",
    );
    assert_eq!(missed("log/passed"), "");
    repo.write("unmapped", "x");
    assert_eq!(missed("log/failed"), "", "a full run skips nothing");
}

#[test]
fn a_plan_names_the_checks_it_leaves_out()
{
    let repo = Repo::new("notes");
    let notes = |path: &str, text: &str| {
        let output = repo.plan(path, text).text;
        (output.contains("just check-boundary"), output.contains("just test-scripts"))
    };
    assert_eq!(notes(ENGINE, &SOURCE.replace("    1\n", "    3\n")), (true, false));
    assert_eq!(notes("scripts/tests/new.sh", "x\n"), (false, true));
    assert_eq!(
        notes("crates/ferros-lints/tests/new.rs", "fn new() {}\n"),
        (false, false),
        "the lints run"
    );
    assert_eq!(notes("unmapped", "x"), (false, false), "everything runs");
}

#[test]
fn a_path_that_is_not_ascii_is_a_path_like_any_other()
{
    let repo = Repo::new("unicode");
    let output = repo.plan("crates/ferros-tests/src/\u{e9}.rs", "pub fn new() {}\n");
    assert_eq!(output.line("test-affected: ").split(' ').next(), Some("1"), "{}", output.text);
    let unmapped = repo.plan("\u{e9} \"x\".txt", "x");
    assert_eq!(unmapped.line("full suites: "), "\u{e9} \"x\".txt");
}

#[test]
fn a_wrong_base_or_option_fails()
{
    let repo = Repo::new("wrong");
    assert_eq!(repo.run(&["--plan", "no-such-ref"]).code, Some(2));
    let unknown = repo.run(&["--unknown"]);
    assert_eq!((unknown.code, unknown.log.as_str()), (Some(2), ""));
}

#[test]
fn a_recording_with_a_program_that_is_not_listed_is_refused()
{
    let repo = Repo::new("record");
    let engine = repo.dir.join(ENGINE);
    // Profiles that name the binary which wrote them, and a coverage report of `step` for the
    // test binary and `read` for the program it starts.
    repo.write(
        "bin/llvm-profdata",
        "#!/bin/sh\nshift 3\nout=$1\nshift\ncat \"$@\" >\"$out\"\n",
    );
    repo.write(
        "bin/llvm-cov",
        &format!(
            "#!/bin/sh\nhit() {{ case \"$all\" in *\"/$1\"*) grep -qx \"$1\" \"$merged\" && echo 1 && return ;; esac; echo \
             0; }}\nall=$*\nfor arg; do [ \"$last\" != -instr-profile ] || merged=$arg; last=$arg; done\nprintf \
             '{{\"data\":[{{\"files\":[{{\"filename\":\"%s\",\"segments\":[[2,1,%s,true,true,false],[7,1,%s,true,true,\
             false]]}}]}}]}}' '{}' \"$(hit own)\" \"$(hit child)\"\n",
            engine.display()
        ),
    );
    for tool in ["bin/llvm-profdata", "bin/llvm-cov"] {
        fs::set_permissions(repo.dir.join(tool), fs::Permissions::from_mode(0o755)).unwrap();
    }
    repo.write("log/raw/ferros==cli@starts=it/1-10.profraw", "own\n");
    repo.write("log/raw/ferros==cli@starts=it/2-20.profraw", "child\n");
    let record = |binaries: &str| {
        repo.write("log/binaries", binaries);
        repo.run(&["record", "log/raw", "bin", "log/binaries", "bin/out"])
    };

    let refused = record("ferros::cli\t/own\n");
    assert_eq!(refused.code, Some(2), "{}", refused.text);
    assert!(
        refused
            .text
            .contains("ferros::cli starts:it started a program that is not listed"),
        "{}",
        refused.text
    );
    assert!(!repo.dir.join("bin/out").exists());

    let written = record("ferros::cli\t/own\n*\t/child\n");
    assert_eq!(written.code, Some(0), "{}", written.text);
    assert_eq!(
        fs::read_to_string(repo.dir.join("bin/out")).unwrap(),
        format!("test-affected map 2\ntest\tferros::cli\tstarts:it\nset\t0\nfile\t{ENGINE}\n20\t0\n51\t0\n")
    );
}

/// The replay of #1434 once left such failures out and said that none was missed.
#[test]
fn a_replay_looks_a_pull_requests_failures_up_with_a_map_that_knows_them()
{
    let repo = Repo::new("replay");
    repo.write(ENGINE, &SOURCE.replace("    1\n", "    3\n"));
    repo.write(STEPPING, "#[test]\nfn one() {}\n\n#[test]\nfn added() {}\n");
    repo.commit("pull request");
    let commit = repo.git(&["rev-parse", "HEAD"]);
    repo.record(&[
        "test\tferros-core\tsession::a",
        "test\tferros-tests::native\tstepping::added",
        "test\tferros-tests::native\tdap::added",
        "set\t0-1",
        "set\t2",
        &format!("file\t{ENGINE}"),
        "0\t0",
        "31\t1",
    ]);
    repo.write(
        "log/times.json",
        "{\"tests\": [{\"binary\": \"ferros-core\", \"test\": \"session::a\", \"cpu_s\": 1.0}]}",
    );
    let replay = |failed: &str| {
        let case = format!("{{\"name\": \"one\", \"commit\": \"{commit}\", \"failed\": [\"{failed}\"]}}\n");
        repo.write("log/sample/prs.jsonl", &case);
        repo.run(&["replay", "--verbose", "--times", "log/times.json", "log/sample"])
    };
    let found = replay("ferros-tests::native stepping::added");
    assert_eq!(found.code, Some(0), "{}", found.text);
    assert!(found.text.contains("looked up with map +1"), "{}", found.text);
    let missed = replay("ferros-tests::native dap::added");
    assert_eq!(missed.code, Some(1), "{}", missed.text);
    assert!(
        missed.text.contains("MISSED ferros-tests::native dap::added"),
        "{}",
        missed.text
    );
    let unknown = replay("ferros-tests::native made::up");
    assert!(unknown.text.contains("1 failure(s) that no map knows"), "{}", unknown.text);
}
