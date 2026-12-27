//! Debug-info discovery and loader relocation regressions for issue #34.
#![cfg(target_os = "macos")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferros_core::backend::mock::MockBackend;
use ferros_core::backend::{LoadedImage, StdioSpec};
use ferros_core::objfile::{
    DebugInfoRetry, ImageContents, ImageSlice, MappedImage, MappedSymbols, ObjectFormat, TargetMemory,
};
use ferros_core::symbols::{BinaryImage, ImageDescriptor};
use ferros_core::{
    Address, BreakpointLocation, BuildId, BuildIdentity, DebuggerError, LaunchSpec, Registers, Session, StopEvent,
    SymbolCache, ThreadId,
};
use ferros_macos::{DebugInfoOptions, MacOSBackend, MacOSRuntime, MachOFormat};
use ferros_tests::stripped::StrippedFixture;
use ferros_tests::symbols::function_address;
use ferros_tests::{Fixture, fixture, harness, scratch};
use object::read::macho::{MachHeader as _, MachOFile64};
use object::{Endianness, Object, ObjectSection, ObjectSymbol, SymbolKind, macho};

struct Scratch(PathBuf);

impl Scratch
{
    fn new() -> Self
    {
        Self(scratch::create_dir("ferros-debuginfo"))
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

fn descriptor(path: &Path, load_address: u64) -> ImageDescriptor
{
    ImageDescriptor {
        path: path.to_path_buf(),
        load_address,
    }
}

/// Map `path`'s Mach-O header and load commands at `load_address`, as the loader would:
/// the session reads an image's segment layout from target memory, not from its file.
fn with_mapped_header(mock: MockBackend, path: &Path, load_address: u64) -> MockBackend
{
    let bytes = fs::read(path).expect("read executable");
    let size = ferros_macos::macho::header_size(&bytes).expect("Mach-O header");
    mock.with_region(Address::new(load_address), "r-x", &bytes[..size])
}

/// Read the symbol table independently of the engine's DWARF resolver.
fn symbol(path: &Path, name: &str) -> (u64, u64)
{
    let bytes = fs::read(path).expect("read executable");
    let file = object::File::parse(&*bytes).expect("parse executable");
    let symbol = file
        .symbols()
        .find(|entry| {
            entry.kind() == SymbolKind::Text
                && entry.is_definition()
                && entry
                    .name()
                    .ok()
                    .and_then(|raw| rustc_demangle::try_demangle(raw).ok())
                    .is_some_and(|demangled| format!("{demangled:#}") == name)
        })
        .unwrap_or_else(|| panic!("no symbol {name}"));
    (symbol.address(), symbol.size().max(256))
}

fn assert_source_line(image: &BinaryImage, executable: &Path, fixture: &Fixture)
{
    let (start, size) = symbol(executable, "ferros_fixture_hello::main");
    let expected = fixture.marker_line("hello_print");
    assert!(
        (start..start + size).step_by(4).any(|file| {
            image
                .runtime_address(file)
                .and_then(|runtime| image.symbolicate(runtime))
                .is_some_and(|result| {
                    result.frames.iter().any(|frame| {
                        rustc_demangle::try_demangle(frame.symbol.raw())
                            .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_hello::main")
                            && frame.location.as_ref().is_some_and(|location| {
                                location.file.ends_with("hello.rs") && location.line == Some(expected)
                            })
                    })
                })
        }),
        "main must resolve to hello.rs at source marker hello_print"
    );
}

/// `path` relative to the current directory, through `..` components.
fn relative_to_cwd(path: &Path) -> PathBuf
{
    let current = std::env::current_dir().expect("cwd");
    let relative = current
        .ancestors()
        .enumerate()
        .find_map(|(levels, ancestor)| {
            let suffix = path.strip_prefix(ancestor).ok()?;
            let mut relative = PathBuf::new();
            for _ in 0..levels {
                relative.push("..");
            }
            relative.push(suffix);
            Some(relative)
        })
        .expect("relative path");
    assert!(!relative.is_absolute());
    relative
}

fn expect_no_debug_info(result: ferros_core::Result<std::sync::Arc<BinaryImage>>)
{
    let Err(error) = result else {
        panic!("unexpected debug info");
    };
    assert!(matches!(error, DebuggerError::NoDebugInfo { .. }), "{error}");
    let message = error.to_string();
    // Which setting helps depends on what is missing (issue #1402).
    assert!(
        message.contains("split-debuginfo") || message.contains("`debug = 2`"),
        "{message}"
    );
}

fn dwarf_member(fixture: &Fixture) -> PathBuf
{
    fs::read_dir(fixture.dsym_path().join("Contents/Resources/DWARF"))
        .expect("fixture dSYM")
        .next()
        .expect("DWARF member")
        .expect("directory entry")
        .path()
}

#[test]
fn packed_fixture_discovers_uuid_matching_dsym()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
        let image = cache
            .load_image(descriptor(fixture.path(), 0x2_0000_0000))
            .expect("adjacent dSYM");
        assert_eq!(image.path(), fixture.path());
        assert_source_line(&image, fixture.path(), &fixture);
        assert!(!scratch.0.join("cache").exists(), "adjacent lookup must not generate DWARF");
    });
}

#[test]
fn locals_use_the_owning_unit_in_packed_dwarf()
{
    harness::run(|t| {
        let fixture = fixture!("values_packed");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "values_packed.rs".into(),
            line: fixture.marker_line("inspect"),
        })
        .expect("set breakpoint");
        d.resume().expect("resume");
        assert!(matches!(
            d.wait(Some(Duration::from_secs(5))).expect("wait"),
            Some(StopEvent::Breakpoint { .. })
        ));

        let vars = d.selected_frame_variables().expect("locals in the packed dSYM");
        let deque = vars.iter().find(|var| var.name == "vd").expect("vd in main");
        let value = d.format_variable(deque, ferros_core::values::FormatOptions::default()).text;
        assert_eq!(value, "[1, 2, 3, 4] (len: 4, capacity: 4)");

        let scratch = Scratch::new();
        let sections = MachOFormat::with_debug_info_options(scratch.options())
            .open_image(fixture.path(), 0x1_0000_0000, None)
            .expect("open executable")
            .debug
            .expect("adjacent dSYM");
        let aranges = &sections.dwarf[&ferros_core::objfile::DwarfSection::DebugAranges];
        let aranges = gimli::DebugAranges::new(aranges, gimli::LittleEndian);
        let mut headers = aranges.headers();
        let first = headers.next().expect("first aranges header").expect("first CU");
        let second = headers.next().expect("second aranges header").expect("second CU");
        assert_ne!(first.debug_info_offset(), second.debug_info_offset());
    });
}

#[test]
fn mismatched_dsym_is_rejected_and_no_tool_has_actionable_typed_error()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        fs::copy(fixture.path(), &executable).expect("copy executable without companion");
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
        expect_no_debug_info(cache.load_image(descriptor(&executable, 0x2_0000_0000)));

        let directory = scratch.0.join("program.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&directory).expect("create adjacent bundle");
        let wrong_member = dwarf_member(&fixture!("nested_calls"));
        fs::copy(wrong_member, directory.join("arbitrary-name")).expect("copy mismatched DWARF");
        expect_no_debug_info(cache.load_image(descriptor(&executable, 0x2_0000_0000)));
    });
}

#[test]
fn cache_retries_debug_info_after_an_in_place_uuid_cache_repair()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let executable = scratch.0.join("program");
        fs::copy(fixture.path(), &executable).expect("copy executable without companion");
        // A stand-in dsymutil publishes the fixture's DWARF, so the test need not know how
        // entries are named. ferros runs it as `--flat --out <output> <executable>`.
        let tool = scratch.0.join("copying-dsymutil");
        let member = dwarf_member(&fixture);
        fs::write(&tool, format!("#!/bin/sh\nexec /bin/cp '{}' \"$3\"\n", member.display())).expect("write fake tool");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("make fake tool executable");
        let options = scratch.options();
        let mut generating = SymbolCache::new(
            MachOFormat::with_debug_info_options(DebugInfoOptions {
                dsymutil: Some(tool),
                ..options.clone()
            })
            .into_shared(),
        );
        generating
            .load_image(descriptor(&executable, 0x2_0000_0000))
            .expect("publish a cache entry");
        let directory = options.cache_directory.clone();
        let entry = fs::read_dir(&directory)
            .expect("cache directory")
            .next()
            .expect("published entry")
            .expect("cache entry")
            .path();
        // With its object-file record: an entry without one is outdated when a file in the
        // debug map is on disk, as the standard library's rlibs of a rustup toolchain are.
        let published = fs::read(&entry).expect("read the published entry");
        fs::write(&entry, b"corrupt DWARF").expect("corrupt the cache entry in place");
        let modified = fs::metadata(&directory)
            .and_then(|metadata| metadata.modified())
            .expect("cache directory mtime");

        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
        let descriptor = descriptor(&executable, 0x2_0000_0000);
        expect_no_debug_info(cache.load_image(descriptor.clone()));

        fs::write(&entry, published).expect("repair cache entry in place");
        assert_eq!(
            fs::metadata(directory)
                .and_then(|metadata| metadata.modified())
                .expect("cache directory mtime after repair"),
            modified
        );
        let image = cache.load_image(descriptor).expect("retry the repaired cache entry");
        assert_source_line(&image, &executable, &fixture);
    });
}

#[test]
fn cache_runs_a_failing_dsymutil_once_for_unchanged_inputs()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let executable = scratch.0.join("program");
        fs::copy(fixture!("hello").path(), &executable).expect("copy executable with debug map and no companion");
        let tool = scratch.0.join("failing-dsymutil");
        fs::write(&tool, "#!/bin/sh\nprintf 'invoked\\n' >> \"$0.log\"\nexit 1\n").expect("write fake tool");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("make fake tool executable");

        let mut options = scratch.options();
        options.dsymutil = Some(tool.clone());
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
        let descriptor = descriptor(&executable, 0x2_0000_0000);
        for _ in 0..2 {
            let Err(error) = cache.load_image(descriptor.clone()) else {
                panic!("unexpected debug info");
            };
            assert!(matches!(error, DebuggerError::NoDebugInfo { detail, .. } if detail.contains("dsymutil failed")));
        }
        let log = fs::read_to_string(tool.with_extension("log")).expect("read tool invocations");
        assert_eq!(log, "invoked\n", "unchanged inputs triggered another dsymutil invocation");
    });
}

/// Build `source` as the only binary of a plain Cargo package in `directory`; returns the
/// executable, which has a debug map and no dSYM.
///
/// The standalone package has no profile override and inherits no workspace profile. Its
/// object files stay in `directory` for `dsymutil` to read.
fn build_unpacked(directory: &Path, source: &Path) -> PathBuf
{
    build_unpacked_with(directory, source, &[])
}

/// [`build_unpacked`] with extra environment variables for Cargo.
fn build_unpacked_with(directory: &Path, source: &Path, environment: &[(&str, &str)]) -> PathBuf
{
    fs::write(
        directory.join("Cargo.toml"),
        format!(
            "[package]\nname = \"ferros-fixture-hello\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[[bin]]\nname = \
             \"ferros-fixture-hello\"\npath = {:?}\n",
            source.to_str().expect("source path")
        ),
    )
    .expect("write default package");
    let output = Command::new(env!("CARGO"))
        .current_dir(directory)
        .args(["build", "--offline", "--message-format=json"])
        .env("CARGO_TARGET_DIR", directory.join("cargo-output"))
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO")
        .env_remove("CARGO_PROFILE_DEV_DEBUG")
        .envs(environment.iter().copied())
        .output()
        .expect("plain cargo build");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .expect("Cargo executable artifact")
}

/// Two builds of the same code in different directories with one UUID and one cache: each
/// names its own source file, on the first load and from the cache (#1369).
#[test]
fn builds_sharing_a_uuid_keep_their_own_source_paths()
{
    harness::run_with_timeout(Duration::from_secs(90), |t| {
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let builds = ["one", "two"].map(|name| {
            let directory = scratch.0.join(name);
            fs::create_dir(&directory).expect("create checkout");
            let source = directory.join("hello.rs");
            fs::copy(fixture!("hello").source_path(), &source).expect("copy source");
            (build_unpacked(&directory, &source), source)
        });
        // The linker usually gives both builds one UUID, but not always: make it certain.
        let [first, second] = [&builds[0].0, &builds[1].0].map(|path| fs::read(path).expect("read executable"));
        let uuid = |bytes: &[u8]| {
            let file = object::File::parse(bytes).expect("parse executable");
            file.mach_uuid().expect("read LC_UUID").expect("has LC_UUID")
        };
        let (shared, replaced) = (uuid(&first), uuid(&second));
        let at = second
            .windows(16)
            .position(|window| window == replaced)
            .expect("LC_UUID bytes");
        let mut second = second;
        second[at..at + 16].copy_from_slice(&shared);
        assert_eq!(uuid(&second), shared);
        fs::write(&builds[1].0, second).expect("write shared UUID");

        for dsymutil in [Some(PathBuf::from("/usr/bin/dsymutil")), None] {
            for (executable, source) in &builds {
                let options = DebugInfoOptions {
                    dsymutil: dsymutil.clone(),
                    ..scratch.options()
                };
                let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
                let image = cache
                    .load_image(descriptor(executable, 0x3_0000_0000))
                    .expect("generated or cached DWARF");
                let (start, _) = symbol(executable, "ferros_fixture_hello::main");
                let location = image
                    .runtime_address(start)
                    .and_then(|runtime| image.symbolicate(runtime))
                    .and_then(|result| result.frames.last().and_then(|frame| frame.location.clone()))
                    .expect("source location of main");
                assert_eq!(
                    fs::canonicalize(&location.file).expect("reported source exists"),
                    fs::canonicalize(source).expect("own source"),
                    "with dsymutil {dsymutil:?}"
                );
            }
        }
    });
}

/// A rebuild that only moves lines keeps the UUID and the debug map, but not the cached
/// line numbers. A kept copy of the first build and a cleaned build use the cache (#1371).
#[test]
fn a_rebuild_that_only_moves_lines_replaces_the_cached_lines()
{
    harness::run_with_timeout(Duration::from_secs(90), |t| {
        const SHIFT: u32 = 4;
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let source = scratch.0.join("hello.rs");
        // A panic location would put line numbers in the code, and so in the UUID.
        let text =
            "#[inline(never)]\nfn work(x: u32) -> u32 {\n    std::hint::black_box(x)\n}\nfn main() {\n    work(3);\n}\n";
        let build = || build_unpacked_with(&scratch.0, &source, &[("CARGO_INCREMENTAL", "0")]);
        let line = |executable: &Path, dsymutil: Option<&str>| {
            let options = DebugInfoOptions {
                dsymutil: dsymutil.map(PathBuf::from),
                ..scratch.options()
            };
            let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
            let image = cache.load_image(descriptor(executable, 0x3_0000_0000))?;
            let (start, _) = symbol(executable, "ferros_fixture_hello::work");
            let line = image
                .runtime_address(start)
                .and_then(|runtime| image.symbolicate(runtime))
                .and_then(|result| result.frames.last().and_then(|frame| frame.location.clone()))
                .and_then(|location| location.line);
            Ok::<_, DebuggerError>(line.expect("source line of work"))
        };
        let uuid = |executable: &Path| {
            let bytes = fs::read(executable).expect("read executable");
            let file = object::File::parse(&*bytes).expect("parse executable");
            file.mach_uuid().expect("read LC_UUID").expect("has LC_UUID")
        };
        let dsymutil = Some("/usr/bin/dsymutil");

        fs::write(&source, text).expect("write source");
        let executable = build();
        let first_uuid = uuid(&executable);
        let first = line(&executable, dsymutil).expect("generated DWARF");
        assert_eq!(line(&executable, None).expect("cached DWARF"), first);
        let kept = scratch.0.join("kept");
        fs::copy(&executable, &kept).expect("keep the first build");

        fs::write(&source, format!("{}{text}", "\n".repeat(SHIFT as usize))).expect("move lines");
        assert_eq!(build(), executable);
        assert_eq!(uuid(&executable), first_uuid, "the builds must share a UUID");
        assert_eq!(
            line(&kept, None).expect("the later build's object files do not describe the kept copy"),
            first
        );
        let Err(DebuggerError::NoDebugInfo { detail, .. }) = line(&executable, None) else {
            panic!("the first build's DWARF was used for the second");
        };
        assert!(detail.contains("does not match the current object files"), "{detail}");
        assert_eq!(line(&executable, dsymutil).expect("regenerated DWARF"), first + SHIFT);
        assert_eq!(
            fs::read_dir(scratch.0.join("cache")).expect("cache").count(),
            1,
            "one shared entry"
        );

        // Moving the executable keeps its link time; the object files go with the rest.
        let moved = scratch.0.join("moved");
        fs::rename(&executable, &moved).expect("move the second build");
        fs::remove_dir_all(scratch.0.join("cargo-output")).expect("remove object files");
        assert_eq!(line(&moved, None).expect("cached DWARF after a clean"), first + SHIFT);
    });
}

#[test]
fn default_cargo_build_uses_dsymutil_then_reuses_validated_cache()
{
    harness::run_with_timeout(Duration::from_secs(90), |_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let executable = build_unpacked(&scratch.0, &fixture.source_path());
        let bytes = fs::read(&executable).expect("read unpacked executable");
        let file = object::File::parse(&*bytes).expect("parse unpacked executable");
        assert!(file.section_by_name("__debug_info").is_none_or(|section| section.size() == 0));
        assert!(!PathBuf::from(format!("{}.dSYM", executable.display())).exists());

        let mut options = scratch.options();
        options.dsymutil = Some(PathBuf::from("/usr/bin/dsymutil"));
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
        let image = cache
            .load_image(descriptor(&executable, 0x3_0000_0000))
            .expect("dsymutil fallback");
        assert_source_line(&image, &executable, &fixture);
        let mut entries = fs::read_dir(scratch.0.join("cache")).expect("cache");
        let entry = entries.next().expect("validated output").expect("cache entry").path();
        assert!(entries.next().is_none(), "only one cache entry is published");

        // A new resolver with no tool can use the persisted artifact at another slide.
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
        let image = cache
            .load_image(descriptor(&executable, 0x4_0000_0000))
            .expect("UUID cache hit");
        assert_source_line(&image, &executable, &fixture);
        // The foreign dSYM passes the architecture and DWARF checks. Its UUID must reject it.
        let foreign_bytes = fs::read(dwarf_member(&fixture!("nested_calls"))).expect("read foreign DWARF");
        let foreign = object::File::parse(&*foreign_bytes).expect("parse foreign DWARF");
        assert_eq!(foreign.architecture(), file.architecture());
        for name in [".debug_info", ".debug_abbrev", ".debug_line"] {
            assert!(
                foreign.section_by_name(name).is_some_and(|section| section.size() > 0),
                "{name}"
            );
        }
        let uuid = |object: &object::File<'_>| object.mach_uuid().expect("read LC_UUID").expect("has LC_UUID");
        assert_ne!(uuid(&foreign), uuid(&file), "foreign dSYM must have a different UUID");
        fs::write(entry, foreign_bytes).expect("replace cache with foreign DWARF");
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
        expect_no_debug_info(cache.load_image(descriptor(&executable, 0x3_0000_0000)));
    });
}

#[test]
fn failed_and_empty_tool_output_is_not_published()
{
    harness::run(|_| {
        for tool in ["/usr/bin/false", "/usr/bin/true", "/nonexistent/ferros-dsymutil"] {
            let scratch = Scratch::new();
            let executable = scratch.0.join("program");
            fs::copy(fixture!("hello").path(), &executable).expect("copy executable");
            let mut options = scratch.options();
            options.dsymutil = Some(tool.into());
            let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
            expect_no_debug_info(cache.load_image(descriptor(&executable, 0x2_0000_0000)));
            assert_eq!(fs::read_dir(scratch.0.join("cache")).expect("cache directory").count(), 0);
        }
    });
}

#[test]
fn timed_out_tool_is_killed_and_temporary_output_is_removed()
{
    harness::run(|_| {
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        fs::copy(fixture!("hello").path(), &executable).expect("copy executable");
        let tool = scratch.0.join("slow-dsymutil");
        fs::write(&tool, "#!/bin/sh\nexec /bin/sleep 5\n").expect("tool script");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("executable script");
        let mut options = scratch.options();
        options.dsymutil = Some(tool);
        options.tool_timeout = Duration::from_millis(20);
        let start = std::time::Instant::now();
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
        let Err(error) = cache.load_image(descriptor(&executable, 0x2_0000_0000)) else {
            panic!("unexpected symbols");
        };
        assert!(matches!(error, DebuggerError::NoDebugInfo { .. }));
        assert!(error.to_string().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(3), "tool deadline was not enforced");
        assert_eq!(fs::read_dir(scratch.0.join("cache")).expect("cache").count(), 0);
    });
}

#[test]
fn session_preserves_typed_missing_debug_info_but_returns_raw_stack_frames()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        fs::copy(fixture.path(), &executable).expect("copy executable without dSYM");
        let (file, _) = symbol(&executable, "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(&executable, 0x2_0000_0000)
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mut registers = Registers::default();
        registers.pc = address;
        let mock = with_mapped_header(MockBackend::new(), &executable, 0x2_0000_0000)
            .with_thread(ThreadId::new(1), registers)
            .with_image(LoadedImage {
                path: executable,
                load_address: Address::new(0x2_0000_0000),
                build_id: ferros_core::types::BuildIdentity::Unknown,
                role: ferros_core::backend::ImageRole::MainExecutable,
            });
        let mut session = Session::new(
            Box::new(mock),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        for _ in 0..2 {
            let error = session.symbolicate(address).expect_err("missing debug info");
            assert!(matches!(error, DebuggerError::NoDebugInfo { .. }));
            assert!(
                error.to_string().contains("disabled"),
                "configured tool selection must survive launch"
            );
            assert!(error.to_string().contains("split-debuginfo"));
        }
        let frames = session.stack_trace(1).expect("raw stack");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].pc, address);
        assert!(frames[0].symbol.is_none());
    });
}

/// Issue #85: a symbol load that fails for a reason other than missing debug info (here
/// the image's file is briefly missing, as while Cargo re-uplifts a fixture) is reported
/// with its original error, and a later request loads the symbols once the file is back.
#[test]
fn session_reports_a_transient_symbol_load_failure_and_retries_later()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        let link = || std::os::unix::fs::symlink(fixture.path(), &executable).expect("link the executable");
        std::os::unix::fs::symlink(fixture.dsym_path(), scratch.0.join("program.dSYM")).expect("link the dSYM");
        let load_address = 0x2_0000_0000;
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(fixture.path(), load_address)
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mock = with_mapped_header(MockBackend::new(), fixture.path(), load_address)
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(LoadedImage {
                path: executable.clone(),
                load_address: Address::new(load_address),
                build_id: ferros_core::types::BuildIdentity::Unknown,
                role: ferros_core::backend::ImageRole::MainExecutable,
            });
        let mut session = Session::new(
            Box::new(mock),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");

        for _ in 0..2 {
            let error = session.symbolicate(address).expect_err("missing image file");
            let DebuggerError::SymbolLoad { path, source } = &error else {
                panic!("unexpected result {error}");
            };
            assert_eq!(path, &executable);
            assert!(
                matches!(&**source, DebuggerError::Io(io) if io.kind() == std::io::ErrorKind::NotFound),
                "{source}"
            );
        }
        link();
        let symbolication = session
            .symbolicate(address)
            .expect("symbols once the file is back")
            .expect("main has a symbol");
        assert!(
            symbolication
                .frames
                .iter()
                .any(|frame| rustc_demangle::try_demangle(frame.symbol.raw())
                    .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_hello::main")),
            "{symbolication:?}"
        );
    });
}

/// [`MachOFormat`], counting how often the session opens an image file.
struct CountingMachO
{
    format: MachOFormat,
    opens: Arc<AtomicUsize>,
}

impl ObjectFormat for CountingMachO
{
    fn mapped_symbols(&self, memory: &mut dyn TargetMemory, load_address: Address)
    -> Result<Arc<dyn MappedSymbols>, String>
    {
        self.format.mapped_symbols(memory, load_address)
    }

    fn map_image(&self, memory: &mut dyn TargetMemory, load_address: Address) -> MappedImage
    {
        self.format.map_image(memory, load_address)
    }

    fn open_image(&self, path: &Path, load_address: u64, slice: Option<&ImageSlice>) -> ferros_core::Result<ImageContents>
    {
        self.opens.fetch_add(1, Ordering::SeqCst);
        self.format.open_image(path, load_address, slice)
    }

    fn open_image_with_debug_retry(
        &self,
        path: &Path,
        load_address: u64,
        slice: Option<&ImageSlice>,
    ) -> ferros_core::Result<(ImageContents, Option<DebugInfoRetry>)>
    {
        self.opens.fetch_add(1, Ordering::SeqCst);
        self.format.open_image_with_debug_retry(path, load_address, slice)
    }

    fn load_inputs(&self, path: &Path) -> Vec<PathBuf>
    {
        self.format.load_inputs(path)
    }
}

/// Issue #100: a symbol load that keeps failing (here a corrupt image file) is read and
/// parsed once, not on every request. While the file is unchanged, every request returns
/// the original error without opening the file again. Once the file changes, the next
/// request reads it again.
#[test]
fn session_does_not_reread_an_unchanged_image_whose_symbol_load_failed()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        fs::write(&executable, b"not a Mach-O image").expect("write a corrupt image");
        let load_address = 0x2_0000_0000;
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(fixture.path(), load_address)
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mut registers = Registers::default();
        registers.pc = address;
        let mock = with_mapped_header(MockBackend::new(), fixture.path(), load_address)
            .with_thread(ThreadId::new(1), registers)
            .with_image(LoadedImage {
                path: executable.clone(),
                load_address: Address::new(load_address),
                build_id: ferros_core::types::BuildIdentity::Unknown,
                role: ferros_core::backend::ImageRole::MainExecutable,
            });
        let opens = Arc::new(AtomicUsize::new(0));
        let format = CountingMachO {
            format: MachOFormat::with_debug_info_options(scratch.options()),
            opens: opens.clone(),
        };
        let mut session = Session::new(Box::new(mock), Arc::new(format));
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        let assert_parse_failure = |error: DebuggerError| {
            let DebuggerError::SymbolLoad { path, source } = &error else {
                panic!("unexpected result {error}");
            };
            assert_eq!(path, &executable);
            assert!(
                matches!(&**source, DebuggerError::InvalidArgument(detail) if detail.contains("failed to parse")),
                "the original failure must be kept, not a new read's: {source}"
            );
        };

        assert_parse_failure(session.symbolicate(address).expect_err("corrupt image"));
        let first_opens = opens.load(Ordering::SeqCst);
        assert!(first_opens > 0, "the corrupt image was never opened");
        for _ in 0..3 {
            assert_parse_failure(session.symbolicate(address).expect_err("kept failure"));
        }
        assert!(session.stack_trace(1).expect("raw stack")[0].symbol.is_none());
        assert_parse_failure(session.symbolicate(address).expect_err("kept failure after a stack trace"));
        assert_eq!(
            opens.load(Ordering::SeqCst),
            first_opens,
            "an unchanged image was opened again"
        );

        fs::remove_file(&executable).expect("remove corrupt image");
        fs::copy(fixture.path(), &executable).expect("replace with the real executable");
        std::os::unix::fs::symlink(fixture.dsym_path(), scratch.0.join("program.dSYM")).expect("link the dSYM");
        let symbolication = session
            .symbolicate(address)
            .expect("symbols once the file changed")
            .expect("main has a symbol");
        assert!(
            symbolication
                .frames
                .iter()
                .any(|frame| rustc_demangle::try_demangle(frame.symbol.raw())
                    .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_hello::main")),
            "{symbolication:?}"
        );
    });
}

#[test]
fn late_build_id_retries_an_unchanged_universal_file()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let executable = scratch.0.join("program");
        let bytes = fs::read(fixture.path()).expect("read fixture");
        let file = MachOFile64::<Endianness>::parse(&*bytes).expect("parse fixture");
        let uuid = file.mach_uuid().expect("read UUID").expect("fixture UUID");
        let cpu = file.macho_header().cputype(file.endian()).0;
        let subtype = file.macho_header().cpusubtype(file.endian()).0;
        let header_size = ferros_macos::macho::header_size(&bytes).expect("header size");
        let mut mapped_header = bytes[..header_size].to_vec();
        let mut commands = file.macho_load_commands().expect("load commands");
        let uuid_offset = loop {
            let command = commands.next().expect("parse load command").expect("find UUID command");
            if command.cmd() == macho::LC_UUID {
                break command.raw_data().as_ptr().addr() - bytes.as_ptr().addr();
            }
        };
        // The target header exposes its CPU and layout but no UUID on the first read.
        mapped_header[uuid_offset..uuid_offset + 4].fill(0);

        // Both universal entries match that CPU. The first slice has a valid range but
        // invalid bytes. Only the UUID selector skips it in favor of the second slice.
        let damaged = b"invalid slice";
        let mut universal = [
            macho::FAT_MAGIC,
            2,
            cpu,
            subtype,
            0x1000,
            u32::try_from(damaged.len()).unwrap(),
            12,
            cpu,
            subtype,
            0x2000,
            u32::try_from(bytes.len()).unwrap(),
            12,
        ]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
        universal.resize(0x1000, 0);
        universal.extend_from_slice(damaged);
        universal.resize(0x2000, 0);
        universal.extend_from_slice(&bytes);
        fs::write(&executable, universal).expect("install universal executable");
        std::os::unix::fs::symlink(fixture.dsym_path(), scratch.0.join("program.dSYM")).expect("link the dSYM");

        let load_address = Address::new(0x2_0000_0000);
        let (file_address, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(fixture.path(), load_address.value())
            .expect("mapping")
            .runtime_address(file_address)
            .expect("runtime address");
        let mut image = LoadedImage {
            path: executable,
            load_address,
            build_id: BuildIdentity::Unknown,
            role: ferros_core::backend::ImageRole::MainExecutable,
        };
        let mock = MockBackend::new()
            .with_region(load_address, "r-x", mapped_header)
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(image.clone());
        let mut session = Session::new(
            Box::new(mock.clone()),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        let error = session.symbolicate(address).expect_err("the first matching slice is damaged");
        assert!(
            matches!(&error, DebuggerError::SymbolLoad { source, .. } if source.to_string().contains("failed to parse")),
            "{error}"
        );

        image.build_id = BuildIdentity::Known(BuildId::from(uuid));
        mock.set_images(vec![image]);
        let symbolication = session
            .symbolicate(address)
            .expect("retry with the known UUID and unchanged files")
            .expect("main has a symbol");
        assert!(
            symbolication.frames.iter().any(|frame| {
                rustc_demangle::try_demangle(frame.symbol.raw())
                    .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_hello::main")
            }),
            "{symbolication:?}"
        );
    });
}

#[test]
fn session_symbolicates_the_replacement_build_at_the_same_address()
{
    harness::run(|_| {
        let first = fixture!("hello");
        let second = fixture!("nested_calls");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        let dsym = scratch.0.join("program.dSYM");
        let load_address = Address::new(0x2_0000_0000);
        let loaded = |uuid: Option<[u8; 16]>| LoadedImage {
            path: executable.clone(),
            load_address,
            build_id: uuid.map(ferros_core::BuildId::from).into(),
            role: ferros_core::backend::ImageRole::MainExecutable,
        };
        let header_and_uuid = |fixture: &Fixture| {
            let mut bytes = fs::read(fixture.path()).expect("read executable");
            let uuid = object::File::parse(&*bytes)
                .expect("parse executable")
                .mach_uuid()
                .expect("read UUID")
                .expect("Mach-O has a UUID");
            bytes.truncate(ferros_macos::macho::header_size(&bytes).expect("header size"));
            (bytes, uuid)
        };
        let (mut header, first_uuid) = header_and_uuid(&first);
        let (replacement, second_uuid) = header_and_uuid(&second);
        assert_ne!(first_uuid, second_uuid);
        header.resize(header.len().max(replacement.len()), 0);

        // The first loader report omits the UUID, even though the mapped header has it.
        let mock = MockBackend::new()
            .with_region(load_address, "r-x", header)
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(loaded(None));
        let mut session = Session::new(
            Box::new(mock.clone()),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        let install = |fixture: &Fixture| {
            fs::copy(fixture.path(), &executable).expect("copy executable");
            std::os::unix::fs::symlink(fixture.dsym_path(), &dsym).expect("link matching dSYM");
        };
        let check = |session: &mut Session, fixture: &Fixture, function: &str, marker: &str| {
            let file = format!("{}.rs", fixture.name());
            let line = fixture.marker_line(marker);
            let image = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared())
                .load_image(descriptor(fixture.path(), load_address.value()))
                .expect("read fixture DWARF");
            let addresses = image.line_addresses(&file, line).expect("fixture marker addresses");
            assert_eq!(addresses.line, line);
            let address = addresses.addresses[0];
            let result = session.symbolicate(address).expect("symbolicate image");
            let result = result.unwrap_or_else(|| panic!("no DWARF result for {function} at {file}:{line}"));
            assert!(
                result.frames.iter().any(|frame| {
                    frame.symbol.display_name() == function
                        && frame
                            .location
                            .as_ref()
                            .is_some_and(|location| location.file.ends_with(&file) && location.line == Some(line))
                }),
                "expected {function} at line {line}, got {result:?}"
            );
            result.image_id
        };

        install(&first);
        session.launch(&LaunchSpec::new(&executable)).expect("mock launch");
        let first_id = check(&mut session, &first, "ferros_fixture_hello::main", "hello_print");

        fs::remove_file(&dsym).expect("unlink the old companion");
        install(&second);
        mock.overwrite_memory(load_address, &replacement);
        mock.set_images(vec![loaded(Some(second_uuid))]);
        let second_id = check(&mut session, &second, "ferros_fixture_nested_calls::level_c", "in_c");
        assert_ne!(first_id, second_id, "each build has its own DWARF cache identity");
    });
}

/// The target still maps build A of an executable while the file on disk is rebuilt to
/// build B. The session reads A's UUID from the mapped header and refuses to label B's
/// DWARF as A's: `symbolicate` reports a load failure naming another build, and once A's
/// file is back the next request reads it (#170).
#[test]
fn session_refuses_a_rebuilt_file_while_the_old_build_is_mapped()
{
    harness::run(|_| {
        let mapped = fixture!("hello");
        let rebuilt = fixture!("nested_calls");
        let scratch = Scratch::new();
        let executable = scratch.0.join("program");
        let dsym = scratch.0.join("program.dSYM");
        let load_address = Address::new(0x2_0000_0000);
        let mut header = fs::read(mapped.path()).expect("read executable");
        header.truncate(ferros_macos::macho::header_size(&header).expect("header size"));
        // The loader reports no UUID; the session reads it from the mapped header.
        let mock = MockBackend::new()
            .with_region(load_address, "r-x", header)
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(LoadedImage {
                path: executable.clone(),
                load_address,
                build_id: ferros_core::types::BuildIdentity::Unknown,
                role: ferros_core::backend::ImageRole::MainExecutable,
            });
        let mut session = Session::new(
            Box::new(mock),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        let install = |fixture: &Fixture| {
            let _ = fs::remove_file(&executable);
            let _ = fs::remove_file(&dsym);
            fs::copy(fixture.path(), &executable).expect("copy executable");
            std::os::unix::fs::symlink(fixture.dsym_path(), &dsym).expect("link matching dSYM");
        };
        let line = mapped.marker_line("hello_print");
        let address = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared())
            .load_image(descriptor(mapped.path(), load_address.value()))
            .expect("read fixture DWARF")
            .line_addresses("hello.rs", line)
            .expect("marker addresses")
            .addresses[0];

        install(&rebuilt);
        session.launch(&LaunchSpec::new(&executable)).expect("mock launch");
        match session.symbolicate(address) {
            Err(DebuggerError::SymbolLoad { path, source }) => {
                assert_eq!(path, executable);
                assert!(source.to_string().contains("another build"), "{source}");
            }
            other => panic!("the rebuilt file was read as the mapped build: {other:?}"),
        }

        install(&mapped);
        let result = session
            .symbolicate(address)
            .expect("the mapped build's file is back")
            .expect("a DWARF result");
        assert!(
            result
                .frames
                .iter()
                .any(|frame| frame.symbol.display_name() == "ferros_fixture_hello::main"),
            "{result:?}"
        );
    });
}

#[test]
fn session_refreshes_unloaded_and_relocated_images()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let first = LoadedImage {
            path: fixture.path().to_path_buf(),
            load_address: Address::new(0x2_0000_0000),
            build_id: ferros_core::types::BuildIdentity::Unknown,
            role: ferros_core::backend::ImageRole::MainExecutable,
        };
        let second = LoadedImage {
            load_address: Address::new(0x3_0000_0000),
            ..first.clone()
        };
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let old_address = ferros_macos::macho::file_mapping(fixture.path(), first.load_address.value())
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mock = MockBackend::new();
        let mock = with_mapped_header(mock, fixture.path(), first.load_address.value());
        let mock = with_mapped_header(mock, fixture.path(), second.load_address.value())
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(first.clone());
        let mut session = Session::new(Box::new(mock.clone()), ferros_macos::MachOFormat::shared());
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        assert!(session.symbolicate(old_address).expect("symbolicate").is_some());
        assert_eq!(
            session.file_address(old_address).expect("file address"),
            Some((first.path.clone(), file))
        );
        mock.set_images(vec![second.clone()]);
        assert!(session.symbolicate(old_address).expect("unloaded image").is_none());
        assert!(session.runtime_address(&first, file).expect("old mapping").is_none());
        let new_address = session.runtime_address(&second, file).expect("new mapping").expect("address");
        assert_ne!(old_address, new_address);
        assert!(session.symbolicate(new_address).expect("relocated symbol").is_some());
    });
}

#[test]
fn relative_image_paths_keep_symbols_across_refreshes()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let relative = relative_to_cwd(fixture.path());
        let image = LoadedImage {
            path: relative.clone(),
            load_address: Address::new(0x2_0000_0000),
            build_id: ferros_core::types::BuildIdentity::Unknown,
            role: ferros_core::backend::ImageRole::MainExecutable,
        };
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(&relative, image.load_address.value())
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mock = with_mapped_header(MockBackend::new(), fixture.path(), image.load_address.value())
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(image);
        let mut session = Session::new(Box::new(mock), ferros_macos::MachOFormat::shared());
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        assert!(session.symbolicate(address).expect("first lookup").is_some());
        assert!(session.symbolicate(address).expect("second lookup").is_some());
    });
}

/// Issue #99: an image the loader reports at a relative path keeps its loaded symbols
/// when that path stops resolving (its file is removed, as while Cargo re-uplifts a
/// fixture), as long as the image stays mapped. The session must never treat the symbols
/// as loaded while the cache has dropped them, which made lookups return `Ok(None)`.
#[test]
fn relative_image_keeps_symbols_after_its_path_stops_resolving()
{
    harness::run(|_| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let directory = fs::canonicalize(&scratch.0).expect("canonical scratch directory");
        let executable = directory.join("program");
        std::os::unix::fs::symlink(fixture.path(), &executable).expect("link the executable");
        std::os::unix::fs::symlink(fixture.dsym_path(), directory.join("program.dSYM")).expect("link the dSYM");
        let relative = relative_to_cwd(&executable);
        let load_address = 0x2_0000_0000;
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let address = ferros_macos::macho::file_mapping(fixture.path(), load_address)
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime");
        let mock = with_mapped_header(MockBackend::new(), fixture.path(), load_address)
            .with_thread(ThreadId::new(1), Registers::default())
            .with_image(LoadedImage {
                path: relative.clone(),
                load_address: Address::new(load_address),
                build_id: ferros_core::types::BuildIdentity::Unknown,
                role: ferros_core::backend::ImageRole::MainExecutable,
            });
        let mut session = Session::new(
            Box::new(mock),
            MachOFormat::with_debug_info_options(scratch.options()).into_shared(),
        );
        session.launch(&LaunchSpec::new(fixture.path())).expect("mock launch");
        let is_main = |symbolication: &ferros_core::Symbolication| {
            symbolication.frames.iter().any(|frame| {
                rustc_demangle::try_demangle(frame.symbol.raw())
                    .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_hello::main")
            })
        };
        let loaded = session
            .symbolicate(address)
            .expect("first lookup")
            .expect("main has a symbol");
        assert!(is_main(&loaded), "{loaded:?}");

        fs::remove_file(&executable).expect("remove the executable link");
        assert!(relative.canonicalize().is_err(), "the relative path must stop resolving");
        // The symbols loaded above stay cached for the mapped image: a lookup must keep
        // returning them, not reopen the vanished path and fail.
        for lookup in 0..2 {
            match session.symbolicate(address) {
                Ok(Some(symbolication)) => assert!(is_main(&symbolication), "lookup {lookup}: {symbolication:?}"),
                Ok(None) => panic!("lookup {lookup}: symbols silently missing while the image is still mapped"),
                Err(error) => panic!("lookup {lookup}: cached symbols were dropped: {error}"),
            }
        }
    });
}

#[test]
fn two_aslr_launches_symbolicate_and_report_dyld_libraries()
{
    const MAX_LAUNCHES: usize = 5;

    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let mut previous_load = None;
        let different_slides = (0..MAX_LAUNCHES).any(|_| {
            let mut debuggee = t.launch(&fixture);
            let address = function_address(&mut debuggee, &fixture, "level_c");
            debuggee
                .set_breakpoint(ferros_core::BreakpointLocation::Address(address))
                .expect("breakpoint before dyld initializes");
            debuggee.resume().expect("resume");
            assert!(matches!(
                debuggee.wait(Some(Duration::from_secs(5))).expect("wait"),
                Some(StopEvent::Breakpoint { pc, .. }) if pc == address
            ));
            let images = debuggee.images().expect("dyld images");
            // dyld lists itself as well (issue #121); a library is anything else.
            assert!(
                images
                    .iter()
                    .any(|image| image.path != fixture.path() && image.path.file_name().is_none_or(|name| name != "dyld")),
                "dyld must enumerate libraries as well as the executable"
            );
            for library in images.iter().filter(|image| image.path != fixture.path()) {
                assert_eq!(
                    debuggee.read_memory(library.load_address, 4).expect("loaded library header"),
                    0xfeed_facf_u32.to_le_bytes(),
                    "{}",
                    library.path.display()
                );
            }
            let main = images.iter().find(|image| image.path == fixture.path()).expect("main image");
            let result = debuggee.symbolicate(address).expect("symbolication").expect("known function");
            assert!(result.frames.iter().any(|frame| {
                rustc_demangle::try_demangle(frame.symbol.raw())
                    .is_ok_and(|name| format!("{name:#}") == "ferros_fixture_nested_calls::level_c")
            }));
            let (path, file) = debuggee.file_address(address).expect("file address").expect("mapped address");
            assert_eq!(path, fixture.path());
            assert_eq!(debuggee.runtime_address(main, file).expect("runtime address"), Some(address));
            previous_load
                .replace(main.load_address)
                .is_some_and(|load| load != main.load_address)
        });
        assert!(
            different_slides,
            "the test must exercise different ASLR slides, but all {MAX_LAUNCHES} launches mapped the executable at \
             {previous_load:?}"
        );
    });
}

/// Issue #78: every Cargo command, even a fresh one, replaces the uplifted
/// `target/debug/ferros-fixture-*` file by removing it and creating it again, so a
/// concurrent `cargo test` can leave the path of a running fixture briefly missing.
/// Mapping a loaded image must use the Mach-O header the loader mapped, not whatever file
/// the path names at lookup time. Removing a private copy after it starts, then
/// attaching as the reported single-step test does, reproduces that window.
#[test]
fn loaded_image_maps_after_its_file_is_removed()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        let directory = fs::canonicalize(&scratch.0).expect("canonical scratch directory");
        let path = directory.join("ferros-fixture-spawn_thread");
        fs::copy(fixture!("spawn_thread").path(), &path).expect("copy the fixture");
        let bytes = fs::read(&path).expect("read the copy");
        let (file, _) = symbol(&path, "ferros_fixture_spawn_thread::spawn_later");
        let expected = {
            let object = object::File::parse(&*bytes).expect("parse the copy");
            let section = object
                .sections()
                .find(|section| (section.address()..section.address() + section.size()).contains(&file))
                .expect("section holding spawn_later");
            let (offset, _) = section.file_range().expect("spawn_later is in the file");
            let start = usize::try_from(offset + file - section.address()).expect("file offset");
            bytes[start..start + 16].to_vec()
        };
        let path_text: &'static str = Box::leak(path.to_str().expect("UTF-8 scratch path").into());
        let target = t.spawn(&Fixture::from_built("spawn_thread", path_text), &["pause=4000"]);
        let mut session = ferros_macos::new_session().expect("backend");
        // Attach once the first worker runs: dyld has then published the image list, as
        // it had in the reported failure, so the main image's path is the loader's.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match session.attach(target.pid()) {
                Ok(()) if session.threads().expect("threads").len() >= 2 => break,
                Ok(()) => session.detach().expect("detach before the worker runs"),
                Err(error) if Instant::now() >= deadline => panic!("attach failed: {error}"),
                Err(_) => {}
            }
            assert!(Instant::now() < deadline, "the fixture's first worker did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::remove_file(&path).expect("remove the running executable");
        let images = session.images().expect("images");
        let main = images.iter().find(|image| image.path == path).expect("main image");
        let address = session
            .runtime_address(main, file)
            .expect("image mapping")
            .expect("spawn_later is mapped while its file is missing");
        assert_eq!(session.read_memory(address, 16).expect("read spawn_later"), expected);
        assert_eq!(
            session.file_address(address).expect("file address"),
            Some((path.clone(), file))
        );
    });
}

/// Issue #83: at the launch-entry stop dyld has published no images, so the backend
/// reports the main executable itself. Its path must not depend on the file still
/// existing: a Cargo command can unlink a running fixture's executable at any time.
#[test]
fn bootstrap_main_image_is_reported_after_its_file_is_removed()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        let directory = fs::canonicalize(&scratch.0).expect("canonical scratch directory");
        let path = directory.join("ferros-fixture-hello");
        fs::copy(fixture!("hello").path(), &path).expect("copy the fixture");
        let header = fs::read(&path).expect("read the copy")[..32].to_vec();
        let path_text: &'static str = Box::leak(path.to_str().expect("UTF-8 scratch path").into());
        let mut debuggee = t.launch(&Fixture::from_built("hello", path_text));
        fs::remove_file(&path).expect("remove the running executable");
        let images = debuggee.images().expect("images at the bootstrap stop");
        let main = images.first().expect("the main image");
        assert_eq!(main.path, path);
        assert_eq!(
            debuggee.read_memory(main.load_address, 32).expect("read the mapped header"),
            header
        );
    });
}

/// Symbolicating dyld's entry at the launch stop skips generation when its mapped slice
/// has no debug map (#174).
#[test]
fn dyld_entry_skips_dsymutil_without_a_debug_map()
{
    harness::run(|t| {
        let fixture = fixture!("hello");
        let scratch = Scratch::new();
        let invocations = scratch.0.join("invocations");
        fs::write(&invocations, "").expect("create invocation log");
        let tool = scratch.0.join("record-dsymutil");
        fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"${0%/*}/invocations\"\nexit 1\n")
            .expect("write tool script");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("make tool executable");
        let mut options = scratch.options();
        options.dsymutil = Some(tool);

        let tag = t.tag();
        let mut session = ferros_macos::new_session()
            .expect("backend")
            .with_object_format(MachOFormat::with_debug_info_options(options).into_shared());
        session
            .launch(&LaunchSpec::new(fixture.path()).arg(tag.as_str()))
            .expect("launch at dyld entry");
        let entry = session.read_registers().expect("registers at launch stop").pc;
        let (owner, _) = session.file_address(entry).expect("file address").expect("entry is mapped");
        assert_eq!(owner, Path::new("/usr/lib/dyld"));
        let result = session.symbolicate(entry);
        session.kill().expect("kill and reap fixture");

        let invocations = fs::read_to_string(invocations).expect("read invocation log");
        assert!(invocations.is_empty(), "dsymutil was invoked with:\n{invocations}");
        let error = result.expect_err("dyld has no DWARF");
        assert!(
            matches!(&error, DebuggerError::NoDebugInfo { path, detail } if *path == owner && detail.contains("no debug map")),
            "{error}"
        );
    });
}

/// A Cargo-built fixture contains object-file stabs for dsymutil to link (#174).
#[test]
fn cargo_built_fixture_contains_debug_map_stabs()
{
    use object::read::macho::Nlist;

    harness::run(|_| {
        let fixture = fixture!("hello");
        let bytes = fs::read(fixture.path()).expect("read fixture");
        let object::File::MachO64(file) = object::File::parse(&*bytes).expect("parse fixture") else {
            panic!("expected a 64-bit Mach-O fixture");
        };
        let object_files = file
            .macho_symbol_table()
            .iter()
            .filter(|entry| entry.stab() == Some(object::macho::N_OSO))
            .count();
        assert!(object_files > 0, "fixture must have N_OSO stabs");
        println!("hello fixture N_OSO stabs: {object_files}");
    });
}

/// `frameless_stack` copied without its dSYM and with its debug map stripped, so no
/// source debug information can be found for the main executable.
fn stripped_frameless_stack() -> StrippedFixture
{
    StrippedFixture::new(&fixture!("frameless_stack"), Path::new(env!("CARGO_TARGET_TMPDIR")))
}

/// The first instruction at or after `from` that is `insn`, within 64 instructions.
fn instruction_at_or_after(session: &mut Session, from: Address, insn: u32) -> Address
{
    (0..64)
        .map(|index| Address::new(from.value() + 4 * index))
        .find(|&at| {
            let bytes = session.read_memory(at, 4).expect("read code");
            u32::from_le_bytes(bytes.try_into().expect("four bytes")) == insn
        })
        .unwrap_or_else(|| panic!("no instruction {insn:#010x} after {from}"))
}

fn stop_in_unwind_only_callee(d: &mut Session, fixture: &Fixture) -> (Address, Address, ThreadId)
{
    let leaf = ferros_tests::symbols::raw_symbol_address(d, fixture, "_unwind_only_callee");
    let outer = ferros_tests::symbols::raw_symbol_address(d, fixture, "_unwind_only_caller");
    let stop = instruction_at_or_after(d, leaf, 0xD503_201F); // nop
    let return_address = (0..16)
        .map(|index| Address::new(outer.value() + 4 * index))
        .find(|&at| {
            let bytes = d.read_memory(at, 4).expect("read code");
            u32::from_le_bytes(bytes.try_into().expect("four bytes")) & 0xFC00_0000 == 0x9400_0000
        })
        .map(|call| Address::new(call.value() + 4))
        .expect("the caller's `bl`");
    d.set_breakpoint(ferros_core::BreakpointLocation::Address(stop))
        .expect("break on the callee's nop");
    d.resume().expect("resume");
    let thread = match d.wait(Some(Duration::from_secs(10))).expect("wait") {
        Some(StopEvent::Breakpoint { pc, thread }) if pc == stop => thread,
        other => panic!("expected a breakpoint stop at {stop}, got {other:?}"),
    };
    d.select_thread(thread).expect("select the stopped thread");
    (stop, return_address, thread)
}

fn launch_with_debug_options(fixture: &Fixture, tag: &str, options: DebugInfoOptions) -> Session
{
    let mut session = Session::new(
        Box::new(MacOSBackend::new().expect("backend")),
        MachOFormat::with_debug_info_options(options).into_shared(),
    )
    .with_runtime(MacOSRuntime::shared());
    let spec = LaunchSpec::new(fixture.path())
        .arg(tag)
        .stdin(StdioSpec::Null)
        .stdout(StdioSpec::Null)
        .stderr(StdioSpec::Null);
    session.launch(&spec).expect("launch fixture");
    session
}

/// `unwind_only_callee` of `frameless_stack` (see `fixtures/asm/frameless_stack.s`) has
/// only an `__eh_frame` FDE (compact unwind `UNWIND_ARM64_MODE_DWARF`). Stopped on its
/// `nop` the frame pointer is zero and the link register points at the callee itself, so
/// only that FDE finds the caller `unwind_only_caller`. The executable is run without a
/// dSYM or a debug map: it has no source debug information, but its unwind tables still
/// give the caller frame, at the return address the FDE's saved link register holds.
/// Symbolication there still reports the missing debug information, and step-out stops
/// in the caller.
#[test]
fn stripped_executable_still_unwinds_its_caller()
{
    harness::run(|t| {
        let stripped = stripped_frameless_stack();
        let fixture = &stripped.fixture;
        assert!(!fixture.dsym_path().exists(), "the copy has no dSYM");
        let scratch = Scratch::new();
        let tag = t.tag();
        let mut d = launch_with_debug_options(fixture, tag.as_str(), scratch.options());
        let (stop, return_address, thread) = stop_in_unwind_only_callee(&mut d, fixture);

        let registers = d.read_registers_for(thread).expect("registers");
        assert_eq!(registers.fp, Address::ZERO, "the callee cleared the frame pointer");
        assert_ne!(
            registers.general.get(30).copied(),
            Some(return_address.value()),
            "the link register must not point at the caller"
        );
        let error = d.symbolicate(stop).expect_err("no source debug information");
        assert!(matches!(error, DebuggerError::NoDebugInfo { .. }), "{error}");

        let frames = d.stack_trace(8).expect("stack trace");
        assert_eq!(frames[0].pc, stop, "{frames:#?}");
        assert!(frames.len() >= 2, "the caller is missing: {frames:#?}");
        assert_eq!(
            frames[1].pc, return_address,
            "the caller is `unwind_only_caller` after its call: {frames:#?}"
        );
        assert_eq!(frames[1].sp.value(), frames[0].sp.value() + 16, "{frames:#?}");
        let error = d.symbolicate(stop).expect_err("still no source debug information");
        assert!(matches!(error, DebuggerError::NoDebugInfo { .. }), "{error}");

        d.step_out().expect("step out");
        match d.wait(Some(Duration::from_secs(10))).expect("wait") {
            Some(StopEvent::SingleStep { thread: stepped }) if stepped == thread => {}
            other => panic!("expected step-out to stop {thread:?}, got {other:?}"),
        }
        let registers = d.read_registers_for(thread).expect("registers");
        assert_eq!(registers.pc, return_address, "step-out stops in the caller");
    });
}

/// Issue #449: a stack trace cached for the current stop still retries a failed debug
/// info load when the companion appears, as an uncached trace does, rather than returning
/// the frames it named before the companion existed.
#[test]
fn cached_stack_trace_picks_up_a_late_companion_in_the_same_stop()
{
    harness::run(|t| {
        let original = fixture!("hello");
        let stripped = StrippedFixture::new(&original, Path::new(env!("CARGO_TARGET_TMPDIR")));
        t.remove_on_cleanup(stripped.directory.clone());
        let fixture = &stripped.fixture;
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let tag = t.tag();
        let mut d = launch_with_debug_options(fixture, tag.as_str(), scratch.options());
        let load_address = d
            .images()
            .expect("images")
            .into_iter()
            .find(|image| image.role == ferros_core::backend::ImageRole::MainExecutable)
            .expect("main executable")
            .load_address;
        let (file, _) = symbol(fixture.path(), "ferros_fixture_hello::main");
        let entry = ferros_macos::macho::file_mapping(fixture.path(), load_address.value())
            .expect("mapping")
            .runtime_address(file)
            .expect("runtime address of main");
        d.set_breakpoint(ferros_core::BreakpointLocation::Address(entry))
            .expect("break on main");
        d.resume().expect("resume");
        let thread = match d.wait(Some(Duration::from_secs(10))).expect("wait") {
            Some(StopEvent::Breakpoint { pc, thread }) if pc == entry => thread,
            other => panic!("expected a breakpoint stop at {entry}, got {other:?}"),
        };
        d.select_thread(thread).expect("select the stopped thread");

        let frames = d.stack_trace(4).expect("stack trace before installing DWARF");
        assert!(frames[0].location.is_none(), "{frames:#?}");

        std::os::unix::fs::symlink(original.dsym_path(), fixture.dsym_path()).expect("install matching companion");
        let frames = d.stack_trace(4).expect("stack trace after installing DWARF");
        let location = frames[0].location.as_ref().unwrap_or_else(|| panic!("{frames:#?}"));
        assert!(location.file.ends_with("hello.rs"), "{location:?}");
    });
}

#[test]
fn late_companion_repairs_the_same_session_lookup()
{
    harness::run(|t| {
        let stripped = stripped_frameless_stack();
        t.remove_on_cleanup(stripped.directory.clone());
        let fixture = &stripped.fixture;
        let original = fixture!("frameless_stack");
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());
        let tag = t.tag();
        let mut d = launch_with_debug_options(fixture, tag.as_str(), scratch.options());
        let (_, return_address, _) = stop_in_unwind_only_callee(&mut d, fixture);
        let line = original.marker_line("frameless_done");
        let location = BreakpointLocation::Line {
            file: "frameless_stack.rs".into(),
            line,
        };
        // Pending, since a library could still have the file (#1390); the reason is the
        // executable's missing debug information.
        let id = d.set_breakpoint(location.clone()).expect("no companion yet");
        let reason = d.breakpoint(id).expect("listed").pending.clone().expect("pending");
        let missing = format!("No debug information for {}: ", fixture.path().display());
        assert!(reason.starts_with(&missing), "{reason}");
        d.delete_breakpoint(id).expect("delete the pending breakpoint");
        let frames = d.stack_trace(2).expect("stack trace before installing DWARF");
        assert_eq!(frames.get(1).map(|frame| frame.pc), Some(return_address), "{frames:#?}");

        // Public SymbolCache loads already retry after a stamp change (#236).
        let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
        let descriptor = descriptor(fixture.path(), 0x2_0000_0000);
        expect_no_debug_info(cache.load_image(descriptor.clone()));
        std::os::unix::fs::symlink(original.dsym_path(), fixture.dsym_path()).expect("install matching companion");
        assert!(cache.load_image(descriptor).expect("public cache retries").has_debug_info());

        // Permissions are outside the load stamp. A session retry must read only the
        // companion, since reopening the executable for its unwind tables would fail.
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o000)).expect("make executable unreadable");
        assert!(fs::read(fixture.path()).is_err(), "executable is still readable");
        let id = d
            .set_breakpoint(location)
            .expect("retry the source lookup in the same session");
        let site = &d.breakpoint(id).expect("breakpoint").sites[0];
        assert_eq!(site.position.line, Some(line));
        let address = site.address;
        assert!(d.symbolicate(address).expect("symbolicate repaired lookup").is_some());
        let frames = d.stack_trace(2).expect("stack trace after installing DWARF");
        assert_eq!(frames.get(1).map(|frame| frame.pc), Some(return_address), "{frames:#?}");
    });
}

/// Keep the UUID, section names, and sizes valid for discovery, but make the
/// debug-info section unreadable when the engine extracts it.
fn corrupt_debug_info_offset(mut bytes: Vec<u8>) -> Vec<u8>
{
    let file = object::read::macho::MachOFile64::<object::Endianness>::parse(&*bytes).expect("parse dSYM");
    let section = file.section_by_name("__debug_info").expect("debug info");
    let offset = (&raw const section.macho_section().offset).addr() - bytes.as_ptr().addr();
    bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes
}

#[test]
fn failed_debug_retry_keeps_unwind_data_for_live_executable()
{
    harness::run(|t| {
        let stripped = stripped_frameless_stack();
        let fixture = &stripped.fixture;
        let original = fixture!("frameless_stack");
        let directory = fixture.dsym_path().join("Contents/Resources/DWARF");
        fs::create_dir_all(&directory).expect("create companion directory");
        let member = fs::read_dir(original.dsym_path().join("Contents/Resources/DWARF"))
            .expect("fixture companion")
            .next()
            .expect("DWARF member")
            .expect("directory entry")
            .path();
        let original_dwarf = fs::read(member).expect("read fixture companion");
        let companion = directory.join("symbols");
        fs::write(&companion, corrupt_debug_info_offset(original_dwarf.clone())).expect("install malformed companion");

        let scratch = Scratch::new();
        let tag = t.tag();
        let mut d = launch_with_debug_options(fixture, tag.as_str(), scratch.options());
        let (stop, return_address, thread) = stop_in_unwind_only_callee(&mut d, fixture);

        let error = d.symbolicate(stop).expect_err("malformed companion");
        assert!(
            matches!(error, DebuggerError::SymbolLoad { ref source, .. } if source.to_string().contains("failed to read .debug_info")),
            "{error}"
        );
        let frames = d.stack_trace(2).expect("stack trace with a malformed companion");
        assert_eq!(frames.get(1).map(|frame| frame.pc), Some(return_address), "{frames:#?}");

        let moved = stripped.directory.join("moved");
        fs::rename(fixture.path(), &moved).expect("remove executable from its original path");
        let frames = d.stack_trace(2).expect("stack trace after a failed executable reopen");
        assert_eq!(
            frames.get(1).map(|frame| frame.pc),
            Some(return_address),
            "failed reopen lost the caller: {frames:#?}"
        );

        // Restoring the executable changes its stamp again. Let that reopen finish before
        // changing the companion alone.
        fs::rename(&moved, fixture.path()).expect("restore executable");
        assert!(matches!(d.symbolicate(stop), Err(DebuggerError::SymbolLoad { .. })));

        // Permissions are outside the stamp. Only the companion changes, so recovery
        // must work even though reading the executable would now fail.
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o000)).expect("make executable unreadable");
        assert!(fs::read(fixture.path()).is_err(), "executable is still readable");
        let replacement = stripped.directory.join("replacement");
        fs::write(&replacement, original_dwarf).expect("write the valid companion");
        fs::rename(replacement, &companion).expect("replace the malformed companion");

        let line = original.marker_line("frameless_done");
        let id = d
            .set_breakpoint(BreakpointLocation::Line {
                file: "frameless_stack.rs".into(),
                line,
            })
            .expect("reload DWARF independently of the executable");
        let site = &d.breakpoint(id).expect("breakpoint").sites[0];
        assert_eq!(site.position.line, Some(line));
        let address = site.address;
        assert!(d.symbolicate(address).expect("symbolicate main").is_some());

        d.step_out().expect("step out");
        assert!(matches!(
            d.wait(Some(Duration::from_secs(10))).expect("wait"),
            Some(StopEvent::SingleStep { thread: stepped }) if stepped == thread
        ));
        assert_eq!(d.read_registers_for(thread).expect("registers").pc, return_address);
    });
}

#[test]
fn failed_public_loads_leave_symbol_cache_untouched()
{
    harness::run(|_| {
        let stripped = stripped_frameless_stack();
        let fixture = fixture!("frameless_stack");
        let scratch = Scratch::new();
        let stripped_load = Address::new(0x2_0000_0000);
        let full_load = stripped_load.value() + 0x4000;
        let stripped_mapping =
            ferros_macos::macho::file_mapping(stripped.fixture.path(), stripped_load.value()).expect("stripped mapping");
        let slice = ferros_macos::macho::SliceIdentity::new(
            object::macho::CPU_TYPE_ARM64.0,
            object::macho::CPU_SUBTYPE_ARM64_ALL.0,
            None,
        )
        .to_image_slice();
        let observed = [None, Some(&slice)].map(|slice| {
            let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(scratch.options()).into_shared());
            let full = cache.load_image(descriptor(fixture.path(), full_load)).expect("full DWARF");
            let line = fixture.marker_line("frameless_done");
            let address = full
                .line_addresses("frameless_stack.rs", line)
                .expect("main marker")
                .addresses[0];
            assert!(stripped_mapping.contains(address), "the mappings must overlap at the marker");
            assert!(stripped_mapping.contains(stripped_load));
            assert!(!full.contains(stripped_load));

            let descriptor = descriptor(stripped.fixture.path(), stripped_load.value());
            let result = match slice {
                Some(slice) => cache.load_image_slice(descriptor, slice),
                None => cache.load_image(descriptor),
            };
            expect_no_debug_info(result);

            // This address belongs only to the stripped image. It detects an insertion
            // regardless of which image overlapping-address lookup would find first.
            (
                cache.image_for_address(stripped_load).is_none(),
                cache.symbolicate(address).is_some_and(|result| result.image_id == full.id()),
            )
        });
        assert_eq!(observed, [(true, true); 2], "failed loads changed the cache");
    });
}

fn cached_dwarf_files(cache_dir: &Path) -> Vec<(PathBuf, u64)>
{
    fs::read_dir(cache_dir)
        .expect("read cache dir")
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dwarf"))
                .then(|| (path.clone(), fs::metadata(&path).expect("meta").len()))
        })
        .collect()
}

fn copy_with_fake_dsymutil(scratch: &Path, index: usize, fixture: &Fixture) -> (PathBuf, PathBuf)
{
    let executable = scratch.join(format!("program-{index}"));
    fs::copy(fixture.path(), &executable).expect("copy executable without companion");
    let tool = scratch.join(format!("copy-dsymutil-{index}"));
    let member = dwarf_member(fixture);
    fs::write(&tool, format!("#!/bin/sh\nexec /bin/cp '{}' \"$3\"\n", member.display())).expect("write fake dsymutil");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("make fake dsymutil executable");
    (executable, tool)
}

#[test]
fn cache_stays_under_its_limit()
{
    harness::run(|t| {
        let scratch = Scratch::new();
        t.remove_on_cleanup(scratch.0.clone());

        let (f0, f1, f2) = (fixture!("hello"), fixture!("nested_calls"), fixture!("values_packed"));
        let fixtures = [&f0, &f1, &f2];
        let prepared: Vec<_> = fixtures
            .iter()
            .enumerate()
            .map(|(index, fixture)| copy_with_fake_dsymutil(&scratch.0, index, fixture))
            .collect();

        let cache_dir = scratch.0.join("cache");
        fs::create_dir_all(&cache_dir).expect("create cache dir");

        // Plant a dead `.build-*` directory (left by a killed dsymutil) and a live held one.
        let dead_build = cache_dir.join(".build-999999-0");
        fs::create_dir_all(&dead_build).expect("create dead build dir");
        fs::write(dead_build.join("symbols.dwarf"), b"leftover").expect("write leftover");

        let live_build = cache_dir.join(".build-live-0");
        fs::create_dir_all(&live_build).expect("create live build dir");
        let live_guard = fs::File::open(&live_build).expect("open live build");
        live_guard.lock_shared().expect("hold live build");

        let load = |index: usize, dsymutil: Option<PathBuf>, max_cache_bytes: u64| {
            let options = DebugInfoOptions {
                cache_directory: cache_dir.clone(),
                dsymutil,
                tool_timeout: Duration::from_secs(10),
                max_cache_bytes,
            };
            let mut cache = SymbolCache::new(MachOFormat::with_debug_info_options(options).into_shared());
            cache
                .load_image(descriptor(&prepared[index].0, 0x2_0000_0000))
                .expect("load cache entry")
        };

        // Publish entries 0 and 1 with a generous limit; dead `.build-*` is swept, live stays.
        load(0, Some(prepared[0].1.clone()), u64::MAX);
        assert!(!dead_build.exists(), "dead .build-* directory should be swept");
        assert!(live_build.exists(), "live .build-* directory must never be swept");
        let entry0 = cached_dwarf_files(&cache_dir)[0].clone();

        load(1, Some(prepared[1].1.clone()), u64::MAX);
        let entry1 = cached_dwarf_files(&cache_dir)
            .into_iter()
            .find(|(path, _)| *path != entry0.0)
            .expect("second cache entry");

        // Age both entries so entry 0 is older than entry 1.
        let base = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::open(&entry0.0)
            .unwrap()
            .set_modified(base + Duration::from_secs(10))
            .unwrap();
        fs::File::open(&entry1.0)
            .unwrap()
            .set_modified(base + Duration::from_secs(20))
            .unwrap();

        // Hit entry 0 from cache (without dsymutil): this must touch its mtime so entry 1 becomes LRU.
        let hit = load(0, None, u64::MAX);
        assert_source_line(&hit, &prepared[0].0, fixtures[0]);

        // Publish entry 2 with a limit that fits entry 0 + entry 2, but not all three.
        let entry2_estimate = fs::metadata(dwarf_member(fixtures[2])).expect("member 2").len() + 16 * 1024;
        let cap = entry0.1 + entry2_estimate;
        assert!(cap < entry0.1 + entry1.1 + entry2_estimate, "cap must force eviction");
        load(2, Some(prepared[2].1.clone()), cap);

        let after = cached_dwarf_files(&cache_dir);
        let total_bytes: u64 = after.iter().map(|(_, len)| *len).sum();
        assert!(total_bytes <= cap, "cache size {total_bytes} exceeded limit {cap}: {after:?}");
        assert!(entry0.0.exists(), "recently hit entry 0 must be kept");
        assert!(!entry1.0.exists(), "least-recently-used entry 1 should be evicted");
        assert!(live_build.exists(), "live .build-* directory must still exist");

        // Entry 0 is still readable from cache without dsymutil.
        let reloaded = load(0, None, cap);
        assert_source_line(&reloaded, &prepared[0].0, fixtures[0]);
    });
}
