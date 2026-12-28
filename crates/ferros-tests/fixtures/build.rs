//! Builds the assembly and C code linked into individual arm64 macOS fixtures and
//! generates the `step_races` padding file (`past_header_pad.rs`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;
use std::{env, fs};

/// `(source relative to crates/ferros-tests/fixtures, compiler flags, fixture)`.
static SOURCES: [(&str, &[&str], &str); 7] = [
    ("asm/frameless_stack.s", &[], "frameless_stack"),
    ("asm/values_misc.s", &[], "values_misc"),
    ("c/long_jump.c", &["-g", "-O0"], "long_jump"),
    ("c/pthread_once.c", &["-g", "-O0"], "pthread_once"),
    ("c/soft_faults.c", &["-g", "-O0"], "soft_faults"),
    ("c/dyld_aliases.c", &["-g", "-O0"], "dyld_aliases"),
    ("c/values_registers.c", &["-g", "-O2"], "values_basic"),
];

/// Extra linker arguments Cargo passes for individual fixtures.
const FIXTURE_LINK_ARGS: &[(&str, &str)] = &[
    // `ferros_missing_function` is in no library.
    ("soft_faults", "-Wl,-U,_ferros_missing_function"),
];

fn main()
{
    for (source, _, _) in &SOURCES {
        println!("cargo::rerun-if-changed={source}");
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));

    // `past_header`'s marker is this many statements into the function, so it cannot
    // land on the Mach-O header's page wherever the linker starts `__text` (#486).
    let pad = out_dir.join("past_header_pad.rs");
    let mut body = String::from("{\n");
    for n in 0..4096 {
        writeln!(body, "std::hint::black_box({n}u16);").expect("pad");
    }
    body.push_str("}\n");
    write_if_changed(&pad, body.as_bytes());

    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os != "macos" || arch != "aarch64" {
        return;
    }

    // Run `cc` from `crates/ferros-tests` with `fixtures/<source>` so DWARF
    // `DW_AT_comp_dir` and `DW_AT_name` match the historical layout byte-for-byte.
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
    let tests_dir = manifest_dir.parent().expect("fixtures/ lives under crates/ferros-tests");

    for &(source, flags, fixture) in &SOURCES {
        let stem = Path::new(source).file_stem().expect("source has a file name");
        let object = out_dir.join(stem).with_extension("o");
        if !is_up_to_date(&[&object], &[Path::new(source), Path::new("build.rs")]) {
            let status = Command::new("cc")
                .current_dir(tests_dir)
                .args(["-arch", "arm64", "-c"])
                .args(flags)
                .arg(format!("fixtures/{source}"))
                .arg("-o")
                .arg(&object)
                .status()
                .unwrap_or_else(|err| panic!("run cc to build {source}: {err}"));
            assert!(status.success(), "cc failed to build {source}: {status}");
        }
        println!("cargo::rustc-link-arg-bin=ferros-fixture-{fixture}={}", object.display());
    }
    for (fixture, arg) in FIXTURE_LINK_ARGS {
        println!("cargo::rustc-link-arg-bin=ferros-fixture-{fixture}={arg}");
    }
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
