//! Generated programs whose variables `ferros` must read correctly at every optimization
//! level.
//!
//! [`program`] writes a program from a seed, [`compare`] checks what `ferros` shows at every
//! stop, and [`baseline`] says what fails: a wrong value that is not a known error of the
//! compiler ([`compiler_errors`]), and fewer readings than recorded. The integration tests (`tests/native/generated_programs.rs`)
//! check one seed, which `build.rs` compiles; `just generated-check` ([`command`]) checks
//! them all.
//!
//! The truth comes from a second build of the same source, unoptimized, which also prints
//! the variables the checked program computes and never prints.
#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists and messages of a few hundred bytes, in a test tool"
)]

#[cfg(target_os = "macos")]
pub mod baseline;
#[cfg(target_os = "macos")]
pub mod command;
#[cfg(target_os = "macos")]
pub mod compare;
#[cfg(target_os = "macos")]
pub mod compiler_errors;
#[cfg(target_os = "macos")]
mod lldb;
pub mod program;
#[cfg(all(test, target_os = "macos"))]
mod tests;

#[cfg(target_os = "macos")]
use std::{ffi::OsString, fs, path::Path, process::Command, time::Duration};

#[cfg(target_os = "macos")]
use self::baseline::{Baseline, Row, Verdict, fingerprint, judge};
#[cfg(target_os = "macos")]
use self::compiler_errors::CompilerErrors;
#[cfg(target_os = "macos")]
use self::program::{Build, Program};
#[cfg(target_os = "macos")]
use crate::script::{self, Script};

/// The name of the source file in a build directory.
pub const SOURCE_FILE: &str = "generated.rs";

/// The file in a build directory that names the compiler's release.
pub const RELEASE_FILE: &str = "rustc-release";

/// How long one optimization level may take. It takes about half a second on an idle M4.
#[cfg(target_os = "macos")]
const TIMEOUT: Duration = Duration::from_secs(25);

/// Every build of one program, in one directory.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug)]
pub struct Built<'a>
{
    pub seed: u64,
    pub functions: u32,
    pub program: &'a Program,
    pub directory: &'a Path,
}

#[cfg(target_os = "macos")]
impl Built<'_>
{
    /// Debug the program built at `level` with the signed `ferros`, and judge what it showed.
    /// `arguments` go to the program, which ignores them.
    ///
    /// # Errors
    ///
    /// When the run cannot be judged: the program or `ferros` failed, or took too long.
    pub fn check(
        &self,
        level: &'static str,
        ferros: &Path,
        arguments: &[OsString],
        baseline: &Baseline,
        errors: &CompilerErrors,
    ) -> Result<(Row, Verdict), String>
    {
        let release = self.directory.join(RELEASE_FILE);
        let release = fs::read_to_string(&release).map_err(|err| format!("read {}: {err}", release.display()))?;
        let truth_build = Build::Truth.path_in(self.directory);
        let output = Command::new(&truth_build)
            .output()
            .map_err(|err| format!("run {}: {err}", truth_build.display()))?;
        let truth = compare::records(&String::from_utf8_lossy(&output.stdout))?;
        if truth.is_empty() || !output.status.success() {
            return Err(format!("the truth build ended with {}", output.status));
        }
        let lines = script::run(&Script {
            ferros,
            leading: vec!["launch".into()],
            program: Build::Level(level).path_in(self.directory),
            arguments: arguments.to_vec(),
            environment: None,
            commands: compare::commands(self.program, &truth),
            timeout: TIMEOUT,
        })?;
        let comparison = compare::compare(&lines, self.program, &truth)?;
        let row = Row {
            seed: self.seed,
            functions: self.functions,
            source: fingerprint(self.program),
            level: level.to_owned(),
            counts: comparison.counts,
        };
        let verdict = judge(&comparison, &row, release.trim(), baseline, errors);
        Ok((row, verdict))
    }
}
