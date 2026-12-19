//! An unsigned `ferros` warns on stderr before `task_for_pid` fails.
//!
//! `just test` runs this process through the Cargo runner with signature checks
//! skipped, and the in-place `target/debug/ferros` may or may not already be
//! signed. The child is a copy re-signed with `codesign --sign -` and no
//! entitlements file, so the warning does not depend on that leftover state.
//! Launch kills the spawned program when `task_for_pid` is refused, so this
//! leaves no fixture behind.
//!
//! Other operating systems skip the body: the CLI may name a platform only from
//! `platform.rs`, so this file does not switch on the host in an attribute.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn unsigned_ferros_warns_before_task_for_pid_fails()
{
    if std::env::consts::OS != "macos" {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferros-unsigned-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let _cleanup = RemoveOnDrop(dir.clone());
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
    let embedded = Command::new("codesign")
        .args(["-d", "--entitlements", "-"])
        .arg(&dest)
        .output()
        .expect("read entitlements");
    let entitlements = String::from_utf8_lossy(&embedded.stdout);
    assert!(
        !entitlements.contains("com.apple.security.cs.debugger"),
        "copy still has the debugger entitlement: {entitlements}"
    );

    let mut child = Command::new(&dest)
        .arg("launch")
        .arg("--command")
        .arg("quit")
        .arg("/bin/echo")
        .env("HOME", &dir)
        .env_remove("RUST_LOG")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn unsigned ferros");
    let started = Instant::now();
    loop {
        if child.try_wait().expect("poll unsigned ferros").is_some() {
            break;
        }
        if started.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("unsigned ferros did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().expect("read unsigned ferros output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let marker = stderr.find("lacks com.apple.security.cs.debugger").unwrap_or_else(|| {
        panic!("missing entitlement warning:\n{stderr}");
    });
    let line_start = stderr[..marker].rfind('\n').map_or(0, |index| index + 1);
    let error_at = stderr
        .find("error:")
        .unwrap_or_else(|| panic!("missing task_for_pid error:\n{stderr}"));
    assert!(line_start < error_at, "warning must precede the error:\n{stderr}");
    let warning_line = stderr[line_start..].lines().next().unwrap_or("");
    assert!(warning_line.starts_with("warning: "), "{warning_line}");
    // A copy outside a ferros checkout and outside Homebrew (#1135): it can sign itself
    // with `ferros setup` (#1108), never the repository's `just` recipes.
    assert!(warning_line.contains("run `ferros setup`"), "{warning_line}");
    assert!(!warning_line.contains("just "), "{warning_line}");
    assert!(warning_line.contains(&dest.display().to_string()), "{warning_line}");
    let error_line = stderr[error_at..].lines().next().unwrap_or("");
    assert!(error_line.contains("task_for_pid"), "{error_line}");
    assert!(error_line.contains("Sign the executable that hosts ferros"), "{error_line}");
    assert!(error_line.contains("codesign --force --sign -"), "{error_line}");
    assert!(!error_line.contains("just sign-debugger"), "{error_line}");
    // Re-signing the target cannot help an unsigned debugger (#1135).
    assert!(!stderr.contains("--resign"), "unsigned ferros suggested --resign:\n{stderr}");
    assert!(!output.status.success(), "unsigned launch succeeded: {stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("lacks com.apple.security.cs.debugger"),
        "warning reached stdout:\n{stdout}"
    );
}

/// Removes the test's temp directory even when an assertion panics.
struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
