//! Emits `FERROS_FIXTURE_BIN_<name>` paths for every fixture binary, builds the dynamic
//! library loaded by the `dyld_aliases` test, plus the standalone `rustc`-built fixtures
//! (`values_packed`, `inlined_calls`, `shared_lib`, `dlopen_lib`, `async_dylib`, and
//! `async_tokio_unstable`), the fixtures of an old Tokio (`fixtures/old_tokio/`), and the
//! first generated program (`src/generated/`).
//!
//! The 46 Cargo-built fixture binaries live in the separate `ferros-fixtures` package at
//! `crates/ferros-tests/fixtures/`; this script points `FERROS_FIXTURE_BIN_<name>` at
//! `<profile_dir>/ferros-fixture-<name>` where Cargo uplifts them.
//!
//! Cargo builds every fixture with the pinned toolchain. `just test-values` builds the value
//! fixtures with another one outside Cargo (`scripts/value-fixtures.sh`), and tests find that
//! build at run time (`src/toolchain_dir.rs`): nothing about it may enter this script, or
//! switching toolchains would recompile every test binary (#1308).

#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists and panic messages here are a few dozen bytes on a build script's stack"
)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;
use std::{env, fs};

/// The generator of the program `tests/native/generated_programs.rs` checks.
#[path = "src/generated/program.rs"]
#[allow(dead_code, reason = "the library uses the rest")]
mod program;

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
/// The fixtures built with an old Tokio (#1408): the program's short name, and the directory
/// of the workspace, with its own lockfile, that builds it. `old_tokio`'s manifest is beside
/// the source, so its debug info names the source without a `..`, which line breakpoints by
/// path need.
const OLD_TOKIO_FIXTURES: &[(&str, &str)] = &[
    ("old_tokio", "fixtures/old_tokio"),
    ("old_tokio_1_22", "fixtures/old_tokio/v1_22"),
];
const OLD_TOKIO_SOURCE: &str = "fixtures/old_tokio/main.rs";
const TOOLCHAIN_FILE: &str = "../../rust-toolchain.toml";
/// Flags for both halves of the `shared_lib` fixture: unoptimized, DWARF in a dSYM next to
/// each file, so the session finds the library's debug info as it finds the program's.
const SHARED_LIB_FLAGS: &[&str] = &["--edition", "2024", "-g", "-Copt-level=0", "-Csplit-debuginfo=packed"];

fn main()
{
    println!("cargo::rerun-if-changed={FIXTURES_MANIFEST}");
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
    println!("cargo::rerun-if-changed=src/generated/program.rs");
    println!("cargo::rerun-if-changed={OLD_TOKIO_SOURCE}");
    for (_, directory) in OLD_TOKIO_FIXTURES {
        println!("cargo::rerun-if-changed={directory}/Cargo.toml");
        println!("cargo::rerun-if-changed={directory}/Cargo.lock");
    }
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
        build_old_tokio_fixtures(&out_dir);
        build_generated_program(&out_dir);
    }
    if os != "macos" || arch != "aarch64" {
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
}

/// Cargo's profile directory (`<target_dir>/[<triple>/]<profile>`), from `OUT_DIR`
/// (`<profile_dir>/build/ferros-tests-<hash>/out`).
fn profile_dir(out_dir: &Path) -> &Path
{
    out_dir
        .ancestors()
        .find(|dir| dir.file_name() == Some(OsStr::new("build")))
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("OUT_DIR {} has no `build` ancestor", out_dir.display()))
}

/// Emits `FERROS_FIXTURE_BIN_<name>` for
/// every `ferros-fixture-<name>` binary declared in `fixtures/Cargo.toml`.
fn emit_cargo_fixture_paths(out_dir: &Path)
{
    let profile_dir = profile_dir(out_dir);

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

/// Build the fixtures of an old Tokio (#1408), each with `cargo build --locked` in its own
/// workspace, since the workspace's lockfile cannot hold a second 1.x of Tokio.
///
/// Both build into one directory in the profile directory, not into `OUT_DIR`, of which each
/// feature set of this package has its own. Each program and its dSYM are then put in the
/// profile directory itself, as Cargo puts those of `ferros-fixtures`, so `fixture!`,
/// `just oracle` and `just dwarfdump` find them there. A stamp records the worktree that built
/// one, so a `target/` copied from another worktree is built again.
fn build_old_tokio_fixtures(out_dir: &Path)
{
    let cargo = env::var_os("CARGO").expect("CARGO is set by cargo");
    let target = env::var_os("TARGET").expect("TARGET is set by cargo");
    let package = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
    let profile_dir = profile_dir(out_dir);
    let target_dir = profile_dir.join("old-tokio-fixtures");
    for (name, directory) in OLD_TOKIO_FIXTURES {
        let manifest = format!("{directory}/Cargo.toml");
        let program = format!("ferros-fixture-{name}");
        // Relative to the profile directory.
        let built_at = Path::new("old-tokio-fixtures").join(&target).join("debug").join(&program);
        let built = profile_dir.join(&built_at);

        let stamp = target_dir.join(format!("{name}.stamp"));
        let lock = format!("{directory}/Cargo.lock");
        let inputs = [OLD_TOKIO_SOURCE, &manifest, &lock, "build.rs", TOOLCHAIN_FILE].map(Path::new);
        if !(built.is_file()
            && built.with_extension("dSYM").is_dir()
            && fs::read_to_string(&stamp).is_ok_and(|built_in| built_in == package)
            && is_up_to_date(&[&stamp], &inputs))
        {
            let status = Command::new(&cargo)
                .args(["build", "--locked", "--manifest-path", &manifest, "--target"])
                .arg(&target)
                .arg("--target-dir")
                .arg(&target_dir)
                // The debuggee is built as its manifest says, not as this build is run: no
                // lints (`just lint`), no coverage (`just test-affected-map`), no extra flags.
                .env_remove("RUSTC_WORKSPACE_WRAPPER")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("RUSTFLAGS")
                .status()
                .unwrap_or_else(|err| panic!("run cargo to build {manifest}: {err}"));
            assert!(status.success(), "cargo failed to build {manifest}: {status}");
            fs::write(&stamp, &package).unwrap_or_else(|err| panic!("write {}: {err}", stamp.display()));
        }

        let binary = profile_dir.join(&program);
        put(&built, &built_at, &binary);
        println!("cargo::rustc-env=FERROS_FIXTURE_BIN_{name}={}", binary.display());
    }
}

/// Put the program `built`, at `built_at` from `binary`'s directory, and its dSYM at `binary`,
/// in the form Cargo uplifts its own: the program itself (a hard link, so it takes no space,
/// and a copy of it is a program too), and a symbolic link to the dSYM.
fn put(built: &Path, built_at: &Path, binary: &Path)
{
    let dsym = binary.with_extension("dSYM");
    for old in [binary, &dsym] {
        // A directory is a dSYM unpacked from a values bundle.
        let removed = match fs::symlink_metadata(old) {
            Ok(found) if found.is_dir() => fs::remove_dir_all(old),
            Ok(_) => fs::remove_file(old),
            Err(_) => Ok(()),
        };
        removed.unwrap_or_else(|err| panic!("remove {}: {err}", old.display()));
    }
    fs::hard_link(built, binary).unwrap_or_else(|err| panic!("link {}: {err}", binary.display()));
    #[cfg(unix)]
    std::os::unix::fs::symlink(built_at.with_extension("dSYM"), &dsym)
        .unwrap_or_else(|err| panic!("link {}: {err}", dsym.display()));
}

/// Build the generated program of the integration tests at every optimization level, and once
/// more to print the truth, one `rustc` at a time, and point `FERROS_GENERATED_PROGRAM` at the
/// directory. `rustc-release` in it names the compiler (`src/generated/mod.rs` reads it).
fn build_generated_program(out_dir: &Path)
{
    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let directory = out_dir.join("generated");
    fs::create_dir_all(&directory).unwrap_or_else(|err| panic!("create {}: {err}", directory.display()));
    let source = directory.join("generated.rs");
    let program = program::generate(program::SUITE_SEED, program::FUNCTIONS);
    if fs::read_to_string(&source).ok().as_ref() != Some(&program.source) {
        fs::write(&source, &program.source).unwrap_or_else(|err| panic!("write {}: {err}", source.display()));
    }
    for build in program::Build::all() {
        let binary = build.path_in(&directory);
        let inputs = [&source, Path::new("src/generated/program.rs"), Path::new("build.rs")];
        if is_up_to_date(&[&binary], &inputs) {
            continue;
        }
        let status = Command::new(&rustc)
            .args(build.rustc_arguments(&source, &directory))
            .status()
            .unwrap_or_else(|err| panic!("run rustc to build {}: {err}", source.display()));
        assert!(status.success(), "rustc failed to build {}: {status}", source.display());
    }
    let version = Command::new(&rustc).arg("-vV").output().expect("run rustc -vV");
    let version = String::from_utf8_lossy(&version.stdout).into_owned();
    let release = version
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .expect("a release");
    fs::write(directory.join("rustc-release"), release).expect("write rustc-release");
    println!("cargo::rustc-env=FERROS_GENERATED_PROGRAM={}", directory.display());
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
