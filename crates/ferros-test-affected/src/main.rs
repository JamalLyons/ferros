//! Chooses the tests a change can affect, for `just test-affected`. The guide is in
//! `CONTRIBUTING.md`, "How `just test-affected` chooses tests".
//!
//! - [`git`] reads the versions, [`syntax`] parses a source and [`scopes`] a function's body, [`sources`] knows who sees what
//! - [`compare`] finds where two versions of a function differ, [`names`] follows a changed name
//!   to the code it matters to, [`reach`] asks the [`map`] who reached that code
//! - [`choose`] applies them to a change, [`table`] and [`recipes`] cover other paths, [`plan`] adds both up
//!   into [`filter`]s
//! - [`record`] makes a map, [`replay`] checks the choices against known failures

#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists of git and cargo are arrays of a few words"
)]
#![cfg_attr(test, allow(clippy::string_slice, reason = "test code slices its own ASCII literals"))]

mod choose;
mod compare;
mod filter;
mod git;
mod map;
mod names;
mod plan;
mod reach;
mod recipes;
mod record;
mod replay;
mod run;
mod scopes;
mod sources;
mod std_names;
mod syntax;
mod table;
mod uses;
mod values;

use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const USAGE: &str = "\
usage: ferros-test-affected [--plan] [BASE]      choose and run the tests changed paths can affect
       ferros-test-affected --missed LOG...      name failed tests the choice would have skipped
       ferros-test-affected map-path [COMMIT]    print the map it would use
       ferros-test-affected record RAW LLVM BINARIES OUT
       ferros-test-affected replay [--verbose] [--whole] [--maps DIR] [--times FILE] [--drift N] [SAMPLE]";

/// Following names through a large workspace recurses deeply.
const STACK: usize = 256 << 20;

fn main() -> ExitCode
{
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| dispatch(&std::env::args().skip(1).collect::<Vec<_>>()));
    let result = worker
        .map_err(Into::into)
        .and_then(|worker| worker.join().unwrap_or_else(|_| Err("it panicked".into())));
    result.unwrap_or_else(|error| {
        eprintln!("test-affected: {error}");
        ExitCode::from(2)
    })
}

fn dispatch(args: &[String]) -> Result<ExitCode>
{
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["record", raw, llvm, binaries, out] => {
            let root = git::Repo::discover()?.root;
            record::run(
                &record::Recording {
                    raw: raw.into(),
                    llvm: llvm.into(),
                    binaries: binaries.into(),
                    root,
                },
                out.as_ref(),
            )
        }
        ["replay", options @ ..] => replay::run(options),
        ["map-path", commit @ ..] if commit.len() < 2 => run::print_map_path(commit.first().copied().unwrap_or("HEAD")),
        ["--missed", logs @ ..] => run::missed(logs),
        ["--plan", base @ ..] if base.len() < 2 && !starts_dash(base) => run::affected(base.first().copied(), true),
        base if base.len() < 2 && !starts_dash(base) => {
            run::affected(base.first().copied().filter(|base| !base.is_empty()), false)
        }
        _ => Err(USAGE.into()),
    }
}

fn starts_dash(args: &[&str]) -> bool
{
    args.iter().any(|arg| arg.starts_with('-'))
}
