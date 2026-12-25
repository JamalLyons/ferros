//! `ferros run` and `ferros test` (#1142): build a Cargo project's binary or test binary
//! and launch it, with no `target/debug/...` path typed; several candidates are an error
//! that names the `--bin` / `--test` flag for each, unless the package sets `default-run`.
//! The other way round, Cargo and nextest start `ferros launch` themselves (#1395).
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use ferros_tests::harness::{self, TestContext};
use ferros_tests::{scratch, transcript};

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
    transcript::ferros_command()
        .current_dir(dir)
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(args.split_whitespace())
        .stdin(Stdio::null())
        .output()
        .expect("run ferros")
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
/// the settings of the nextest run and the Cargo runner this test itself runs under.
fn cargo_in(dir: &Path, subcommand: &str, (flag, value): (&str, &str), rest: &str) -> Output
{
    let mut command = Command::new("cargo");
    for (name, _) in std::env::vars_os() {
        let ours = name
            .to_str()
            .is_some_and(|name| name.starts_with("NEXTEST") || name.ends_with("_RUNNER"));
        if ours {
            command.env_remove(name);
        }
    }
    command
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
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
