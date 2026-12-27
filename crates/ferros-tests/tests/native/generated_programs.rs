//! What ferros reads in a generated program at every optimization level, against the values
//! the program really has (`ferros_tests::generated`, #1404). `build.rs` compiles the
//! program; `just generated-check` checks more of them.
#![cfg(target_os = "macos")]

use std::path::Path;

use ferros_tests::generated::Built;
use ferros_tests::generated::baseline::Baseline;
use ferros_tests::generated::compiler_errors::CompilerErrors;
use ferros_tests::generated::program::{FUNCTIONS, SUITE_SEED, generate};
use ferros_tests::{harness, transcript};

/// Read every variable at every stop. A wrong value, fewer readings than recorded, and a run
/// that does not finish in time all fail.
fn check(level: &'static str)
{
    let ferros = transcript::ferros_bin();
    harness::run(move |t| {
        let tag = t.tag();
        let built = Built {
            seed: SUITE_SEED,
            functions: FUNCTIONS,
            program: &generate(SUITE_SEED, FUNCTIONS),
            directory: Path::new(env!("FERROS_GENERATED_PROGRAM")),
        };
        let baseline = Baseline::load().expect("the recorded counts");
        let errors = CompilerErrors::load().expect("the known compiler errors");
        let (row, verdict) = built
            .check(level, ferros, &[tag.as_str().into()], &baseline, &errors)
            .unwrap_or_else(|message| panic!("opt-level {level}: {message}"));
        if let Some(failure) = verdict.failure() {
            // `just generated-check` also prints what LLDB shows (README.md, "Generated programs").
            panic!("opt-level {level}: {:?}\n{failure}", row.counts);
        }
    });
}

#[test]
fn every_variable_is_right_without_optimization()
{
    check("0");
}

#[test]
fn no_variable_is_wrong_at_opt_level_1()
{
    check("1");
}

#[test]
fn no_variable_is_wrong_at_opt_level_2()
{
    check("2");
}

#[test]
fn no_variable_is_wrong_at_opt_level_3()
{
    check("3");
}

#[test]
fn no_variable_is_wrong_at_opt_level_s()
{
    check("s");
}
