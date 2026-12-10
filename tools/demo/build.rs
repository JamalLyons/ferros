//! Builds a fallback `libshipyard_tax.dylib` from `tax/src/lib.rs` into `OUT_DIR`.
//!
//! `cargo build` also puts `libshipyard_tax.dylib` next to `shipyard`, but a copy of the
//! binary run from elsewhere (such as the signed runner copy) has no sibling plugin; the
//! fallback lets it find one anyway. `find_tax_plugin` loads the newer of the two.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main()
{
    let source = "tax/src/lib.rs";
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={source}");

    let rustc = env::var_os("RUSTC").expect("RUSTC is set by cargo");
    let target = env::var("TARGET").expect("TARGET is set by cargo");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let library = out.join("libshipyard_tax.dylib");

    let status = Command::new(rustc)
        .args([
            "--target",
            &target,
            "--edition",
            "2024",
            "--crate-type",
            "cdylib",
            "--crate-name",
            "shipyard_tax",
            "-g",
            "-Copt-level=0",
            "-Csplit-debuginfo=packed",
            "-Clink-arg=-Wl,-install_name,@rpath/libshipyard_tax.dylib",
            source,
            "-o",
        ])
        .arg(&library)
        .status()
        .unwrap_or_else(|err| panic!("failed to run rustc for {source}: {err}"));

    assert!(status.success(), "rustc failed to build {source}: {status}");
    println!("cargo::rustc-env=SHIPYARD_TAX_BUILD_PATH={}", library.display());
}
