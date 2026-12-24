//! Turns the coverage profiles of one run of every test into a map.
//!
//! `scripts/test-affected-map.sh` runs the tests: each leaves a folder of raw profiles named
//! after the test, `<binary id>@<test>` with `/` and `:` written as `+` and `=`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, thread};

use serde::Deserialize;

use crate::Result;
use crate::git::{Repo, Snapshot, Version};
use crate::map::{Map, Test, TestSet};

/// Where a recording is and what reads it.
#[derive(Debug)]
pub struct Recording
{
    pub raw: PathBuf,
    /// The folder of `llvm-profdata` and `llvm-cov`.
    pub llvm: PathBuf,
    /// Lines of `<binary id> <path>`; an id of `*` is a program that tests start.
    pub binaries: PathBuf,
    pub root: PathBuf,
}

#[derive(Deserialize)]
struct Export
{
    data: Vec<Data>,
}

#[derive(Deserialize)]
struct Data
{
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File
{
    filename: String,
    /// Line, column, count, has a count, starts a region, is a gap.
    segments: Vec<(u32, u32, u64, bool, bool, bool)>,
}

/// By line and column, the tests that entered the region there.
type ByPlace = BTreeMap<(u32, u32), TestSet>;

/// The regions one test's binaries have, by path, as line and column, and whether it entered.
type Entered = HashMap<String, Vec<((u32, u32), bool)>>;

/// Writes the map of HEAD's sources to `out`.
pub fn run(recording: &Recording, out: &Path) -> Result<ExitCode>
{
    let map = record(
        recording,
        &Repo::at(recording.root.clone()).snapshot(Version::Commit("HEAD"))?,
    )?;
    let (regions, entered) = map.coverage();
    // A broken recording would make test-affected skip tests, so refuse one that saw too little.
    if entered * 100 < regions * 80 {
        return Err(format!("tests entered only {entered} of {regions} regions; not writing a map").into());
    }
    map.write(out)?;
    println!(
        "test-affected-map: {} tests entered {entered} of {regions} regions",
        map.tests.len()
    );
    Ok(ExitCode::SUCCESS)
}

fn record(recording: &Recording, sources: &Snapshot) -> Result<Map>
{
    let mut binaries: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for line in fs::read_to_string(&recording.binaries)?.lines() {
        let (id, path) = line.split_once('\t').ok_or_else(|| format!("not a binary: {line:?}"))?;
        binaries.entry(id.to_owned()).or_default().push(path.into());
    }
    let started = binaries.remove("*").unwrap_or_default();
    let mut runs: Vec<(Test, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&recording.raw)? {
        let path = entry?.path();
        let folder = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .replace('+', "/")
            .replace('=', ":");
        let (binary, name) = folder
            .split_once('@')
            .ok_or_else(|| format!("not a test's folder: {folder}"))?;
        runs.push((
            Test {
                binary: binary.to_owned(),
                name: name.to_owned(),
            },
            path,
        ));
    }
    runs.sort();

    let next = AtomicUsize::new(0);
    let regions: Mutex<BTreeMap<String, ByPlace>> = Mutex::default();
    let failure: Mutex<Option<String>> = Mutex::default();
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(4, usize::from) {
            scope.spawn(|| {
                while let Some((number, (test, dir))) = {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    runs.get(number).map(|run| (number, run))
                } {
                    let own = binaries.get(&test.binary).map_or_default(Vec::as_slice);
                    match entered(recording, dir, own, &started) {
                        Ok(files) => {
                            let Ok(mut regions) = regions.lock() else { return };
                            for (path, places) in files {
                                let file = regions.entry(path).or_default();
                                for (at, hit) in places {
                                    let set = file.entry(at).or_default();
                                    if hit {
                                        set.insert(number);
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            if let Ok(mut failure) = failure.lock() {
                                *failure = Some(format!("{} {}: {error}", test.binary, test.name));
                            }
                            next.store(runs.len(), Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    if let Some(error) = failure.into_inner().unwrap_or_default() {
        return Err(error.into());
    }
    every_program_is_listed(recording, &runs, &binaries, &started)?;
    let regions = regions.into_inner().unwrap_or_default().into_iter();
    let regions = regions.filter_map(|(path, regions)| Some((offsets(sources.get(&path)?, regions), path)));
    Ok(Map::new(
        runs.into_iter().map(|(test, _)| test).collect(),
        regions.map(|(regions, path)| (path, regions)).collect(),
    ))
}

/// Refuses a recording with profiles of a program that is not listed: `llvm-cov` ignores them,
/// and the map would say that the tests which started it reach none of its code.
fn every_program_is_listed(
    recording: &Recording,
    runs: &[(Test, PathBuf)],
    binaries: &BTreeMap<String, Vec<PathBuf>>,
    started: &[PathBuf],
) -> Result<()>
{
    // One test for each binary signature, with its profile.
    let mut programs: BTreeMap<String, (&Test, PathBuf)> = BTreeMap::new();
    for (test, dir) in runs {
        for (signature, path) in profiles(dir)? {
            programs.entry(signature).or_insert((test, path));
        }
    }
    for (test, profile) in programs.into_values() {
        let own = binaries.get(&test.binary).map_or_default(Vec::as_slice);
        let merged = profile.with_extension("merged");
        let files = export(recording, &merged, &[profile], own.iter().chain(started))?;
        if !files.values().flatten().any(|(_, hit)| *hit) {
            return Err(format!(
                "{} {} started a program that is not listed; not writing a map",
                test.binary, test.name
            )
            .into());
        }
    }
    Ok(())
}

/// The raw profiles in `dir`, each with the signature of the binary that wrote it: they are named
/// `<pid>-<signature>.profraw`.
fn profiles(dir: &Path) -> Result<Vec<(String, PathBuf)>>
{
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "profraw") {
            let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
            let signature = stem.split_once('-').map_or(stem, |(_, signature)| signature);
            found.push((signature.to_owned(), path));
        }
    }
    Ok(found)
}

/// Every region of the binaries one test ran, and which it entered.
fn entered(recording: &Recording, dir: &Path, own: &[PathBuf], started: &[PathBuf]) -> Result<Entered>
{
    let (signatures, raw): (BTreeSet<String>, Vec<PathBuf>) = profiles(dir)?.into_iter().unzip();
    // More than one signature means it started a program.
    let started = if signatures.len() > 1 || own.is_empty() {
        started
    } else {
        &[]
    };
    export(recording, &dir.join("merged"), &raw, own.iter().chain(started))
}

/// Every region of `objects` and whether the profiles `raw`, merged into `merged`, entered it.
fn export<'binary>(
    recording: &Recording,
    merged: &Path,
    raw: &[PathBuf],
    mut objects: impl Iterator<Item = &'binary PathBuf>,
) -> Result<Entered>
{
    succeed(
        Command::new(recording.llvm.join("llvm-profdata"))
            .args(["merge", "-sparse", "-o"])
            .arg(merged)
            .args(raw),
    )?;
    let Some(first) = objects.next() else {
        return Err("its binary is not listed".into());
    };
    let mut export = Command::new(recording.llvm.join("llvm-cov"));
    export.args([
        "export",
        "-format=text",
        "-skip-functions",
        "-skip-expansions",
        "-num-threads=1",
        "-instr-profile",
    ]);
    export.arg(merged).arg(first);
    for object in objects {
        export.arg("-object").arg(object);
    }
    let output = export.output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        // A test binary with no instrumented code of its own.
        if message.contains("no coverage data found") {
            return Ok(Entered::new());
        }
        return Err(format!("llvm-cov: {}", message.trim()).into());
    }
    let export: Export = serde_json::from_slice(&output.stdout)?;
    let files = export.data.into_iter().flat_map(|data| data.files).filter_map(|file| {
        let path = Path::new(&file.filename)
            .strip_prefix(&recording.root)
            .ok()?
            .to_str()?
            .to_owned();
        let regions = file
            .segments
            .iter()
            .filter(|(_, _, _, counted, starts, gap)| *counted && *starts && !gap);
        Some((
            path,
            regions
                .map(|(line, column, count, ..)| ((*line, *column), *count > 0))
                .collect(),
        ))
    });
    Ok(files.collect())
}

fn succeed(command: &mut Command) -> Result<()>
{
    let output = command.output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{}: {}",
        command.get_program().display(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}

/// Lines and columns, both from 1, as byte offsets into `text`.
fn offsets(text: &str, regions: ByPlace) -> BTreeMap<u32, TestSet>
{
    let mut starts = vec![0_u32];
    starts.extend(text.bytes().zip(1..).filter(|(byte, _)| *byte == b'\n').map(|(_, next)| next));
    regions
        .into_iter()
        .filter_map(|((line, column), set)| Some((starts.get(line as usize - 1)? + column - 1, set)))
        .collect()
}
