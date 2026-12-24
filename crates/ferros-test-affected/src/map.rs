//! The recorded map: for every coverage region of the workspace's Rust sources, the tests that
//! entered it.
//!
//! Text, one record per line, fields separated by tabs, after the line `test-affected map 2`:
//!
//! - `test <binary id> <test name>`: numbered from 0 in order
//! - `set <numbers>`: tests as `3,7-9`, numbered from 0 in order; a set is used by many regions
//! - `file <path>`, then for each of its regions `<byte offset> <set>` in order
//!
//! Offsets are into the file at the commit the map is named after.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::Result;
use crate::syntax::Range;

const HEADER: &str = "test-affected map 2";

/// A test: its nextest binary id and its name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Test
{
    pub binary: String,
    pub name: String,
}

/// Some of a map's tests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TestSet(Vec<u64>);

impl TestSet
{
    pub fn insert(&mut self, test: usize)
    {
        if self.0.len() <= test / 64 {
            self.0.resize(test / 64 + 1, 0);
        }
        if let Some(word) = self.0.get_mut(test / 64) {
            *word |= 1 << (test % 64);
        }
    }

    pub fn extend(&mut self, other: &Self)
    {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (word, more) in self.0.iter_mut().zip(&other.0) {
            *word |= more;
        }
    }

    pub fn contains(&self, test: usize) -> bool
    {
        self.0.get(test / 64).is_some_and(|word| word & (1 << (test % 64)) != 0)
    }

    pub fn len(&self) -> usize
    {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool
    {
        self.0.iter().all(|word| *word == 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_
    {
        (0..self.0.len() * 64).filter(|test| self.contains(*test))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Map
{
    pub tests: Vec<Test>,
    sets: Vec<TestSet>,
    /// By path: where each region starts, in order, and its set.
    files: BTreeMap<String, Vec<(u32, usize)>>,
}

impl Map
{
    /// `regions`: by path and byte offset, the tests that entered the region.
    pub fn new(tests: Vec<Test>, regions: BTreeMap<String, BTreeMap<u32, TestSet>>) -> Self
    {
        let mut numbers: HashMap<TestSet, usize> = HashMap::new();
        let mut map = Self {
            tests,
            ..Self::default()
        };
        for (path, regions) in regions {
            let regions = regions.into_iter().map(|(at, set)| {
                let next = numbers.len();
                let number = *numbers.entry(set.clone()).or_insert(next);
                if number == next {
                    map.sets.push(set);
                }
                (at, number)
            });
            let regions = regions.collect();
            map.files.insert(path, regions);
        }
        map
    }

    pub fn read(path: &Path) -> Result<Self>
    {
        let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return Err(format!("{} is not a version 2 map", path.display()).into());
        }
        let mut map = Self::default();
        let mut regions: Option<&mut Vec<(u32, usize)>> = None;
        for line in lines {
            let mut fields = line.split('\t');
            let bad = || format!("{}: cannot read the line {line:?}", path.display());
            match (fields.next(), fields.next(), fields.next()) {
                (Some("test"), Some(binary), Some(name)) => {
                    map.tests.push(Test {
                        binary: binary.to_owned(),
                        name: name.to_owned(),
                    });
                }
                (Some("set"), Some(numbers), None) => map.sets.push(parse_set(numbers).ok_or_else(bad)?),
                (Some("file"), Some(file), None) => regions = Some(map.files.entry(file.to_owned()).or_default()),
                (Some(at), Some(set), None) => {
                    let region = (at.parse().map_err(|_| bad())?, set.parse().map_err(|_| bad())?);
                    if region.1 >= map.sets.len() {
                        return Err(bad().into());
                    }
                    regions.as_mut().ok_or_else(bad)?.push(region);
                }
                _ => return Err(bad().into()),
            }
        }
        Ok(map)
    }

    /// Numbers the tests as another map does, and drops those it does not have.
    pub fn renumber(&mut self, tests: &[Test])
    {
        let numbers: HashMap<&Test, usize> = tests.iter().zip(0..).collect();
        let new: Vec<Option<usize>> = self.tests.iter().map(|test| numbers.get(test).copied()).collect();
        for set in &mut self.sets {
            let mut renumbered = TestSet::default();
            set.iter()
                .filter_map(|test| new.get(test).copied().flatten())
                .for_each(|test| renumbered.insert(test));
            *set = renumbered;
        }
        self.tests = tests.to_vec();
    }

    pub fn write(&self, path: &Path) -> Result<()>
    {
        let mut text = format!("{HEADER}\n");
        for test in &self.tests {
            writeln!(text, "test\t{}\t{}", test.binary, test.name)?;
        }
        for set in &self.sets {
            writeln!(text, "set\t{}", print_set(set))?;
        }
        for (file, regions) in &self.files {
            writeln!(text, "file\t{file}")?;
            for (at, set) in regions {
                writeln!(text, "{at}\t{set}")?;
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Another worktree may be reading the old one.
        let staged = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&staged, text)?;
        Ok(fs::rename(&staged, path)?)
    }

    /// The regions of a file that start in `range`: where, and the tests that entered.
    pub fn regions(&self, path: &str, range: Range) -> impl Iterator<Item = (u32, &TestSet)>
    {
        let regions = self.files.get(path).map_or_default(Vec::as_slice);
        let from = regions.partition_point(|(at, _)| *at < range.start);
        regions
            .iter()
            .skip(from)
            .take_while(move |(at, _)| *at < range.end)
            .filter_map(|(at, set)| Some((*at, self.sets.get(*set)?)))
    }

    /// How many regions the map has, and how many a test entered.
    pub fn coverage(&self) -> (usize, usize)
    {
        let regions = || self.files.values().flatten();
        let entered = regions()
            .filter(|(_, set)| self.sets.get(*set).is_some_and(|set| !set.is_empty()))
            .count();
        (regions().count(), entered)
    }
}

fn parse_set(numbers: &str) -> Option<TestSet>
{
    let mut set = TestSet::default();
    for part in numbers.split(',').filter(|part| !part.is_empty()) {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        for test in from.parse().ok()?..=to.parse().ok()? {
            set.insert(test);
        }
    }
    Some(set)
}

fn print_set(set: &TestSet) -> String
{
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for test in set.iter() {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == test => *last = test,
            _ => runs.push((test, test)),
        }
    }
    let runs: Vec<String> = runs
        .iter()
        .map(|(from, to)| {
            if from == to {
                from.to_string()
            } else {
                format!("{from}-{to}")
            }
        })
        .collect();
    runs.join(",")
}
