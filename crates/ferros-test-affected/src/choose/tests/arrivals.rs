//! A new, removed or more visible name: the unchanged code whose calls it takes over.

use super::*;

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
