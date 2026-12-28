//! The debuggee release window (issue #393). Standard library values pretty-print when a
//! release in the window built the fixture. A fixture built by an older release prints
//! raw fields and a note instead, and the command still succeeds.
//!
//! The pinned toolchain and `just test-values <oldest|middle|pinned|stable>` take the first
//! branch. `just test-values older` takes the second: it builds the value fixtures with the
//! release just below the window and runs only this area, because the other value areas
//! expect pretty output.
#![cfg(target_os = "macos")]

use std::fs;
use std::path::Path;

use ferros_core::SymbolCache;
use ferros_core::symbols::ImageDescriptor;
use ferros_core::test_util::{NEWEST_VERIFIED, OLDEST_SUPPORTED, RustRelease, older_release_note};
use ferros_macos::MachOFormat;
use ferros_tests::fixture::fixture_rustc;
use ferros_tests::{fixture, harness, transcript};

/// `values_shared` locals and how a release in the window prints them.
const SAMPLES: &[(&str, &str)] = &[
    ("rc", r#"Rc(strong: 2, weak: 1) "shared""#),
    ("rc_slice", "Rc(strong: 1, weak: 0) [4, 8]"),
    ("cell", "Some(7)"),
    ("exclusive", "42 (mutably borrowed)"),
];

// The release `fixture_rustc` reports at run time is the one that built what `fixture!` returns.
#[test]
fn value_fixture_debug_info_matches_the_selected_compiler()
{
    let fixture = fixture!("values_shared");
    let mut cache = SymbolCache::new(MachOFormat::shared());
    let image = cache
        .load_image(ImageDescriptor {
            path: fixture.path().to_path_buf(),
            load_address: 0x1_0000_0000,
        })
        .expect("load fixture debug info");
    let types = image.types().expect("fixture type table");
    let cell = types
        .type_named("core::cell::Cell<core::option::Option<u16>>")
        .expect("fixture Cell type");
    assert_eq!(types.release(cell), RustRelease::parse(fixture_rustc()));
}

#[test]
fn std_values_follow_the_debuggee_release()
{
    let release = RustRelease::parse(fixture_rustc()).expect("a fixture release");
    let _ = transcript::ferros_bin();
    harness::run(move |t| {
        let fixture = fixture!("values_shared");
        let break_at = format!("break values_shared.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = SAMPLES.iter().map(|(name, _)| format!("print {name}")).collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        let context = format!("rustc {release}\nstdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
        assert!(run.status.success(), "status {:?}\n{context}", run.status);
        assert!(!run.stderr.contains("error:"), "{context}");
        for &(name, pretty) in SAMPLES {
            let prefix = format!("{name}: ");
            let (ty, rendered) = run
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = "))
                .unwrap_or_else(|| panic!("no output for {name}\n{context}"));
            if release.is_supported() {
                assert_eq!(rendered, pretty, "{name}\n{context}");
                continue;
            }
            // Raw fields named after the type, then one note for the whole value.
            let note = format!(" {}", older_release_note(release));
            let raw = rendered
                .strip_suffix(&note)
                .unwrap_or_else(|| panic!("{name} does not end with{note}\n{context}"));
            assert!(raw.starts_with(&format!("{ty} {{")), "{name}\n{context}");
            assert!(!raw.contains("std layout"), "{name}: one note only\n{context}");
        }
        if !release.is_supported() {
            // Enums are rustc's own layout, so they still print inside the raw fields.
            let cell = run.stdout.lines().find(|line| line.starts_with("cell: ")).expect("cell");
            assert!(cell.contains("value: Some(7)"), "{context}");
        }
    });
}

/// `query` lists the elements of a standard library value only when its layout is known. For
/// an older release it is an error, not a length read from the raw fields (#1387).
#[test]
fn query_needs_a_layout_the_printers_know()
{
    let release = RustRelease::parse(fixture_rustc()).expect("a fixture release");
    let _ = transcript::ferros_bin();
    harness::run(move |t| {
        let fixture = fixture!("values_shared");
        let break_at = format!("break values_shared.rs:{}", fixture.marker_line("inspect"));
        let commands = vec![break_at.as_str(), "continue", "query rc_slice | len", "quit"];
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands);
        let context = format!("rustc {release}\nstdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
        if release.is_supported() {
            assert!(run.stdout.lines().any(|line| line.trim_end() == "2"), "{context}");
            assert!(!run.stderr.contains("error:"), "{context}");
        } else {
            let note = older_release_note(release);
            let reason = format!("`rc_slice`: {}", note.trim_matches(['<', '>']));
            assert!(run.stderr.contains(&reason), "{context}");
        }
    });
}

/// The window in the `JustFile` agrees with `OLDEST_SUPPORTED`: `fixture_oldest` is that
/// release, `fixture_older` the one before it, and `fixture_middle` lies inside. This test
/// launches nothing: it reads the `JustFile`.
#[test]
fn justfile_window_matches_the_oldest_supported_release()
{
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../JustFile");
    let justfile = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    let variable = |name: &str| {
        justfile
            .lines()
            .find_map(|line| {
                let value = line.strip_prefix(name)?.trim_start().strip_prefix(":=")?.trim();
                value.strip_prefix('"')?.strip_suffix('"')
            })
            .and_then(RustRelease::parse)
            .unwrap_or_else(|| panic!("no `{name} := \"1.N\"` in {}", path.display()))
    };
    assert_eq!(variable("fixture_oldest"), OLDEST_SUPPORTED);
    let older = variable("fixture_older");
    assert!(!older.is_supported(), "fixture_older {older} is inside the window");
    assert_eq!(
        (older.major, older.minor + 1),
        (OLDEST_SUPPORTED.major, OLDEST_SUPPORTED.minor)
    );
    let middle = variable("fixture_middle");
    assert!(middle.is_supported(), "fixture_middle {middle} is below the window");
}

/// Issue #1403: a final release that the value areas run with is a verified one, so
/// `just test-values stable`, here and in CI, fails when `NEWEST_VERIFIED` was not raised to
/// it. A beta or nightly may be newer: passing with one does not verify the final release.
/// This test launches nothing: it compares two versions.
#[test]
fn the_newest_verified_release_is_current()
{
    let built_with = fixture_rustc();
    let release = RustRelease::parse(built_with).expect("a fixture release");
    assert!(
        built_with.contains('-') || !release.is_unverified(),
        "the value fixtures were built with Rust {release}, and ferros says it was verified up to {NEWEST_VERIFIED}: when \
         every other value test passes, raise NEWEST_VERIFIED in crates/ferros-core/src/values/release.rs"
    );
}
