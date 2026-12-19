//! `ferros setup` signs an unsigned `ferros` with the debugger entitlement (issue #1108).
//!
//! The binary under test is a copy of the signed [`transcript::ferros_bin`], re-signed with
//! `codesign --sign -` and no entitlements, as `cargo install ferros` leaves it. Signing the
//! copy, not the shared binary, keeps the other tests' `ferros` untouched.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use ferros_tests::{fixture, harness, scratch, transcript};

/// Run `ferros` at `bin` with `args`, stdin closed and no user config.
fn ferros(bin: &Path, args: &[&str]) -> Output
{
    Command::new(bin)
        .args(args)
        .env("XDG_CONFIG_HOME", transcript::no_config_home())
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("run {} {args:?}: {err}", bin.display()))
}

fn text(bytes: &[u8]) -> String
{
    String::from_utf8_lossy(bytes).into_owned()
}

/// The `report --json` check with `id`.
fn report_check(bin: &Path, id: &str) -> serde_json::Value
{
    let output = ferros(bin, &["report", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|err| panic!("report --json: {err}\n{}", text(&output.stdout)));
    report["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["id"] == id))
        .cloned()
        .unwrap_or_else(|| panic!("no {id} check in {report}"))
}

#[test]
fn setup_signs_an_unsigned_copy_then_it_reaches_a_breakpoint()
{
    let source = transcript::ferros_bin().to_path_buf();
    harness::run(move |t| {
        let dir = scratch::create_dir("ferros-setup");
        let tag = t.tag();
        t.remove_on_cleanup(dir.clone());
        let bin = dir.join("ferros");
        std::fs::copy(&source, &bin).expect("copy ferros");
        let stripped = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bin)
            .output()
            .expect("run codesign");
        assert!(stripped.status.success(), "codesign: {}", text(&stripped.stderr));

        // Unsigned: the report names `ferros setup` as the fix.
        let check = report_check(&bin, "debugger-entitlement");
        assert_eq!(check["status"], "fail", "{check}");
        assert_eq!(check["fix"], "ferros setup", "{check}");

        let first = ferros(&bin, &["setup"]);
        assert!(first.status.success(), "setup failed: {}", text(&first.stderr));
        assert!(text(&first.stdout).starts_with("signed "), "{}", text(&first.stdout));
        let again = ferros(&bin, &["setup"]);
        assert!(again.status.success(), "setup again failed: {}", text(&again.stderr));
        assert!(text(&again.stdout).contains("nothing to do"), "{}", text(&again.stdout));

        let check = report_check(&bin, "debugger-entitlement");
        assert_eq!(check["status"], "pass", "{check}");

        let hello = fixture!("hello");
        let break_at = format!("break hello.rs:{}", hello.marker_line("hello_print"));
        let mut launch = Command::new(&bin);
        launch
            .env("XDG_CONFIG_HOME", transcript::no_config_home())
            .args(["launch", "--command"])
            .arg(&break_at)
            .args(["--command", "continue"])
            .arg(hello.path())
            .arg("--")
            .arg(tag.as_str())
            .stdin(Stdio::null());
        // Batch mode: ferros runs the commands, kills the fixture, and exits; the harness
        // deadline bounds a hang.
        let output = launch.output().expect("run ferros launch");
        let stdout = text(&output.stdout);
        let stderr = text(&output.stderr);
        assert!(output.status.success(), "launch failed:\n{stdout}\n{stderr}");
        assert!(!stderr.contains("lacks com.apple.security.cs.debugger"), "{stderr}");
        assert!(stdout.contains("stopped: breakpoint 1 at "), "{stdout}\n{stderr}");
    });
}
