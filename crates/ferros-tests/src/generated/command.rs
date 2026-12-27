//! `just generated-check`: build and check many generated programs.

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Mutex, PoisonError};
use std::{fs, thread};

use super::baseline::{Baseline, Row, Verdict, minor_release};
use super::compiler_errors::{CompilerErrors, line_for};
use super::program::{Build, FUNCTIONS, LEVELS, generate};
use super::{Built, RELEASE_FILE, SOURCE_FILE, lldb};
use crate::script::shorten;

/// The recorded programs. The first is the one the integration tests check.
const SEEDS: std::ops::RangeInclusive<u64> = 1..=8;

/// Debugging sessions at once. The compiler runs one at a time beside them.
const SESSIONS: usize = 3;

/// Wrong values of one build to look up in LLDB, which takes about a second each.
const LLDB_READINGS: usize = 5;

const USAGE: &str = "usage: just generated-check [--seeds A,B,C-D] [--levels 0,1,2,3,s] [--functions N]
                            [--toolchain NAME] [--bless]

Builds generated programs, reads every variable in them with ferros, and fails on a wrong
value or on fewer readings than crates/ferros-tests/golden/generated/baseline.txt records. Default: seeds 1-8, every \
                     optimization level, 25 functions, the pinned toolchain.

--toolchain NAME  build the programs with another installed rustup toolchain (such as beta);
                  its counts are not compared with the baseline, and no wrong value is
                  excused, so expect some
--bless           record the counts of the default programs as the new baseline";

struct Options
{
    seeds: Vec<u64>,
    levels: Vec<&'static str>,
    functions: u32,
    toolchain: Option<String>,
    bless: bool,
}

impl Options
{
    fn parse(arguments: &[String]) -> Result<Self, String>
    {
        let mut options = Self {
            seeds: SEEDS.collect(),
            levels: LEVELS.to_vec(),
            functions: FUNCTIONS,
            toolchain: None,
            bless: false,
        };
        let mut arguments = arguments.iter();
        let mut narrowed = false;
        while let Some(argument) = arguments.next() {
            if argument == "--bless" {
                options.bless = true;
                continue;
            }
            narrowed = true;
            let value = arguments.next().ok_or_else(|| format!("{argument} needs a value"));
            match argument.as_str() {
                "--seeds" => options.seeds = seeds(value?)?,
                "--levels" => {
                    options.levels = value?
                        .split(',')
                        .map(|name| LEVELS.into_iter().find(|level| *level == name))
                        .collect::<Option<_>>()
                        .ok_or("--levels takes 0, 1, 2, 3 and s")?;
                }
                "--functions" => options.functions = value?.parse().map_err(|_| "--functions takes a number")?,
                "--toolchain" => options.toolchain = Some(value?.clone()),
                _ => return Err(format!("unknown option {argument}")),
            }
        }
        if options.functions == 0 || options.functions > 1000 {
            return Err("--functions takes a number from 1 to 1000".to_owned());
        }
        if options.bless && narrowed {
            return Err("--bless records the default programs: give no other option with it".to_owned());
        }
        Ok(options)
    }
}

/// `1,3,7-9` as numbers.
fn seeds(text: &str) -> Result<Vec<u64>, String>
{
    let mut seeds = Vec::new();
    for part in text.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (Ok(first), Ok(last)) = (first.parse::<u64>(), last.parse::<u64>()) else {
            return Err(format!("--seeds takes numbers and ranges, not {part:?}"));
        };
        if first > last || last - first > 10_000 {
            return Err(format!("not a range of seeds: {part}"));
        }
        seeds.extend(first..=last);
    }
    Ok(seeds)
}

/// The compiler of the check, and the directory its builds go to.
struct Compiler
{
    rustc: PathBuf,
    /// `rustc -vV`: part of every build's directory name.
    version: String,
    release: String,
    root: PathBuf,
    /// Held by the one build that runs: a single `rustc` is what one compile permit covers.
    running: Mutex<()>,
}

impl Compiler
{
    fn find(toolchain: &str, root: PathBuf) -> Result<Self, String>
    {
        let output = Command::new("rustup")
            .args(["which", "--toolchain", toolchain, "rustc"])
            .env("RUSTUP_AUTO_INSTALL", "0")
            .output()
            .map_err(|err| format!("run rustup: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "Rust toolchain {toolchain} is not installed (rustup toolchain install {toolchain} --profile minimal)"
            ));
        }
        let rustc = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        let version = Command::new(&rustc)
            .arg("-vV")
            .output()
            .map_err(|err| format!("run {}: {err}", rustc.display()))?;
        let version = String::from_utf8_lossy(&version.stdout).into_owned();
        let release = version
            .lines()
            .find_map(|line| line.strip_prefix("release: "))
            .ok_or("rustc -vV names no release")?
            .to_owned();
        Ok(Self {
            rustc,
            version,
            release,
            root,
            running: Mutex::new(()),
        })
    }

    /// Build `source` in every way, or find an earlier build of it, and return the directory.
    fn build(&self, source: &str) -> Result<PathBuf, String>
    {
        let mut hasher = DefaultHasher::new();
        (&self.version, source).hash(&mut hasher);
        for build in Build::all() {
            build.rustc_arguments(Path::new(SOURCE_FILE), Path::new("")).hash(&mut hasher);
        }
        let directory = self.root.join(format!("{}-{:016x}", self.release, hasher.finish()));
        let release = directory.join(RELEASE_FILE);
        if release.is_file() {
            return Ok(directory);
        }
        let write =
            |path: &Path, text: &str| fs::write(path, text).map_err(|err| format!("write {}: {err}", path.display()));
        fs::create_dir_all(&directory).map_err(|err| format!("create {}: {err}", directory.display()))?;
        let file = directory.join(SOURCE_FILE);
        write(&file, source)?;
        for build in Build::all() {
            let _permit = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            let output = Command::new(&self.rustc)
                .args(build.rustc_arguments(&file, &directory))
                .output()
                .map_err(|err| format!("run {}: {err}", self.rustc.display()))?;
            if !output.status.success() {
                return Err(format!(
                    "rustc failed on {}: {}",
                    file.display(),
                    shorten(&String::from_utf8_lossy(&output.stderr))
                ));
            }
        }
        // Last, so an interrupted build is not taken for a complete one.
        write(&release, &self.release)?;
        Ok(directory)
    }
}

/// Run the command with its arguments, the signed `ferros` to check and a directory for the
/// builds.
pub fn main(arguments: &[String], ferros: &Path, target: &Path) -> ExitCode
{
    if arguments.iter().any(|argument| argument == "--help" || argument == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match Options::parse(arguments) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("generated-check: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match check(&options, ferros, target) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(failures) => {
            eprintln!("generated-check: {failures} failed");
            ExitCode::FAILURE
        }
        Err(message) => {
            eprintln!("generated-check: {message}");
            ExitCode::from(2)
        }
    }
}

/// The result of one program at one level, or why there is none.
type Checked = Result<(Row, Verdict), String>;

/// Check every program and print a line for each; returns how many failed.
fn check(options: &Options, ferros: &Path, target: &Path) -> Result<usize, String>
{
    let pinned = pinned_toolchain()?;
    let toolchain = options.toolchain.as_deref().unwrap_or(&pinned);
    let compiler = Compiler::find(toolchain, target.join("generated-check"))?;
    let baseline = match Baseline::load() {
        Err(_) if options.bless => Baseline::default(),
        loaded => loaded?,
    };
    let errors = CompilerErrors::load()?;
    println!("rustc {} ({toolchain}), {} functions", compiler.release, options.functions);
    println!("seed level   read unavailable missing moved");

    let queue: Mutex<VecDeque<u64>> = Mutex::new(options.seeds.iter().copied().collect());
    let results: Mutex<Vec<(u64, &str, Checked)>> = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..SESSIONS {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                    let Some(seed) = next else { return };
                    let program = generate(seed, options.functions);
                    let directory = compiler.build(&program.source);
                    for &level in &options.levels {
                        let checked = directory.clone().and_then(|directory| {
                            Built {
                                seed,
                                functions: options.functions,
                                program: &program,
                                directory: &directory,
                            }
                            .check(level, ferros, &[], &baseline, &errors)
                        });
                        let program = directory.as_ref().map(|built| Build::Level(level).path_in(built));
                        print(seed, level, &checked, program.ok().as_deref(), options.bless);
                        results
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((seed, level, checked));
                    }
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_by_key(|(seed, level, _)| (*seed, *level));
    let failures = results
        .iter()
        .filter(|(_, _, checked)| failed(checked, options.bless))
        .count();
    if options.bless && failures == 0 {
        let rows = results
            .into_iter()
            .filter_map(|(_, _, checked)| checked.ok())
            .map(|(row, _)| row);
        let blessed = Baseline {
            release: minor_release(&compiler.release).to_owned(),
            rows: rows.collect(),
        };
        blessed
            .save()
            .map_err(|err| format!("write {}: {err}", Baseline::path().display()))?;
        println!("recorded {}", Baseline::path().display());
    }
    Ok(failures)
}

/// Blessing replaces the counts and nothing else.
fn failed(checked: &Checked, bless: bool) -> bool
{
    checked.as_ref().map_or(true, |(_, verdict)| {
        !verdict.wrong.is_empty() || !verdict.unused.is_empty() || (!bless && !verdict.counts.is_empty())
    })
}

/// Print the result of `program`, the build of `seed` at `level`.
fn print(seed: u64, level: &str, checked: &Checked, program: Option<&Path>, bless: bool)
{
    let mut lines = Vec::new();
    match checked {
        Err(message) => lines.push(format!("{seed:<4} {level:<5} FAIL: {message}")),
        Ok((row, verdict)) => {
            let counts = row.counts;
            lines.push(format!(
                "{seed:<4} {level:<5} {:>6} {:>11} {:>7} {:>5}",
                counts.read, counts.unavailable, counts.missing, counts.moved
            ));
            for (index, wrong) in verdict.wrong.iter().enumerate() {
                lines.push(format!("     FAIL: wrong value in {wrong}"));
                // LLDB reads the same debug info: another value there is a ferros bug, the
                // same one most likely a compiler error.
                if let Some(program) = program.filter(|_| index < LLDB_READINGS) {
                    lines.push(format!("           LLDB shows {}", lldb::reading(program, wrong)));
                }
                lines.push(format!("           as a known error: {}", line_for(wrong, row)));
            }
            let label = if bless { "was" } else { "FAIL" };
            lines.extend(verdict.unused_lines().map(|line| format!("     FAIL: {line}")));
            lines.extend(verdict.counts.iter().map(|problem| format!("     {label}: {problem}")));
            lines.extend(verdict.notes.iter().map(|note| format!("     note: {note}")));
        }
    }
    println!("{}", lines.join("\n"));
}

/// The channel in `rust-toolchain.toml`.
pub(crate) fn pinned_toolchain() -> Result<String, String>
{
    let path = crate::golden::repo_root().join("rust-toolchain.toml");
    let text = fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    text.lines()
        .find_map(|line| line.strip_prefix("channel = \"")?.strip_suffix('"'))
        .map(str::to_owned)
        .ok_or_else(|| format!("{} names no channel", path.display()))
}
