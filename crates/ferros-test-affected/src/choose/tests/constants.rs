//! A changed constant or `const fn`: what names it, through other constants and types.

use super::*;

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
