//! A changed or new macro, and what a macro call reads.

use super::*;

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
