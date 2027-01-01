//! Source line lookups (`file:line` <-> address) against fixture dSYMs, for issue #35.
//!
//! These tests read fixture executables and their dSYM bundles only. They launch no
//! process and need no debugger entitlement, except the last section: programs built with
//! line tables only (issue #1400).
#![cfg(target_os = "macos")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat};
use ferros_core::objfile::{
    DWARF_SECTIONS, DwarfSection, ImageContents, ImageSlice, LinkerNames, MappedImage, MappedSymbols, ObjectFormat,
    TargetMemory,
};
use ferros_core::symbols::{BinaryImage, FunctionAddress, ImageDescriptor, SourceLookupError};
use ferros_core::types::SymbolSource;
use ferros_core::{Address, BreakpointLocation, Session, StopEvent, SymbolCache};
use ferros_macos::{DebugInfoOptions, MachOFormat};
use ferros_tests::harness::{MARKER_STOP_TIMEOUT, TestContext};
use ferros_tests::line_tables::{LEGACY_SYMBOLS, LineTables};
use ferros_tests::{Fixture, fixture, harness, marker_names, scratch};
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol, SymbolKind};

/// Every fixture binary. `fixture!` needs a literal name, so the table is written out;
/// `fixture_table_covers_every_source` keeps it in step with `fixtures/`.
fn all_fixtures() -> Vec<Fixture>
{
    vec![
        fixture!("caught_panic"),
        fixture!("child_processes"),
        fixture!("crashes"),
        fixture!("dyld_aliases"),
        fixture!("exec_program"),
        fixture!("exit_code"),
        fixture!("forked_child"),
        fixture!("frameless_stack"),
        fixture!("hangs"),
        fixture!("hello"),
        fixture!("hot_loop"),
        fixture!("join_worker"),
        fixture!("inlined_calls"),
        fixture!("launch_env"),
        fixture!("long_jump"),
        fixture!("loop_counter"),
        fixture!("nested_calls"),
        fixture!("panics"),
        fixture!("pthread_once"),
        fixture!("read_line"),
        fixture!("recursion"),
        fixture!("signal_handler"),
        fixture!("signal_tracing"),
        fixture!("soft_faults"),
        fixture!("spawn_thread"),
        fixture!("stdio_burst"),
        fixture!("stdio_streams"),
        fixture!("step_races"),
        fixture!("step_targets"),
        fixture!("symbols"),
        fixture!("terminal_check"),
        fixture!("thread_signals"),
        fixture!("threads"),
        fixture!("values_basic"),
        fixture!("values_collections"),
        fixture!("values_dyn"),
        fixture!("values_enums"),
        fixture!("values_ffi_strings"),
        fixture!("values_maps"),
        fixture!("values_misc"),
        fixture!("values_newtypes"),
        fixture!("values_packed"),
        fixture!("values_paths"),
        fixture!("values_query"),
        fixture!("values_shared"),
        fixture!("values_statics"),
        fixture!("values_std"),
        fixture!("values_sync"),
        fixture!("values_types"),
        fixture!("workqueue"),
    ]
}

/// A scratch directory for the generated-DWARF cache (never used: every fixture has an
/// adjacent dSYM), removed on drop.
struct Scratch(PathBuf);

impl Scratch
{
    fn new() -> Self
    {
        Self(scratch::create_dir("ferros-symbols"))
    }

    fn options(&self) -> DebugInfoOptions
    {
        DebugInfoOptions {
            cache_directory: self.0.join("cache"),
            dsymutil: None,
            tool_timeout: Duration::from_secs(10),
            ..DebugInfoOptions::default()
        }
    }
}

impl Drop for Scratch
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Load `fixture` at its `__TEXT` vmaddr, so runtime and file addresses coincide.
fn load(fixture: &Fixture) -> Arc<BinaryImage>
{
    let bytes = fs::read(fixture.path()).expect("read executable");
    let file = object::File::parse(&*bytes).expect("parse executable");
    let text = file
        .segments()
        .find(|segment| segment.name().ok().flatten() == Some("__TEXT"))
        .expect("__TEXT segment");
    let scratch = Scratch::new();
    let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
    cache
        .load_image(ImageDescriptor {
            path: fixture.path().to_path_buf(),
            load_address: text.address(),
        })
        .expect("fixture image with adjacent dSYM")
}

/// The source query used for a fixture: `fixtures/<name>.rs`.
fn source_query(fixture: &Fixture) -> String
{
    format!("fixtures/{}.rs", fixture.name())
}

fn source(fixture: &Fixture) -> String
{
    fs::read_to_string(fixture.source_path()).expect("read fixture source")
}

/// Marker names of a fixture source, in file order.
fn markers(source: &str) -> Vec<String>
{
    marker_names(source).into_iter().map(str::to_owned).collect()
}

/// Name of the closest `fn` declared at or above 1-based `line`.
fn enclosing_function(source: &str, line: u32) -> String
{
    let lines: Vec<&str> = source.lines().collect();
    let line = usize::try_from(line).expect("line");
    lines[..line]
        .iter()
        .rev()
        .find_map(|text| {
            let code = text.split("//").next().unwrap_or_default();
            let (_, after) = code.split_once("fn ")?;
            let before = &code[..code.len() - after.len() - 3];
            if !before.is_empty() && !before.ends_with(' ') {
                return None;
            }
            let name: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            (!name.is_empty()).then_some(name)
        })
        .expect("enclosing fn")
}

/// Last path segment of a demangled name, generic arguments removed:
/// `<crate::Counter>::bump` -> `bump`, `crate::generic_identity::<u64>` -> `generic_identity`.
/// A char literal argument (`Gate<'<'>`) is skipped whole, so its bracket is not counted.
fn last_segment(name: &str) -> String
{
    let mut depth = 0_usize;
    let mut plain = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            chars.by_ref().take_while(|&next| next != '\'').for_each(drop);
            continue;
        }
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    plain
        .split("::")
        .filter(|part| !part.is_empty())
        .last()
        .unwrap_or_default()
        .to_owned()
}

/// Whether any frame (inlined ones included) of `address` belongs to function `function`,
/// directly or through a closure defined in it (`function::{closure#0}`).
fn in_function(image: &BinaryImage, address: Address, function: &str) -> bool
{
    image.symbolicate(address).is_some_and(|result| {
        result.frames.iter().any(|frame| {
            let raw = frame.symbol.raw();
            let mut name = rustc_demangle::try_demangle(raw).map_or_else(|_| raw.to_owned(), |name| format!("{name:#}"));
            while let Some(outer) = name.strip_suffix('}').and_then(|rest| rest.rsplit_once("::{closure")) {
                name = outer.0.to_owned();
            }
            last_segment(&name) == function
        })
    })
}

#[test]
fn fixture_table_covers_every_source()
{
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let sources: BTreeSet<String> = fs::read_dir(&dir)
        .expect("read fixtures directory")
        .map(|entry| entry.expect("fixture entry").path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "rs") && path.file_name().is_none_or(|name| name != "build.rs")
        })
        .map(|path| path.file_stem().expect("stem").to_string_lossy().into_owned())
        .collect();
    let table: BTreeSet<String> = all_fixtures().iter().map(|fixture| fixture.name().to_owned()).collect();
    assert_eq!(table, sources, "all_fixtures() must list every fixtures/*.rs");
}

/// Fixtures built optimized (`inlined_calls`, at `opt-level = 1`): their line table keeps
/// rows of inlined `std` code at most pcs, so a marker's own line can have no row.
const OPTIMIZED_FIXTURES: &[&str] = &["inlined_calls"];

/// Every marker of an unoptimized fixture has rows on its own line, inside its function.
#[test]
fn every_marker_resolves_inside_its_function_and_maps_back()
{
    for fixture in all_fixtures()
        .into_iter()
        .filter(|fixture| !OPTIMIZED_FIXTURES.contains(&fixture.name()))
    {
        let image = load(&fixture);
        let text = source(&fixture);
        let query = source_query(&fixture);
        for marker in markers(&text) {
            let line = fixture.marker_line(&marker);
            let function = enclosing_function(&text, line);
            let at = format!("{}:{marker}", fixture.name());
            let found = image
                .line_addresses(&query, line)
                .unwrap_or_else(|error| panic!("{at}: {error}"));
            assert_eq!(found.line, line, "{at} has code on its own line");
            assert!(found.file.ends_with(&query), "{at}: {}", found.file);
            assert!(!found.addresses.is_empty(), "{at} has no address");
            for &address in &found.addresses {
                let at = format!("{at} address {address}");
                assert!(in_function(&image, address, &function), "{at} is not inside fn {function}");
                let back = image
                    .line_at_address(address)
                    .expect("line tables")
                    .unwrap_or_else(|| panic!("{at} has no line"));
                assert_eq!(back.file, found.file, "{at}");
                assert_eq!(back.line, line, "{at}");
            }
        }
    }
}

/// Generic markers of the `symbols` fixture and the function each marker is in. Each
/// function is instantiated for `u64` and `u32`.
const GENERIC_MARKERS: &[(&str, &str)] = &[
    ("in_generic", "generic_identity"),
    // Written on one line, so both copies have rows only for this line, back to back in
    // one line-table sequence.
    ("one_line_generic", "one_line_identity"),
];

/// Demangled names (without hash) of the innermost frame of `name` at `address`.
fn frame_name(image: &BinaryImage, address: Address, function: &str) -> String
{
    let frames = image.symbolicate(address).expect("symbolicated").frames;
    frames
        .iter()
        .map(|frame| {
            let raw = frame.symbol.raw();
            rustc_demangle::try_demangle(raw).map_or_else(|_| raw.to_owned(), |name| format!("{name:#}"))
        })
        .find(|name| last_segment(name) == function)
        .unwrap_or_else(|| panic!("{address} is not in fn {function}"))
}

#[test]
fn generic_and_inlined_markers_have_one_address_per_copy()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    for &(marker, function) in GENERIC_MARKERS {
        let found = image
            .line_addresses("fixtures/symbols.rs", fixture.marker_line(marker))
            .expect("generic marker");
        assert_eq!(found.addresses.len(), 2, "{marker}: one per instantiation: {found:?}");
        let names: BTreeSet<String> = found
            .addresses
            .iter()
            .map(|&address| frame_name(&image, address, function))
            .collect();
        assert_eq!(names.len(), 2, "{marker}: each address in its own instantiation: {names:?}");
        for name in &names {
            assert!(name.ends_with("::<u64>") || name.ends_with("::<u32>"), "{marker}: {name}");
        }
    }
    let inlined = image
        .line_addresses("fixtures/symbols.rs", fixture.marker_line("in_inlined"))
        .expect("inlined marker");
    assert!(inlined.addresses.len() >= 2, "one per call site: {inlined:?}");
}

#[test]
fn line_ranges_stay_inside_their_own_function()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    for &(marker, function) in GENERIC_MARKERS {
        for instance in image.function_addresses(function).expect("generic function") {
            let at = image
                .line_at_address(instance.after_prologue)
                .expect("line tables")
                .expect("mapped");
            assert_eq!(at.line, fixture.marker_line(marker), "{marker}: {instance:?}");
            for range in &at.ranges {
                let inside = instance.entry <= range.start && range.end <= instance.end;
                assert!(inside, "{marker}: range {range:?} leaves {instance:?}");
            }
        }
    }
}

#[test]
fn line_without_code_resolves_to_next_line_with_code()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let after_gap = fixture.marker_line("after_gap");
    let gap = after_gap - 1;
    let text = source(&fixture);
    let gap_text = text
        .lines()
        .nth(usize::try_from(gap - 1).expect("line"))
        .expect("gap line")
        .trim();
    assert!(
        gap_text.is_empty() || gap_text.starts_with("//"),
        "line {gap} must have no code: {gap_text:?}"
    );
    assert_eq!(fixture.marker_line("before_gap"), gap - 1);
    let found = image.line_addresses("fixtures/symbols.rs", gap).expect("gap line");
    assert_eq!(found.line, after_gap);
    let direct = image.line_addresses("fixtures/symbols.rs", after_gap).expect("after_gap");
    assert_eq!(found.addresses, direct.addresses);
}

/// Issue #785: a line between functions (the doc comment and attribute above
/// `after_doc_comment`) has no code, and the lookup does not slide into the function below
/// it; a line with no code inside that function (its `{` line) still slides to the body.
#[test]
fn line_between_functions_does_not_slide_into_the_next_function()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let body = fixture.marker_line("in_after_doc_comment");
    let text = source(&fixture);
    let line_text = |line: u32| {
        text.lines()
            .nth(usize::try_from(line - 1).expect("line"))
            .expect("line")
            .trim()
            .to_owned()
    };
    let doc = body - 4;
    let attribute = body - 3;
    assert!(line_text(doc).starts_with("///"), "{:?}", line_text(doc));
    assert!(line_text(attribute).starts_with("#["), "{:?}", line_text(attribute));
    assert_eq!(line_text(body - 1), "{");

    for line in [doc, attribute] {
        let found = image.line_addresses("fixtures/symbols.rs", line);
        let Err(SourceLookupError::NoCodeInEnclosingFunction { file, line: requested }) = &found else {
            panic!("line {line} must not slide into `after_doc_comment`: {found:?}");
        };
        assert!(file.ends_with("fixtures/symbols.rs"), "{file}");
        assert_eq!(*requested, line);
    }

    let brace = image.line_addresses("fixtures/symbols.rs", body - 1).expect("`{` line");
    assert!(brace.line < body + 1, "the `{{` line slides within its function: {brace:?}");
    assert!(
        brace
            .addresses
            .iter()
            .all(|&address| in_function(&image, address, "after_doc_comment")),
        "{brace:?}"
    );
}

#[test]
fn path_queries_match_on_component_boundaries()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let line = fixture.marker_line("in_method");
    let expected = image.line_addresses("fixtures/symbols.rs", line).expect("suffix");

    let absolute = fixture.source_path();
    let exact = image
        .line_addresses(absolute.to_str().expect("utf-8 path"), line)
        .expect("absolute path");
    assert_eq!(exact, expected);
    assert_eq!(exact.file, absolute.to_str().expect("utf-8 path"));

    let bare = image.line_addresses("symbols.rs", line).expect("file name only");
    assert_eq!(bare, expected);
    let partial = image.line_addresses("ymbols.rs", line);
    assert!(
        matches!(partial, Err(SourceLookupError::UnknownFile { .. })),
        "a partial component must not match: {partial:?}"
    );
}

#[test]
fn lookup_errors_are_typed()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);

    let unknown = image.line_addresses("fixtures/no_such_file.rs", 1);
    assert!(matches!(unknown, Err(SourceLookupError::UnknownFile { .. })), "{unknown:?}");

    let past_end = image.line_addresses("fixtures/symbols.rs", 100_000);
    let Err(SourceLookupError::NoCodeAtOrAfterLine { file, line, last_line }) = past_end else {
        panic!("expected NoCodeAtOrAfterLine: {past_end:?}");
    };
    assert!(file.ends_with("fixtures/symbols.rs"), "{file}");
    assert_eq!(line, 100_000);
    assert!(last_line >= fixture.marker_line("after_gap"), "{last_line}");

    let zero = image.line_addresses("fixtures/symbols.rs", 0);
    assert!(matches!(zero, Err(SourceLookupError::InvalidLine { line: 0 })), "{zero:?}");

    // The fixture has two `twin.rs` files (`symbols/left/` and `symbols/right/`). Standard
    // library file names are not used: their paths depend on how the toolchain was built.
    let ambiguous = image.line_addresses("twin.rs", 1);
    let Err(SourceLookupError::AmbiguousFile { candidates, .. }) = ambiguous else {
        panic!("expected AmbiguousFile: {ambiguous:?}");
    };
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert!(candidates[0].ends_with("symbols/left/twin.rs"), "{candidates:?}");
    assert!(candidates[1].ends_with("symbols/right/twin.rs"), "{candidates:?}");
    assert!(
        candidates.windows(2).all(|pair| pair[0] < pair[1]),
        "sorted and distinct: {candidates:?}"
    );
}

/// `symbols` fixture markers whose line ranges are checked.
const RANGE_MARKERS: &[&str] = &[
    "in_generic",
    "one_line_generic",
    "in_method",
    "in_module",
    "in_inlined",
    "after_gap",
];

#[test]
fn address_line_ranges_cover_the_marker_and_map_back()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    for &marker in RANGE_MARKERS {
        let line = fixture.marker_line(marker);
        let found = image.line_addresses("fixtures/symbols.rs", line).expect("marker");
        for &address in &found.addresses {
            let at = image.line_at_address(address).expect("line tables").expect("mapped");
            assert_eq!((at.file.as_str(), at.line), (found.file.as_str(), line), "{marker}");
            // rustc records a column on every row except a function's entry row; a
            // one-line function's first statement row is its entry.
            if marker != "one_line_generic" {
                assert!(at.column.is_some(), "{marker}: rustc records columns");
            }
            assert!(!at.ranges.is_empty(), "{marker}");
            assert!(at.ranges.iter().any(|range| range.contains(&address)), "{marker}: {at:?}");
            assert!(
                at.ranges.windows(2).all(|pair| pair[0].end < pair[1].start),
                "{marker}: sorted and merged: {at:?}"
            );
            for range in &at.ranges {
                assert!(range.start < range.end, "{marker}: {range:?}");
                for probe in [range.start, Address::new(range.end.value() - 1)] {
                    let back = image.line_at_address(probe).expect("line tables").expect("mapped");
                    assert_eq!(
                        (back.file.as_str(), back.line),
                        (found.file.as_str(), line),
                        "{marker} {probe}"
                    );
                }
            }
        }
    }
    assert_eq!(image.line_at_address(Address::new(0x10)).expect("line tables"), None);
}

#[test]
fn lookups_after_first_load_take_under_a_second()
{
    let limit = Duration::from_secs(1);
    for fixture in all_fixtures() {
        let image = load(&fixture);
        let query = source_query(&fixture);
        let text = source(&fixture);
        // The first lookup builds the index; time every later one.
        let _ = image.line_addresses(&query, 1);
        for marker in markers(&text) {
            let line = fixture.marker_line(&marker);
            let started = Instant::now();
            let found = image.line_addresses(&query, line).expect("marker");
            assert!(
                started.elapsed() < limit,
                "{}:{marker} took {:?}",
                fixture.name(),
                started.elapsed()
            );
            for address in found.addresses {
                let started = Instant::now();
                image.line_at_address(address).expect("line tables").expect("mapped");
                assert!(
                    started.elapsed() < limit,
                    "{} {address} took {:?}",
                    fixture.name(),
                    started.elapsed()
                );
            }
        }
    }
}

/// `nested_calls` functions and the marker on their first statement.
const NESTED_FUNCTIONS: &[(&str, &str)] = &[("level_a", "in_a"), ("level_b", "in_b"), ("level_c", "in_c")];

/// Function queries and the demangled symbol-table name of the function they resolve to.
const SYMBOL_TABLE_FUNCTIONS: &[(&str, &str)] = &[
    ("shapes::area", "ferros_fixture_symbols::shapes::area"),
    ("Counter::bump", "<ferros_fixture_symbols::Counter>::bump"),
    ("with_gap", "ferros_fixture_symbols::with_gap"),
];

/// Empty or malformed function names.
const INVALID_FUNCTION_NAMES: &[&str] = &["", "   ", "shapes::", "::area", "a::::b", "area<"];

/// Function queries timed after the index is built (found, ambiguous and unknown).
const TIMED_FUNCTION_QUERIES: &[&str] = &[
    "generic_identity",
    "Counter::bump",
    "shapes::area",
    "ferros_fixture_symbols::shapes::area",
    "with_gap",
    "twin",
    "no_such_function",
];

/// The single function `name` resolves to in `image`.
fn one_function(image: &BinaryImage, name: &str) -> FunctionAddress
{
    let found = image
        .function_addresses(name)
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    let [function] = found.as_slice() else {
        panic!("{name}: expected one function, found {found:#?}");
    };
    function.clone()
}

/// Check the invariants of one resolved function: its entry is inside the function
/// `function` (by symbolication), and its post-prologue address lies strictly inside it
/// and is on the line of `marker`.
///
/// The line is checked two ways. `function`'s own frame at the post-prologue address
/// (the outermost frame of that name) must be on the marker line. When the line-table
/// row there belongs to the fixture source, it must be the marker line too; when the
/// first statement starts with code inlined from the standard library (`area`'s
/// `wrapping_mul`), the row names the library file and only the frame check applies.
fn check_function(fixture: &Fixture, image: &BinaryImage, found: &FunctionAddress, function: &str, marker: &str)
{
    let at = format!("{}: {found:?}", fixture.name());
    let marker_line = fixture.marker_line(marker);
    let query = source_query(fixture);
    assert!(
        in_function(image, found.entry, function),
        "{at}: entry is not in fn {function}"
    );
    assert!(
        found.entry < found.after_prologue && found.after_prologue < found.end,
        "{at}: post-prologue address outside the function body"
    );
    let line = image
        .line_at_address(found.after_prologue)
        .expect("line tables")
        .unwrap_or_else(|| panic!("{at}: post-prologue address has no line"));
    if line.file.ends_with(&query) {
        assert_eq!(line.line, marker_line, "{at}: post-prologue line");
    }
    let frames = image.symbolicate(found.after_prologue).expect("symbolicated").frames;
    let frame = frames
        .iter()
        .rev()
        .find(|frame| {
            let raw = frame.symbol.raw();
            let name = rustc_demangle::try_demangle(raw).map_or_else(|_| raw.to_owned(), |name| format!("{name:#}"));
            last_segment(&name) == function
        })
        .unwrap_or_else(|| panic!("{at}: no frame of fn {function}: {frames:#?}"));
    let location = frame.location.as_ref().expect("frame location");
    assert!(location.file.ends_with(&query), "{at}: {location:?}");
    assert_eq!(location.line, Some(marker_line), "{at}: frame line");
}

/// File virtual address of the defined Mach-O text symbol whose demangled name (without
/// hash) is `wanted`.
fn text_symbol(fixture: &Fixture, wanted: &str) -> u64
{
    let bytes = fs::read(fixture.path()).expect("read executable");
    let file = object::File::parse(&*bytes).expect("parse executable");
    let mut addresses: Vec<u64> = file
        .symbols()
        .filter(|symbol| symbol.kind() == SymbolKind::Text && symbol.is_definition())
        .filter(|symbol| {
            symbol
                .name()
                .ok()
                .and_then(|raw| rustc_demangle::try_demangle(raw).ok())
                .is_some_and(|name| format!("{name:#}") == wanted)
        })
        .map(|symbol| symbol.address())
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    let [address] = addresses.as_slice() else {
        panic!("expected one text symbol {wanted}, found {addresses:#x?}");
    };
    *address
}

#[test]
fn generic_function_resolves_to_one_entry_per_instantiation()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let found = image.function_addresses("generic_identity").expect("generic_identity");
    assert_eq!(found.len(), 2, "one per instantiation: {found:#?}");
    assert!(found[0].entry < found[1].entry, "distinct and sorted: {found:#?}");
    let names: BTreeSet<&str> = found.iter().map(|function| function.name.as_str()).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "ferros_fixture_symbols::generic_identity::<u32>",
            "ferros_fixture_symbols::generic_identity::<u64>",
        ])
    );
    for function in &found {
        assert_eq!(function.path, "ferros_fixture_symbols::generic_identity");
        check_function(&fixture, &image, function, "generic_identity", "in_generic");
    }
}

#[test]
fn methods_module_functions_and_trailing_paths_resolve()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);

    let bump = one_function(&image, "Counter::bump");
    assert_eq!(bump.path, "ferros_fixture_symbols::Counter::bump");
    assert_eq!(bump.name, "<ferros_fixture_symbols::Counter>::bump");
    check_function(&fixture, &image, &bump, "bump", "in_method");
    assert_eq!(one_function(&image, "<ferros_fixture_symbols::Counter>::bump"), bump);

    let area = one_function(&image, "ferros_fixture_symbols::shapes::area");
    assert_eq!(area.path, "ferros_fixture_symbols::shapes::area");
    for query in ["shapes::area", "area"] {
        assert_eq!(one_function(&image, query), area, "{query}");
    }
    check_function(&fixture, &image, &area, "area", "in_module");

    let gap = one_function(&image, "with_gap");
    check_function(&fixture, &image, &gap, "with_gap", "before_gap");

    // Only ever inlined: no out-of-line copy, so each inlined copy is found at its start,
    // one per call site (issue #923).
    let inlined = image.function_addresses("always_inlined").expect("inlined copies");
    assert_eq!(inlined.len(), 2, "one per call site: {inlined:#?}");
    for copy in &inlined {
        assert!(copy.inlined, "{copy:?}");
        assert_eq!(copy.path, "ferros_fixture_symbols::always_inlined", "{copy:?}");
        assert_eq!(copy.entry, copy.after_prologue, "an inlined copy has no prologue: {copy:?}");
        let frames = image.symbolicate(copy.entry).expect("symbolicated").frames;
        assert!(
            frames.iter().any(|frame| frame.symbol.display_name() == copy.name),
            "{copy:?} is not in an inlined frame of its function: {frames:#?}"
        );
    }
    // A concrete function wins: `generic_identity` has out-of-line copies only.
    assert!(
        image
            .function_addresses("generic_identity")
            .expect("generic_identity")
            .iter()
            .all(|function| !function.inlined)
    );

    let fixture = fixture!("nested_calls");
    let image = load(&fixture);
    for &(function, marker) in NESTED_FUNCTIONS {
        let found = one_function(&image, function);
        check_function(&fixture, &image, &found, function, marker);
    }
}

/// Frame names are demangled once, when a function's frames are indexed (issue #989):
/// a second symbolication of an inlined copy returns the same debug-info names as the
/// first, demangled and without the hash suffix.
#[test]
fn repeated_symbolication_returns_the_same_demangled_frame_names()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let inlined = image.function_addresses("always_inlined").expect("inlined copies");
    assert!(!inlined.is_empty(), "always_inlined has inlined copies");
    for copy in &inlined {
        let first: Vec<_> = image
            .symbolicate(copy.entry)
            .expect("symbolicated")
            .frames
            .into_iter()
            .map(|frame| frame.symbol)
            .collect();
        let again: Vec<_> = image
            .symbolicate(copy.entry)
            .expect("symbolicated again")
            .frames
            .into_iter()
            .map(|frame| frame.symbol)
            .collect();
        assert_eq!(first, again, "{copy:?}");
        let symbol = first
            .iter()
            .find(|symbol| symbol.display_name() == copy.name)
            .unwrap_or_else(|| panic!("{copy:?} has no frame of its function: {first:#?}"));
        assert_eq!(symbol.source(), SymbolSource::DebugInfo, "{symbol:?}");
        assert_eq!(
            symbol.demangled(),
            Some("ferros_fixture_symbols::always_inlined"),
            "{symbol:?}"
        );
    }
}

#[test]
fn entry_matches_the_mach_o_symbol_table()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    // `load` maps the image at its vmaddr, so runtime and file addresses coincide.
    for &(query, symbol) in SYMBOL_TABLE_FUNCTIONS {
        let found = one_function(&image, query);
        assert_eq!(found.entry.value(), text_symbol(&fixture, symbol), "{query}");
    }
}

#[test]
fn main_resolves_to_the_crate_main()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    let crate_main = one_function(&image, "ferros_fixture_symbols::main");
    assert!(in_function(&image, crate_main.entry, "main"), "{crate_main:?}");
    // The C `main` that rustc generates has no DWARF subprogram, and no standard-library
    // function with code has a path ending in `main`, so `main` matches only the crate's
    // `main`. Were a function with the whole path `main` present, it would win (the
    // exact-path rule, covered by the ferros-core unit tests), not be ambiguous.
    assert_eq!(image.function_addresses("main"), Ok(vec![crate_main]));
}

#[test]
fn function_lookup_errors_are_typed()
{
    let fixture = fixture!("symbols");
    let image = load(&fixture);

    let unknown = image.function_addresses("no_such_function");
    assert!(
        matches!(&unknown, Err(SourceLookupError::UnknownFunction { query }) if query == "no_such_function"),
        "{unknown:?}"
    );
    // A partial segment does not match.
    let partial = image.function_addresses("hapes::area");
    assert!(
        matches!(partial, Err(SourceLookupError::UnknownFunction { .. })),
        "{partial:?}"
    );

    for &query in INVALID_FUNCTION_NAMES {
        let invalid = image.function_addresses(query);
        assert!(
            matches!(invalid, Err(SourceLookupError::InvalidFunctionName { .. })),
            "{query:?}: {invalid:?}"
        );
    }

    // The fixture defines `left::twin` and `right::twin`. Standard library names are not
    // used: which of them have DWARF depends on how the toolchain was built.
    let ambiguous = image.function_addresses("twin");
    let Err(SourceLookupError::AmbiguousFunction { query, candidates }) = ambiguous else {
        panic!("expected AmbiguousFunction: {ambiguous:?}");
    };
    assert_eq!(query, "twin");
    assert_eq!(
        candidates,
        ["ferros_fixture_symbols::left::twin", "ferros_fixture_symbols::right::twin"],
        "{candidates:?}"
    );
    assert!(
        candidates.windows(2).all(|pair| pair[0] < pair[1]),
        "sorted and distinct: {candidates:?}"
    );
}

#[test]
fn function_lookups_after_first_load_take_under_a_second()
{
    let limit = Duration::from_secs(1);
    let fixture = fixture!("symbols");
    let image = load(&fixture);
    // The first lookup builds the index; time every later one.
    let _ = image.function_addresses("main");
    for &query in TIMED_FUNCTION_QUERIES {
        let started = Instant::now();
        let _ = image.function_addresses(query);
        assert!(started.elapsed() < limit, "{query} took {:?}", started.elapsed());
    }
}

fn dwarf_member(fixture: &Fixture) -> PathBuf
{
    fs::read_dir(fixture.dsym_path().join("Contents/Resources/DWARF"))
        .expect("fixture dSYM")
        .next()
        .expect("DWARF file in the fixture dSYM")
        .expect("dSYM entry")
        .path()
}

/// Append a unit with a valid header and an undefined root abbreviation to the fixture's
/// real DWARF. The number and order of rustc's own units vary with codegen settings.
/// The mock object keeps their original section offsets and executable addresses.
fn load_with_unreadable_unit(fixture: &Fixture, scratch: &Scratch) -> (Arc<BinaryImage>, u64)
{
    let executable = fs::read(fixture.path()).expect("read executable");
    let file = object::File::parse(&*executable).expect("parse executable");
    let text = file
        .segments()
        .find(|segment| segment.name().ok().flatten() == Some("__TEXT"))
        .expect("__TEXT segment");

    let bytes = fs::read(dwarf_member(fixture)).expect("read fixture DWARF");
    let companion = object::File::parse(&*bytes).expect("parse fixture DWARF");
    let mut info = companion
        .section_by_name(DwarfSection::DebugInfo.name())
        .expect("fixture .debug_info")
        .data()
        .expect("read .debug_info")
        .to_vec();
    let corrupted = u64::try_from(info.len()).expect("unit offset");
    info.extend([
        10, 0, 0, 0, // DWARF32 unit length
        4, 0, // version
        0, 0, 0, 0, // abbreviation table offset
        8, // address size
        0xff, 0xff, 0x7f, // root abbreviation code 0x1f_ffff (ULEB128)
    ]);

    let mut object = MockObjectFile::new(text.address(), text.size()).with_dwarf(DwarfSection::DebugInfo, &info);
    for &id in DWARF_SECTIONS.iter().filter(|&&id| id != DwarfSection::DebugInfo) {
        if let Some(section) = companion.section_by_name(id.name()) {
            object = object.with_dwarf(id, section.data().expect("read fixture DWARF section"));
        }
    }
    let path = scratch.0.join("unreadable-unit");
    fs::write(&path, object.to_bytes()).expect("write fixture DWARF with unreadable unit");
    let image = SymbolCache::new(MockObjectFormat::shared())
        .load_image(ImageDescriptor {
            path,
            load_address: text.address(),
        })
        .expect("image with one unreadable unit");
    (image, corrupted)
}

/// File range `[start, end)` of section `name` in a DWARF companion file.
fn section_range(dwarf: &[u8], name: &str) -> (usize, usize)
{
    let (start, size) = object::File::parse(dwarf)
        .expect("parse DWARF file")
        .section_by_name(name)
        .unwrap_or_else(|| panic!("{name} section"))
        .file_range()
        .unwrap_or_else(|| panic!("{name} file range"));
    let start = usize::try_from(start).expect("offset");
    (start, start + usize::try_from(size).expect("size"))
}

/// File offsets of the 32-bit DWARF units (4-byte length, not counting itself) in
/// `[start, end)`: `.debug_info` units or `.debug_line` programs.
fn unit_starts(dwarf: &[u8], start: usize, end: usize) -> Vec<usize>
{
    let mut starts = Vec::new();
    let mut next = start;
    while next < end {
        let length = u32::from_le_bytes(dwarf[next..next + 4].try_into().expect("4 bytes"));
        assert!(
            length < 0xffff_fff0,
            "64-bit DWARF units are not expected in the fixture dSYM"
        );
        starts.push(next);
        next += 4 + usize::try_from(length).expect("length");
    }
    starts
}

/// A copy of `fixture`'s executable and its dSYM in `scratch`, with the dSYM's DWARF file
/// changed by `corrupt`, loaded as an image.
fn load_with_corrupt_dwarf(fixture: &Fixture, scratch: &Scratch, corrupt: impl FnOnce(&mut [u8])) -> Arc<BinaryImage>
{
    let executable = scratch.0.join(fixture.path().file_name().expect("executable name"));
    fs::copy(fixture.path(), &executable).expect("copy executable");
    let dwarf_dir = PathBuf::from(format!("{}.dSYM", executable.display())).join("Contents/Resources/DWARF");
    fs::create_dir_all(&dwarf_dir).expect("create dSYM directory");
    let companion = dwarf_member(fixture);
    let mut dwarf = fs::read(&companion).expect("read DWARF file");
    corrupt(&mut dwarf);
    fs::write(dwarf_dir.join(companion.file_name().expect("DWARF file name")), dwarf).expect("write DWARF file");

    let bytes = fs::read(&executable).expect("read executable");
    let file = object::File::parse(&*bytes).expect("parse executable");
    let text = file
        .segments()
        .find(|segment| segment.name().ok().flatten() == Some("__TEXT"))
        .expect("__TEXT segment");
    let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
    cache
        .load_image(ImageDescriptor {
            path: executable,
            load_address: text.address(),
        })
        .expect("image with a partly unreadable dSYM")
}

/// Functions of the `symbols` fixture looked up by `one_unreadable_unit_does_not_hide_the_others`.
const FUNCTIONS: &[&str] = &["main", "area", "bump", "generic_identity", "one_line_identity"];

/// Issue #88: one unreadable compilation unit is skipped and reported while the
/// fixture's own code, in unaffected units, retains all of its line and function sites.
#[test]
fn one_unreadable_unit_does_not_hide_the_others()
{
    harness::run(|_| {
        let fixture = fixture!("symbols");
        let intact = load(&fixture);
        assert_eq!(
            intact.skipped_debug_info(),
            Ok(Vec::new()),
            "the fixture dSYM parses completely"
        );

        let scratch = Scratch::new();
        let (image, corrupted) = load_with_unreadable_unit(&fixture, &scratch);
        let skipped = image.skipped_debug_info().expect("indexes build from the readable units");
        assert!(
            !skipped.is_empty() && skipped.iter().all(|skip| skip.unit_offset == Some(corrupted)),
            "only the unit at .debug_info offset {corrupted:#x} is reported: {skipped:?}"
        );

        let query = source_query(&fixture);
        let line = fixture.marker_line("one_line_generic");
        // Each instantiation starts on this one line. The executable's symbol table
        // gives both first statement addresses independently of either DWARF index.
        let mut entries = ["u32", "u64"].map(|ty| {
            let name = format!("ferros_fixture_symbols::one_line_identity::<{ty}>");
            Address::new(text_symbol(&fixture, &name))
        });
        entries.sort_unstable();
        assert!(entries[0] < entries[1], "the instantiations have distinct entries");
        let found = image.line_addresses(&query, line).expect("one-line generic marker");
        assert_eq!(found.line, line);
        assert_eq!(found.addresses, entries, "one line site per instantiation");

        for marker in markers(&source(&fixture)) {
            let line = fixture.marker_line(&marker);
            let expected = intact.line_addresses(&query, line).expect("intact marker");
            let found = image.line_addresses(&query, line).expect("unaffected marker");
            assert_eq!(found.line, line, "{marker}");
            assert_eq!(found, expected, "{marker}");
        }
        for &name in FUNCTIONS {
            let expected = intact.function_addresses(name).expect("intact function");
            let found = image.function_addresses(name).expect("unaffected function");
            assert_eq!(found, expected, "{name}");
        }
    });
}

/// Issue #93: when no line-program header of the dSYM parses (every `.debug_line` program
/// has an unknown version) while `.debug_info` is intact, every unit is reported skipped
/// by the line index, and functions still resolve, by name, to their intact entries.
#[test]
fn functions_resolve_without_readable_line_programs()
{
    let fixture = fixture!("symbols");
    let intact = load(&fixture);
    let scratch = Scratch::new();
    let mut programs = 0;
    let image = load_with_corrupt_dwarf(&fixture, &scratch, |dwarf| {
        let (line, line_end) = section_range(dwarf, ".debug_line");
        for start in unit_starts(dwarf, line, line_end) {
            // The 2-byte version follows the 4-byte length; 0x99 is no DWARF version.
            dwarf[start + 4..start + 6].copy_from_slice(&[0x99, 0]);
            programs += 1;
        }
    });
    assert!(programs > 0, "the fixture dSYM has line programs");

    let skipped = image.skipped_debug_info().expect("indexes build from .debug_info");
    assert!(!skipped.is_empty(), "units without a line program are reported");
    assert!(
        skipped.iter().all(|skip| skip.reason.starts_with("unit: ")),
        "only the line index skips units: {skipped:?}"
    );
    assert!(matches!(
        image.line_addresses(&source_query(&fixture), fixture.marker_line(&markers(&source(&fixture))[0])),
        Err(SourceLookupError::UnknownFile { .. })
    ));
    for name in FUNCTIONS {
        let entries = |image: &BinaryImage| {
            image
                .function_addresses(name)
                .unwrap_or_else(|error| panic!("{name}: {error}"))
                .into_iter()
                .map(|function| (function.path, function.entry, function.end))
                .collect::<Vec<_>>()
        };
        let found = entries(&image);
        assert!(!found.is_empty(), "{name}");
        assert_eq!(found, entries(&intact), "{name}");
    }
}

// ---- Programs with line tables only ----

/// The functions of the program and its library, by name.
fn own_functions(session: &mut Session) -> BTreeSet<String>
{
    let (_, functions) = session.functions(None, 0, usize::MAX).expect("functions");
    functions
        .into_iter()
        .filter(|function| function.file.ends_with("/main.rs") || function.file.ends_with("/dep.rs"))
        .map(|function| function.name)
        .collect()
}

fn frame_names(session: &mut Session) -> Vec<String>
{
    let frames = session.stack_trace(64).expect("backtrace");
    frames
        .iter()
        .map(|frame| {
            let name = frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned());
            name.unwrap_or_default()
        })
        .collect()
}

/// Issue #1400: with line tables only, debug info calls `app::inner::work` just `work`. Its
/// full name comes from the linker's symbols, the same one as with full debug info,
/// everywhere a function's name is shown or matched.
#[test]
fn line_tables_only_function_names_are_qualified()
{
    harness::run(|t| {
        std::thread::scope(|scope| {
            for symbols in [&[][..], LEGACY_SYMBOLS] {
                scope.spawn(move || check_qualified(t, symbols));
            }
        });
    });
}

fn check_qualified(t: &TestContext, symbols: &[&str])
{
    let full = LineTables::build(t, "2", symbols);
    let built = LineTables::build(t, "line-tables-only", symbols);
    let mut session = t.launch(&built.fixture);
    let mut names = own_functions(&mut session);
    let mut expected = own_functions(&mut t.launch(&full.fixture));
    // Which of the merged `twin`s is left is not known; a `#[no_mangle]` function's symbol has
    // no path.
    assert!(names.remove("twin") && names.remove("plain_c"), "{names:#?}");
    assert!(
        expected.remove("dep::a::twin") || expected.remove("dep::b::twin"),
        "{expected:#?}"
    );
    assert!(expected.remove("app::plain_c"), "{expected:#?}");
    assert_eq!(names, expected);
    for name in ["app::inner::work", "app::main"] {
        assert!(names.contains(name), "{names:#?}");
    }

    session
        .set_breakpoint(BreakpointLocation::Function("app::inner::work".into()))
        .expect("break on the full name");
    session.resume().expect("resume");
    let Ok(Some(StopEvent::Breakpoint { thread, pc })) = session.wait(Some(MARKER_STOP_TIMEOUT)) else {
        panic!("no stop in app::inner::work");
    };
    session.select_thread(thread).expect("select the stopped thread");
    let position = session.source_position(pc).expect("position");
    assert_eq!(position.function.as_deref(), Some("app::inner::work"));
    let frames = frame_names(&mut session);
    assert_eq!(frames[..2], ["app::inner::work", "app::main"], "{frames:#?}");
    // The standard library's generic functions are compiled into the program.
    assert!(
        frames.iter().any(|name| name.starts_with("std::rt::lang_start")),
        "{frames:#?}"
    );
    let symbol = session.disassemble(pc, 1).expect("disassemble")[0].symbol.clone();
    assert_eq!(symbol.expect("a function").display_name(), "app::inner::work");
    session.step_out().expect("finish");
    let stop = session.wait(Some(MARKER_STOP_TIMEOUT)).expect("wait for finish");
    assert!(matches!(stop, Some(StopEvent::SingleStep { .. })), "{stop:?}");
    let frames = frame_names(&mut session);
    assert_eq!(frames[0], "app::main", "{frames:#?}");
}

/// Issue #1400: with line tables only, a short name still resolves, every instance of a
/// generic function is found, and a function without a symbol of its own keeps the name its
/// debug info has.
#[test]
fn line_tables_only_names_without_a_symbol_stay_short()
{
    harness::run(|t| {
        let built = LineTables::build(t, "line-tables-only", &["-Csplit-debuginfo=packed"]);
        let image = load(&built.fixture);
        let work = one_function(&image, "app::inner::work");
        for query in ["inner::work", "work"] {
            assert_eq!(one_function(&image, query), work, "{query}");
        }
        assert_eq!(
            one_function(&image, "app::inner::Counter::bump").name,
            "<app::inner::Counter>::bump"
        );
        assert_eq!(
            one_function(&image, "inner::Counter::fmt").name,
            "<app::inner::Counter as core::fmt::Display>::fmt"
        );
        assert_eq!(one_function(&image, "app::main::{closure#0}").name, "app::main::{closure#0}");
        let generic = image.function_addresses("app::inner::generic").expect("generic");
        let names: BTreeSet<&str> = generic.iter().map(|function| function.name.as_str()).collect();
        assert_eq!(
            names,
            BTreeSet::from(["app::inner::generic::<u64>", "app::inner::generic::<u8>"])
        );

        // Two functions share it: refused, as with full debug info, with the names to choose from.
        let error = image.function_addresses("shared").expect_err("two functions");
        assert_eq!(
            error.to_string(),
            "`shared` matches more than one function: app::inner::shared, dep::shared"
        );
        assert_eq!(one_function(&image, "dep::shared").name, "dep::shared");

        assert_eq!(one_function(&image, "plain_c").name, "plain_c");
        let inlined = one_function(&image, "only_inlined");
        assert!(inlined.inlined && inlined.name == "only_inlined", "{inlined:?}");
        let frames = image.symbolicate(inlined.entry).expect("symbolicated").frames;
        let names: Vec<_> = frames.iter().map(|frame| frame.symbol.display_name()).collect();
        assert!(names.ends_with(&["only_inlined", "app::main"]), "{names:?}");
        assert!(matches!(
            image.function_addresses("app::inner::only_inlined"),
            Err(SourceLookupError::UnknownFunction { .. })
        ));
    });
}

/// Issue #1400: the compiler merged `dep::a::twin` and `dep::b::twin`. Nothing says whose code
/// was kept, so it is shown under the name they share, and found under all of its names.
#[test]
fn line_tables_only_merged_functions_are_not_misnamed()
{
    harness::run(|t| {
        let built = LineTables::build(t, "line-tables-only", &["-Csplit-debuginfo=packed"]);
        assert_eq!(
            text_symbol(&built.fixture, "dep::a::twin"),
            text_symbol(&built.fixture, "dep::b::twin"),
            "the compiler merges the two"
        );
        let image = load(&built.fixture);
        let twin = one_function(&image, "twin");
        assert_eq!(twin.name, "twin");
        assert_eq!(twin.entry.value(), text_symbol(&built.fixture, "dep::a::twin"));
        for query in ["dep::a::twin", "b::twin"] {
            assert_eq!(one_function(&image, query), twin, "{query}");
        }
        assert!(matches!(
            image.function_addresses("dep::c::twin"),
            Err(SourceLookupError::UnknownFunction { .. })
        ));
        let frames = image.symbolicate(twin.after_prologue).expect("symbolicated").frames;
        assert_eq!(frames.last().expect("a frame").symbol.display_name(), "twin");

        let mut session = t.launch(&built.fixture);
        let at = image_address(&mut session, "twin");
        let symbol = session.disassemble(at, 1).expect("disassemble")[0].symbol.clone();
        assert_eq!(symbol.expect("a function").display_name(), "twin");
    });
}

fn image_address(session: &mut Session, name: &str) -> Address
{
    let id = session
        .set_breakpoint(BreakpointLocation::Function(name.into()))
        .expect("break on a function");
    session.breakpoint(id).expect("the breakpoint").sites[0].address
}

/// Issue #1400: the symbols are read from the file that has the debug info. They outlast
/// stripping the program, and without them (or with another build's) names stay short.
#[test]
fn line_tables_only_names_come_with_the_debug_info()
{
    harness::run(|t| {
        let built = LineTables::build(t, "line-tables-only", &["-Csplit-debuginfo=packed"]);
        let program = built.fixture.path();
        let stripped = Command::new("strip").arg(program).output().expect("run strip");
        assert!(stripped.status.success(), "{stripped:?}");
        let image = load(&built.fixture);
        assert_eq!(one_function(&image, "work").name, "app::inner::work");

        let image = load(&built.fixture);
        fs::remove_dir_all(built.directory.join("app.dSYM")).expect("remove the dSYM");
        assert_eq!(one_function(&image, "work").name, "work");
        assert!(image.function_addresses("app::inner::work").is_err());
    });
}

/// Functions of [`LineTables`] with code of their own.
const OWN_FUNCTIONS: &[&str] = &["work", "app::main", "generic", "bump", "plain_c", "twin", "also_inlined"];

/// Issue #1400: a frame is named without the function index, and has the name the index has. An
/// inlined call has the name of the function's own code.
#[test]
fn line_tables_only_frames_agree_with_the_function_index()
{
    harness::run(|t| {
        let built = LineTables::build(t, "line-tables-only", &["-Csplit-debuginfo=packed"]);
        let image = load(&built.fixture);
        let mut inlined_names = BTreeSet::new();
        for query in OWN_FUNCTIONS {
            for function in image.function_addresses(query).expect("a function") {
                for pc in (function.entry.value()..function.end.value()).step_by(4) {
                    let frames = image.symbolicate(Address::new(pc)).expect("symbolicated").frames;
                    let mut names: Vec<_> = frames.iter().map(|frame| frame.symbol.display_name()).collect();
                    assert_eq!(names.pop(), Some(function.name.as_str()), "{pc:#x}");
                    inlined_names.extend(names.into_iter().map(str::to_owned));
                }
            }
        }
        assert!(inlined_names.contains("app::inner::also_inlined"), "{inlined_names:#?}");
        assert!(inlined_names.contains("only_inlined"), "{inlined_names:#?}");
    });
}

/// Counts how often the linker's names are asked for.
struct CountedNames(Arc<dyn LinkerNames>, Arc<AtomicUsize>);

impl LinkerNames for CountedNames
{
    fn names_at(&self, address: u64) -> Vec<String>
    {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.names_at(address)
    }
}

/// [`MachOFormat`] with [`CountedNames`].
struct CountingFormat(MachOFormat, Arc<AtomicUsize>);

impl ObjectFormat for CountingFormat
{
    fn mapped_symbols(&self, memory: &mut dyn TargetMemory, load_address: Address)
    -> Result<Arc<dyn MappedSymbols>, String>
    {
        self.0.mapped_symbols(memory, load_address)
    }

    fn map_image(&self, memory: &mut dyn TargetMemory, load_address: Address) -> MappedImage
    {
        self.0.map_image(memory, load_address)
    }

    fn open_image(&self, path: &Path, load_address: u64, slice: Option<&ImageSlice>) -> ferros_core::Result<ImageContents>
    {
        let mut contents = self.0.open_image(path, load_address, slice)?;
        if let Ok(debug) = &mut contents.debug {
            let names = debug.linker_names.take().expect("a dSYM has linker names");
            debug.linker_names = Some(Arc::new(CountedNames(names, self.1.clone())));
        }
        Ok(contents)
    }
}

/// Issue #1400: the symbol table is read for a build with line tables only. With full debug info
/// it never is, not even for a `#[no_mangle]` function, which has no linkage name there either.
#[test]
fn full_debug_info_never_reads_the_linker_names()
{
    harness::run(|t| {
        let asked = |debuginfo: &str| {
            let built = LineTables::build(t, debuginfo, &["-Csplit-debuginfo=packed"]);
            let count = Arc::new(AtomicUsize::new(0));
            let format = CountingFormat(MachOFormat::new(), count.clone());
            let image = SymbolCache::new(Arc::new(format))
                .load_image(ImageDescriptor {
                    path: built.fixture.path().to_path_buf(),
                    load_address: 0x1_0000_0000,
                })
                .expect("load the program");
            let bytes = fs::read(built.fixture.path()).expect("read executable");
            let file = object::File::parse(&*bytes).expect("parse executable");
            let plain_c = file.symbols().find(|symbol| symbol.name() == Ok("_plain_c"));
            let plain_c = Address::new(plain_c.expect("the symbol").address());
            let frames = image.symbolicate(plain_c).expect("symbolicated").frames;
            assert_eq!(frames.last().expect("a frame").symbol.display_name(), "plain_c");
            assert_eq!(one_function(&image, "app::inner::work").name, "app::inner::work");
            count.load(Ordering::Relaxed)
        };
        assert_eq!(asked("2"), 0);
        assert!(asked("line-tables-only") > 0);
    });
}
