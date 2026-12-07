//! Function and `file:line` breakpoints in a Rust shared library linked at launch (issue
//! #598), with the `shared_lib` fixture: `fixtures/shared_lib/main.rs` calls
//! `shared_lib_entry` in the `cdylib` built from `fixtures/shared_lib/lib.rs`, which calls
//! `shared_lib::exported_fn`. Both keep their DWARF in a dSYM next to their file.
//!
//! The loader maps the library while the program starts, after the launch stop, so each test
//! first runs to a breakpoint in `main` (resolving a breakpoint when a library loads later
//! is #599).
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferros_core::objfile::{
    DebugInfoRetry, FileIdentityReader, ImageContents, ImageProbe, ImageSlice, MappedImage, MappedSymbols, ObjectFormat,
    TargetMemory,
};
use ferros_core::{Address, BreakpointLocation, StopEvent};
use ferros_macos::MachOFormat;
use ferros_tests::harness::{self, Debuggee, TestContext};
use ferros_tests::transcript::{self, Transcript};
use ferros_tests::{Fixture, find_marker, fixture};

const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The library's file name, as the loader lists it at the end of its path.
const LIBRARY_FILE: &str = "libshared_lib.dylib";

/// The fixture's source file `file` (`lib.rs` or `main.rs`).
fn source(file: &str) -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/shared_lib").join(file)
}

/// The 1-based line of marker `marker` in the fixture's source file `file`.
fn marker(file: &str, marker: &str) -> u32
{
    let path = source(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    find_marker(&text, marker).unwrap_or_else(|error| panic!("{marker} in {}: {error}", path.display()))
}

/// Resume and wait for a breakpoint stop, selecting its thread.
fn continue_to_breakpoint(d: &mut Debuggee)
{
    d.resume().expect("resume");
    match d.wait(Some(STOP_TIMEOUT)).expect("wait") {
        Some(StopEvent::Breakpoint { thread, .. }) => d.select_thread(thread).expect("select the stopped thread"),
        other => panic!("expected a breakpoint stop, got {other:?}; fixture stderr: {}", d.stderr()),
    }
}

/// Launch the fixture and run to `main`'s marker `before_call`, where the library is mapped.
fn run_to_main(d: &mut Debuggee)
{
    d.set_breakpoint(BreakpointLocation::Line {
        file: "shared_lib/main.rs".into(),
        line: marker("main.rs", "before_call"),
    })
    .expect("breakpoint in main");
    continue_to_breakpoint(d);
}

/// Resume from `main` to `location` in the library, and check the stop: it is at the
/// marker `in_exported` of `lib.rs` in `shared_lib::exported_fn`, and the backtrace shows
/// that frame, then `shared_lib_entry` in the library, then `main` in the executable.
fn stops_in_the_library(fixture: &Fixture, d: &mut Debuggee, location: &BreakpointLocation)
{
    let in_exported = marker("lib.rs", "in_exported");
    let id = d
        .set_breakpoint(location.clone())
        .unwrap_or_else(|error| panic!("break {location}: {error}"));
    let sites = d
        .logical_breakpoints()
        .iter()
        .find(|breakpoint| breakpoint.id == id)
        .expect("the logical breakpoint")
        .sites
        .clone();
    assert!(!sites.is_empty(), "break {location} resolved to no site");
    for site in &sites {
        let (owner, _) = d
            .file_address(site.address)
            .expect("file address")
            .unwrap_or_else(|| panic!("site {site:?} is in no image"));
        assert!(owner.ends_with(LIBRARY_FILE), "site {site:?} is in {}", owner.display());
    }

    continue_to_breakpoint(d);
    let hit = d.breakpoint_hit().expect("a logical breakpoint hit");
    assert_eq!(hit.id, id, "{hit:?}");
    let position = &hit.site.position;
    assert!(
        position
            .file
            .as_deref()
            .is_some_and(|file| file.ends_with("fixtures/shared_lib/lib.rs")),
        "{position:?}"
    );
    assert_eq!(position.line, Some(in_exported), "{position:?}");
    assert!(
        position
            .function
            .as_deref()
            .is_some_and(|function| function == "shared_lib::exported_fn"),
        "{position:?}"
    );

    let frames = d.stack_trace(8).expect("stack trace");
    let named: Vec<(String, Option<String>, Option<u32>)> = frames
        .iter()
        .map(|frame| {
            (
                frame
                    .symbol
                    .as_ref()
                    .map_or_else(String::new, |symbol| symbol.display_name().to_owned()),
                frame.location.as_ref().map(|location| location.file.clone()),
                frame.location.as_ref().and_then(|location| location.line),
            )
        })
        .collect();
    assert!(named.len() >= 3, "{named:#?}");
    assert_eq!(named[0].0, "shared_lib::exported_fn", "{named:#?}");
    assert_eq!(named[0].2, Some(in_exported), "{named:#?}");
    assert_eq!(named[1].0, "shared_lib_entry", "{named:#?}");
    assert_eq!(named[1].2, Some(marker("lib.rs", "call_exported")), "{named:#?}");
    assert_eq!(named[2].0, "shared_lib_main::main", "{named:#?}");
    assert!(
        named[2]
            .1
            .as_deref()
            .is_some_and(|file| file.ends_with("fixtures/shared_lib/main.rs")),
        "{named:#?}"
    );
    assert_eq!(named[2].2, Some(marker("main.rs", "call_library")), "{named:#?}");
    for (index, owner) in [(0, LIBRARY_FILE), (1, LIBRARY_FILE)] {
        let (path, _) = d
            .file_address(frames[index].pc)
            .expect("file address")
            .expect("frame in an image");
        assert!(path.ends_with(owner), "frame {index} is in {}", path.display());
    }
    let (main_owner, _) = d
        .file_address(frames[2].pc)
        .expect("file address")
        .expect("main's frame in an image");
    assert_eq!(main_owner, fixture.path(), "main's frame is in the executable");

    // A line can have several sites (`in_exported` has two); run past them all.
    d.delete_breakpoint(id).expect("delete the library breakpoint");
    d.resume().expect("resume to exit");
    let end = d.wait(Some(STOP_TIMEOUT)).expect("wait").expect("an exit");
    assert!(matches!(end, StopEvent::Exited { code: 0 }), "got {end:?}");
    assert!(d.wait_for_stdout("shared_lib: 13", STOP_TIMEOUT), "{}", d.stdout());
}

/// `break shared_lib::exported_fn` stops inside the library at its first statement.
#[test]
fn a_function_breakpoint_stops_in_a_shared_library()
{
    harness::run(|t: &TestContext| {
        let fixture = fixture!("shared_lib");
        let mut d = t.launch(&fixture);
        run_to_main(&mut d);
        stops_in_the_library(
            &fixture,
            &mut d,
            &BreakpointLocation::Function("shared_lib::exported_fn".into()),
        );
    });
}

/// `break lib.rs:<in_exported>` stops inside the library at that line.
#[test]
fn a_line_breakpoint_stops_in_a_shared_library()
{
    harness::run(|t: &TestContext| {
        let fixture = fixture!("shared_lib");
        let mut d = t.launch(&fixture);
        run_to_main(&mut d);
        stops_in_the_library(
            &fixture,
            &mut d,
            &BreakpointLocation::Line {
                file: "shared_lib/lib.rs".into(),
                line: marker("lib.rs", "in_exported"),
            },
        );
    });
}

/// The REPL names the library of each site outside the main executable (`in
/// libshared_lib.dylib`) and none for a site in the executable, in `break` and
/// `breakpoints`; the stop and the backtrace show the library frame and its caller.
#[test]
fn the_repl_names_the_library_of_a_site()
{
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let fixture = fixture!("shared_lib");
        let before_call = marker("main.rs", "before_call");
        let in_exported = marker("lib.rs", "in_exported");
        let break_main = format!("break shared_lib/main.rs:{before_call}");
        let break_line = format!("break lib.rs:{in_exported}");
        let commands = vec![
            break_main.as_str(),
            "continue",
            "break shared_lib::exported_fn",
            break_line.as_str(),
            "breakpoints",
            "continue",
            "backtrace 3",
        ];
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert_eq!(run.status.code(), Some(0), "{}", transcript_of(&run));
        let replies = command_replies(&run.stdout);

        let in_main = command_reply(&replies, &break_main);
        assert!(
            in_main.contains(&format!("main.rs:{before_call}")) && !in_main.contains(" in lib"),
            "{}",
            transcript_of(&run)
        );
        let by_function = command_reply(&replies, "break shared_lib::exported_fn");
        assert!(
            by_function.contains("shared_lib::exported_fn at ")
                && by_function.contains(&format!("lib.rs:{in_exported} in {LIBRARY_FILE}")),
            "{}",
            transcript_of(&run)
        );
        let by_line = command_reply(&replies, &break_line);
        assert!(
            by_line.contains(&format!("lib.rs:{in_exported} in {LIBRARY_FILE}")),
            "{}",
            transcript_of(&run)
        );
        let listed = command_reply(&replies, "breakpoints");
        let library_sites: Vec<&str> = listed
            .lines()
            .filter(|line| line.starts_with("  ") && line.contains("lib.rs:"))
            .collect();
        assert!(!library_sites.is_empty(), "{}", transcript_of(&run));
        for site in library_sites {
            assert!(site.ends_with(&format!(" in {LIBRARY_FILE}")), "{}", transcript_of(&run));
        }
        let main_sites: Vec<&str> = listed
            .lines()
            .filter(|line| line.starts_with("  ") && line.contains("main.rs:"))
            .collect();
        assert_eq!(main_sites.len(), 1, "{}", transcript_of(&run));
        assert!(!main_sites[0].contains(" in "), "{}", transcript_of(&run));

        let stop = command_reply(&replies, "continue");
        let stop = replies
            .iter()
            .filter(|(name, _)| *name == "continue")
            .nth(1)
            .map_or(stop, |(_, reply)| reply);
        assert!(
            stop.contains("shared_lib::exported_fn at ") && stop.contains(&format!("lib.rs:{in_exported}")),
            "{}",
            transcript_of(&run)
        );
        let backtrace = command_reply(&replies, "backtrace 3");
        let lines: Vec<&str> = backtrace.lines().collect();
        assert!(lines.len() >= 3, "{backtrace}");
        assert!(lines[0].contains("shared_lib::exported_fn at "), "{backtrace}");
        assert!(lines[1].contains("shared_lib_entry at "), "{backtrace}");
        assert!(
            lines[2].contains("shared_lib_main::main at ")
                && lines[2].contains(&format!("main.rs:{}", marker("main.rs", "call_library"))),
            "{backtrace}"
        );
    });
}

/// JSON output gives a library site an additive `image` key with the library's path, and a
/// site in the main executable no `image` key (v1 is unchanged for it).
#[test]
fn json_sites_name_their_library()
{
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let fixture = fixture!("shared_lib");
        let break_main = format!("break shared_lib/main.rs:{}", marker("main.rs", "before_call"));
        let commands = vec![break_main.as_str(), "continue", "break shared_lib::exported_fn"];
        let tag = t.tag();
        let run = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[], &commands, None);
        assert!(run.status.success(), "{}", transcript_of(&run));
        let breakpoints: Vec<serde_json::Value> = run
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|message| message["type"] == "breakpoint")
            .collect();
        assert_eq!(breakpoints.len(), 2, "{}", transcript_of(&run));
        let main_site = &breakpoints[0]["data"]["sites"][0];
        assert!(main_site.get("image").is_none(), "{main_site}");
        let sites = breakpoints[1]["data"]["sites"].as_array().expect("sites");
        assert!(!sites.is_empty(), "{}", transcript_of(&run));
        for site in sites {
            let image = site["image"].as_str().unwrap_or_else(|| panic!("no image: {site}"));
            assert!(image.ends_with(LIBRARY_FILE), "{site}");
            assert_eq!(site["function"], "shared_lib::exported_fn", "{site}");
        }
    });
}

/// Resolution reads no system image's file: libraries the loader maps from a shared region
/// have no mapped segment at file offset zero and are never opened, and a library whose
/// file has no debug info is opened at most once while it stays mapped. Here only the
/// fixture's own library is opened by a function location, and a second location opens
/// nothing.
#[test]
fn resolution_opens_no_system_image()
{
    harness::run(|t: &TestContext| {
        let fixture = fixture!("shared_lib");
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut d = t.launch(&fixture);
        // A fresh format clears the symbol cache: every image is read again from here.
        let session = std::mem::replace(d.session_mut(), placeholder_session());
        *d.session_mut() = session.with_object_format(Arc::new(Counting {
            inner: MachOFormat::shared(),
            opened: opened.clone(),
        }));
        run_to_main(&mut d);
        let images = d.images().expect("images");
        let system = images
            .iter()
            .filter(|image| image.path.starts_with("/usr/lib/") || image.path.starts_with("/System/"))
            .count();
        assert!(system > 10, "the loader lists the system libraries: {images:#?}");
        let before_library: Vec<PathBuf> = take(&opened);

        d.set_breakpoint(BreakpointLocation::Function("shared_lib::exported_fn".into()))
            .expect("break in the library");
        let by_function = take(&opened);
        assert!(
            by_function.iter().all(|path| path.ends_with(LIBRARY_FILE)) && by_function.len() == 1,
            "a function location opened {by_function:#?}"
        );
        d.set_breakpoint(BreakpointLocation::Line {
            file: "shared_lib/lib.rs".into(),
            line: marker("lib.rs", "call_exported"),
        })
        .expect("line break in the library");
        let again = take(&opened);
        assert!(again.is_empty(), "a second location opened {again:#?}");

        let shared_region: Vec<&PathBuf> = before_library
            .iter()
            .chain(&by_function)
            .filter(|path| path.starts_with("/usr/lib/") && !path.ends_with("dyld") || path.starts_with("/System/"))
            .collect();
        assert!(shared_region.is_empty(), "opened shared-region images {shared_region:#?}");
    });
}

fn take(opened: &Mutex<Vec<PathBuf>>) -> Vec<PathBuf>
{
    std::mem::take(&mut *opened.lock().unwrap_or_else(PoisonError::into_inner))
}

/// A session with no process, to swap out of a [`Debuggee`] for a moment.
fn placeholder_session() -> ferros_core::Session
{
    ferros_macos::new_session().expect("backend")
}

/// The Mach-O format, recording each image file it opens.
struct Counting
{
    inner: Arc<dyn ObjectFormat>,
    opened: Arc<Mutex<Vec<PathBuf>>>,
}

impl Counting
{
    fn record(&self, path: &Path)
    {
        self.opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(path.to_path_buf());
    }
}

impl ObjectFormat for Counting
{
    fn mapped_symbols(&self, memory: &mut dyn TargetMemory, load_address: Address)
    -> Result<Arc<dyn MappedSymbols>, String>
    {
        self.inner.mapped_symbols(memory, load_address)
    }

    fn unlisted_image_alignment(&self) -> Option<u64>
    {
        self.inner.unlisted_image_alignment()
    }

    fn probe_unlisted_image(&self, memory: &mut dyn TargetMemory, at: Address) -> ImageProbe
    {
        self.inner.probe_unlisted_image(memory, at)
    }

    fn map_image(&self, memory: &mut dyn TargetMemory, load_address: Address) -> MappedImage
    {
        self.inner.map_image(memory, load_address)
    }

    fn open_image(&self, path: &Path, load_address: u64, slice: Option<&ImageSlice>) -> ferros_core::Result<ImageContents>
    {
        self.record(path);
        self.inner.open_image(path, load_address, slice)
    }

    fn open_image_with_debug_retry(
        &self,
        path: &Path,
        load_address: u64,
        slice: Option<&ImageSlice>,
    ) -> ferros_core::Result<(ImageContents, Option<DebugInfoRetry>)>
    {
        self.record(path);
        self.inner.open_image_with_debug_retry(path, load_address, slice)
    }

    fn load_inputs(&self, path: &Path) -> Vec<PathBuf>
    {
        self.inner.load_inputs(path)
    }

    fn file_identity_reader(&self) -> Option<FileIdentityReader>
    {
        self.inner.file_identity_reader()
    }
}

fn transcript_of(run: &Transcript) -> String
{
    let mut text = format!("status: {:?}", run.status);
    text.push_str("\nstdout:\n");
    text.push_str(&run.stdout);
    text.push_str("\nstderr:\n");
    text.push_str(&run.stderr);
    text
}

fn command_replies(stdout: &str) -> Vec<(&str, &str)>
{
    stdout
        .split("(ferros) ")
        .skip(1)
        .map(|chunk| chunk.split_once('\n').unwrap_or((chunk, "")))
        .collect()
}

fn command_reply<'a>(replies: &[(&'a str, &'a str)], command: &str) -> &'a str
{
    replies
        .iter()
        .find(|(name, _)| *name == command)
        .unwrap_or_else(|| panic!("no reply to {command:?} in {replies:?}"))
        .1
}
