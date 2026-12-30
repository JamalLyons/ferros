//! One small workspace per rule. In its sources `/*@a b*/` says that the tests `a` and `b`
//! entered the region that starts right after it, as a recorded map would.
//!
//! Shared here: what builds those workspaces, and the sources that more than one file edits. The
//! rules are in the files below, one per kind of change.

use std::rc::Rc;

use super::*;
use crate::map::Test;

mod arrivals;
mod constants;
mod everything;
mod functions;
mod imports;
mod macros;
mod types;
mod unknown;
mod values;

const CORE: &str = "crates/ferros-core/src/engine.rs";
const CLI: &str = "crates/ferros/src/main.rs";
const TESTS: &[&str] = &["a", "b", "c", "d", "e"];

fn sources(files: &[(&str, &str)]) -> Snapshot
{
    let manifests = [
        ("crates/ferros-core/Cargo.toml", ""),
        ("crates/ferros/Cargo.toml", "ferros-core = { path = \"x\" }\n"),
    ];
    files
        .iter()
        .chain(&manifests)
        .map(|(path, text)| ((*path).to_owned(), Rc::from(*text)))
        .collect()
}

fn map(files: &[(&str, &str)]) -> Map
{
    let mut regions: BTreeMap<String, BTreeMap<u32, TestSet>> = BTreeMap::new();
    for (path, text) in files {
        for (at, marker) in text.match_indices("/*@") {
            let names = text[at + marker.len()..].split_once("*/").unwrap().0;
            let mut set = TestSet::default();
            names
                .split_whitespace()
                .for_each(|name| set.insert(TESTS.iter().position(|test| *test == name).unwrap()));
            let start = u32::try_from(at + marker.len() + names.len() + 2).unwrap();
            regions.entry((*path).to_owned()).or_default().insert(start, set);
        }
    }
    let tests = TESTS.iter().map(|name| Test {
        binary: "ferros-core".to_owned(),
        name: (*name).to_owned(),
    });
    Map::new(tests.collect(), regions)
}

/// The tests chosen when `new` replaces its files in `old`, a new or edited test function as
/// `+name`, or `all: <why>`. `recorded`: what the map was made from.
fn choose_with(recorded: &[(&str, &str)], old: &[(&str, &str)], new: &[(&str, &str)]) -> String
{
    let evidence = Evidence {
        newest: (map(recorded), sources(recorded)),
        earlier: Vec::new(),
    };
    let before = sources(old);
    let mut after = before.clone();
    after.extend(sources(new));
    let cache = Cache::default();
    let choice = Chooser::new(&cache, &evidence, &before, &after).choose(new.iter().map(|(path, _)| *path));
    if let Some(why) = choice.everything {
        return format!("all: {why}");
    }
    let mut names: Vec<String> = choice.tests.iter().map(|test| TESTS[test].to_owned()).collect();
    names.extend(choice.named.into_iter().map(|(_, name)| format!("+{name}")));
    names.join(" ")
}

/// [`choose_with`] for one file, `from` replaced by `to` in it.
fn edit(source: &str, from: &str, to: &str) -> String
{
    assert!(source.contains(from), "{from:?} is not in the source");
    choose_with(&[(CORE, source)], &[(CORE, source)], &[(CORE, &source.replacen(from, to, 1))])
}

const BRANCHES: &str = "
/*@a b c*/pub fn step(at: usize, kind: Kind) -> usize
{
    if /*@a b c*/at == 0 {
        /*@a*/return first();
    }
    let next = /*@b c*/at + 1;
    match /*@b c*/kind {
        Kind::Over => /*@b*/over(next),
        Kind::Into => {
            /*@c*/into(next)
        }
        _ => /*@*/other(next),
    }
}
";

const CALLS: &str = "
/*@a b*/pub fn outer(deep: bool)
{
    if /*@a b*/deep {
        /*@b*/helper(1);
    }
}
";

const NAMES: &str = "
const LIMIT: usize = 4;
const DOUBLE: usize = LIMIT * 2;

struct Buffer
{
    room: [u8; DOUBLE],
}

/*@a b*/fn small(count: usize) -> bool
{
    /*@a b*/count > 1 && /*@b*/count < LIMIT
}

/*@c*/fn buffer() -> Buffer
{
    /*@c*/Buffer { room: [0; 8] }
}

/*@d*/fn unrelated(buffer: &Buffer)
{
    /*@d*/print(buffer);
}

const fn width(of: usize) -> usize
{
    of + 1
}

const WIDTH: usize = width(3);

/*@e*/fn wide() -> usize
{
    /*@e*/WIDTH
}
";

const TYPES: &str = "
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Mode
{
    #[default]
    Fast,
    Slow(u8),
}

/*@a*/fn fast() -> Mode
{
    /*@a*/Mode::Fast
}

/*@b*/fn slow() -> Mode
{
    /*@b*/Mode::Slow(1)
}

/*@c*/fn usual() -> Mode
{
    /*@c*/Mode::default()
}

/*@d*/fn say(mode: &Mode)
{
    /*@d*/print(mode);
}

struct Options
{
    mode: Mode,
}

/*@e*/fn options() -> Options
{
    /*@e*/Options { mode: Default::default() }
}
";

const METHODS: &str = "
pub trait Port
{
    fn open(&self);
    /*@c*/fn close(&self)
    {
        /*@c*/stop();
    }
}

pub struct Engine;

impl Port for Engine
{
    /*@a*/fn open(&self)
    {
        /*@a*/start();
    }
}

impl std::fmt::Display for Engine
{
    /*@a b*/fn fmt(&self, f: &mut Formatter<'_>) -> Result
    {
        /*@a b*/f.write_str(\"engine\")
    }
}

/*@a b c*/fn engine() -> Engine
{
    /*@a b c*/Engine
}

/*@a d*/fn describe(engine: &Engine) -> String
{
    /*@a d*/engine.to_string()
}
";

#[test]
fn a_fixture_folder_that_builds_two_programs_runs_the_tests_of_both()
{
    let program = "crates/ferros-tests/fixtures/old_tokio/main.rs";
    let files = [
        (program, "fn main() {}"),
        (
            "crates/ferros-tests/tests/native/one.rs",
            "/*@a*/#[test]\nfn a()\n{\n    /*@a*/run(\"old_tokio\");\n}\n",
        ),
        (
            "crates/ferros-tests/tests/native/other.rs",
            "/*@b*/#[test]\nfn b()\n{\n    /*@b*/run(\"old_tokio_1_22\");\n}\n",
        ),
    ];
    let evidence = Evidence {
        newest: (map(&files), sources(&files)),
        earlier: Vec::new(),
    };
    let tree = sources(&files);
    let cache = Cache::default();
    let found = Chooser::new(&cache, &evidence, &tree, &tree)
        .fixture(program)
        .expect("readable sources")
        .expect("a fixture that tests name");
    let names: Vec<&str> = found.iter().map(|test| TESTS[test]).collect();
    assert_eq!(names, ["a", "b"]);
}
