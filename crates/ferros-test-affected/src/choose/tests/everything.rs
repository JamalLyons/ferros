//! What the map cannot answer, `cfg` above all: every test runs.

use super::*;

#[test]
fn what_nothing_can_answer_runs_everything()
{
    let all = |answer: String| assert!(answer.starts_with("all: "), "{answer:?}");
    all(edit(CALLS, "/*@a b*/pub fn", "#[cfg(unix)]\npub fn"));
    all(edit(CALLS, "\n/*@a b*/pub fn", "#![feature(never_type)]\npub fn"));
    all(edit(CALLS, "{\n", "{{\n"));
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
