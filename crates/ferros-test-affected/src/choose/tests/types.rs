//! A changed type: which of its changes can matter, and to whom.

use super::*;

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
fn what_only_the_compiler_minds_selects_nothing()
{
    assert_eq!(edit(NAMES, "const fn width", "fn width"), "");
    assert_eq!(edit(TYPES, "#[derive(Debug", "#[non_exhaustive]\n#[derive(Debug"), "");
    assert_eq!(edit(TYPES, "PartialEq, Default", "PartialEq, Serialize, Default"), "");
}
