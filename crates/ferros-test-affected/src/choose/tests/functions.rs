//! A changed function: which of its statements a change can matter to.

use super::*;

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
