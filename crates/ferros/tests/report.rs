//! End-to-end CLI tests for `ferros report`.
//!
//! Runs the real `ferros` binary for text output, `--json`, `--target`, error codes,
//! redaction, and an unsigned copy's entitlement check.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// Removes a test's temp directory even when an assertion panics.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> (PathBuf, RemoveOnDrop)
{
    let dir = std::env::temp_dir().join(format!("ferros-report-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    (dir.clone(), RemoveOnDrop(dir))
}

fn run_ferros(bin: &Path, args: &[&str], home: &Path) -> Output
{
    Command::new(bin)
        .args(args)
        .env("HOME", home)
        .env("FERROS_REPORT_SENTINEL_SECRET", "do-not-leak-env-928")
        .env_remove("RUST_LOG")
        .env_remove("FERROS_LOG_FILE")
        .env_remove("FERROS_LOG_FORMAT")
        .output()
        .expect("run ferros")
}

#[test]
fn report_text_prints_sections_issue_url_and_redacts_home()
{
    let (home, _cleanup) = scratch("text");
    let output = run_ferros(Path::new(env!("CARGO_BIN_EXE_ferros")), &["report"], &home);
    assert!(
        output.status.success(),
        "ferros report failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ferros report"), "{stdout}");
    assert!(stdout.contains("ferros:"), "{stdout}");
    assert!(stdout.contains("system:"), "{stdout}");
    assert!(stdout.contains("tools:"), "{stdout}");
    assert!(stdout.contains("logs:   ~/.ferros"), "{stdout}");
    let last = stdout.trim_end().lines().last().unwrap_or_default();
    assert_eq!(
        last, "To file an issue, paste the output above at: https://github.com/JamalLyons/ferros/issues/new",
        "default text should end with one short issue link:\n{stdout}"
    );
    assert!(!stdout.contains("issues/new?"), "no prefilled URL by default:\n{stdout}");
    assert!(
        !stdout.contains(&home.display().to_string()),
        "home directory leaked into text report:\n{stdout}"
    );
    assert!(
        !stdout.contains("do-not-leak-env-928"),
        "environment variable leaked into text report:\n{stdout}"
    );
    // Read-only: must not create ~/.ferros.
    assert!(!home.join(".ferros").exists(), "ferros report should not create ~/.ferros");
}

#[test]
fn report_issue_url_flag_prints_prefilled_url()
{
    let (home, _cleanup) = scratch("issue-url");
    let output = run_ferros(
        Path::new(env!("CARGO_BIN_EXE_ferros")),
        &["report", "--issue-url", "permission_denied"],
        &home,
    );
    assert!(
        output.status.success(),
        "ferros report --issue-url failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let last = stdout.trim_end().lines().last().unwrap_or_default();
    assert!(
        last.starts_with("https://github.com/JamalLyons/ferros/issues/new?title=Bug%20report%20%28permission_denied%29"),
        "{stdout}"
    );
    assert!(!stdout.contains(&home.display().to_string()), "{stdout}");
}

#[test]
fn report_json_prints_stable_object_and_redacts_home()
{
    let (home, _cleanup) = scratch("json");
    let output = run_ferros(Path::new(env!("CARGO_BIN_EXE_ferros")), &["report", "--json"], &home);
    assert!(
        output.status.success(),
        "ferros report --json failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|err| panic!("invalid JSON: {err}\n{stdout}"));
    assert_eq!(value["type"], "report");
    assert_eq!(value["schema"], 1);
    assert!(value["ferros"]["version"].is_string());
    assert!(value["ferros"]["profile"].is_string());
    assert!(value["system"]["os"].is_string());
    assert!(value["system"]["arch"].is_string());
    assert!(value["tools"].is_object());
    assert!(value["checks"].is_array());
    assert_eq!(value["logs"], "~/.ferros");
    assert_eq!(value["target"], Value::Null);
    assert_eq!(value["code"], Value::Null);
    assert!(!stdout.contains(&home.display().to_string()));
    assert!(!stdout.contains("do-not-leak-env-928"));
}

#[test]
fn report_records_error_code_known_and_unknown()
{
    let (home, _cleanup) = scratch("code");
    let bin = Path::new(env!("CARGO_BIN_EXE_ferros"));

    let known = run_ferros(bin, &["report", "--json", "permission_denied"], &home);
    assert!(known.status.success());
    let value: Value = serde_json::from_slice(&known.stdout).expect("valid json");
    assert_eq!(value["code"], "permission_denied");

    let custom = run_ferros(bin, &["report", "--json", "custom_code_928"], &home);
    assert!(custom.status.success());
    let value: Value = serde_json::from_slice(&custom.stdout).expect("valid json");
    assert_eq!(value["code"], "custom_code_928");
}

#[test]
fn report_target_inspects_existing_and_missing_binaries()
{
    let (home, _cleanup) = scratch("target");
    let bin = Path::new(env!("CARGO_BIN_EXE_ferros"));

    let missing_path = home.join("does-not-exist");
    let missing_args = vec!["report", "--json", "--target", missing_path.to_str().unwrap()];
    let missing = run_ferros(bin, &missing_args, &home);
    assert!(
        missing.status.success(),
        "missing target should exit 0: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
    let value: Value = serde_json::from_slice(&missing.stdout).expect("valid json");
    assert_eq!(value["target"]["path"], "~/does-not-exist");
    assert_eq!(value["target"]["exists"], false);
    assert_eq!(value["target"]["executable"], Value::Null);
    assert_eq!(value["target"]["hardened_runtime"], Value::Null);
    assert_eq!(value["target"]["debug_info"], Value::Null);
    assert_eq!(value["target"]["signature"], Value::Null);

    if std::env::consts::OS == "macos" {
        let existing_args = vec!["report", "--json", "--target", "/bin/echo"];
        let existing = run_ferros(bin, &existing_args, &home);
        assert!(existing.status.success());
        let value: Value = serde_json::from_slice(&existing.stdout).expect("valid json");
        assert_eq!(value["target"]["path"], "/bin/echo");
        assert_eq!(value["target"]["exists"], true);
        assert_eq!(value["target"]["executable"], true);
        assert!(value["target"]["signature"].is_string());
        let architecture = value["target"]["architecture"].as_str().expect("architecture");
        assert!(architecture.contains("arm64"), "{architecture}");
        assert_eq!(value["target"]["architecture_warning"], Value::Null);
    }
}

/// An x86_64-only binary is named as such and warned about (issue #1136).
#[test]
fn report_target_warns_on_x86_64_only_binary()
{
    if std::env::consts::OS != "macos" {
        return;
    }
    let (home, _cleanup) = scratch("x86-64");
    let thin = home.join("echo-x86_64");
    let lipo = Command::new("lipo")
        .arg("/bin/echo")
        .args(["-thin", "x86_64", "-output"])
        .arg(&thin)
        .output();
    let Ok(lipo) = lipo else {
        eprintln!("skipping: lipo is not installed");
        return;
    };
    assert!(
        lipo.status.success(),
        "lipo failed: {}",
        String::from_utf8_lossy(&lipo.stderr)
    );

    let bin = Path::new(env!("CARGO_BIN_EXE_ferros"));
    let target = thin.to_str().unwrap();
    let json_args = vec!["report", "--json", "--target", target];
    let json = run_ferros(bin, &json_args, &home);
    assert!(json.status.success());
    let value: Value = serde_json::from_slice(&json.stdout).expect("valid json");
    assert_eq!(value["target"]["architecture"], "x86_64");
    let warning = value["target"]["architecture_warning"].as_str().expect("warning");
    assert!(warning.contains("aarch64-apple-darwin"), "{warning}");

    let text_args = vec!["report", "--target", target];
    let text = run_ferros(bin, &text_args, &home);
    assert!(text.status.success());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("architecture:     x86_64"), "{stdout}");
    assert!(stdout.contains("warning:          x86_64 only:"), "{stdout}");
}

#[test]
fn unsigned_copy_reports_missing_debugger_entitlement()
{
    if std::env::consts::OS != "macos" {
        return;
    }
    let (dir, _cleanup) = scratch("unsigned");
    let dest = dir.join("ferros");
    std::fs::copy(env!("CARGO_BIN_EXE_ferros"), &dest).expect("copy ferros");

    let signed = Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(&dest)
        .output()
        .expect("run codesign");
    assert!(
        signed.status.success(),
        "codesign failed: {}",
        String::from_utf8_lossy(&signed.stderr)
    );

    let output = run_ferros(&dest, &["report", "--json"], &dir);
    assert!(
        output.status.success(),
        "unsigned ferros report --json failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let value: Value = serde_json::from_slice(&output.stdout).expect("valid json");
    let checks = value["checks"].as_array().expect("checks array");
    let entitlement = checks
        .iter()
        .find(|c| c["id"] == "debugger-entitlement")
        .expect("debugger-entitlement check");
    assert_eq!(entitlement["status"], "fail", "{entitlement}");
    assert!(
        entitlement["detail"]
            .as_str()
            .is_some_and(|d| d.contains("com.apple.security.cs.debugger")),
        "{entitlement}"
    );
}

#[test]
fn report_detects_single_and_duplicate_installs_on_path()
{
    let (home, _cleanup) = scratch("install-path");
    let first_dir = home.join("bin_a");
    let second_dir = home.join("bin_b");
    std::fs::create_dir_all(&first_dir).unwrap();
    std::fs::create_dir_all(&second_dir).unwrap();

    let first_bin = first_dir.join("ferros");
    let second_bin = second_dir.join("ferros");
    for fake in [&first_bin, &second_bin] {
        std::fs::write(fake, "#!/bin/sh\n").unwrap();
        let status = Command::new("chmod").args(["+x"]).arg(fake).status().expect("chmod +x");
        assert!(status.success());
    }

    let bin = Path::new(env!("CARGO_BIN_EXE_ferros"));

    // Duplicate PATH entries pointing to the same binary still pass.
    let same_path = std::env::join_paths([&first_dir, &first_dir]).unwrap();
    let single = Command::new(bin)
        .args(["report", "--json"])
        .env("HOME", &home)
        .env("PATH", &same_path)
        .output()
        .expect("run ferros report");
    assert!(single.status.success());
    let value: Value = serde_json::from_slice(&single.stdout).expect("valid json");
    let check = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "install-path")
        .expect("install-path check");
    assert_eq!(check["status"], "pass", "{check}");
    assert_eq!(check["detail"], "~/bin_a/ferros");

    // Two distinct binaries on PATH trigger a warn check with redacted paths and a fix hint.
    let dup_path = std::env::join_paths([&first_dir, &second_dir]).unwrap();
    let dup = Command::new(bin)
        .args(["report", "--json"])
        .env("HOME", &home)
        .env("PATH", &dup_path)
        .output()
        .expect("run ferros report");
    assert!(dup.status.success());
    let value: Value = serde_json::from_slice(&dup.stdout).expect("valid json");
    let check = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "install-path")
        .expect("install-path check");
    assert_eq!(check["status"], "warn", "{check}");
    let detail = check["detail"].as_str().unwrap();
    assert!(detail.contains("~/bin_a/ferros (active)"), "{detail}");
    assert!(detail.contains("~/bin_b/ferros (shadowed)"), "{detail}");
    assert!(check["fix"].as_str().is_some(), "expected fix hint: {check}");
}
