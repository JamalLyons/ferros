//! A two-crate program that `cargo build` makes with a profile the test chooses (issue #1402).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::harness::TestContext;
use crate::relative_paths::write;
use crate::{Fixture, scratch};

/// The program's `src/main.rs`.
const MAIN: &str = r#"mod inner
{
    #[inline(never)]
    pub fn work(x: i32) -> i32
    {
        dep::double(x) + 1 // BREAK: in_work
    }
}

fn main()
{
    println!("work={}", inner::work(std::hint::black_box(14)));
}
"#;

/// The dependency's `src/lib.rs`.
const DEP: &str = "#[inline(never)]
pub fn double(x: i32) -> i32
{
    std::hint::black_box(x) * 2
}
";

/// The package `app`, with the library `dep` it calls as a path dependency.
#[derive(Debug)]
pub struct CargoProgram
{
    /// The built program.
    pub fixture: Fixture,
}

impl CargoProgram
{
    /// `cargo build <flags>` in a scratch directory removed when the test ends. `config` are
    /// Cargo settings (`profile.dev.split-debuginfo="off"`); all others are Cargo's defaults.
    ///
    /// # Panics
    /// Panics if a file cannot be written or the build fails.
    #[must_use]
    pub fn build(t: &TestContext, flags: &[&str], config: &[&str]) -> Self
    {
        let directory = scratch::create_dir("ferros-cargo-program");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        // `[workspace]` keeps Cargo from looking for one above the scratch directory.
        let manifest = package("app") + "[dependencies]\ndep = { path = \"dep\" }\n[workspace]\n";
        write(&directory.join("Cargo.toml"), &manifest);
        write(&directory.join("src/main.rs"), MAIN);
        write(&directory.join("dep/Cargo.toml"), &package("dep"));
        write(&directory.join("dep/src/lib.rs"), DEP);

        let profile = if flags.contains(&"--release") { "release" } else { "debug" };
        let program = cargo_build(&directory, flags, config).join(profile).join("app");
        let program = program.to_str().expect("UTF-8 path").to_owned();
        Self {
            fixture: Fixture::from_built("cargo_program", Box::leak(program.into_boxed_str())),
        }
    }

    /// The line of `src/main.rs` in `inner::work`.
    ///
    /// # Panics
    /// Never: the marker is in the source.
    #[must_use]
    pub fn line_in_work() -> u32
    {
        crate::find_marker(MAIN, "in_work").expect("the marker is in the source")
    }
}

/// Build in `directory` and return its target directory.
fn cargo_build(directory: &Path, flags: &[&str], config: &[&str]) -> PathBuf
{
    let target = directory.join("target");
    let mut command = Command::new("cargo");
    // What the build of this workspace, or its profile, set is not this program's.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("CARGO_PROFILE_") || text.starts_with("CARGO_BUILD_") || text == "RUSTFLAGS" {
            command.env_remove(&name);
        }
    }
    let output = command
        .current_dir(directory)
        .env("CARGO_TARGET_DIR", &target)
        .args(["build", "--offline"])
        .args(flags)
        .args(config.iter().flat_map(|setting| ["--config", setting]))
        .output()
        .expect("run cargo");
    assert!(
        output.status.success(),
        "cargo build: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    target
}
