//! `ferros run` and `ferros test` (#1142): build a Cargo project's binary or test binary
//! and launch it, with no `target/debug/...` path typed; several candidates are an error
//! that names the `--bin` / `--test` flag for each, unless the package sets `default-run`.
//! The program runs as `cargo run` or `cargo test` runs it (#1396): the same directory,
//! environment and library path, which Cargo hands over through its `runner` setting.
//! The other way round, Cargo and nextest start `ferros launch` themselves (#1395).
#![cfg(target_os = "macos")]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{scratch, transcript, variable_info};
use serde_json::{Value, json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (see `cli.rs`).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// A scratch Cargo package `app` (removed when the test ends) whose `main` prints its
/// arguments, with one unit test `prints_in_a_test` and a second `#[test]` that fails, plus
/// the extra `files` (path under the package, contents).
fn cargo_project(t: &TestContext, files: &[(&str, &str)]) -> PathBuf
{
    let dir = scratch::create_dir("ferros-cargo-project");
    t.remove_on_cleanup(dir.clone());
    // `[workspace]` keeps Cargo from looking for a workspace above the scratch directory.
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let main = r#"fn main()
{
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("app ran with {args:?}");
}

#[test]
fn prints_in_a_test()
{
    println!("output of prints_in_a_test");
}

#[test]
fn fails_when_run()
{
    panic!("fails_when_run ran");
}
"#;
    write(&dir.join("Cargo.toml"), manifest);
    write(&dir.join("src/main.rs"), main);
    for (path, contents) in files {
        write(&dir.join(path), contents);
    }
    dir
}

fn write(path: &Path, contents: &str)
{
    std::fs::create_dir_all(path.parent().expect("a parent directory")).expect("create directory");
    std::fs::write(path, contents).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
}

/// Run `ferros <args>` (split at whitespace) in `dir` with stdin closed; its own target
/// directory keeps the build out of the workspace's.
fn ferros_in(dir: &Path, args: &str) -> Output
{
    ferros_command_in(dir, args).output().expect("run ferros")
}

/// The command [`ferros_in`] runs.
fn ferros_command_in(dir: &Path, args: &str) -> Command
{
    let mut command = transcript::ferros_command();
    for name in test_run_settings() {
        command.env_remove(name);
    }
    command
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(args.split_whitespace())
        .stdin(Stdio::null());
    command
}

/// The variables of this test's own environment that a project's Cargo must not see: the
/// settings of the nextest run, and the Cargo runner this test itself runs under.
fn test_run_settings() -> Vec<OsString>
{
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            name.to_str()
                .is_some_and(|name| name.starts_with("NEXTEST") || name.ends_with("_RUNNER"))
        })
        .collect()
}

fn text(bytes: &[u8]) -> String
{
    String::from_utf8_lossy(bytes).into_owned()
}

/// `ferros run` builds the package's one binary and launches it stopped at its entry; the
/// arguments after `--` reach the program.
#[test]
fn run_builds_and_launches_the_default_binary()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        let tag = t.tag();
        let output = ferros_in(&dir, &format!("run --no-tui -c continue -- one {}", tag.as_str()));
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.starts_with("launched process "), "{stdout}");
        assert!(
            stdout.contains(&format!("app ran with [\"one\", \"{}\"]", tag.as_str())),
            "{stdout}"
        );
        assert!(stdout.contains("process exited with status 0"), "{stdout}");
        let program = dir.join("target/debug/app");
        assert!(program.is_file(), "cargo built {}", program.display());
    });
}

/// `ferros test <filter>` builds the test binary and launches it with the filter and
/// `--nocapture`: only the matching test runs, and its output shows.
#[test]
fn test_launches_the_test_binary_with_the_filter()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        let output = ferros_in(&dir, "test prints_in --no-tui -c continue");
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.starts_with("launched process "), "{stdout}");
        assert!(
            stdout.contains("output of prints_in_a_test"),
            "--nocapture shows output: {stdout}"
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        assert!(!stdout.contains("fails_when_run"), "the filter left it out: {stdout}");
        assert!(stdout.contains("process exited with status 0"), "{stdout}");
    });
}

/// Two binaries (or two test binaries) are an error that lists the flag picking each;
/// `--bin` and `--test` then pick one. With `--json` the error is a contract v1 line.
#[test]
fn several_candidates_name_the_flag_that_picks_each()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        write(&dir.join("src/bin/other.rs"), "fn main() { println!(\"other ran\"); }\n");
        write(
            &dir.join("tests/it.rs"),
            "#[test]\nfn integration() { println!(\"integration ran\"); }\n",
        );
        let output = ferros_in(&dir, "run --no-tui -c continue");
        let stderr = text(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(
            stderr.contains("error: ferros run: the build produced 2 binaries; pick one:"),
            "{stderr}"
        );
        assert!(stderr.contains("\n  ferros run --bin app"), "{stderr}");
        assert!(stderr.contains("\n  ferros run --bin other"), "{stderr}");

        let output = ferros_in(&dir, "run --bin other --no-tui -c continue");
        let stdout = text(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", text(&output.stderr));
        assert!(stdout.contains("other ran"), "{stdout}");

        let output = ferros_in(&dir, "test --json -c continue");
        let stdout = text(&output.stdout);
        assert!(!output.status.success(), "{stdout}");
        let error: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON line");
        assert_eq!(error["error"]["code"], "invalid_argument", "{stdout}");
        let message = error["error"]["message"].as_str().expect("message");
        assert!(message.contains("\n  ferros test --test it"), "{message}");
        assert!(message.contains("\n  ferros test --bin app"), "{message}");
        assert!(message.contains("\n  ferros test --bin other"), "{message}");

        let output = ferros_in(&dir, "test --test it --no-tui -c continue");
        let stdout = text(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", text(&output.stderr));
        assert!(stdout.contains("integration ran"), "{stdout}");
    });
}

/// A package with two binaries that sets `default-run` (#1228): `ferros run` launches
/// that binary, as `cargo run` does, instead of asking for `--bin`; `--bin` still picks
/// the other.
#[test]
fn run_launches_the_default_run_binary()
{
    run(|t| {
        let dir = cargo_project(t, &[("src/bin/other.rs", "fn main() { println!(\"other ran\"); }\n")]);
        write(
            &dir.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\ndefault-run = \"other\"\n\n[workspace]\n",
        );
        let output = ferros_in(&dir, "run --no-tui -c continue");
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("other ran"), "{stdout}");
        assert!(!stderr.contains("pick one"), "{stderr}");

        let output = ferros_in(&dir, "run --bin app --no-tui -c continue");
        let stdout = text(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", text(&output.stderr));
        assert!(stdout.contains("app ran with []"), "{stdout}");
    });
}

/// A build that fails stops before any launch, with Cargo's diagnostics on stderr.
#[test]
fn a_failed_build_launches_nothing()
{
    run(|t| {
        let dir = cargo_project(t, &[("src/bin/broken.rs", "fn main() { not_a_function(); }\n")]);
        let output = ferros_in(&dir, "run --bin broken --no-tui -c continue");
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(!output.status.success(), "{stdout}\n{stderr}");
        assert!(!stdout.contains("launched process"), "{stdout}");
        assert!(stderr.contains("not_a_function"), "Cargo's diagnostic: {stderr}");
        assert!(stderr.contains("error: ferros run: cargo build failed"), "{stderr}");
    });
}

/// `cargo <subcommand> <flag> <value> <rest>` (`rest` split at whitespace) in `dir`, without
/// the settings of the nextest run and the Cargo runner this test itself runs under. The build
/// is incremental, Cargo's default for `dev`: CI turns that off with `CARGO_INCREMENTAL=0`.
fn cargo_in(dir: &Path, subcommand: &str, (flag, value): (&str, &str), rest: &str) -> Output
{
    let mut command = Command::new("cargo");
    for name in test_run_settings() {
        command.env_remove(name);
    }
    command
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env("CARGO_INCREMENTAL", "1")
        .args(subcommand.split_whitespace())
        .args([flag, value])
        .args(rest.split_whitespace())
        .stdin(Stdio::null())
        .output()
        .expect("run cargo")
}

/// Assert that `output` is a Ferros session that stopped in `prints_in_a_test` and then ran
/// that one test to its end.
fn assert_stopped_in_the_test(output: &Output)
{
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("stopped: breakpoint 1 at "), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("fails_when_run"), "only the named test: {stdout}");
    assert!(stdout.contains("process exited with status 0"), "{stdout}\n{stderr}");
}

/// `cargo nextest run --debugger "ferros launch ..." NAME` runs `ferros launch BINARY --exact
/// NAME --nocapture`, and stops at a breakpoint in the test (#1395).
#[test]
fn launch_works_as_the_nextest_debugger()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        let ferros = transcript::ferros_bin().display();
        let debugger = format!("'{ferros}' launch --no-tui -c 'break app::prints_in_a_test' -c continue -c continue");
        let output = cargo_in(&dir, "nextest run", ("--debugger", &debugger), "prints_in_a_test");
        assert_stopped_in_the_test(&output);
    });
}

/// `ferros launch` as Cargo's `target.<triple>.runner`: `cargo test NAME` stops at a
/// breakpoint in the test, and `cargo run -- ARGS` passes ARGS to the program (#1395).
#[test]
fn launch_works_as_a_cargo_runner()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        let runner = |commands: &[&str]| {
            let mut words = vec![transcript::ferros_bin().display().to_string()];
            words.extend(["launch", "--no-tui"].map(str::to_owned));
            for command in commands {
                words.extend(["-c".to_owned(), (*command).to_owned()]);
            }
            // A Rust list of strings prints as a TOML array.
            format!("target.aarch64-apple-darwin.runner={words:?}")
        };

        let config = runner(&["break app::prints_in_a_test", "continue", "continue"]);
        let output = cargo_in(&dir, "test", ("--config", &config), "prints_in_a_test");
        assert_stopped_in_the_test(&output);

        let config = runner(&["continue"]);
        let output = cargo_in(&dir, "run", ("--config", &config), "-- --json two");
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("app ran with [\"--json\", \"two\"]"), "{stdout}");
    });
}

/// The program's lines in a session that ran it to a successful end.
fn assert_ran(output: &Output) -> String
{
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("process exited with status 0"), "{stdout}\n{stderr}");
    stdout
}

/// The message of a session refused before anything was launched.
fn assert_refused(output: &Output) -> String
{
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    assert!(!stdout.contains("launched process"), "{stdout}\n{stderr}");
    stderr
}

/// A workspace with one member `m`, and `files` under it, started from the workspace root.
fn workspace(t: &TestContext, files: &[(&str, &str)]) -> PathBuf
{
    let dir = scratch::create_dir("ferros-cargo-workspace");
    t.remove_on_cleanup(dir.clone());
    write(&dir.join("Cargo.toml"), "[workspace]\nmembers = [\"m\"]\nresolver = \"2\"\n");
    write(
        &dir.join("m/Cargo.toml"),
        "[package]\nname = \"m\"\nversion = \"0.7.0\"\nedition = \"2021\"\n",
    );
    for (path, contents) in files {
        write(&dir.join("m").join(path), contents);
    }
    dir
}

/// `cargo test` starts a test in its package's directory, wherever Cargo was called: a test
/// that reads `data/f.txt` passes under `ferros test` from the workspace root too (#1396).
#[test]
fn workspace_test_reads_its_package_directory()
{
    run(|t| {
        let test = "#[test]\nfn reads_file() {\n    assert_eq!(std::fs::read_to_string(\"data/f.txt\").unwrap().trim(), \
                    \"hi\");\n}\n";
        let dir = workspace(t, &[("tests/reads.rs", test)]);
        write(&dir.join("m/data/f.txt"), "hi\n");
        let output = ferros_in(&dir, "test --test reads -c continue reads_file");
        assert!(assert_ran(&output).contains("1 passed"), "{}", text(&output.stdout));
    });
}

/// A program linked to the standard library as a `dylib` finds it through the library path
/// Cargo sets, and runs instead of dying in the loader (#1396).
#[test]
fn program_linking_a_dylib_starts()
{
    run(|t| {
        let config = "[build]\nrustflags = [\"-C\", \"prefer-dynamic\"]\n";
        let dir = cargo_project(t, &[(".cargo/config.toml", config)]);
        let stdout = assert_ran(&ferros_in(&dir, "run -c continue -- one"));
        assert!(stdout.contains("app ran with [\"one\"]"), "{stdout}");
    });
}

/// A program that prints its working directory's name and what Cargo tells it at run time.
const PRINTS_ITS_START: &str = r#"fn main()
{
    let var = |name| std::env::var(name).unwrap_or_else(|_| "unset".to_owned());
    let dir = std::env::current_dir().unwrap();
    println!("dir={}", dir.file_name().unwrap().to_str().unwrap());
    println!("name={} version={}", var("CARGO_PKG_NAME"), var("CARGO_PKG_VERSION"));
    println!("manifest={}", var("CARGO_MANIFEST_DIR"));
}
"#;

/// The run-time `CARGO_*` variables are set and `ferros run` keeps the caller's directory, as
/// `cargo run` does; `--cwd` and `--env` still win (#1396).
#[test]
fn run_sets_what_cargo_sets_and_ferros_flags_win()
{
    run(|t| {
        let dir = workspace(t, &[("src/main.rs", PRINTS_ITS_START)]);
        let root = dir.canonicalize().expect("the workspace");
        let stdout = assert_ran(&ferros_in(&dir, "run -c continue"));
        let name = root.file_name().and_then(|name| name.to_str()).expect("a name");
        assert!(stdout.contains(&format!("dir={name}\n")), "{stdout}");
        assert!(stdout.contains("name=m version=0.7.0\n"), "{stdout}");
        let manifest = format!("manifest={}\n", root.join("m").display());
        assert!(stdout.contains(&manifest), "{stdout}");

        let stdout = assert_ran(&ferros_in(&dir, "run -c continue --cwd m/src --env CARGO_PKG_NAME=mine"));
        assert!(stdout.contains("dir=src\n"), "{stdout}");
        assert!(stdout.contains("name=mine version=0.7.0\n"), "{stdout}");
    });
}

/// `--features`, `--profile` and `--target` reach Cargo for the build and the run (#1396).
#[test]
fn run_takes_cargos_build_flags()
{
    run(|t| {
        let main = "fn main() { println!(\"extra={} debug={}\", cfg!(feature = \"extra\"), cfg!(debug_assertions)); }\n";
        let dir = workspace(t, &[("src/main.rs", main)]);
        write(
            &dir.join("m/Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.7.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
        );
        let args = "run --features extra --profile release --target aarch64-apple-darwin -c continue";
        let stdout = assert_ran(&ferros_in(&dir, args));
        assert!(stdout.contains("extra=true debug=false"), "{stdout}");
        assert!(dir.join("target/aarch64-apple-darwin/release/m").is_file());
    });
}

/// `ferros test --bench NAME` debugs a benchmark target's tests, as `cargo test --bench` runs
/// them (#1396).
#[test]
fn test_takes_a_bench_target()
{
    run(|t| {
        let bench = "#[test]\nfn in_the_bench() { println!(\"bench ran\"); }\n";
        let dir = cargo_project(t, &[("benches/speed.rs", bench)]);
        let stdout = assert_ran(&ferros_in(&dir, "test --bench speed -c continue"));
        assert!(stdout.contains("bench ran"), "{stdout}");
    });
}

/// `cargo test NAME` starts every test binary; `ferros test --test it NAME` starts only `it`
/// (#1396). The other target writes a file when it starts.
#[test]
fn a_filter_starts_only_the_chosen_test_program()
{
    run(|t| {
        let other = "fn main() { std::fs::write(\"started\", \"\").unwrap(); }\n";
        let it = "#[test]\nfn chosen() {}\n#[test]\nfn left_out() {}\n";
        let dir = workspace(t, &[("tests/other.rs", other)]);
        write(&dir.join("m/tests/it.rs"), it);
        write(
            &dir.join("m/Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.7.0\"\nedition = \"2021\"\n\n[[test]]\nname = \"other\"\nharness = \
             false\n",
        );
        let stdout = assert_ran(&ferros_in(&dir, "test --test it -c continue chosen"));
        assert!(
            stdout.contains("1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out"),
            "{stdout}"
        );
        assert_eq!(stdout.matches("launched process").count(), 1, "{stdout}");
        assert!(!dir.join("m/started").exists(), "the other test program started");
    });
}

/// Input piped to `ferros run -c ...` is the program's; with no commands it is refused, and
/// never read as commands (#1396).
#[test]
fn piped_input_reaches_the_program_or_is_refused()
{
    run(|t| {
        let main = "fn main() { println!(\"read {:?}\", std::io::read_to_string(std::io::stdin()).unwrap()); }\n";
        let dir = workspace(t, &[("src/main.rs", main)]);
        let piped = |args: &str| {
            let mut child = ferros_command_in(&dir, args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("run ferros");
            // A refused session can be gone already: a broken pipe is fine.
            let _ = child.stdin.take().expect("stdin").write_all(b"continue\n");
            child.wait_with_output().expect("ferros output")
        };
        let stdout = assert_ran(&piped("run --no-tui -c continue"));
        assert!(stdout.contains("read \"continue\\n\""), "{stdout}");
        let output = piped("run --json -c continue");
        // The program's output is a JSON string in an event.
        let stdout = text(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", text(&output.stderr));
        assert!(stdout.contains(r#"read \"continue\\n\""#), "{stdout}");

        for command in ["run", "test"] {
            let stderr = assert_refused(&piped(&format!("{command} --no-tui")));
            assert!(
                stderr.contains(&format!("error: ferros {command}: stdin is not a terminal")),
                "{stderr}"
            );
            assert!(stderr.contains("-c CMD"), "the way out: {stderr}");
        }
    });
}

/// A project with its own Cargo runner, set for the target or by a matching `cfg()`, as a
/// string or an array, in a file or the environment, is refused with the setting's name
/// (#1396). The runner is never called.
#[test]
fn a_projects_own_runner_is_not_replaced()
{
    run(|t| {
        let dir = workspace(t, &[("src/main.rs", "fn main() {}\n")]);
        write(
            &dir.join("m/Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.7.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
        );
        let root = dir.canonicalize().expect("the workspace");
        let called = root.join("runner-called");
        write(&dir.join("runner.sh"), &format!("#!/bin/sh\ntouch '{}'\n", called.display()));
        let runner = format!("/bin/sh {}/runner.sh", root.display());
        let array = format!("[\"/bin/sh\", \"{}/runner.sh\"]", root.display());
        let config = dir.join(".cargo/config.toml");
        let triple = "target.aarch64-apple-darwin.runner";
        let refused = |key: &str, value: &str, way_out: &str| {
            write(&config, &format!("{key} = {value}\n"));
            let stderr = assert_refused(&ferros_in(&dir, "run -c continue"));
            let file = root.join(".cargo/config.toml");
            assert!(stderr.contains(&format!("{key} in {}", file.display())), "{stderr}");
            assert!(
                stderr.contains(&format!("cargo run --bin m --config '{triple}={way_out}'")),
                "the way out: {stderr}"
            );
        };
        refused(triple, &format!("{runner:?}"), "\"ferros launch\"");
        refused(triple, &array, "[\"ferros\",\"launch\"]");
        refused("target.'cfg(unix)'.runner", &format!("{runner:?}"), "[\"ferros\",\"launch\"]");
        // A build directory inside the target directory is no target triple.
        let build = format!("build.build-dir = \"target/inner\"\n{triple} = {runner:?}\n");
        write(&config, &build);
        let stderr = assert_refused(&ferros_in(&dir, "test -F extra -c continue some_test"));
        let way_out =
            format!("cargo test --bin m --features extra --config '{triple}=\"ferros launch\"' -- some_test --nocapture");
        assert!(stderr.contains(&way_out), "{stderr}");
        std::fs::remove_file(&config).expect("remove the config");

        let variable = "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER";
        let output = ferros_command_in(&dir, "run -c continue")
            .env(variable, &runner)
            .output()
            .expect("run ferros");
        assert!(assert_refused(&output).contains(variable));
        assert!(!called.exists(), "the project's runner was called");
    });
}

/// Only the runner of the target being built counts (#1396): another target's is ignored, and
/// `--target` or `build.target` finds the one for that target.
#[test]
fn the_runner_of_the_built_target_counts()
{
    run(|t| {
        let dir = workspace(t, &[("src/main.rs", "fn main() { println!(\"m ran\"); }\n")]);
        let config = dir.join(".cargo/config.toml");
        let other = "[target.x86_64-apple-darwin]\nrunner = \"/usr/bin/false\"\n[target.'cfg(windows)']\nrunner = \
                     \"/usr/bin/false\"\n";
        write(&config, other);
        for args in ["run -c continue", "run --target aarch64-apple-darwin -c continue"] {
            assert!(assert_ran(&ferros_in(&dir, args)).contains("m ran"));
        }

        write(&config, "[target.aarch64-apple-darwin]\nrunner = \"/usr/bin/false\"\n");
        let stderr = assert_refused(&ferros_in(&dir, "run --target aarch64-apple-darwin -c continue"));
        assert!(stderr.contains("target.aarch64-apple-darwin.runner in "), "{stderr}");
    });
}

/// The terminal UI of a program Cargo described (`ferros run`) and of one Cargo starts itself
/// (`ferros launch --tui` as its runner): it opens, runs the program, and gives the terminal
/// back (#1396).
#[test]
fn the_terminal_ui_works_with_cargo()
{
    run(|t| {
        let dir = cargo_project(t, &[]);
        let target = dir.join("target").display().to_string();
        let env = [("CARGO_TARGET_DIR", target.as_str())];
        let unset = test_run_settings();
        let words = |line: &str| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let ferros = transcript::ferros_bin();

        let runner = format!(
            "target.aarch64-apple-darwin.runner=[{:?}, \"launch\", \"--tui\"]",
            ferros.display().to_string()
        );
        let mut through_cargo = words("run --config");
        through_cargo.push(runner);
        let opens = |program: &Path, mut args: Vec<String>| {
            let tag = t.tag();
            args.extend(["--".to_owned(), tag.as_str().to_owned()]);
            let mut tui = TuiScreen::program_in(&tag, &dir, program, &args, &env, &unset);
            tui.wait_for(r"STOPPED", TIMEOUT);
            tui.send_keys(b"c");
            tui.wait_for(r"EXITED", TIMEOUT);
            tui.send_keys(b"6");
            tui.wait_for(r"app ran with", TIMEOUT);
            tui.send_keys(b"q");
            assert!(tui.wait_exit().success(), "{}", tui.dump());
            assert!(tui.terminal_modes().has("icanon"), "{}", tui.dump());
        };
        opens(ferros, words("run"));
        opens(Path::new("cargo"), through_cargo);
    });
}

/// PR #1509: a workspace built by plain `cargo build` with `debug = 1`. Its build is
/// incremental, so no unit's name has the crate's name, and each crate has several units: the
/// debug console gets one note for each crate, which names the crate's root file.
#[test]
fn a_cargo_build_without_variable_information_names_each_crate_once()
{
    run(|t| {
        let dir = scratch::create_dir("ferros-variable-info-workspace");
        t.remove_on_cleanup(dir.clone());
        let dir = dir.canonicalize().expect("resolve the scratch directory");
        let manifest = "[workspace]\nmembers = [\"app\", \"one\", \"two\"]\nresolver = \"2\"\n\n[profile.dev]\ndebug = 1\n";
        write(&dir.join("Cargo.toml"), manifest);
        let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        for name in ["one", "two"] {
            write(&dir.join(name).join("Cargo.toml"), &package(name));
            let library = "pub mod inner { pub fn leaf(x: i32) -> i32 { let y = x + 1; y } }\npub mod outer { pub fn \
                           call(x: i32) -> i32 { let y = super::inner::leaf(x); y } }\n";
            write(&dir.join(name).join("src/lib.rs"), library);
        }
        let dependencies = "[dependencies]\none = { path = \"../one\" }\ntwo = { path = \"../two\" }\n";
        write(&dir.join("app/Cargo.toml"), &format!("{}{dependencies}", package("app")));
        let main = "mod run { pub fn both(x: i32) -> i32 { let y = one::outer::call(x); two::outer::call(y) } }\nfn main() \
                    { let x = 1; println!(\"{}\", run::both(x)); }\n";
        write(&dir.join("app/src/main.rs"), main);
        let output = cargo_in(&dir, "build", ("--color", "never"), "--offline");
        assert!(output.status.success(), "{}", text(&output.stderr));

        let mut dap = DapClient::start();
        let mut ok = |command: &str, arguments: Value| {
            let response = dap.request(command, arguments);
            assert_eq!(response["success"], true, "{command}: {response}");
            response["body"].clone()
        };
        ok("initialize", json!({"adapterID": "ferros"}));
        ok("launch", json!({"program": dir.join("target/debug/app")}));
        let breakpoints = json!([{"name": "one::inner::leaf"}, {"name": "two::inner::leaf"}]);
        ok("setFunctionBreakpoints", json!({"breakpoints": breakpoints}));
        ok("configurationDone", Value::Null);
        for stop in 0..2 {
            let thread = dap.wait_event("stopped")["body"]["threadId"].clone();
            let stack = dap.request("stackTrace", json!({"threadId": thread}));
            let mut read = 0;
            for frame in stack["body"]["stackFrames"].as_array().expect("frames") {
                let ours = frame["source"]["path"]
                    .as_str()
                    .is_some_and(|path| Path::new(path).starts_with(&dir));
                if !ours {
                    continue;
                }
                let scopes = dap.request("scopes", json!({"frameId": frame["id"]}));
                let locals = scopes["body"]["scopes"][0]["variablesReference"].clone();
                let variables = dap.request("variables", json!({"variablesReference": locals}));
                assert_eq!(variables["body"]["variables"], json!([]), "{variables}");
                read += 1;
            }
            assert_eq!(read, 4, "leaf, call, both and main: {stack}");
            if stop == 0 {
                dap.request("continue", json!({"threadId": thread}));
            }
        }
        // Its answer comes after the console output of the last `variables`.
        dap.request("threads", Value::Null);
        let notes: Vec<Value> = dap
            .received()
            .iter()
            .filter(|message| message["event"] == "output" && message["body"]["category"] == "console")
            .map(|message| message["body"]["output"].clone())
            .collect();
        let expected: Vec<Value> = ["one/src/lib.rs", "app/src/main.rs", "two/src/lib.rs"]
            .iter()
            .map(|root| {
                let who = format!("the crate at {}", dir.join(root).display());
                json!(format!("note: {}\n", variable_info::notice(&who)))
            })
            .collect();
        assert_eq!(notes, expected);
        assert_eq!(dap.request("disconnect", Value::Null)["success"], true);
    });
}
