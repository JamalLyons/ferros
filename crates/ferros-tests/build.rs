//! Emits `FERROS_FIXTURE_BIN_<name>` paths for every fixture binary, builds the dynamic
//! library loaded by the `dyld_aliases` test, plus the standalone `rustc`-built fixtures
//! (`values_packed`, `inlined_calls`, `shared_lib`, `dlopen_lib`, `async_dylib`, and
//! `async_tokio_unstable`).
//!
//! The 46 Cargo-built fixture binaries live in the separate `ferros-fixtures` package at
//! `crates/ferros-tests/fixtures/`; this script points `FERROS_FIXTURE_BIN_<name>` at
//! `<profile_dir>/ferros-fixture-<name>` where Cargo uplifts them.
//!
//! It also selects the compiler that builds the value fixtures, the debuggees of the
//! formatter tests. Cargo builds every fixture with the pinned toolchain. With
//! `FERROS_FIXTURE_TOOLCHAIN` set to a rustup toolchain (`1.92`, `1.100.1`, `stable`), this
//! script also compiles each `fixtures/values_*.rs` Cargo binary with that toolchain's
//! `rustc`, using the flags Cargo uses for the fixtures, into `$OUT_DIR/fixture-toolchain/<key>`,
//! where the key hashes that compiler's `rustc -vV` and the fixture build's inputs
//! (`src/toolchain_dir.rs`). A repeated build reuses its directory; no other is removed, so
//! each test binary's embedded directory stays intact.
//! `Fixture::stable` (and so `fixture!`) returns those builds instead of Cargo's. The
//! debugger, the test binaries and the packed-DWARF fixture still build with the pinned
//! toolchain.
//!
//! For tests whose expected output depends on the debuggee's std, the script sets the
//! `FERROS_FIXTURE_RUSTC` environment variable to the release that built the value fixtures
//! and the cfg `fixture_rustc_at_least = "1.N"` for every release from 1.85 (the first with
//! edition 2024) up to that one. See "Debuggee toolchains" in `README.md`.

#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists and panic messages here are a few dozen bytes on a build script's stack"
)]

#[path = "src/toolchain_dir.rs"]
mod toolchain_dir;

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;
use std::{env, fs};

/// Native objects linked into value fixtures when `FERROS_FIXTURE_TOOLCHAIN` compiles them
/// outside Cargo. (The pinned-toolchain Cargo builds link all 7 objects in
/// `crates/ferros-tests/fixtures/build.rs`.)
static VALUE_FIXTURE_SOURCES: [(&str, &[&str], &str); 2] = [
    ("fixtures/asm/values_misc.s", &[], "values_misc"),
    ("fixtures/c/values_registers.c", &["-g", "-O2"], "values_basic"),
];

const FIXTURES_MANIFEST: &str = "fixtures/Cargo.toml";
const ALIAS_LIBRARY_SOURCE: &str = "fixtures/c/alias_library.c";
const PACKED_SOURCE: &str = "fixtures/values_packed.rs";
const PACKED_FLAGS: &[&str] = &[
    "--crate-name",
    "probe",
    "--edition",
    "2024",
    "-g",
    "-Ccodegen-units=4",
    "-Csplit-debuginfo=packed",
];

/// The rustup toolchain that builds the value fixtures instead of the pinned one.
const TOOLCHAIN_VAR: &str = "FERROS_FIXTURE_TOOLCHAIN";

/// Fixtures whose source file name starts with this are built by [`TOOLCHAIN_VAR`].
const VALUE_FIXTURE_PREFIX: &str = "values_";

const INLINED_SOURCE: &str = "fixtures/inlined_calls.rs";
/// `inlined_calls` is built at `opt-level = 1` (#586), which Cargo cannot set for one binary
/// of a package: its calls are inlined the way an optimized dev profile inlines them.
const INLINED_FLAGS: &[&str] = &[
    "--crate-name",
    "inlined_calls",
    "--edition",
    "2024",
    "-g",
    "-Copt-level=1",
    "-Csplit-debuginfo=packed",
];

const SHARED_LIB_LIBRARY_SOURCE: &str = "fixtures/shared_lib/lib.rs";
const SHARED_LIB_MAIN_SOURCE: &str = "fixtures/shared_lib/main.rs";
/// Fixtures whose program `dlopen`s their Rust library: see [`build_dlopen_fixture`].
const DLOPEN_FIXTURES: &[&str] = &["dlopen_lib", "async_dylib"];
const TOKIO_UNSTABLE_MAIN_SOURCE: &str = "fixtures/async_tokio_unstable/main.rs";
/// The Tokio features the `async_tokio_unstable` fixture compiles, as in `fixtures/Cargo.toml`.
const TOKIO_FEATURES: &[&str] = &["rt", "rt-multi-thread", "sync"];
/// Flags for both halves of the `shared_lib` fixture: unoptimized, DWARF in a dSYM next to
/// each file, so the session finds the library's debug info as it finds the program's.
const SHARED_LIB_FLAGS: &[&str] = &["--edition", "2024", "-g", "-Copt-level=0", "-Csplit-debuginfo=packed"];

/// Value-named fixtures that always use the pinned toolchain. The packed-DWARF fixture
/// tests one rustc's compilation-unit layout (#415), not the formatters.
const PINNED_FIXTURES: &[&str] = &["values_packed"];

/// Extra linker arguments the alternate value-fixture build passes (none today).
const FIXTURE_LINK_ARGS: &[(&str, &str)] = &[];

/// The `dispatch2` items the value fixtures use. Cargo's `dispatch2` is compiled by the
/// pinned toolchain, and another `rustc` cannot link its rlib, so the alternate build
/// compiles this stand-in with the same `extern` declaration instead. Edition 2021 keeps
/// the `unsafe` keyword out of the source.
const DISPATCH_STAND_IN: &str = "#![no_std]
use core::ffi::c_void;
use core::ptr::NonNull;
extern \"C\" {
    pub fn dispatch_get_specific(key: NonNull<c_void>) -> *mut c_void;
}
";

/// The fixtures use edition 2024, which Rust 1.85 introduced.
const FIRST_EDITION_2024_MINOR: u32 = 85;

/// Arguments Cargo passes for a fixture binary in the dev profile of `ferros-fixtures`
/// (`[profile.dev.package.ferros-fixtures]` in the workspace `Cargo.toml`).
const FIXTURE_RUSTC_ARGS: &[&str] = &[
    "--edition=2024",
    "--crate-type=bin",
    "-Copt-level=0",
    "-Cdebuginfo=2",
    "-Csplit-debuginfo=packed",
    // Cargo's dev profile also compiles incrementally (see `build_value_fixtures`), which
    // splits a crate into many codegen units. Keep the same flags so both builds produce
    // the same shape of debug info.
    "-Cembed-bitcode=no",
    // Lints differ between releases; a new warning must not fail an old build.
    "--cap-lints=warn",
];

fn main()
{
    println!("cargo::rerun-if-changed={FIXTURES_MANIFEST}");
    for (source, _, _) in &VALUE_FIXTURE_SOURCES {
        println!("cargo::rerun-if-changed={source}");
    }
    println!("cargo::rerun-if-changed={ALIAS_LIBRARY_SOURCE}");
    println!("cargo::rerun-if-changed={PACKED_SOURCE}");
    println!("cargo::rerun-if-changed={INLINED_SOURCE}");
    println!("cargo::rerun-if-changed={SHARED_LIB_LIBRARY_SOURCE}");
    println!("cargo::rerun-if-changed={SHARED_LIB_MAIN_SOURCE}");
    for name in DLOPEN_FIXTURES {
        println!("cargo::rerun-if-changed=fixtures/{name}/lib.rs");
        println!("cargo::rerun-if-changed=fixtures/{name}/main.rs");
    }
    println!("cargo::rerun-if-changed={TOKIO_UNSTABLE_MAIN_SOURCE}");
    println!("cargo::rerun-if-env-changed={TOOLCHAIN_VAR}");
    println!("cargo::rustc-check-cfg=cfg(fixture_rustc_at_least, values(any()))");

    let pinned = Release::of(Path::new(&env::var_os("RUSTC").expect("RUSTC is set by cargo")));
    let toolchain = env::var(TOOLCHAIN_VAR).ok().filter(|toolchain| !toolchain.is_empty());
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));

    emit_cargo_fixture_paths(&out_dir);

    if os == "macos" {
        build_rustc_fixture(&out_dir, "values_packed", PACKED_SOURCE, PACKED_FLAGS);
        build_rustc_fixture(&out_dir, "inlined_calls", INLINED_SOURCE, INLINED_FLAGS);
        build_shared_lib_fixture(&out_dir);
        for name in DLOPEN_FIXTURES {
            build_dlopen_fixture(&out_dir, name);
        }
        build_tokio_unstable_fixture(&out_dir);
    }
    if os != "macos" || arch != "aarch64" {
        if toolchain.is_some() {
            println!("cargo::warning={TOOLCHAIN_VAR} is ignored: fixtures are built only on arm64 macOS");
        }
        pinned.emit_debuggee();
        return;
    }

    let library = out_dir.join("libferros_alias_fixture.dylib");
    if !is_up_to_date(&[&library], &[Path::new(ALIAS_LIBRARY_SOURCE), Path::new("build.rs")]) {
        let status = Command::new("cc")
            .args(["-arch", "arm64", "-dynamiclib"])
            .arg(ALIAS_LIBRARY_SOURCE)
            .arg("-o")
            .arg(&library)
            .status()
            .expect("run cc to build the dyld alias library");
        assert!(status.success(), "cc failed to build {ALIAS_LIBRARY_SOURCE}: {status}");
    }

    let Some(toolchain) = toolchain else {
        pinned.emit_debuggee();
        return;
    };

    let mut objects = Vec::new();
    for &(source, flags, fixture) in &VALUE_FIXTURE_SOURCES {
        let stem = Path::new(source).file_stem().expect("source has a file name");
        let object = out_dir.join(stem).with_extension("o");
        if !is_up_to_date(&[&object], &[Path::new(source), Path::new("build.rs")]) {
            let status = Command::new("cc")
                .args(["-arch", "arm64", "-c"])
                .args(flags)
                .arg(source)
                .arg("-o")
                .arg(&object)
                .status()
                .unwrap_or_else(|err| panic!("run cc to build {source}: {err}"));
            assert!(status.success(), "cc failed to build {source}: {status}");
        }
        objects.push((fixture, object));
    }

    let rustc = toolchain_rustc(&toolchain);
    // `rustup update` replaces the compiler of a channel such as `stable`.
    println!("cargo::rerun-if-changed={}", rustc.display());
    let debuggee = Release::of(&rustc);
    let fixtures = ValueFixtures::find();
    let toolchain_dir =
        toolchain_dir::keyed_directory(&out_dir.join("fixture-toolchain"), &fixtures.build_key(&debuggee, &objects));
    let reused = build_value_fixtures(&toolchain, &rustc, &debuggee, &fixtures, &toolchain_dir, &objects);
    let action = if reused { "reused from cache" } else { "built" };
    println!(
        "cargo::warning=value fixtures {action} with rustc {} ({TOOLCHAIN_VAR}={toolchain})",
        debuggee.text
    );
    println!("cargo::rustc-env=FERROS_FIXTURE_TOOLCHAIN_DIR={}", toolchain_dir.display());
    debuggee.emit_debuggee();
}

/// Resolves Cargo's profile directory (`<target_dir>/[<triple>/]<profile>`) from `OUT_DIR`
/// (`<profile_dir>/build/ferros-tests-<hash>/out`) and emits `FERROS_FIXTURE_BIN_<name>` for
/// every `ferros-fixture-<name>` binary declared in `fixtures/Cargo.toml`.
fn emit_cargo_fixture_paths(out_dir: &Path)
{
    let profile_dir = out_dir
        .ancestors()
        .find(|dir| dir.file_name() == Some(OsStr::new("build")))
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("OUT_DIR {} has no `build` ancestor", out_dir.display()));

    let manifest = fs::read_to_string(FIXTURES_MANIFEST).unwrap_or_else(|err| panic!("read {FIXTURES_MANIFEST}: {err}"));
    let mut in_bin = false;
    let mut count = 0usize;
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line == "[[bin]]" {
            in_bin = true;
            continue;
        }
        if line.starts_with('[') {
            in_bin = false;
            continue;
        }
        if in_bin
            && let Some(rest) = line.strip_prefix("name = \"ferros-fixture-")
            && let Some(short) = rest.strip_suffix('"')
        {
            let bin = profile_dir.join(format!("ferros-fixture-{short}"));
            println!("cargo::rustc-env=FERROS_FIXTURE_BIN_{short}={}", bin.display());
            count += 1;
        }
    }
    assert!(count > 0, "no ferros-fixture-* [[bin]] targets found in {FIXTURES_MANIFEST}");
}

/// Writes `contents` to `path` only when the file is missing or its contents differ,
/// keeping its modification time intact so dependent crates do not recompile needlessly.
fn write_if_changed(path: &Path, contents: &[u8])
{
    if fs::read(path).ok().as_deref() == Some(contents) {
        return;
    }
    fs::write(path, contents).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
}

/// Returns `true` when every path in `outputs` exists and is at least as new as every
/// path in `inputs`. Any missing file or unreadable timestamp returns `false`.
fn is_up_to_date(outputs: &[&Path], inputs: &[&Path]) -> bool
{
    let Some(oldest_output) = outputs
        .iter()
        .map(|path| fs::metadata(path).and_then(|meta| meta.modified()).ok())
        .try_fold(None, |oldest: Option<SystemTime>, mtime| {
            let mtime = mtime?;
            Some(Some(oldest.map_or(mtime, |prev| prev.min(mtime))))
        })
        .flatten()
    else {
        return false;
    };
    inputs.iter().all(|path| {
        fs::metadata(path)
            .and_then(|meta| meta.modified())
            .is_ok_and(|mtime| oldest_output >= mtime)
    })
}

/// Path of the DWARF file `rustc -Csplit-debuginfo=packed` writes inside the `.dSYM`
/// bundle next to `binary`. Checking this file rather than the `.dSYM` directory itself
/// reflects rebuilds, because `dsymutil` updates the DWARF file in place without changing
/// the outer bundle directory's mtime.
fn dsym_dwarf_path(binary: &Path) -> PathBuf
{
    let name = binary.file_name().expect("binary has a file name");
    let mut bundle = binary.as_os_str().to_os_string();
    bundle.push(".dSYM");
    PathBuf::from(bundle).join("Contents/Resources/DWARF").join(name)
}

/// Build fixture `name` from `source` with the pinned `rustc` and `flags`, outside Cargo,
/// and point `FERROS_FIXTURE_BIN_<name>` at it.
///
/// `values_packed` uses the standalone rustc layout from #415: Cargo's incremental build
/// partitions the source differently and did not reproduce the CU overlap.
fn build_rustc_fixture(out_dir: &Path, name: &str, source: &str, flags: &[&str])
{
    let binary = out_dir.join(format!("ferros-fixture-{name}"));
    let dsym = dsym_dwarf_path(&binary);
    let outputs: Vec<&Path> = if flags.contains(&"-Csplit-debuginfo=packed") {
        vec![&binary, &dsym]
    } else {
        vec![&binary]
    };
    if !is_up_to_date(&outputs, &[Path::new(source), Path::new("build.rs")]) {
        let status = Command::new(env::var_os("RUSTC").expect("RUSTC is set by cargo"))
            .arg("--target")
            .arg(env::var_os("TARGET").expect("TARGET is set by cargo"))
            .args(flags)
            .arg(source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {source}: {err}"));
        assert!(status.success(), "rustc failed to build {source}: {status}");
    }
    println!("cargo::rustc-env=FERROS_FIXTURE_BIN_{name}={}", binary.display());
}

/// Build the `shared_lib` fixture (#598): `fixtures/shared_lib/lib.rs` as the `cdylib`
/// `libshared_lib.dylib`, and `fixtures/shared_lib/main.rs` linked against it, both with
/// the pinned `rustc`. The library lives in its own directory of `OUT_DIR`, which the
/// program names as its run path; the program is staged like any fixture, the library is
/// loaded where it was built. Each gets its dSYM next to it.
fn build_shared_lib_fixture(out_dir: &Path)
{
    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let target = env::var_os("TARGET").expect("TARGET is set by cargo");
    let library_dir = out_dir.join("shared_lib");
    fs::create_dir_all(&library_dir).unwrap_or_else(|err| panic!("create {}: {err}", library_dir.display()));
    let library = library_dir.join("libshared_lib.dylib");
    let library_dsym = dsym_dwarf_path(&library);
    if !is_up_to_date(
        &[&library, &library_dsym],
        &[Path::new(SHARED_LIB_LIBRARY_SOURCE), Path::new("build.rs")],
    ) {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "cdylib", "--crate-name", "shared_lib"])
            .args(SHARED_LIB_FLAGS)
            .arg("-Clink-arg=-Wl,-install_name,@rpath/libshared_lib.dylib")
            .arg(SHARED_LIB_LIBRARY_SOURCE)
            .arg("-o")
            .arg(&library)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {SHARED_LIB_LIBRARY_SOURCE}: {err}"));
        assert!(
            status.success(),
            "rustc failed to build {SHARED_LIB_LIBRARY_SOURCE}: {status}"
        );
    }

    let binary = out_dir.join("ferros-fixture-shared_lib");
    let binary_dsym = dsym_dwarf_path(&binary);
    if !is_up_to_date(
        &[&binary, &binary_dsym],
        &[Path::new(SHARED_LIB_MAIN_SOURCE), &library, Path::new("build.rs")],
    ) {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "bin", "--crate-name", "shared_lib_main"])
            .args(SHARED_LIB_FLAGS)
            .arg("-L")
            .arg(&library_dir)
            .args(["-l", "dylib=shared_lib"])
            .arg(format!("-Clink-arg=-Wl,-rpath,{}", library_dir.display()))
            .arg(SHARED_LIB_MAIN_SOURCE)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {SHARED_LIB_MAIN_SOURCE}: {err}"));
        assert!(status.success(), "rustc failed to build {SHARED_LIB_MAIN_SOURCE}: {status}");
    }
    println!("cargo::rustc-env=FERROS_FIXTURE_BIN_shared_lib={}", binary.display());
}

/// Build a fixture whose program loads a Rust `cdylib` at runtime with `dlopen`:
/// `fixtures/<name>/lib.rs` as `lib<name>.dylib`, and `fixtures/<name>/main.rs` (not linked
/// against it), which loads it from `FERROS_DLOPEN_LIB_PATH`. `dlopen_lib` (#599) calls a
/// function of the library; `async_dylib` (#1099) awaits a future it defines.
fn build_dlopen_fixture(out_dir: &Path, name: &str)
{
    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let target = env::var_os("TARGET").expect("TARGET is set by cargo");
    let library_source = format!("fixtures/{name}/lib.rs");
    let main_source = format!("fixtures/{name}/main.rs");
    let library_dir = out_dir.join(name);
    fs::create_dir_all(&library_dir).unwrap_or_else(|err| panic!("create {}: {err}", library_dir.display()));
    let library = library_dir.join(format!("lib{name}.dylib"));
    let library_dsym = dsym_dwarf_path(&library);
    if !is_up_to_date(
        &[&library, &library_dsym],
        &[Path::new(&library_source), Path::new("build.rs")],
    ) {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "cdylib", "--crate-name", name])
            .args(SHARED_LIB_FLAGS)
            .arg(&library_source)
            .arg("-o")
            .arg(&library)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {library_source}: {err}"));
        assert!(status.success(), "rustc failed to build {library_source}: {status}");
    }

    let binary = out_dir.join(format!("ferros-fixture-{name}"));
    let binary_dsym = dsym_dwarf_path(&binary);
    if !is_up_to_date(&[&binary, &binary_dsym], &[Path::new(&main_source), Path::new("build.rs")]) {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "bin", "--crate-name", &format!("{name}_main")])
            .args(SHARED_LIB_FLAGS)
            .env("FERROS_DLOPEN_LIB_PATH", &library)
            .arg(&main_source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {main_source}: {err}"));
        assert!(status.success(), "rustc failed to build {main_source}: {status}");
    }
    println!("cargo::rustc-env=FERROS_FIXTURE_BIN_{name}={}", binary.display());
}

/// Build the `async_tokio_unstable` fixture (#1079): Tokio and its one dependency,
/// `pin-project-lite`, compiled from Cargo's registry sources with `--cfg tokio_unstable`
/// (which Cargo cannot set for one binary of a package), at the versions in the workspace's
/// `Cargo.lock`, then `fixtures/async_tokio_unstable/main.rs` linked against them. The
/// program gets a dSYM next to it, holding Tokio's DWARF too.
fn build_tokio_unstable_fixture(out_dir: &Path)
{
    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let target = env::var_os("TARGET").expect("TARGET is set by cargo");
    let lock = Path::new("../../Cargo.lock");
    println!("cargo::rerun-if-changed={}", lock.display());
    let lock_text = fs::read_to_string(lock).unwrap_or_else(|err| panic!("read {}: {err}", lock.display()));
    let pin_project = registry_source(&lock_text, "pin-project-lite");
    let tokio = registry_source(&lock_text, "tokio");
    let dir = out_dir.join("tokio_unstable");
    fs::create_dir_all(&dir).unwrap_or_else(|err| panic!("create {}: {err}", dir.display()));
    let compile = |crate_name: &str, edition: &str, source: &Path, extra: &[String], output: &Path| {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "lib", "--crate-name", crate_name, "--edition", edition])
            .args(["-g", "-Copt-level=0", "--cap-lints", "allow"])
            .args(extra)
            .arg(source)
            .arg("-o")
            .arg(output)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {crate_name}: {err}"));
        assert!(status.success(), "rustc failed to build {crate_name}: {status}");
    };
    let pin_project_rlib = dir.join("libpin_project_lite.rlib");
    if !is_up_to_date(&[&pin_project_rlib], &[lock, Path::new("build.rs")]) {
        compile(
            "pin_project_lite",
            "2018",
            &pin_project.join("src/lib.rs"),
            &[],
            &pin_project_rlib,
        );
    }
    let tokio_rlib = dir.join("libtokio.rlib");
    if !is_up_to_date(&[&tokio_rlib], &[lock, &pin_project_rlib, Path::new("build.rs")]) {
        let mut extra = vec!["--cfg".to_owned(), "tokio_unstable".to_owned()];
        for feature in TOKIO_FEATURES {
            extra.extend(["--cfg".to_owned(), format!("feature=\"{feature}\"")]);
        }
        extra.extend([
            "--extern".to_owned(),
            format!("pin_project_lite={}", pin_project_rlib.display()),
        ]);
        compile("tokio", "2021", &tokio.join("src/lib.rs"), &extra, &tokio_rlib);
    }

    let binary = out_dir.join("ferros-fixture-async_tokio_unstable");
    let binary_dsym = dsym_dwarf_path(&binary);
    if !is_up_to_date(
        &[&binary, &binary_dsym],
        &[Path::new(TOKIO_UNSTABLE_MAIN_SOURCE), &tokio_rlib, Path::new("build.rs")],
    ) {
        let status = Command::new(&rustc)
            .arg("--target")
            .arg(&target)
            .args(["--crate-type", "bin", "--crate-name", "async_tokio_unstable"])
            .args(SHARED_LIB_FLAGS)
            .arg("--extern")
            .arg(format!("tokio={}", tokio_rlib.display()))
            .arg("-L")
            .arg(format!("dependency={}", dir.display()))
            .arg(TOKIO_UNSTABLE_MAIN_SOURCE)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {TOKIO_UNSTABLE_MAIN_SOURCE}: {err}"));
        assert!(
            status.success(),
            "rustc failed to build {TOKIO_UNSTABLE_MAIN_SOURCE}: {status}"
        );
    }
    println!(
        "cargo::rustc-env=FERROS_FIXTURE_BIN_async_tokio_unstable={}",
        binary.display()
    );
}

/// The source directory Cargo unpacked for the registry package `name` at the version
/// `lock` (a `Cargo.lock`) pins: `$CARGO_HOME/registry/src/<index>/<name>-<version>`.
fn registry_source(lock: &str, name: &str) -> PathBuf
{
    let header = format!("name = \"{name}\"");
    let version = lock
        .split("[[package]]")
        .find(|package| package.lines().any(|line| line.trim() == header))
        .and_then(|package| {
            package
                .lines()
                .find_map(|line| line.trim().strip_prefix("version = \""))
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .unwrap_or_else(|| panic!("Cargo.lock pins no version of {name}"));
    let cargo_home = env::var_os("CARGO_HOME").map_or_else(
        || PathBuf::from(env::var_os("HOME").expect("HOME is set")).join(".cargo"),
        PathBuf::from,
    );
    let registries = cargo_home.join("registry/src");
    let package = format!("{name}-{version}");
    fs::read_dir(&registries)
        .unwrap_or_else(|err| panic!("read {}: {err}", registries.display()))
        .filter_map(Result::ok)
        .map(|index| index.path().join(&package))
        .find(|source| source.join("src/lib.rs").is_file())
        .unwrap_or_else(|| panic!("no source of {package} under {}", registries.display()))
}

/// A `rustc` release, as `rustc -vV` reports it.
struct Release
{
    /// For example `1.92.0`.
    text: String,
    minor: u32,
    /// The whole `rustc -vV` output: release, commit hash, host and LLVM version.
    verbose: Vec<u8>,
}

impl Release
{
    fn of(rustc: &Path) -> Self
    {
        let output = Command::new(rustc)
            .arg("-vV")
            .stderr(Stdio::inherit())
            .output()
            .unwrap_or_else(|err| panic!("run {} -vV: {err}", rustc.display()));
        assert!(output.status.success(), "{} -vV failed: {}", rustc.display(), output.status);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let text = stdout
            .lines()
            .find_map(|line| line.strip_prefix("release: "))
            .unwrap_or_else(|| panic!("no release line in {} -vV:\n{stdout}", rustc.display()))
            .trim()
            .to_owned();
        let mut parts = text.split(['.', '-']);
        let minor = match (parts.next(), parts.next().and_then(|minor| minor.parse().ok())) {
            (Some("1"), Some(minor)) if minor >= FIRST_EDITION_2024_MINOR => minor,
            _ => panic!("rustc {text} cannot build the edition 2024 fixtures (1.85 or newer needed)"),
        };
        Self {
            text,
            minor,
            verbose: output.stdout,
        }
    }

    /// Tells the crate which release built the value fixtures.
    fn emit_debuggee(&self)
    {
        println!("cargo::rustc-env=FERROS_FIXTURE_RUSTC={}", self.text);
        for minor in FIRST_EDITION_2024_MINOR..=self.minor {
            println!("cargo::rustc-cfg=fixture_rustc_at_least=\"1.{minor}\"");
        }
    }
}

/// The value fixtures the alternate `rustc` builds, and where Cargo would compile them from.
struct ValueFixtures
{
    workspace: PathBuf,
    /// This crate, relative to `workspace`.
    package: PathBuf,
    /// Sorted fixture names (`values_basic`, ...).
    names: Vec<String>,
}

impl ValueFixtures
{
    fn find() -> Self
    {
        let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
        // Cargo compiles workspace members from the workspace root with a root-relative source
        // path, which then names the compilation unit in the DWARF. Do the same.
        let workspace = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("crate is two levels below the workspace root")
            .to_path_buf();
        let package = manifest_dir
            .strip_prefix(&workspace)
            .expect("crate is inside the workspace")
            .to_path_buf();
        // A new or edited value fixture reruns this script.
        println!("cargo::rerun-if-changed=fixtures");
        let mut names: Vec<String> = fs::read_dir(manifest_dir.join("fixtures"))
            .expect("list the fixtures directory")
            .map(|entry| entry.expect("read a fixtures entry").path())
            .filter(|path| path.extension() == Some(OsStr::new("rs")))
            .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
            .filter(|name| name.starts_with(VALUE_FIXTURE_PREFIX) && !PINNED_FIXTURES.contains(&name.as_str()))
            .collect();
        names.sort_unstable();
        assert!(!names.is_empty(), "no fixtures/{VALUE_FIXTURE_PREFIX}*.rs to build");
        Self {
            workspace,
            package,
            names,
        }
    }

    fn source(&self, name: &str) -> PathBuf
    {
        self.package.join("fixtures").join(format!("{name}.rs"))
    }

    /// Hashes everything the build reads: the compiler identity, the flags, the stand-in,
    /// each fixture's source and the objects linked into it.
    fn build_key(&self, release: &Release, objects: &[(&str, PathBuf)]) -> String
    {
        let read = |path: &Path| fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        let mut parts: Vec<Vec<u8>> = vec![
            release.verbose.clone(),
            self.workspace.as_os_str().as_encoded_bytes().to_vec(),
            FIXTURE_RUSTC_ARGS.join("\n").into_bytes(),
            DISPATCH_STAND_IN.as_bytes().to_vec(),
        ];
        for (fixture, arg) in FIXTURE_LINK_ARGS {
            parts.push(format!("{fixture}={arg}").into_bytes());
        }
        for name in &self.names {
            parts.push(name.clone().into_bytes());
            parts.push(read(&self.workspace.join(self.source(name))));
        }
        for (fixture, object) in objects {
            parts.push(fixture.as_bytes().to_vec());
            parts.push(read(object));
        }
        toolchain_dir::build_key(parts.iter().map(Vec::as_slice))
    }
}

/// Compiles every value fixture with the alternate `rustc` into `directory`, in parallel.
/// Returns `true` when the keyed directory already held a `.complete` stamp and every
/// expected fixture binary, so no compilation was needed.
fn build_value_fixtures(
    toolchain: &str,
    rustc: &Path,
    release: &Release,
    fixtures: &ValueFixtures,
    directory: &Path,
    objects: &[(&str, PathBuf)],
) -> bool
{
    let stamp = directory.join(".complete");
    if stamp.is_file()
        && fixtures
            .names
            .iter()
            .all(|name| directory.join(format!("ferros-fixture-{name}")).is_file())
    {
        return true;
    }
    if let Err(err) = fs::remove_file(&stamp)
        && err.kind() != ErrorKind::NotFound
    {
        panic!("remove stale {}: {err}", stamp.display());
    }

    let dispatch = build_dispatch_stand_in(rustc, directory);

    let builds: Vec<_> = fixtures
        .names
        .iter()
        .map(|name| {
            let source = fixtures.source(name);
            let mut command = Command::new(rustc);
            command
                .current_dir(&fixtures.workspace)
                .arg(format!("--crate-name=ferros_fixture_{name}"))
                .args(FIXTURE_RUSTC_ARGS)
                .arg(format!(
                    "-Cincremental={}",
                    directory.join("incremental").join(name).display()
                ))
                .arg("--extern")
                .arg(format!("dispatch2={}", dispatch.display()))
                .arg(&source)
                .arg("-o")
                .arg(directory.join(format!("ferros-fixture-{name}")));
            for (fixture, object) in objects {
                if fixture == name {
                    command.arg(format!("-Clink-arg={}", object.display()));
                }
            }
            for (fixture, arg) in FIXTURE_LINK_ARGS {
                if fixture == name {
                    command.arg(format!("-Clink-arg={arg}"));
                }
            }
            let child = command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap_or_else(|err| panic!("run {} for {}: {err}", rustc.display(), source.display()));
            (source, child)
        })
        .collect();
    for (source, child) in builds {
        let output = child
            .wait_with_output()
            .unwrap_or_else(|err| panic!("wait for rustc building {}: {err}", source.display()));
        assert!(
            output.status.success(),
            "rustc {} ({TOOLCHAIN_VAR}={toolchain}) failed to build {}: {}\n{}",
            release.text,
            source.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(&stamp, "").unwrap_or_else(|err| panic!("write {}: {err}", stamp.display()));
    false
}

/// Compiles [`DISPATCH_STAND_IN`] with `rustc` into `directory` and returns the rlib.
fn build_dispatch_stand_in(rustc: &Path, directory: &Path) -> PathBuf
{
    let source = directory.join("dispatch2.rs");
    let rlib = directory.join("libdispatch2.rlib");
    write_if_changed(&source, DISPATCH_STAND_IN.as_bytes());
    let output = Command::new(rustc)
        .args([
            "--edition=2021",
            "--crate-type=rlib",
            "--crate-name=dispatch2",
            "--cap-lints=warn",
        ])
        .arg(&source)
        .arg("-o")
        .arg(&rlib)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("run {} for the dispatch2 stand-in: {err}", rustc.display()));
    assert!(
        output.status.success(),
        "{} failed to build the dispatch2 stand-in: {}\n{}",
        rustc.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    rlib
}

/// The `rustc` of an installed rustup toolchain.
fn toolchain_rustc(toolchain: &str) -> PathBuf
{
    let output = Command::new("rustup")
        .args(["which", "--toolchain", toolchain, "rustc"])
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("{TOOLCHAIN_VAR}={toolchain} needs rustup: {err}"));
    assert!(
        output.status.success(),
        "{TOOLCHAIN_VAR}={toolchain}: toolchain not installed (`rustup toolchain install {toolchain} --profile \
         minimal`):\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
}
