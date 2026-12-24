//! A function the map does not know: who calls it, by name.

use super::*;

#[test]
fn a_function_the_map_does_not_know_selects_its_callers()
{
    let old = format!("{CALLS}\nfn helper(count: u8) -> u8\n{{\n    count\n}}\n");
    let new = old.replace("    count\n", "    count + 1\n");
    assert_eq!(choose_with(&[(CORE, CALLS)], &[(CORE, &old)], &[(CORE, &new)]), "b");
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
