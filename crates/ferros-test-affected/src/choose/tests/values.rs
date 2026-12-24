//! The places that build a value of a type, or measure it, without a word that says so.

use super::*;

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

#[test]
fn a_type_through_an_alias_of_an_alias_is_found()
{
    let source = TYPES.to_owned()
        + "\ntype First = Options;\ntype Second = First;\n\n/*@d*/fn far()\n{\n    /*@d*/run(Second { mode: Mode::Fast \
           });\n}\n";
    assert_eq!(edit(&source, "    mode: Mode,", "    mode: Box<Mode>,"), "d e");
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
