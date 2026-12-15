//! `ferros launch --resign` debugs a re-signed copy of a program macOS will not let a
//! debugger control (issue #1024).
//!
//! Each test makes its own source program in a scratch directory: a fixture signed with the
//! Hardened Runtime and no `get-task-allow`, or a copy of `/bin/echo` that keeps Apple's
//! platform signature. On a host that enforces debugging restrictions, a plain launch of
//! either is refused. A host that does not (GitHub-hosted macOS runners ship with System
//! Integrity Protection disabled, which sets `CSR_ALLOW_TASK_FOR_PID`) allows that launch;
//! the test says so and still checks `--resign`. The copy is kept in the default cache
//! (`$TMPDIR/ferros-resign`), which the test removes afterwards.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ferros_tests::harness::{self, TestContext};
use ferros_tests::transcript::{self, Transcript};
use ferros_tests::{fixture, scratch};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (the build can
/// outlast the harness deadline on a cold runner).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// A canonical scratch directory removed when the test ends.
fn source_dir(t: &TestContext) -> PathBuf
{
    let dir = scratch::create_dir("ferros-resign-source");
    t.remove_on_cleanup(dir.clone());
    std::fs::canonicalize(&dir).expect("canonical scratch directory")
}

/// Runs `program` with `args`, failing the test with its output when it fails; returns stdout
/// and stderr together.
fn tool(program: &str, args: &[&str]) -> String
{
    let output = Command::new(program).args(args).output().expect("run tool");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{program} {args:?} failed: {text}");
    text
}

/// Whether `codesign -dv` output shows the Hardened Runtime flag (`flags=0x10002(adhoc,runtime)`).
fn has_runtime_flag(signature: &str) -> bool
{
    signature
        .lines()
        .filter_map(|line| line.split_once("flags=").map(|(_, flags)| flags))
        .any(|flags| flags.contains("runtime"))
}

/// `codesign -dv` output (flags, identifier) of `path`.
fn signature(path: &Path) -> String
{
    tool("/usr/bin/codesign", &["-dv", path.to_str().expect("UTF-8 path")])
}

/// `lipo -archs` lists `arch` for `path`.
fn assert_arch(path: &Path, arch: &str)
{
    let archs = tool("/usr/bin/lipo", &["-archs", path.to_str().expect("UTF-8 path")]);
    assert!(
        archs.split_whitespace().any(|item| item == arch),
        "{} has slices {archs}, which do not include {arch}",
        path.display()
    );
}

/// `lipo -archs` does not list `arch` for `path`.
fn assert_no_arch(path: &Path, arch: &str)
{
    let archs = tool("/usr/bin/lipo", &["-archs", path.to_str().expect("UTF-8 path")]);
    assert!(
        !archs.split_whitespace().any(|item| item == arch),
        "{} has slices {archs}, which still include {arch}",
        path.display()
    );
}

/// The entitlements embedded in `path`'s signature, as XML.
#[allow(clippy::large_stack_arrays, reason = "one codesign argument list")]
fn entitlements(path: &Path) -> String
{
    tool(
        "/usr/bin/codesign",
        &["-d", "--entitlements", "-", "--xml", path.to_str().expect("UTF-8 path")],
    )
}

/// The copy `ferros` names on stderr (`note: debugging a re-signed copy of <original>:
/// <copy>`), registered for removal with its cache entry.
fn resigned_copy(t: &TestContext, run: &Transcript, original: &Path) -> PathBuf
{
    let prefix = format!("note: debugging a re-signed copy of {}: ", original.display());
    let copy = run
        .stderr
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map_or_else(|| panic!("no re-signed copy named: {run:?}"), PathBuf::from);
    t.remove_on_cleanup(copy.parent().expect("cache entry").to_path_buf());
    copy
}

/// A copy, never the original: outside the source's directory, signed with `get-task-allow`
/// and without the Hardened Runtime.
fn assert_debuggable_copy(copy: &Path, source_dir: &Path)
{
    assert!(copy.is_file(), "{}", copy.display());
    assert!(!copy.starts_with(source_dir), "copy {} is under the source", copy.display());
    assert!(
        entitlements(copy).contains("com.apple.security.get-task-allow"),
        "{}",
        entitlements(copy)
    );
    assert!(!has_runtime_flag(&signature(copy)), "{}", signature(copy));
}

/// Whether this host refuses `task_for_pid` on a Hardened Runtime program without
/// `get-task-allow` and on an Apple platform binary.
///
/// `host_policy::debugging_restrictions_enforced` parses `csrutil status`. Unrecognized
/// output fails the test: skipping the refusal check is only for a host the probe can see
/// does not enforce it.
///
/// # Panics
///
/// Panics when `csrutil` cannot be run or its output is not a status this parser knows.
fn host_enforces_debugging_restrictions() -> bool
{
    let output = Command::new("/usr/bin/csrutil")
        .arg("status")
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("ferros-tests: cannot run csrutil status: {error}"));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "ferros-tests: csrutil status failed ({:?}): {text}",
        output.status
    );
    ferros_tests::host_policy::debugging_restrictions_enforced(&text).unwrap_or_else(|| {
        panic!(
            "ferros-tests: unrecognized csrutil status; cannot tell whether this host refuses restricted binaries:\n{text}"
        )
    })
}

/// On a host that enforces debugging restrictions, `run` must be that refusal
/// (`Permission denied`). A host that does not enforce them, and that allowed the launch,
/// is reported and is not a failure: the `--resign` half of the test still runs. A launch
/// that was refused is checked either way.
fn assert_plain_launch_refused(run: &Transcript)
{
    if !host_enforces_debugging_restrictions() && run.status.success() {
        eprintln!(
            "ferros-tests: this host does not enforce debugging restrictions (csrutil status), so a plain launch of a \
             restricted binary was allowed; not failing the refusal check"
        );
        return;
    }
    assert!(!run.status.success(), "{run:?}");
    assert!(run.stderr.contains("Permission denied"), "{run:?}");
}

/// A fixture signed with the Hardened Runtime and no `get-task-allow` refuses a plain
/// launch on a host that enforces debugging restrictions; `--resign` launches a copy, stops
/// at a source breakpoint in it, and the hardened original stays byte-for-byte and
/// signature-for-signature unchanged.
#[test]
#[allow(clippy::large_stack_arrays, reason = "one codesign argument list")]
fn resign_debugs_a_copy_of_a_hardened_fixture()
{
    run(|t| {
        let tag = t.tag();
        let hello = fixture!("hello");
        let dir = source_dir(t);
        let hardened = dir.join("hardened-hello");
        std::fs::copy(hello.path(), &hardened).expect("copy fixture");
        let dsym = format!("{}.dSYM", hardened.display());
        tool("/usr/bin/ditto", &[hello.dsym_path().to_str().expect("UTF-8 path"), &dsym]);
        let hardened_str = hardened.to_str().expect("UTF-8 path");
        tool(
            "/usr/bin/codesign",
            &["--force", "--sign", "-", "--options", "runtime", hardened_str],
        );
        let original_signature = signature(&hardened);
        assert!(has_runtime_flag(&original_signature), "{original_signature}");
        assert!(
            !entitlements(&hardened).contains("get-task-allow"),
            "{}",
            entitlements(&hardened)
        );
        let original_bytes = std::fs::read(&hardened).expect("read original");
        let fixture = hello.at(&hardened);

        let refused = transcript::launch_batch(&tag, &fixture, &[], &["status"]);
        assert_plain_launch_refused(&refused);
        // The hint is part of the refusal. A host that allowed the launch has nothing to hint.
        if !refused.status.success() {
            assert!(refused.stderr.contains("`ferros launch --resign <program>`"), "{refused:?}");
        }

        let line = hello.marker_line("hello_print");
        let break_at = format!("break hello.rs:{line}");
        let commands = [break_at.as_str(), "continue", "continue"];
        let run = transcript::launch_batch_with(&tag, &fixture, &["--resign"], &[], &commands, None);
        assert!(run.status.success(), "{run:?}");
        assert!(run.stdout.contains("stopped: breakpoint 1 at "), "{run:?}");
        assert!(run.stdout.contains(&format!("/fixtures/hello.rs:{line}\n")), "{run:?}");
        assert!(run.stdout.contains("hello from ferros fixture\n"), "{run:?}");
        assert!(run.stdout.contains("process exited with status 0\n"), "{run:?}");

        let copy = resigned_copy(t, &run, &hardened);
        assert_debuggable_copy(&copy, &dir);
        assert_eq!(std::fs::read(&hardened).expect("reread original"), original_bytes);
        assert_eq!(signature(&hardened), original_signature);

        // An unchanged program reuses its copy.
        let again = transcript::launch_batch_with(&tag, &fixture, &["--resign"], &[], &["status"], None);
        assert!(again.status.success(), "{again:?}");
        assert_eq!(resigned_copy(t, &again, &hardened), copy);
    });
}

/// A copy of `/bin/echo` keeps Apple's platform signature, so a plain launch is refused on
/// a host that enforces debugging restrictions; `--resign` runs a re-signed copy of it to exit.
/// The copy is not arm64e: an ad-hoc signature on that slice is killed by AMFI.
#[test]
fn resign_debugs_a_copy_of_a_platform_binary()
{
    run(|t| {
        let tag = t.tag();
        let dir = source_dir(t);
        let echo = dir.join("echo");
        std::fs::copy("/bin/echo", &echo).expect("copy /bin/echo");
        let original_signature = signature(&echo);
        assert!(original_signature.contains("Platform identifier"), "{original_signature}");
        assert_arch(&echo, "arm64e");
        // Only the path matters here: launches pass the tag as the last argument.
        let fixture = fixture!("hello").at(&echo);

        let refused = transcript::launch_batch(&tag, &fixture, &[], &["status"]);
        assert_plain_launch_refused(&refused);

        let run = transcript::launch_batch_with(&tag, &fixture, &["--resign"], &["resigned-echo"], &["continue"], None);
        assert!(run.status.success(), "{run:?}");
        assert!(run.stdout.contains(&format!("resigned-echo {}\n", tag.as_str())), "{run:?}");
        assert!(run.stdout.contains("process exited with status 0\n"), "{run:?}");

        let copy = resigned_copy(t, &run, &echo);
        assert_debuggable_copy(&copy, &dir);
        assert_no_arch(&copy, "arm64e");
        assert_eq!(signature(&echo), original_signature);
    });
}
