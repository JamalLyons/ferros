//! Builds the demo's two shared libraries with the same rustc cargo uses:
//!
//! - `libdx_shared.dylib` (`libs/shared.rs`): linked into `dx-demo`. Its install name is
//!   `@rpath/libdx_shared.dylib` and the binary gets an rpath to the build directory, so it
//!   loads whether the binary runs from `cargo run` or straight from `target/debug`.
//! - `libdx_plugin.dylib` (`libs/plugin.rs`): not linked. `DX_PLUGIN_BUILD_PATH` bakes its
//!   absolute path into the binary for `dlopen`.
//!
//! Both are unoptimized with packed debug info (a `.dSYM` next to each library), like the
//! binary itself.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn build_dylib(out: &Path, source: &str, crate_name: &str) -> PathBuf
{
    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let target = env::var("TARGET").expect("TARGET is set by cargo");
    let library = out.join(format!("lib{crate_name}.dylib"));
    let status = Command::new(rustc)
        .args([
            "--target",
            &target,
            "--edition",
            "2024",
            "--crate-type",
            "cdylib",
            "--crate-name",
            crate_name,
        ])
        .args(["-g", "-Copt-level=0", "-Csplit-debuginfo=packed"])
        .arg(format!("-Clink-arg=-Wl,-install_name,@rpath/lib{crate_name}.dylib"))
        .arg(source)
        .arg("-o")
        .arg(&library)
        .status()
        .unwrap_or_else(|err| panic!("run rustc for {source}: {err}"));
    assert!(status.success(), "rustc failed to build {source}: {status}");
    println!("cargo::rerun-if-changed={source}");
    library
}

fn main()
{
    println!("cargo::rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo")).join("libs");
    std::fs::create_dir_all(&out).expect("create OUT_DIR/libs");

    build_dylib(&out, "libs/shared.rs", "dx_shared");
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=dylib=dx_shared");
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,{}", out.display());

    let plugin = build_dylib(&out, "libs/plugin.rs", "dx_plugin");
    println!("cargo::rustc-env=DX_PLUGIN_BUILD_PATH={}", plugin.display());
}
