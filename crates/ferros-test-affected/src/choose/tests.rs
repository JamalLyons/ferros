//! One small workspace per rule. In its sources `/*@a b*/` says that the tests `a` and `b`
//! entered the region that starts right after it, as a recorded map would.

use std::rc::Rc;

use super::*;
use crate::map::Test;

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

#[test]
fn a_changed_statement_selects_the_tests_that_reached_it()
{
    assert_eq!(edit(BRANCHES, "at == 0", "at == 1"), "a b c");
    assert_eq!(edit(BRANCHES, "first()", "second()"), "a");
    assert_eq!(edit(BRANCHES, "at + 1", "at + 2"), "b c", "nobody who returned early");
    assert_eq!(edit(BRANCHES, "over(next)", "over(at)"), "b");
    assert_eq!(edit(BRANCHES, "into(next)", "into(at)"), "c");
    assert_eq!(edit(BRANCHES, "other(next)", "other(at)"), "");
    assert_eq!(edit(BRANCHES, "at: usize,", "at: u32,"), "a b c", "the signature");
    assert_eq!(
        edit(BRANCHES, "        /*@a*/return", "        log(at);\n        /*@a*/return"),
        "a",
        "a new statement"
    );
}

#[test]
fn comments_layout_and_inert_attributes_select_nothing()
{
    assert_eq!(edit(BRANCHES, "    let next", "    // Why.\n    let  next"), "");
    assert_eq!(
        edit(
            BRANCHES,
            "/*@a b c*/pub fn",
            "/// Docs.\n#[must_use]\n#[allow(dead_code)]\npub fn"
        ),
        ""
    );
}

#[test]
fn a_changed_match_arm_selects_the_values_it_and_later_arms_took()
{
    assert_eq!(
        edit(BRANCHES, "Kind::Into =>", "Kind::Into if at > 3 =>"),
        "c",
        "not those the arm above took"
    );
    assert_eq!(
        edit(BRANCHES, "        Kind::Over =>", "        Kind::Over | Kind::Out =>"),
        "b c"
    );
    let old = "pub enum Kind\n{\n    Over,\n    Into,\n}\n".to_owned() + BRANCHES;
    let new = old
        .replace("    Into,\n", "    Into,\n    Brand,\n")
        .replace("        Kind::Over =>", "        Kind::Brand => 0,\n        Kind::Over =>");
    assert_eq!(
        choose_with(&[(CORE, &old)], &[(CORE, &old)], &[(CORE, &new)]),
        "",
        "no old value is a new variant"
    );
}

#[test]
fn a_changed_closure_selects_who_called_it()
{
    let source = "
/*@a b*/fn all(list: &[u8]) -> Vec<u8>
{
    /*@a b*/list.iter().map(|item| /*@b*/item + 1).collect()
}
";
    assert_eq!(edit(source, "item + 1", "item + 2"), "b");
    assert_eq!(edit(source, "list.iter()", "list.iter().rev()"), "a b");
}

#[test]
fn a_function_that_changed_since_the_map_counts_as_a_whole()
{
    let old = BRANCHES.replace("over(next)", "over(next + 0)");
    let new = old.replace("into(next)", "into(at)");
    assert_eq!(choose_with(&[(CORE, BRANCHES)], &[(CORE, &old)], &[(CORE, &new)]), "a b c");
}

#[test]
fn an_earlier_map_adds_what_it_saw_in_an_unchanged_function()
{
    let choose = |earlier: &str| {
        let recording = |source: &str| (map(&[(CORE, source)]), sources(&[(CORE, source)]));
        let evidence = Evidence {
            newest: recording(BRANCHES),
            earlier: vec![recording(earlier)],
        };
        let new = sources(&[(CORE, &BRANCHES.replace("other(next)", "other(at)"))]);
        let choice = Chooser::new(&Cache::default(), &evidence, &evidence.newest.1, &new).choose([CORE]);
        choice.tests.iter().map(|test| TESTS[test]).collect::<Vec<_>>().join(" ")
    };
    let seen = BRANCHES
        .replace("/*@a b c*/", "/*@a b c d*/")
        .replace("/*@b c*/", "/*@b c d*/")
        .replace("/*@*/other", "/*@d*/other");
    assert_eq!(choose(&seen), "d");
    assert_eq!(
        choose(&seen.replace("at + 1", "at + 7")),
        "",
        "another version of the function"
    );
}

const CALLS: &str = "
/*@a b*/pub fn outer(deep: bool)
{
    if /*@a b*/deep {
        /*@b*/helper(1);
    }
}
";

#[test]
fn a_function_the_map_does_not_know_selects_its_callers()
{
    let old = format!("{CALLS}\nfn helper(count: u8) -> u8\n{{\n    count\n}}\n");
    let new = old.replace("    count\n", "    count + 1\n");
    assert_eq!(choose_with(&[(CORE, CALLS)], &[(CORE, &old)], &[(CORE, &new)]), "b");
}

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

#[test]
fn a_changed_constant_selects_what_names_it_through_constants_and_types()
{
    assert_eq!(edit(NAMES, "usize = 4", "usize = 5"), "b c");
    assert_eq!(edit(NAMES, "LIMIT * 2", "LIMIT * 3"), "c");
}

#[test]
fn a_changed_const_fn_selects_the_constants_it_makes()
{
    assert_eq!(edit(NAMES, "of + 1", "of + 2"), "e");
}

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

#[test]
fn a_changed_type_selects_who_builds_a_value()
{
    assert_eq!(
        edit(TYPES, "Slow(u8)", "Slow(u16)"),
        "b c e",
        "values of the changed variant, and derived ones"
    );
    assert_eq!(
        edit(TYPES, "Debug, Clone", "Debug"),
        "a b c e",
        "a hand-written impl may replace the derive"
    );
    assert_eq!(edit(TYPES, "#[derive(Debug", "#[serde(untagged)]\n#[derive(Debug"), "a b c e");
    assert_eq!(
        edit(TYPES, "PartialEq, Default", "PartialEq, Hash, Default"),
        "",
        "a derive the old code did without"
    );
}

#[test]
fn a_moved_default_selects_who_asks_for_the_default()
{
    let moved = TYPES.replace(
        "    #[default]\n    Fast,\n    Slow(u8),",
        "    Fast,\n    #[default]\n    Slow(u8),",
    );
    assert_eq!(choose_with(&[(CORE, TYPES)], &[(CORE, TYPES)], &[(CORE, &moved)]), "c e");
}

#[test]
fn a_new_variant_or_field_selects_only_derived_values()
{
    assert_eq!(edit(TYPES, "    Slow(u8),", "    Slow(u8),\n    Other,"), "c e");
    assert_eq!(
        edit(NAMES, "    room:", "    count: u8,\n    room:"),
        "",
        "whoever writes one out changes too"
    );
}

#[test]
fn a_new_drop_impl_selects_who_has_a_value()
{
    let drop = "impl Drop for Options\n{\n    fn drop(&mut self)\n    {\n        log();\n    }\n}\n\nstruct Options";
    assert_eq!(edit(TYPES, "struct Options", drop), "e");
}

#[test]
fn a_changed_associated_type_selects_who_has_a_value()
{
    let source = TYPES.replace(
        "struct Options",
        "impl Deref for Options\n{\n    type Target = Mode;\n}\n\nstruct Options",
    );
    assert_eq!(edit(&source, "type Target = Mode", "type Target = Other"), "e");
}

#[test]
fn a_type_of_the_same_name_in_another_crate_is_another_type()
{
    let other = "
pub enum Mode
{
    Slow(u8),
}

/*@d*/fn other() -> Mode
{
    /*@d*/Mode::Slow(1)
}
";
    let imported = "
use ferros_core::engine::Mode;

/*@d*/fn other() -> Mode
{
    /*@d*/Mode::Slow(1)
}
";
    let new = TYPES.replace("Slow(u8)", "Slow(u16)");
    let choose = |cli: &str| choose_with(&[(CORE, TYPES), (CLI, cli)], &[(CORE, TYPES), (CLI, cli)], &[(CORE, &new)]);
    assert_eq!(choose(other), "b c e");
    assert_eq!(choose(imported), "b c d e");
}

const FIELDS: &str = "
pub struct Session
{
    id: u8,
}

impl Session
{
    /*@a b*/pub fn new() -> Self
    {
        /*@a b*/Self { id: 1 }
    }

    /*@b*/fn clear(&mut self)
    {
        /*@b*/self.id = 0;
    }
}
";

#[test]
fn a_new_field_that_starts_empty_selects_nothing_until_it_is_read()
{
    let with = |initial: &str, clear: &str| {
        let new = FIELDS
            .replace("    id: u8,", "    id: u8,\n    seen: Vec<u8>,")
            .replace("{ id: 1 }", initial);
        choose_with(
            &[(CORE, FIELDS)],
            &[(CORE, FIELDS)],
            &[(CORE, &new.replace("self.id = 0;", clear))],
        )
    };
    assert_eq!(with("{ id: 1, seen: Vec::new() }", "self.id = 0;"), "");
    assert_eq!(
        with("{ id: 1, seen: Vec::new() }", "self.id = 0;\n        self.seen = Vec::new();"),
        ""
    );
    assert_eq!(
        with("{ id: 1, seen: load() }", "self.id = 0;"),
        "a b",
        "a call may do anything"
    );
    assert_eq!(with("{ id: 2, seen: Vec::new() }", "self.id = 0;"), "a b");
    assert_eq!(with("{ id: 1, seen: Vec::new() }", "self.id = self.seen.len();"), "b");
    let derived = FIELDS.replace("pub struct", "#[derive(Debug)]\npub struct");
    let new = derived
        .replace("    id: u8,", "    id: u8,\n    seen: Vec<u8>,")
        .replace("{ id: 1 }", "{ id: 1, seen: Vec::new() }");
    assert_eq!(
        choose_with(&[(CORE, &derived)], &[(CORE, &derived)], &[(CORE, &new)]),
        "a b",
        "Debug shows it"
    );
}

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
fn a_new_override_selects_who_ran_the_default_method()
{
    let new = "    /*@a*/fn open(&self)\n    {\n        /*@a*/start();\n    }\n";
    let with_close = format!("{new}\n    fn close(&self) {{}}\n");
    assert_eq!(edit(METHODS, new, &with_close), "c");
}

/// #1433: the line rules of #1383 chose nothing here.
#[test]
fn a_new_private_method_selects_the_calls_it_takes_over()
{
    let method =
        "impl Engine\n{\n    fn to_string(&self) -> String\n    {\n        String::new()\n    }\n}\n\nimpl Port for Engine";
    assert_eq!(edit(METHODS, "impl Port for Engine", method), "a", "d has no engine");
    assert_eq!(
        edit(METHODS, "impl Port for Engine", &method.replace("to_string", "brand_new")),
        ""
    );
}

#[test]
fn a_new_function_selects_who_used_the_name_from_a_glob_import()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let source = "
use super::*;

/*@b*/fn call()
{
    /*@b*/shared();
}
";
    let parent = "/*@b c*/pub fn shared()\n{\n    /*@b c*/work();\n}\n";
    let old = [(CORE, parent), (child, source)];
    let new = format!("{source}\nfn shared() {{}}\n");
    assert_eq!(choose_with(&old, &old, &[(child, &new)]), "b");
}

#[test]
fn a_removed_function_selects_who_called_it()
{
    assert_eq!(edit(CALLS, "/*@a b*/pub fn outer", "pub fn renamed"), "a b");
}

#[test]
fn a_changed_import_selects_who_says_the_name()
{
    let source = "
use crate::fast::run;

/*@a*/fn one()
{
    /*@a*/run();
}

/*@b*/fn two()
{
    /*@b*/walk();
}
";
    assert_eq!(edit(source, "crate::fast::run", "crate::slow::run"), "a");
    assert_eq!(
        edit(source, "use crate::fast::run;", "use crate::fast::run;\nuse std::fmt::Write;"),
        ""
    );
}

#[test]
fn a_changed_macro_selects_who_ran_its_code()
{
    let source = "
macro_rules! command {
    ($name:ident) => {
        impl Command for $name {
            /*@a b*/fn run(&self) { /*@a b*/go(); }
        }
    };
}

command!(Next);

/*@c*/fn other()
{
    /*@c*/go();
}
";
    assert_eq!(edit(source, "go(); }", "stop(); }"), "a b");
}

#[test]
fn tests_are_named_because_the_map_may_not_have_them()
{
    let source = "
#[cfg(test)]
mod tests
{
    #[test]
    /*@a*/fn steps()
    {
        /*@a*/assert_eq!(1, 1);
    }
}
";
    assert_eq!(edit(source, "assert_eq!(1, 1)", "assert_eq!(2, 2)"), "a +steps");
    assert_eq!(
        edit(source, "    #[test]", "    #[test]\n    fn new() {}\n\n    #[test]"),
        "+new"
    );
}

#[test]
fn what_nothing_can_answer_runs_everything()
{
    let all = |answer: String| assert!(answer.starts_with("all: "), "{answer:?}");
    all(edit(CALLS, "/*@a b*/pub fn", "#[cfg(unix)]\npub fn"));
    all(edit(CALLS, "\n/*@a b*/pub fn", "#![feature(never_type)]\npub fn"));
    all(edit(CALLS, "{\n", "{{\n"));
}

// ---- Found by review of #1434: each of these once chose too few tests ----

#[test]
fn a_macro_used_in_another_file_selects_its_callers()
{
    let source = "macro_rules! sizes {\n    ($n:expr) => {\n        $n + 1\n    };\n}\npub(crate) use sizes;\n";
    let user =
        "/*@a*/fn one()\n{\n    /*@a*/check(crate::engine::sizes!(3));\n}\n\n/*@b*/fn two()\n{\n    /*@b*/check(3);\n}\n";
    let other = "crates/ferros-core/src/other.rs";
    let old = [(CORE, source), (other, user)];
    assert_eq!(choose_with(&old, &old, &[(CORE, &source.replace("+ 1", "+ 2"))]), "a");
}

#[test]
fn a_new_macro_selects_the_calls_it_takes_over()
{
    let source = "/*@a*/fn one()\n{\n    /*@a*/debug!(\"x\");\n}\n";
    let new = format!("macro_rules! debug {{\n    ($x:expr) => {{}};\n}}\n{source}");
    assert_eq!(choose_with(&[(CORE, source)], &[(CORE, source)], &[(CORE, &new)]), "a");
}

#[test]
fn docs_that_a_derive_reads_count()
{
    let source = "
#[derive(Debug, Parser)]
struct Cli
{
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command
{
    /// Attach to a process.
    Attach
    {
        /// Its number.
        pid: u32,
    },
}

/*@a*/fn main()
{
    /*@a*/run(Cli::parse());
}

/*@b*/fn docs() -> String
{
    /*@b*/Cli::command().render()
}

/*@c*/fn other()
{
    /*@c*/run(1);
}
";
    assert_eq!(edit(source, "Attach to a", "Attach to one"), "a b");
    assert_eq!(edit(source, "Its number", "The number"), "a b");
    let plain = source.replace(", Parser", "").replace(", Subcommand", "");
    assert_eq!(edit(&plain, "Attach to a", "Attach to one"), "", "nobody reads these");
}

#[test]
fn docs_in_a_macro_call_count()
{
    let source = "
commands! {
    /// Runs on.
    /*@a*/go => run,
}
";
    assert_eq!(edit(source, "Runs on", "Continues"), "a");
}

#[test]
fn a_new_arm_is_only_out_of_reach_for_a_new_variant()
{
    let arm = |pattern: &str| {
        let source = "pub enum Kind\n{\n    Over,\n    Into,\n}\n".to_owned() + BRANCHES;
        edit(
            &source,
            "        Kind::Over =>",
            &format!("        {pattern} => 0,\n        Kind::Over =>"),
        )
    };
    assert_eq!(arm("errnos::BAD_FORMAT"), "b c", "a constant");
    assert_eq!(arm("ErrorKind::StaleHandle"), "b c", "a variant of another crate");
    assert_eq!(arm("Kind::LATEST"), "b c", "an associated constant");
}

#[test]
fn a_cfg_on_a_module_and_the_header_of_an_extern_block_run_everything()
{
    let all = |answer: String| assert!(answer.starts_with("all: "), "{answer:?}");
    let module = "#[cfg(unix)]\nmod host\n{\n    /*@a*/pub fn name() {}\n}\n";
    all(edit(module, "cfg(unix)", "cfg(windows)"));
    all(edit(module, "#[cfg(unix)]\n", ""));
    assert_eq!(edit(module, "mod host", "pub mod host"), "");
    let block = "#[link(name = \"a\")]\nextern \"C\"\n{\n    fn call();\n}\n";
    all(edit(block, "\"a\"", "\"b\""));
    all(edit(block, "\"C\"", "\"C-unwind\""));
}

#[test]
fn an_item_moved_into_a_module_with_a_cfg_runs_everything()
{
    let source = "const LIMIT: u8 = 1;\n\n/*@a*/fn one()\n{\n    /*@a*/run(LIMIT);\n}\n";
    let moved = "#[cfg(unix)]\nmod host\n{\n    const LIMIT: u8 = 1;\n}\n\n/*@a*/fn one()\n{\n    /*@a*/run(LIMIT);\n}\n";
    assert!(choose_with(&[(CORE, source)], &[(CORE, source)], &[(CORE, moved)]).starts_with("all: "));
}

#[test]
fn an_import_that_now_means_another_item_selects_who_says_the_name()
{
    let own = "crates/ferros-core/src/clock.rs";
    let clock = "pub struct Instant;\npub struct Fast;\npub struct Slow;\n";
    let user = "
use std::time::Instant;
use crate::clock::Fast as Pick;
use log::debug;

/*@a*/fn now() -> Instant
{
    /*@a*/Instant::now()
}

/*@b*/fn pick()
{
    /*@b*/run(Pick);
}

/*@c*/fn say()
{
    /*@c*/debug!(\"x\");
}

/*@d*/fn far()
{
    /*@d*/other::Instant::now();
}
";
    let old = [(own, clock), (CORE, user)];
    let with = |from: &str, to: &str| choose_with(&old, &old, &[(CORE, &user.replacen(from, to, 1))]);
    assert_eq!(
        with("std::time::Instant", "crate::clock::Instant"),
        "a",
        "d says which one it means"
    );
    assert_eq!(with("clock::Fast as", "clock::Slow as"), "b");
    assert_eq!(with("use log::debug;", "use tracing::debug;"), "c");
    let prelude = "/*@a*/fn one() -> Result\n{\n    /*@a*/run()\n}\n";
    let error = "crates/ferros-core/src/error.rs";
    let old = [(error, "pub type Result = u8;\n"), (CORE, prelude)];
    let new = format!("use crate::error::Result;\n{prelude}");
    assert_eq!(choose_with(&old, &old, &[(CORE, &new)]), "a", "it was another one before");
}

#[test]
fn an_import_that_follows_a_moved_item_selects_nothing()
{
    let (one, two) = ("crates/ferros-core/src/one.rs", "crates/ferros-core/src/two.rs");
    let user = "use crate::one::Fast;\n\n/*@a*/fn pick()\n{\n    /*@a*/run(Fast);\n}\n";
    let old = [(one, "pub struct Fast;\n"), (two, ""), (CORE, user)];
    let new = [(one, ""), (two, "pub struct Fast;\n"), (CORE, &*user.replace("one", "two"))];
    assert_eq!(choose_with(&old, &old, &new), "");
}

#[test]
fn a_changed_number_of_a_variant_also_moves_the_later_ones()
{
    let source = "
enum Level
{
    Low = 1,
    Mid,
    High,
}

/*@a*/fn low() -> Level
{
    /*@a*/Level::Low
}

/*@b*/fn high() -> u8
{
    /*@b*/Level::High as u8
}
";
    assert_eq!(edit(source, "Low = 1", "Low = 5"), "a b");
}

#[test]
fn what_a_trait_impl_sets_selects_who_reads_it_through_the_trait()
{
    let source = "
trait Policy
{
    type Out;
    const LIMIT: u8 = 1;
}

struct Strict;

impl Policy for Strict
{
    type Out = u8;
    const LIMIT: u8 = 2;
}

/*@a*/fn check<P: Policy>() -> bool
{
    /*@a*/P::LIMIT > 1
}

/*@b*/fn make<P: Policy>()
{
    /*@b*/run(P::Out::default());
}

/*@c*/fn start()
{
    /*@c*/run(1);
}
";
    let limit = "    const LIMIT: u8 = 2;\n";
    assert_eq!(edit(source, limit, ""), "a", "removed");
    let without = source.replace(limit, "");
    assert_eq!(
        edit(&without, "type Out = u8;\n", &format!("type Out = u8;\n{limit}")),
        "a",
        "new"
    );
    assert_eq!(edit(source, "type Out = u8", "type Out = u16"), "b", "nobody builds a Strict");
}

#[test]
fn a_type_whose_value_the_compiler_built_or_that_is_only_measured_counts()
{
    let source = "
struct Table
{
    size: u8,
}

impl Table
{
    const fn new() -> Self
    {
        Self { size: 1 }
    }
}

static TABLE: Table = Table::new();

/*@a*/fn size() -> u8
{
    /*@a*/TABLE.size
}

struct Header
{
    magic: u32,
}

struct Page
{
    header: Header,
}

/*@b*/fn room() -> usize
{
    /*@b*/size_of::<Header>()
}

/*@c*/fn page() -> usize
{
    /*@c*/size_of::<Page>()
}

/*@d*/fn read(bytes: &[u8]) -> usize
{
    /*@d*/parse_as::<Header>(bytes)
}

/*@*/fn parse_as<T>(bytes: &[u8]) -> usize
{
    /*@*/bytes.len() / size_of::<T>()
}
";
    assert_eq!(edit(source, "size: u8", "size: u16"), "a");
    assert_eq!(edit(source, "magic: u32", "magic: u64"), "b c d");
}

#[test]
fn an_unknown_function_is_followed_through_another_name()
{
    let helpers = "crates/ferros-core/src/helpers.rs";
    let user = "
use crate::helpers::{Tool as Gear, helper as aid};

/*@a*/fn one()
{
    /*@a*/aid(1);
}

/*@b*/fn two()
{
    /*@b*/Gear::new();
}
";
    let old =
        "pub fn helper(x: u8)\n{\n    run(x);\n}\n\npub struct Tool;\n\nimpl Tool\n{\n    pub fn new()\n    {\n        \
         make();\n    }\n}\n";
    let files = [(helpers, old), (CORE, user)];
    let with = |from: &str, to: &str| choose_with(&[(CORE, user)], &files, &[(helpers, &old.replace(from, to))]);
    assert_eq!(with("run(x)", "run(x + 1)"), "a");
    assert_eq!(with("make()", "make(1)"), "b");
}

#[test]
fn a_constant_named_in_a_format_string_counts()
{
    let source = "
const LIMIT: u8 = 1;

/*@a*/fn say() -> String
{
    /*@a*/format!(\"at most {LIMIT:>3}\")
}

/*@b*/fn other() -> &str
{
    /*@b*/\"LIMIT\"
}
";
    assert_eq!(edit(source, "u8 = 1", "u8 = 2"), "a");
}

// ---- Found by the second review of #1434 ----

#[test]
fn a_documented_public_constant_selects_its_users_in_other_files()
{
    let user = "/*@a*/fn one()\n{\n    /*@a*/check(crate::engine::LIMIT);\n}\n";
    let other = "crates/ferros-core/src/other.rs";
    for item in [
        "/// Docs.\npub const LIMIT: u8 = 1;\n",
        "#[rustfmt::skip]\npub(crate) static LIMIT: u8 = 1;\n",
        "/** Docs. */ pub const LIMIT: u8 = 1;\n",
    ] {
        let old = [(CORE, item), (other, user)];
        assert_eq!(choose_with(&old, &old, &[(CORE, &item.replace("= 1", "= 2"))]), "a", "{item}");
    }
    let private = [(CORE, "/// Docs.\nconst LIMIT: u8 = 1;\n"), (other, user)];
    assert_eq!(choose_with(&private, &private, &[(CORE, "const LIMIT: u8 = 2;\n")]), "");
}

#[test]
fn a_private_import_also_matters_to_child_modules()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let named = "use super::merge;\n\n/*@b*/fn call()\n{\n    /*@b*/merge(1);\n}\n";
    let glob = "use super::*;\n\n/*@b*/fn call()\n{\n    /*@b*/merge(1);\n}\n";
    let path = "/*@b*/fn call()\n{\n    /*@b*/super::merge(1);\n}\n";
    let parent = "use crate::events::merge;\n\n/*@a*/fn own()\n{\n    /*@a*/merge(2);\n}\n";
    let new = parent.replace("events::merge", "events::split as merge");
    for source in [named, glob, path] {
        let old = [(CORE, parent), (child, source)];
        assert_eq!(choose_with(&old, &old, &[(CORE, &new)]), "a b", "{source}");
    }
    let inline = format!("{parent}\nmod tests\n{{\n    /*@c*/fn t()\n    {{\n        /*@c*/super::merge(3);\n    }}\n}}\n");
    assert_eq!(edit(&inline, "events::merge", "events::split as merge"), "a c");
}

#[test]
fn a_variant_named_through_a_parents_or_a_functions_glob_is_a_value()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let parent = "use Kind::*;\n\npub enum Kind\n{\n    Over(u8),\n    Into,\n}\n";
    let user = "use super::*;\n\n/*@a*/fn make()\n{\n    /*@a*/run(Over(1));\n}\n";
    let old = [(CORE, parent), (child, user)];
    let new = parent.replace("Over(u8)", "Over(u16)");
    assert_eq!(choose_with(&old, &old, &[(CORE, &new)]), "a");
    let local = "
pub enum Kind
{
    Over(u8),
    Into,
}

/*@a*/fn make()
{
    use Kind::*;
    /*@a*/run(Over(1));
}

/*@b*/fn other()
{
    use Kind as K;
    /*@b*/run(K::Over(1));
}
";
    assert_eq!(edit(local, "Over(u8)", "Over(u16)"), "a b");
}

#[test]
fn a_changed_type_selects_who_infers_from_it_earlier()
{
    let source = "
pub struct Version
{
    major: u32,
}

/*@a b*/fn parse(text: &str) -> Option<Version>
{
    let major = /*@a b*/text.parse().ok()?;
    /*@a*/Some(Version { major })
}

/*@c d*/fn show(text: &str)
{
    let at = /*@c d*/match text.parse() {
        Ok(at) => /*@c*/at,
        Err(_) => /*@d*/return,
    };
    /*@c*/print(at);
}

/*@c*/fn print(at: u32)
{
    /*@c*/run(at);
}

/*@e*/fn fixed() -> Version
{
    /*@e*/Version { major: 1 }
}
";
    assert_eq!(edit(source, "major: u32", "major: u8"), "a b e", "b fails to parse");
    assert_eq!(edit(source, "print(at: u32)", "print(at: u8)"), "c d", "d fails to parse");
}

#[test]
fn a_cfg_inside_a_function_counts_for_everyone_who_enters_it()
{
    let source = "
/*@a b*/fn stop()
{
    #[cfg(test)]
    /*@a*/hook();
    let next = 1;
    run(next);
}
";
    assert_eq!(edit(source, "    #[cfg(test)]\n", ""), "a b");
    assert_eq!(edit(source, "next = 1", "next = 2"), "a b", "b's build has no hook");
}

#[test]
fn a_constant_that_is_a_format_width_counts()
{
    let source = "const WIDTH: usize = 3;\n\n/*@a*/fn say() -> String\n{\n    /*@a*/format!(\"{:>WIDTH$}\", 1)\n}\n";
    assert_eq!(edit(source, "= 3", "= 4"), "a");
}

#[test]
fn a_const_fn_in_an_array_length_counts()
{
    let source = "
const fn width(of: usize) -> usize
{
    of + 1
}

/*@a*/fn room()
{
    let room = /*@a*/[0_u8; width(3)];
    fill(&[1, 2]);
}

/*@b*/fn other()
{
    /*@b*/run(&[1]);
}
";
    assert_eq!(edit(source, "of + 1", "of + 2"), "a");
}

#[test]
fn a_default_that_serde_or_a_bound_asks_for_counts()
{
    let serde = "
#[derive(Default)]
pub struct Limits
{
    depth: u8,
}

#[derive(Deserialize)]
pub struct Config
{
    #[serde(default)]
    limits: Limits,
}

/*@a*/fn load(text: &str) -> Config
{
    /*@a*/serde_json::from_str::<Config>(text)
}
";
    assert_eq!(edit(serde, "depth: u8", "depth: u16"), "a");
    let bound = "
#[derive(Default)]
pub struct Limits
{
    depth: u8,
}

pub struct Slot<T>(T);

impl<T: Default> Slot<T>
{
    /*@a*/fn empty() -> Self
    {
        /*@a*/Self(T::default())
    }
}

/*@a*/fn slot() -> Slot<Limits>
{
    /*@a*/Slot::empty()
}
";
    assert_eq!(edit(bound, "depth: u8", "depth: u16"), "a");
}

#[test]
fn a_nested_function_nobody_ran_does_not_hide_the_block_around_it()
{
    let source = "
/*@a*/fn outer(deep: bool)
{
    if /*@a*/deep {
        /*@*/fn inner() { /*@*/run(); }
        const LIMIT: u8 = 1;
        let x = LIMIT;
    }
}
";
    assert_eq!(edit(source, "LIMIT: u8 = 1", "LIMIT: u8 = 2"), "a");
}

#[test]
fn a_new_arm_for_a_foreign_enum_of_the_same_name_can_match()
{
    let old = "use std::io;\n\npub enum Kind\n{\n    Over,\n    Into,\n}\n".to_owned() + BRANCHES;
    let with = |arm: &str| {
        let new = old.replace("    Into,\n}", "    Into,\n    Brand,\n}").replace(
            "        Kind::Over =>",
            &format!("        {arm} => 0,\n        Kind::Over =>"),
        );
        choose_with(&[(CORE, &old)], &[(CORE, &old)], &[(CORE, &new)])
    };
    assert_eq!(with("io::Kind::Brand"), "b c");
    assert_eq!(with("crate::engine::Kind::Brand"), "");
}

#[test]
fn a_layout_asked_for_through_a_generic_type_counts()
{
    let source = "
struct Header
{
    magic: u32,
}

struct Reader<T>(T);

/*@a*/fn width() -> usize
{
    /*@a*/Reader::<Header>::width()
}

/*@b*/fn layout() -> Layout
{
    /*@b*/Layout::new::<Header>()
}

/*@c*/fn named(ty: &Type, header: Header)
{
    /*@c*/run(ty.type_name, TypeId(3), size_of(header));
}

/*@d*/fn field(header: Header) -> Shown
{
    /*@d*/Shown { type_name: 1 }
}
";
    assert_eq!(edit(source, "magic: u32", "magic: u64"), "a b c");
    assert_eq!(
        edit(&source.replace(", size_of(header)", ""), "magic: u32", "magic: u64"),
        "a b"
    );
}

#[test]
fn a_change_of_visibility_alone_selects_nothing()
{
    assert_eq!(edit(BRANCHES, "pub fn step", "pub(super) fn step"), "");
    assert_eq!(edit(BRANCHES, "pub fn step", "fn step"), "");
    assert_eq!(edit(NAMES, "const LIMIT", "pub(crate) const LIMIT"), "");
    assert_eq!(edit(NAMES, "    room: [u8", "    pub room: [u8"), "");
    let method =
        "impl Engine\n{\n    fn to_string(&self) -> String\n    {\n        String::new()\n    }\n}\n\nimpl Port for Engine";
    let old = METHODS.replace("impl Port for Engine", method);
    let cli = "use ferros_core::engine::Engine;\n\n/*@a*/fn describe(engine: &Engine) -> String\n{\n    \
               /*@a*/engine.to_string()\n}\n";
    let files = [(CORE, &*old), (CLI, cli)];
    let new = old.replace("    fn to_string", "    pub fn to_string");
    assert_eq!(choose_with(&files, &files, &[(CORE, &new)]), "a", "it was Display's before");
}

// ---- Found by the third review of #1434 ----

#[test]
fn a_type_that_serde_writes_for_another_one_counts()
{
    let source = "
#[derive(Serialize)]
#[serde(remote = \"Stop\")]
struct StopV1
{
    code: u8,
}

#[derive(Serialize)]
struct Event
{
    #[serde(with = \"StopV1\")]
    stop: Stop,
}

/*@a*/fn direct(stop: &Stop)
{
    /*@a*/StopV1::serialize(stop, out());
}

/*@b*/fn event(stop: Stop) -> Event
{
    /*@b*/Event { stop }
}

/*@c*/fn other()
{
    /*@c*/run();
}
";
    assert_eq!(
        edit(source, "    code: u8", "    #[serde(rename = \"x\")]\n    code: u8"),
        "a b"
    );
}

#[test]
fn an_error_that_from_makes_of_another_one_counts()
{
    let source = "
#[derive(Debug, Error)]
pub enum LookupError
{
    #[error(\"no {0}\")]
    Missing(u8),
}

#[derive(Debug, Error)]
pub enum EngineError
{
    #[error(transparent)]
    Lookup(#[from] LookupError),
    #[error(\"io\")]
    Io(#[from] std::io::Error),
    #[error(\"other\")]
    Other,
}

/*@a*/fn find() -> std::result::Result<u8, LookupError>
{
    /*@a*/Err(LookupError::Missing(1))
}

/*@a b*/fn step() -> Result<u8, EngineError>
{
    Ok(/*@a b*/find()?)
}

/*@c*/fn read() -> Result<u8, EngineError>
{
    Ok(/*@c*/load()?)
}

/*@d*/fn other() -> EngineError
{
    /*@d*/EngineError::Other
}
";
    assert_eq!(
        edit(source, "#[error(transparent)]", "#[error(\"lookup: {0}\")]"),
        "a",
        "who had one"
    );
    assert_eq!(
        edit(source, "#[error(\"io\")]", "#[error(\"IO\")]"),
        "a b c",
        "anyone may have had one"
    );
    assert_eq!(edit(source, "#[error(\"other\")]", "#[error(\"OTHER\")]"), "d");
}

#[test]
fn a_default_asked_for_with_its_type_counts()
{
    let source = "
#[derive(Default)]
struct Values
{
    depth: u8,
}

struct Store;

impl Store
{
    /*@a*/fn extension<T: Default>(&self) -> T
    {
        /*@a*/T::default()
    }
}

/*@a*/fn values(store: &Store)
{
    /*@a*/run(store.extension::<Values>());
}
";
    assert_eq!(edit(source, "#[derive(Default)]\n", ""), "a", "a handwritten one may do more");
}

#[test]
fn a_statement_that_a_later_one_was_reached_after_was_reached()
{
    let source = "
/*@a b*/fn spawn()
{
    /*@*/before();
    if /*@*/child() {
        /*@*/exec();
    }
    let x = match /*@*/parent() {
        1 => /*@*/one(),
        _ => /*@*/other(),
    };
    /*@a*/after();
}
";
    assert_eq!(
        edit(source, "before()", "before(1)"),
        "a",
        "a fork can lose the counts between"
    );
    assert_eq!(edit(source, "parent()", "parent(1)"), "a");
    assert_eq!(edit(source, "other()", "other(1)"), "a", "nor is it known which arm ran");
    assert_eq!(edit(source, "after()", "after(1)"), "a");
    let deeper = "
/*@a b*/fn spawn() -> u8
{
    match /*@*/wait() {
        1 => /*@*/one(),
        _ => {
            /*@*/check();
            if /*@*/early() {
                /*@a*/return 1;
            }
            /*@*/late()
        }
    }
}
";
    assert_eq!(edit(deeper, "one()", "one(1)"), "a");
    assert_eq!(edit(deeper, "check()", "check(1)"), "a");
}

#[test]
fn two_functions_of_one_name_are_told_apart()
{
    let source = "
#[cfg(not(test))]
/*@a*/fn resume()
{
    /*@a*/really();
}

#[cfg(test)]
/*@b*/fn resume()
{
    /*@b*/hook();
}
";
    assert_eq!(edit(source, "hook()", "hook(1)"), "b");
    assert_eq!(edit(source, "really()", "really(1)"), "a");
    let old = source.replace("hook()", "hook(0)");
    let new = source.replace("hook()", "hook(1)");
    assert_eq!(
        choose_with(&[(CORE, source)], &[(CORE, &old)], &[(CORE, &new)]),
        "a b",
        "neither is certain"
    );
}

#[test]
fn an_unknown_function_is_followed_through_a_string_or_runs_everything()
{
    let recorded = "
#[derive(Serialize)]
struct Entry
{
    #[serde(skip_serializing_if = \"is_unset\")]
    pinned: bool,
}

/*@a*/fn entry() -> Entry
{
    /*@a*/Entry { pinned: true }
}
";
    let old = format!("{recorded}\nfn is_unset(pinned: &bool) -> bool\n{{\n    !pinned\n}}\n");
    let new = old.replace("    !pinned\n", "    *pinned\n");
    assert_eq!(choose_with(&[(CORE, recorded)], &[(CORE, &old)], &[(CORE, &new)]), "a");
    let (old, new) = (old.replace("\"is_unset\"", "\"x\""), new.replace("\"is_unset\"", "\"x\""));
    assert!(choose_with(&[(CORE, recorded)], &[(CORE, &old)], &[(CORE, &new)]).starts_with("all: "));
}

#[test]
fn a_child_that_renames_its_parents_import_sees_the_change()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let source = "use super::merge as join;\n\n/*@b*/fn call()\n{\n    /*@b*/join(1);\n}\n";
    let parent = "use crate::events::merge;\n\n/*@a*/fn own()\n{\n    /*@a*/merge(2);\n}\n";
    let old = [(CORE, parent), (child, source)];
    let new = parent.replace("events::merge", "events::split as merge");
    assert_eq!(choose_with(&old, &old, &[(CORE, &new)]), "a b");
}

#[test]
fn a_statement_that_gives_an_earlier_parse_its_type_counts_from_there()
{
    let source = "
/*@a b*/fn read(text: &str) -> Option<()>
{
    let at = /*@a b*/text.parse().ok()?;
    /*@a*/small(at);
    /*@a*/log(1);
    Some(())
}
";
    assert_eq!(edit(source, "small(at)", "large(at)"), "a b", "b fails to parse");
    assert_eq!(edit(source, "log(1)", "log(2)"), "a b");
    assert_eq!(
        edit(&source.replace("parse()", "parse::<u8>()"), "small(at)", "large(at)"),
        "a"
    );
}

#[test]
fn a_method_that_becomes_visible_further_out_can_take_over_there()
{
    let method = "impl Engine\n{\n    pub(super) fn to_string(&self) -> String\n    {\n        String::new()\n    \
                  }\n}\n\nimpl Port for Engine";
    let old = METHODS.replace("impl Port for Engine", method);
    let cli = "use ferros_core::engine::Engine;\n\n/*@a*/fn describe(engine: &Engine) -> String\n{\n    \
               /*@a*/engine.to_string()\n}\n";
    let files = [(CORE, &*old), (CLI, cli)];
    for wider in ["pub fn", "pub(crate) fn"] {
        let new = old.replace("pub(super) fn", wider);
        let expected = if wider == "pub fn" { "a" } else { "" };
        assert_eq!(choose_with(&files, &files, &[(CORE, &new)]), expected, "{wider}");
    }
}

#[test]
fn a_type_through_an_alias_of_an_alias_is_found()
{
    let source = TYPES.to_owned()
        + "\ntype First = Options;\ntype Second = First;\n\n/*@d*/fn far()\n{\n    /*@d*/run(Second { mode: Mode::Fast \
           });\n}\n";
    assert_eq!(edit(&source, "    mode: Mode,", "    mode: Box<Mode>,"), "d e");
}

#[test]
fn what_only_the_compiler_minds_selects_nothing()
{
    assert_eq!(edit(NAMES, "const fn width", "fn width"), "");
    assert_eq!(edit(TYPES, "#[derive(Debug", "#[non_exhaustive]\n#[derive(Debug"), "");
    assert_eq!(edit(TYPES, "PartialEq, Default", "PartialEq, Serialize, Default"), "");
}

// ---- Found by the final score of #1434 ----

#[test]
fn a_name_after_a_negation_or_a_mut_is_a_use()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let source = "
use super::*;

/*@a*/fn negated()
{
    if /*@a*/!shared() {
        /*@a*/run();
    }
}

/*@b*/fn borrowed()
{
    /*@b*/run(&mut SHARED);
}
";
    let parent = "/*@a*/pub fn shared() -> bool\n{\n    /*@a*/true\n}\n\npub static mut SHARED: u8 = 1;\n";
    let old = [(CORE, parent), (child, source)];
    let with = |item: &str| choose_with(&old, &old, &[(child, &format!("{source}\n{item}\n"))]);
    assert_eq!(with("fn shared() -> bool { false }"), "a");
    assert_eq!(with("static mut SHARED: u8 = 2;"), "b");
    assert_eq!(choose_with(&old, &old, &[(CORE, &parent.replace("= 1", "= 2"))]), "b");
}

#[test]
fn a_constant_in_a_type_reaches_who_measures_it()
{
    let source = "
const LENGTH: usize = 4;

struct Header
{
    room: [u8; LENGTH],
}

/*@a*/fn size() -> usize
{
    /*@a*/size_of::<Header>()
}
";
    assert_eq!(edit(source, "usize = 4", "usize = 5"), "a");
}

#[test]
fn a_helper_that_is_generic_over_what_it_reads_can_fail_by_its_type()
{
    let source = "
/*@a b*/fn decode<T: DeserializeOwned>(text: &str) -> Option<T>
{
    /*@a b*/serde_json::from_str(text).ok()
}

/*@a b*/fn read(text: &str) -> Option<()>
{
    let at = /*@a b*/decode(text)?;
    /*@a*/small(at);
    Some(())
}
";
    assert_eq!(edit(source, "small(at)", "large(at)"), "a b");
}

#[test]
fn an_error_converted_behind_another_name_counts()
{
    let source = "
#[derive(Debug, Error)]
pub enum EngineError
{
    #[error(\"io\")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, EngineError>;
";
    let user = "
use crate::engine::{EngineError, Result as EngineResult};

/*@a*/fn renamed() -> EngineResult<u8>
{
    Ok(/*@a*/load()?)
}

/*@b*/fn closure() -> u8
{
    let go = || -> EngineResult<u8> { Ok(/*@b*/load()?) };
    go().unwrap_or(0)
}

/*@c*/fn direct() -> String
{
    /*@c*/EngineError::from(load()).to_string()
}

/*@d*/fn other() -> Option<u8>
{
    Some(/*@d*/find()?)
}
";
    let other = "crates/ferros-core/src/other.rs";
    let old = [(CORE, source), (other, user)];
    assert_eq!(
        choose_with(&old, &old, &[(CORE, &source.replace("\"io\"", "\"IO\""))]),
        "a b c"
    );
}

#[test]
fn an_impl_for_other_types_or_builds_counts()
{
    let source = "
struct Wide<T>(T);

impl Port for Wide<u8>
{
    /*@a*/fn open(&self)
    {
        /*@a*/start();
    }
}

impl Engine
{
    /*@b*/fn go(&self)
    {
        /*@b*/start();
    }
}

#[cfg(test)]
impl Engine
{
    /*@c*/fn hook(&self) {}
}
";
    assert_eq!(edit(source, "Port for Wide<u8>", "Port for Wide<u16>"), "a");
    let go = "    /*@b*/fn go(&self)\n    {\n        /*@b*/start();\n    }\n";
    let moved = source
        .replace(go, "")
        .replace("    /*@c*/fn hook", &format!("{go}\n    /*@c*/fn hook"));
    assert!(choose_with(&[(CORE, source)], &[(CORE, source)], &[(CORE, &moved)]).starts_with("all: "));
}

#[test]
fn an_item_that_becomes_public_can_take_a_name_of_the_prelude()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let source = "use super::*;\n\n/*@a*/fn call()\n{\n    /*@a*/drop(1);\n}\n";
    let parent = "mod inner\n{\n    fn drop(x: u8) {}\n}\n\npub use inner::*;\n";
    let old = [(CORE, parent), (child, source)];
    assert_eq!(
        choose_with(&old, &old, &[(CORE, &parent.replace("    fn drop", "    pub fn drop"))]),
        "a"
    );
}
