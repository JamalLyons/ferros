//! A new, removed or changed import: who says the name and may now mean another item.

use super::*;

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
fn a_child_that_renames_its_parents_import_sees_the_change()
{
    let child = "crates/ferros-core/src/engine/child.rs";
    let source = "use super::merge as join;\n\n/*@b*/fn call()\n{\n    /*@b*/join(1);\n}\n";
    let parent = "use crate::events::merge;\n\n/*@a*/fn own()\n{\n    /*@a*/merge(2);\n}\n";
    let old = [(CORE, parent), (child, source)];
    let new = parent.replace("events::merge", "events::split as merge");
    assert_eq!(choose_with(&old, &old, &[(CORE, &new)]), "a b");
}
