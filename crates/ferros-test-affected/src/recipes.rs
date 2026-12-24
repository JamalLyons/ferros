//! Changes to files where only some parts matter to tests: the `JustFile` and the manifest of the
//! fixtures.

use std::collections::BTreeMap;

/// Recipes that run tests, or that those call.
const TEST_RECIPES: &[&str] = &["test", "test-integration"];

/// Whether a change to the `JustFile` can change how tests run: anything but recipes other than
/// the test recipes, and comments.
pub fn changes_test_runs(old: &str, new: &str) -> bool
{
    let (before, after) = (recipes(old), recipes(new));
    let differs = |name: &&String| before.get(*name) != after.get(*name);
    before
        .keys()
        .chain(after.keys())
        .filter(differs)
        .any(|name| name.is_empty() || TEST_RECIPES.contains(&name.as_str()))
}

/// By name, the lines of each recipe; under the empty name, the lines outside them.
fn recipes(text: &str) -> BTreeMap<String, Vec<&str>>
{
    let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut name = String::new();
    let mut attributes = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#')) {
        if line.starts_with([' ', '\t']) {
            found.entry(name.clone()).or_default().push(line);
            continue;
        }
        if line.starts_with('[') {
            attributes.push(line);
            continue;
        }
        // `name PARAM="default": dependencies`, not `name := value`.
        let head = line.split([' ', ':']).next().unwrap_or_default().trim_start_matches('@');
        let is_recipe = line.contains(':') && !line.contains(":=") && !line.starts_with("set ");
        name = if is_recipe { head.to_owned() } else { String::new() };
        let lines = found.entry(name.clone()).or_default();
        lines.append(&mut attributes);
        lines.push(line);
    }
    found
}

/// Whether the manifest only gained programs, which no old test can start.
pub fn only_adds_programs(old: &str, new: &str) -> bool
{
    let (before, after) = (tables(old), tables(new));
    let mut rest = after.iter();
    let kept = before.iter().all(|table| rest.any(|other| other == table));
    kept && after
        .iter()
        .filter(|table| !before.contains(table))
        .all(|table| table.first() == Some(&"[[bin]]"))
}

fn tables(text: &str) -> Vec<Vec<&str>>
{
    let mut tables = vec![Vec::new()];
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        if line.starts_with('[') && line.ends_with(']') {
            tables.push(Vec::new());
        }
        if let Some(table) = tables.last_mut() {
            table.push(line);
        }
    }
    tables
}

#[cfg(test)]
mod tests
{
    use super::*;

    const JUST: &str = "set shell := [\"sh\"]\nfixture_oldest := \"1.92\"\n\n# Docs.\n[positional-arguments]\ntest \
                        FILTER=\"\":\n    run\n\nlint:\n    clippy\n";

    #[test]
    fn only_the_test_recipes_and_settings_change_how_tests_run()
    {
        let edit = |from: &str, to: &str| changes_test_runs(JUST, &JUST.replacen(from, to, 1));
        assert!(!edit("    clippy", "    clippy --all"));
        assert!(!edit("# Docs.", "# Other docs."));
        assert!(!edit("lint:\n", "new:\n    echo\n\nlint:\n"));
        assert!(edit("    run", "    run --fast"));
        assert!(edit("[positional-arguments]\n", ""));
        assert!(edit("1.92", "1.93"));
    }

    #[test]
    fn a_new_program_changes_no_other()
    {
        let old = "[package]\nname = \"f\"\n\n[[bin]]\nname = \"a\"\n";
        assert!(only_adds_programs(old, &format!("{old}\n# New.\n[[bin]]\nname = \"b\"\n")));
        assert!(only_adds_programs(
            old,
            &old.replace("[[bin]]", "[[bin]]\nname = \"0\"\n\n[[bin]]")
        ));
        assert!(!only_adds_programs(old, &format!("{old}test = false\n")));
        assert!(!only_adds_programs(old, &format!("{old}\n[dependencies]\nlibc = \"1\"\n")));
        assert!(!only_adds_programs(old, "[package]\nname = \"f\"\n"));
    }
}
