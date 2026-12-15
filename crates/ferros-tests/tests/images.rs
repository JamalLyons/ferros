//! Loader-reported image identity: the Mach-O UUID next to path and load address
//! (issue #121), the mapped-header UUID cache (issue #182), and path aliasing (#347).
//!
//! Its own binary, not an area of `tests/native/`: the tests clear and count
//! `ferros-macos`'s process-wide mapped UUID cache and header-read counter, which every
//! other test that lists images also uses. Under plain `cargo test` those would share one
//! process and race (issue #530).

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]
#![cfg(target_os = "macos")]

use std::fs;
use std::path::Path;
use std::time::Duration;

use ferros_core::{Address, StopEvent};
use ferros_macos::images::{
    invalidate_mapped_uuid_cache, mapped_uuid_header_reads, reread_mapped_uuids, reset_image_path_reads,
    reset_mapped_uuid_header_reads, without_mapped_uuid_reads,
};
use ferros_tests::symbols::marker_address;
use ferros_tests::{fixture, harness};
use object::Object;

/// How long a test waits for one stop after resuming.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Resume until a breakpoint at `address` stops the process.
fn run_to(session: &mut harness::Debuggee, address: Address)
{
    session
        .set_breakpoint(ferros_core::BreakpointLocation::Address(address))
        .unwrap_or_else(|err| panic!("add_breakpoint at {address}: {err}"));
    session.resume().expect("resume");
    match session.wait(Some(STOP_TIMEOUT)).expect("wait") {
        Some(StopEvent::Breakpoint { pc, thread }) if pc == address => {
            session.select_thread(thread).expect("select the stopped thread");
        }
        other => panic!(
            "expected a breakpoint stop at {address}, got {other:?}; fixture stderr: {}",
            session.stderr()
        ),
    }
}

/// `LC_UUID` of the Mach-O file at `path`.
fn file_uuid(path: &Path) -> [u8; 16]
{
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let file = object::File::parse(&*bytes).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
    file.mach_uuid()
        .unwrap_or_else(|error| panic!("uuid of {}: {error}", path.display()))
        .unwrap_or_else(|| panic!("{} has no LC_UUID", path.display()))
}

/// dyld publishes one row per mapped header even after a library is opened through aliases.
#[cfg(target_arch = "aarch64")]
#[test]
fn dyld_reports_one_image_for_library_path_aliases()
{
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;

    use ferros_tests::scratch;
    use ferros_tests::symbols::raw_symbol_address;

    harness::run(|t| {
        let directory = scratch::create_dir("ferros-dyld-aliases");
        t.remove_on_cleanup(&directory);
        let directory = directory.canonicalize().expect("canonical scratch directory");
        let library = directory.join("libferros_alias_fixture.dylib");
        let built_library = Path::new(env!("OUT_DIR")).join("libferros_alias_fixture.dylib");
        fs::copy(built_library, &library).expect("copy alias fixture library");
        symlink(&library, directory.join("symlink.dylib")).expect("create library symlink");
        fs::hard_link(&library, directory.join("hardlink.dylib")).expect("create library hard link");

        let fixture = fixture!("dyld_aliases");
        let args = vec![
            directory.to_str().expect("UTF-8 scratch path"),
            library.to_str().expect("UTF-8 library path"),
            "./libferros_alias_fixture.dylib",
            "./symlink.dylib",
            "./hardlink.dylib",
        ]
        .into_boxed_slice();
        let mut d = t.launch_with_args(&fixture, &args);
        let loaded = raw_symbol_address(&mut d, &fixture, "_aliases_loaded");
        run_to(&mut d, loaded);

        let images = d.images().expect("images after opening library aliases");
        let mut paths_by_address = HashMap::new();
        for image in &images {
            let previous_path = paths_by_address.insert(image.load_address, &image.path);
            assert!(
                previous_path.is_none(),
                "dyld reported two rows at {}: {previous_path:?} and {:?}",
                image.load_address,
                image.path,
            );
        }
        let build_id = file_uuid(&library).into();
        let library_images: Vec<_> = images
            .iter()
            .filter(|image| image.build_id.known() == Some(build_id))
            .collect();
        assert_eq!(library_images.len(), 1, "expected one fixture library row: {images:#?}");
        eprintln!(
            "dyld alias probe: absolute, relative, symlink, hard link; {} rows at {} distinct addresses; {} fixture \
             library row",
            images.len(),
            paths_by_address.len(),
            library_images.len(),
        );
    });
}

/// The main executable's reported UUID is the `LC_UUID` of the fixture file. dyld's
/// `uuidArray` covers images that are not in the shared cache; the fixture is one. Images
/// the array does not cover (shared-cache libraries, and dyld when it lives in the cache)
/// stay `None`, so this asserts only the UUID the backend fills.
#[test]
fn main_executable_uuid_matches_its_file()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        let in_c = marker_address(&mut d, &fixture, "in_c");
        run_to(&mut d, in_c);

        let images = d.images().expect("images");
        let main = images
            .iter()
            .find(|image| image.path == fixture.path())
            .expect("the main executable image");
        assert_eq!(
            main.build_id,
            ferros_core::BuildIdentity::Known(file_uuid(fixture.path()).into()),
            "{main:?}"
        );
    });
}

/// A second `images()` call with the same loader list does not read mapped headers for
/// images it already knows. The first call, after the cache is dropped, does: shared-cache
/// images are absent from dyld's UUID array, so a cache that is never filled would report
/// zero reads both times (#182).
#[test]
fn second_images_call_does_not_reread_known_headers()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut d = t.launch(&fixture);
        let in_c = marker_address(&mut d, &fixture, "in_c");
        run_to(&mut d, in_c);

        invalidate_mapped_uuid_cache();
        reset_mapped_uuid_header_reads();
        let first = d.images().expect("images");
        let cold_reads = reset_mapped_uuid_header_reads();
        assert!(
            cold_reads > 0,
            "the first images() call after a cache drop read no mapped headers ({cold_reads}); dyld's UUID array covered \
             all {} images, so this would not show the cache working: {first:#?}",
            first.len()
        );
        assert!(first.iter().any(|image| image.build_id.known().is_some()), "{first:#?}");

        let second = d.images().expect("images again");
        let warm_reads = mapped_uuid_header_reads();
        assert_eq!(
            warm_reads, 0,
            "an unchanged image list re-read mapped headers {warm_reads} times"
        );
        assert_eq!(second, first, "the cached UUIDs differ from the headers just read");
    });
}

/// A second `images()` call with dyld's `infoArrayChangeTimestamp` unchanged returns the
/// list it read before without reading any image path from the target, and a `dlopen`
/// that changes the list is read in full again, with the new library listed (#990).
#[test]
fn an_unchanged_image_list_is_not_read_again_and_dlopen_rereads_it()
{
    harness::run(|t| {
        let fixture = fixture!("dlopen_lib");
        let mut d = t.launch(&fixture);
        let before = d
            .set_breakpoint(ferros_core::BreakpointLocation::Line {
                file: "dlopen_lib/main.rs".into(),
                line: fixture.marker_line_in("dlopen_lib/main.rs", "before_dlopen"),
            })
            .expect("breakpoint before dlopen");
        d.resume().expect("resume");
        let stop = d.wait(Some(STOP_TIMEOUT)).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "{stop:?}");
        d.delete_breakpoint(before).expect("delete breakpoint");

        invalidate_mapped_uuid_cache();
        reset_image_path_reads();
        let first = d.images().expect("images");
        let cold = reset_image_path_reads();
        assert!(cold > 0, "a cold images() call read no paths: {first:#?}");

        let second = d.images().expect("images again");
        let warm = reset_image_path_reads();
        assert_eq!(warm, 0, "an unchanged image list read {warm} paths again");
        assert_eq!(second, first, "the cached list differs from the one just read");
        assert!(
            !first.iter().any(|image| image.path.ends_with("libdlopen_lib.dylib")),
            "the library is listed before dlopen: {first:#?}"
        );

        d.set_breakpoint(ferros_core::BreakpointLocation::Line {
            file: "dlopen_lib/main.rs".into(),
            line: fixture.marker_line_in("dlopen_lib/main.rs", "after_dlopen"),
        })
        .expect("breakpoint after dlopen");
        d.resume().expect("resume past dlopen");
        let stop = d.wait(Some(STOP_TIMEOUT)).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "{stop:?}");

        reset_image_path_reads();
        let after = d.images().expect("images after dlopen");
        let reread = reset_image_path_reads();
        assert!(
            after.iter().any(|image| image.path.ends_with("libdlopen_lib.dylib")),
            "the dlopened library is missing: {after:#?}"
        );
        assert!(reread > 0, "the list changed by dlopen was not read again");
    });
}

/// Verify the mapped-header UUID cache across the three modes from #170/#182: skipping
/// mapped reads performs zero header reads, forcing re-reads performs header reads, and the
/// cache populates on a cold call then performs zero reads on a warm call or deep backtrace.
/// Timing is tracked by `ferros-dev bench` (`images-uuid`).
#[test]
fn measure_mapped_uuid_and_backtrace_cost()
{
    harness::run(|t| {
        let fixture = fixture!("recursion");
        let mut d = t.launch_with_args(&fixture, &["60"]);
        let bottom = marker_address(&mut d, &fixture, "bottom");
        run_to(&mut d, bottom);
        let warmup_frames = d.stack_trace(256).expect("warmup trace").len();
        assert!(warmup_frames > 50, "{warmup_frames} frames");

        let before_reads;
        {
            let _guard = without_mapped_uuid_reads();
            reset_mapped_uuid_header_reads();
            d.images().expect("images before");
            before_reads = reset_mapped_uuid_header_reads();
        }

        let after_reads;
        {
            let _guard = reread_mapped_uuids();
            reset_mapped_uuid_header_reads();
            d.images().expect("images after");
            after_reads = reset_mapped_uuid_header_reads();
        }

        invalidate_mapped_uuid_cache();
        reset_mapped_uuid_header_reads();
        let cached = d.images().expect("images cold cache");
        let cached_cold_reads = reset_mapped_uuid_header_reads();
        d.images().expect("images warm cache");
        let cached_warm_reads = mapped_uuid_header_reads();
        let frames = d.stack_trace(256).expect("stack trace").len();
        let cached_backtrace_reads = mapped_uuid_header_reads().saturating_sub(cached_warm_reads);

        assert_eq!(before_reads, 0, "skipping mapped reads still read headers ({before_reads})");
        assert!(
            after_reads > 0,
            "repeating mapped reads performed none; the before/after comparison is vacuous"
        );
        assert_eq!(
            cached_cold_reads, after_reads,
            "a cold cache should read the same headers as an uncached call ({cached_cold_reads} vs {after_reads})"
        );
        assert_eq!(
            cached_warm_reads, 0,
            "a warm cache re-read mapped headers ({cached_warm_reads})"
        );
        assert_eq!(
            cached_backtrace_reads, 0,
            "a backtrace with an unchanged image list re-read mapped headers ({cached_backtrace_reads})"
        );
        assert!(cached.iter().any(|image| image.build_id.known().is_some()), "{cached:#?}");
        assert!(frames > 50, "{frames} frames");
    });
}
