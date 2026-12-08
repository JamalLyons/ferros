//! Stable fixture copies (issue #84).
//!
//! Every Cargo command removes and recreates the uplifted `target/debug/ferros-fixture-*`
//! files, so a test that reads or launches them while another Cargo command runs can find
//! them missing. `fixture!` hands out a private copy taken once per test process instead.
#![cfg(target_os = "macos")]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, thread};

use ferros_tests::symbols::{function_address, marker_address};
use ferros_tests::{Fixture, fixture, harness, scratch};

struct Scratch(PathBuf);

impl Scratch
{
    fn new() -> Self
    {
        let path = scratch::create_dir("ferros-staging");
        Self(fs::canonicalize(&path).expect("canonical scratch directory"))
    }
}

impl Drop for Scratch
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_tree(source: &Path, destination: &Path)
{
    fs::create_dir(destination).expect("create directory");
    for entry in fs::read_dir(source).expect("list directory") {
        let from = entry.expect("directory entry").path();
        let to = destination.join(from.file_name().expect("file name"));
        if fs::metadata(&from).expect("metadata").is_dir() {
            copy_tree(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

fn leak(path: &Path) -> &'static str
{
    Box::leak(path.to_str().expect("UTF-8 path").into())
}

/// `fixture!` does not hand out Cargo's uplifted path, but a copy under the test crate's
/// `CARGO_TARGET_TMPDIR` with the same file name and a dSYM next to it.
#[test]
fn fixture_macro_uses_a_stable_copy()
{
    let fixture = fixture!("hello");
    let uplifted = Path::new(env!("CARGO_BIN_EXE_ferros-fixture-hello"));
    let root = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).expect("canonical target tmpdir");
    assert_ne!(fixture.path(), uplifted);
    assert!(fixture.path().starts_with(&root), "{}", fixture.path().display());
    assert_eq!(fixture.path().file_name(), uplifted.file_name());
    assert!(fixture.path().is_file());
    assert!(fixture.dsym_path().join("Contents/Resources/DWARF").is_dir());
    assert_eq!(fixture!("hello").path(), fixture.path(), "staged once per process");
}

/// Once staged, a fixture is read and launched without the built files: removing them,
/// as a concurrent Cargo command does for a moment, changes nothing. The loader reports
/// the copy's path, so `Fixture::path` comparisons still hold.
#[test]
fn staged_fixture_survives_removal_of_the_built_files()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        let built = scratch.0.join("built");
        fs::create_dir(&built).expect("create built directory");
        let executable = built.join("ferros-fixture-hello");
        let original = fixture!("hello");
        fs::copy(original.path(), &executable).expect("copy the executable");
        copy_tree(&original.dsym_path(), &built.join("ferros-fixture-hello.dSYM"));

        let fixture = Fixture::stable("hello", leak(&executable), leak(&scratch.0.join("tmp")));
        fs::remove_dir_all(&built).expect("remove the built files");
        assert!(fixture.path().is_file(), "{}", fixture.path().display());

        let mut d = t.launch(&fixture);
        let images = d.images().expect("images");
        assert!(images.iter().any(|image| image.path == fixture.path()), "{images:?}");
        let main = function_address(&mut d, &fixture, "main");
        let marker = marker_address(&mut d, &fixture, "hello_print");
        assert!(main.value() <= marker.value(), "main {main} after hello_print {marker}");
        d.resume().expect("resume");
        assert!(d.wait_for_stdout("hello from ferros fixture", Duration::from_secs(10)));
    });
}

/// A line-only rebuild can keep the executable UUID while changing its dSYM. Never
/// reuse the old source locations just because the machine code did not change.
#[test]
fn same_executable_with_new_dwarf_gets_a_new_stable_copy()
{
    harness::run(|_| {
        let scratch = Scratch::new();
        let original = fixture!("hello");
        let root = leak(&scratch.0.join("tmp"));
        let mut copies = Vec::new();
        for version in ["before", "after"] {
            let built = scratch.0.join(version);
            fs::create_dir(&built).expect("create built directory");
            let executable = built.join("ferros-fixture-hello");
            fs::copy(original.path(), &executable).expect("copy executable");
            let dsym = built.join("ferros-fixture-hello.dSYM");
            copy_tree(&original.dsym_path(), &dsym);
            if version == "after" {
                // Change a source filename without changing the Mach-O UUID, just as
                // line-table-only changes leave the executable's machine code intact.
                let members = dsym.join("Contents/Resources/DWARF");
                let member = fs::read_dir(members)
                    .expect("DWARF members")
                    .next()
                    .expect("member")
                    .expect("entry")
                    .path();
                let mut bytes = fs::read(&member).expect("read DWARF");
                let offset = bytes
                    .windows(b"hello.rs".len())
                    .position(|bytes| bytes == b"hello.rs")
                    .expect("source filename");
                bytes[offset] = b'j';
                fs::write(member, bytes).expect("write updated DWARF");
            }
            copies.push(Fixture::stable("hello", leak(&executable), root));
        }
        assert_ne!(
            copies[0].path(),
            copies[1].path(),
            "new DWARF must not reuse stale source locations"
        );
        assert_eq!(
            fs::read(copies[0].path()).expect("old executable"),
            fs::read(copies[1].path()).expect("new executable")
        );
        let dwarf = |fixture: &Fixture| {
            let member = fs::read_dir(fixture.dsym_path().join("Contents/Resources/DWARF"))
                .expect("members")
                .next()
                .expect("member")
                .expect("entry");
            fs::read(member.path()).expect("read staged DWARF")
        };
        assert_ne!(dwarf(&copies[0]), dwarf(&copies[1]));
    });
}

struct ReadOnlyGuard(PathBuf);

impl ReadOnlyGuard
{
    fn new(path: PathBuf) -> Self
    {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).expect("mark directory read-only");
        Self(path)
    }
}

impl Drop for ReadOnlyGuard
{
    fn drop(&mut self)
    {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

fn symlink_fixture(source_exe: &Path, dest_dir: &Path) -> PathBuf
{
    fs::create_dir(dest_dir).expect("create symlink directory");
    let file_name = source_exe.file_name().expect("file name");
    let link_exe = dest_dir.join(file_name);
    symlink(source_exe, &link_exe).expect("symlink executable");
    let source_dsym = PathBuf::from(format!("{}.dSYM", source_exe.display()));
    let link_dsym = PathBuf::from(format!("{}.dSYM", link_exe.display()));
    symlink(source_dsym, link_dsym).expect("symlink dSYM");
    link_exe
}

/// An unchanged fixture returns the already-published copy without creating a staging
/// directory or copying files, both when the stat stamp hits and when it misses on an
/// identical binary at a different inode.
#[test]
fn fast_path_reuses_published_fixture_without_copying()
{
    let scratch = Scratch::new();
    let original = fixture!("hello");
    let built = scratch.0.join("built");
    fs::create_dir(&built).expect("create built directory");
    let executable = built.join("ferros-fixture-hello");
    fs::copy(original.path(), &executable).expect("copy executable");
    copy_tree(&original.dsym_path(), &built.join("ferros-fixture-hello.dSYM"));

    let root_path = scratch.0.join("tmp");
    let root = leak(&root_path);
    let first = Fixture::stable("hello", leak(&executable), root);

    // Freeze `<root>/ferros-fixtures` so any staging directory creation or file copy
    // would fail with PermissionDenied.
    let _read_only = ReadOnlyGuard::new(root_path.join("ferros-fixtures"));

    // Same (dev, ino, size, mtime) through a different path (bypasses the in-process
    // cache): hits the stat stamp fast path.
    let link_exe = symlink_fixture(&executable, &scratch.0.join("link"));
    let via_stamp = Fixture::stable("hello", leak(&link_exe), root);
    assert_eq!(via_stamp.path(), first.path());

    // Different inode with identical bytes: misses the stat stamp, hits the
    // content-identity fast path without copying.
    let dup = scratch.0.join("dup");
    fs::create_dir(&dup).expect("create dup directory");
    let dup_exe = dup.join("ferros-fixture-hello");
    fs::copy(original.path(), &dup_exe).expect("copy duplicate executable");
    copy_tree(&original.dsym_path(), &dup.join("ferros-fixture-hello.dSYM"));
    let via_content = Fixture::stable("hello", leak(&dup_exe), root);
    assert_eq!(via_content.path(), first.path());
}

/// When Cargo rebuilds a fixture mid-staging and the uplifted executable and `.dSYM`
/// briefly come from different builds, staging retries until they match and returns a
/// consistent pair.
#[test]
fn mid_run_rebuild_retries_until_executable_and_dsym_match()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        let hello = fixture!("hello");
        let other = fixture!("exit_code");

        let built = scratch.0.join("built");
        fs::create_dir(&built).expect("create built directory");
        let executable = built.join("ferros-fixture-hello");
        let dsym = built.join("ferros-fixture-hello.dSYM");
        fs::copy(hello.path(), &executable).expect("copy hello executable");
        copy_tree(&other.dsym_path(), &dsym);

        let replacement_dsym = scratch.0.join("replacement.dSYM");
        copy_tree(&hello.dsym_path(), &replacement_dsym);
        let stale_dsym = scratch.0.join("stale.dSYM");
        let dsym_for_thread = dsym.clone();

        let updater = thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            fs::rename(&dsym_for_thread, &stale_dsym).expect("move mismatched dSYM aside");
            fs::rename(&replacement_dsym, &dsym_for_thread).expect("install matching dSYM");
        });

        let root = leak(&scratch.0.join("tmp"));
        let staged = Fixture::stable("hello", leak(&executable), root);
        updater.join().expect("updater thread");

        let mut d = t.launch(&staged);
        let main = function_address(&mut d, &staged, "main");
        let marker = marker_address(&mut d, &staged, "hello_print");
        assert!(main.value() <= marker.value(), "main {main} after hello_print {marker}");
    });
}

/// Replacing the built DWARF in place invalidates the stat stamp and publishes a fresh
/// copy instead of returning stale source locations.
#[test]
fn rebuild_in_place_invalidates_stamp_and_publishes_new_copy()
{
    let scratch = Scratch::new();
    let original = fixture!("hello");
    let built = scratch.0.join("built");
    fs::create_dir(&built).expect("create built directory");
    let executable = built.join("ferros-fixture-hello");
    let dsym = built.join("ferros-fixture-hello.dSYM");
    fs::copy(original.path(), &executable).expect("copy executable");
    copy_tree(&original.dsym_path(), &dsym);

    let root = leak(&scratch.0.join("tmp"));
    let before = Fixture::stable("hello", leak(&executable), root);

    // Mutate the built DWARF member in place (simulating a line-only rebuild).
    let members = dsym.join("Contents/Resources/DWARF");
    let member = fs::read_dir(members)
        .expect("DWARF members")
        .next()
        .expect("member")
        .expect("entry")
        .path();
    let mut bytes = fs::read(&member).expect("read DWARF");
    let offset = bytes
        .windows(b"hello.rs".len())
        .position(|window| window == b"hello.rs")
        .expect("source filename");
    bytes[offset] = b'j';
    fs::write(&member, bytes).expect("write updated DWARF");

    // Stage through a symlink to bypass the in-process cache while reading the rebuilt files.
    let after_link = symlink_fixture(&executable, &scratch.0.join("after"));
    let after = Fixture::stable("hello", leak(&after_link), root);
    assert_ne!(after.path(), before.path(), "rebuilt DWARF must not hit the old stamp");
}

/// A leftover non-empty published directory missing its executable (as after CI
/// `rust-cache` pruning) is evicted and replaced instead of failing with `ENOTEMPTY`.
#[test]
fn partial_published_directory_self_heals_without_error()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        let original = fixture!("hello");
        let built = scratch.0.join("built");
        fs::create_dir(&built).expect("create built directory");
        let executable = built.join("ferros-fixture-hello");
        fs::copy(original.path(), &executable).expect("copy executable");
        copy_tree(&original.dsym_path(), &built.join("ferros-fixture-hello.dSYM"));

        let root = leak(&scratch.0.join("tmp"));
        let first = Fixture::stable("hello", leak(&executable), root);
        assert!(first.path().is_file());

        // Prune the executable while leaving the `.dSYM` directory behind.
        fs::remove_file(first.path()).expect("prune published executable");
        assert!(!first.path().exists());
        assert!(first.dsym_path().is_dir());

        // Bypass the in-process cache via a symlink so staging runs fresh against the
        // partial published directory.
        let retry_exe = symlink_fixture(&executable, &scratch.0.join("retry"));
        let healed = Fixture::stable("hello", leak(&retry_exe), root);
        assert_eq!(healed.path(), first.path());
        assert!(healed.path().is_file());
        assert!(healed.dsym_path().join("Contents/Resources/DWARF").is_dir());

        let mut d = t.launch(&healed);
        d.resume().expect("resume");
        assert!(d.wait_for_stdout("hello from ferros fixture", Duration::from_secs(10)));
    });
}
