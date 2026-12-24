//! The line-by-line rules of `scripts/test-affected-engine.sh` and its two awk programs, moved
//! over unchanged: classify each line of both versions, then look the changed ones up in a
//! version 1 map (function to test areas).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::git::Snapshot;

/// `<class> <name> <block>` of one line; the classes are those of `scripts/rust-lines.awk`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Line
{
    class: char,
    name: String,
    block: String,
}

fn line(class: char, name: &str, block: &str) -> Line
{
    Line {
        class,
        name: name.to_owned(),
        block: block.to_owned(),
    }
}

fn first_word(text: &str) -> &str
{
    let end = text
        .find(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
        .unwrap_or(text.len());
    text.get(..end).unwrap_or_default()
}

/// The item without its visibility.
fn without_visibility(text: &str) -> &str
{
    let Some(rest) = text.strip_prefix("pub") else { return text };
    let rest = if rest.starts_with('(') {
        rest.find(')').and_then(|end| rest.get(end + 1..)).unwrap_or(rest)
    } else {
        rest
    };
    rest.strip_prefix(' ').unwrap_or(text)
}

/// What stands before `fn` and the function's name, when `item` starts a function.
fn function(item: &str) -> Option<(&str, &str)>
{
    let mut rest = item;
    loop {
        if let Some(name) = rest.strip_prefix("fn ") {
            let name = first_word(name);
            return (!name.is_empty()).then(|| (item.get(..item.len() - rest.len()).unwrap_or_default(), name));
        }
        let word = ["default ", "const ", "async ", "unsafe ", "safe "]
            .iter()
            .find_map(|word| rest.strip_prefix(word));
        rest = if let Some(rest) = word {
            rest
        } else {
            let rest = rest.strip_prefix("extern ")?;
            match rest.strip_prefix('"') {
                Some(quoted) => quoted.get(quoted.find("\" ")? + 2..)?,
                None => rest,
            }
        };
    }
}

fn is_plain_mod(item: &str, ends: &[&str]) -> bool
{
    item.strip_prefix("mod ").is_some_and(|rest| {
        let name = rest.find(|letter: char| !(letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_'));
        let (name, end) = rest.split_at(name.unwrap_or(rest.len()));
        !name.is_empty() && ends.contains(&end)
    })
}

/// Where in a file the classifier is.
#[derive(Default)]
struct State
{
    function: Option<(usize, bool, Line)>,
    test_at: Option<usize>,
    in_use: bool,
    item: Option<(usize, bool, Line)>,
    after_cfg_test: bool,
    block: Option<(usize, usize)>,
    header: Option<String>,
    trait_class: Option<char>,
}

fn end_header(state: &mut State, header: &str)
{
    if state.trait_class == Some('R') {
        return;
    }
    if [" Drop for ", " Deref for ", " DerefMut for "]
        .iter()
        .any(|part| header.contains(part))
    {
        state.trait_class = Some('V');
    } else if header.contains(" for ") {
        state.trait_class = Some('M');
    }
}

/// `scripts/rust-lines.awk`.
fn classify(source: &str) -> Vec<Line>
{
    let mut lines: Vec<Line> = Vec::new();
    let mut state = State::default();
    let mut confused = false;
    for raw in source.lines() {
        let at = raw.len() - raw.trim_start_matches(' ').len();
        let text = raw.get(at..).unwrap_or_default().trim_end_matches([' ', '\t', '\r']);
        let new = next(&mut state, &mut lines, at, text, &mut confused);
        lines.push(new);
    }
    if state.function.is_some() || state.test_at.is_some() || state.item.is_some() || state.in_use || state.header.is_some()
    {
        confused = true;
    }
    if confused {
        lines.fill(line('X', "", ""));
    }
    lines
}

fn next(state: &mut State, lines: &mut [Line], at: usize, text: &str, confused: &mut bool) -> Line
{
    let item = without_visibility(text);
    let starts = |words: &[&str]| words.iter().any(|word| item.starts_with(word));
    let ends = |letters: &[char]| text.ends_with(letters);
    if let Some((from, body, class)) = state.function.clone() {
        if text.is_empty() {
            return class;
        }
        *confused |= at < from;
        if at > from {
            return class;
        }
        if body {
            if text.starts_with('}') {
                state.function = None;
            } else {
                *confused |= starts(&["fn", "impl", "mod", "use", "struct", "enum", "trait", "const", "static", "#["]);
            }
        } else if text == "{" {
            state.function = Some((from, true, class.clone()));
        } else if ends(&[';', '}']) {
            state.function = None;
        } else if ends(&['{']) {
            state.function = Some((from, true, class.clone()));
        } else {
            *confused |= ![")", "->", "where"].iter().any(|part| text.starts_with(part));
        }
        return class;
    }
    if let Some(from) = state.test_at {
        if at == from && text.starts_with('}') {
            state.test_at = None;
        }
        return line('T', "", "");
    }
    if state.in_use {
        state.in_use = !ends(&[';']);
        return line('U', "", "");
    }
    if let Some((from, wrapped, class)) = state.item.clone() {
        let closes = text.starts_with(')') && text.ends_with(';') && !text.contains('{');
        if (at == from && (ends(&[';', '}']) || closes)) || (wrapped && at == from + 4 && ends(&[';'])) {
            state.item = None;
        }
        return if text.starts_with("#[") { line('A', "", "") } else { class };
    }
    if text.is_empty() || text.starts_with("//") {
        return line('N', "", "");
    }
    if text == "#[cfg(test)]" {
        state.after_cfg_test = true;
        return line('A', "", "");
    }
    if std::mem::take(&mut state.after_cfg_test) && is_plain_mod(item, &["", " {"]) {
        state.test_at = Some(at);
        if let Some(last) = lines.last_mut() {
            *last = line('T', "", "");
        }
        return line('T', "", "");
    }
    outside(state, lines.len() + 1, at, text, item)
}

/// A line that starts something at the top level or in a block.
fn outside(state: &mut State, number: usize, at: usize, text: &str, item: &str) -> Line
{
    let starts = |words: &[&str]| words.iter().any(|word| item.starts_with(word));
    let ends = |letters: &[char]| text.ends_with(letters);
    let attribute = text.starts_with("#[") && text.ends_with(']');
    let inert = ["allow", "expect", "must_use", "doc"].iter().any(|word| {
        text.strip_prefix("#[")
            .and_then(|rest| rest.strip_prefix(word))
            .is_some_and(|rest| {
                rest.len() > 1 && !rest.starts_with(|letter: char| letter.is_ascii_alphanumeric() || letter == '_')
            })
    });
    if attribute && inert {
        return line('N', "", "");
    }
    if let Some(derives) = text.strip_prefix("#[derive(").and_then(|rest| rest.strip_suffix(")]")) {
        return line('E', &derives.replace(' ', ""), "");
    }
    if attribute {
        return line('A', "", "");
    }
    if item.starts_with("use ") || is_plain_mod(item, &[";"]) {
        state.in_use = !ends(&[';']);
        return line('U', "", "");
    }
    if let Some((before, name)) = function(item) {
        let mut class = if state.block.is_some() {
            state.trait_class.unwrap_or('F')
        } else {
            'F'
        };
        let block = match (class, state.block) {
            ('M', Some((_, header))) => header.to_string(),
            _ if text.starts_with("pub ") => "pub".to_owned(),
            _ => String::new(),
        };
        if before.contains("const ") {
            class = 'C';
        }
        let class = line(class, name, &block);
        if !ends(&[';', '}']) {
            state.function = Some((at, ends(&['{']), class.clone()));
        }
        return class;
    }
    if starts(&["impl ", "impl<", "trait ", "unsafe impl ", "unsafe impl<", "unsafe trait "]) {
        state.block = Some((at, number));
        state.trait_class = Some(if starts(&["trait ", "unsafe trait "]) { 'R' } else { 'F' });
        if ends(&['{', '}']) {
            end_header(state, text);
        } else {
            state.header = Some(text.to_owned());
        }
        if ends(&['}']) {
            state.block = None;
        }
        return line('H', "", "");
    }
    if let Some(mut header) = state.header.take() {
        header.push(' ');
        header.push_str(text);
        if ends(&['{', '}']) {
            end_header(state, &header);
        } else {
            state.header = Some(header);
        }
        return line('H', "", "");
    }
    if let Some((word, rest)) = item.split_once(' ')
        && matches!(word, "struct" | "enum" | "union" | "const" | "static" | "type")
    {
        let class = if matches!(word, "struct" | "enum" | "union") {
            'D'
        } else {
            'K'
        };
        let class = line(class, first_word(rest.strip_prefix("mut ").unwrap_or(rest)), "");
        if !ends(&[';', '}']) {
            state.item = Some((at, ends(&['=']), class.clone()));
        }
        return class;
    }
    if text == "{" || text == "}" {
        if text == "}" && state.block.is_some_and(|(from, _)| from == at) {
            state.block = None;
        }
        return line('H', "", "");
    }
    line('I', "", "")
}

/// `scripts/rust-uses.awk`: the name, visibility and full path of every import.
fn uses(source: &str, lines: &[Line]) -> BTreeSet<(String, String, String)>
{
    let mut found = BTreeSet::new();
    let mut item = String::new();
    for (text, line) in source.lines().zip(lines) {
        if line.class != 'U' {
            continue;
        }
        // awk splits at tabs, and the text is the fourth field.
        let text = text.split('\t').next().unwrap_or_default();
        let text = text
            .find("//")
            .and_then(|at| text.get(..at))
            .unwrap_or(text)
            .trim_matches(' ');
        if !item.is_empty() {
            item.push(' ');
        }
        item.push_str(text);
        if let Some(whole) = item.strip_suffix(';') {
            let bare = without_visibility(whole);
            let seen = if bare.len() == whole.len() { "private" } else { "pub" };
            if let Some(name) = bare.strip_prefix("mod ") {
                found.insert((name.to_owned(), seen.to_owned(), bare.to_owned()));
            } else {
                expand("", bare.get(4..).unwrap_or_default(), seen, &mut found);
            }
            item.clear();
        }
    }
    found
}

fn expand(prefix: &str, tree: &str, seen: &str, found: &mut BTreeSet<(String, String, String)>)
{
    let tree = tree.trim_matches(' ');
    if tree.is_empty() {
        return;
    }
    if let Some((path, inner)) = tree.split_once('{') {
        let prefix = format!("{prefix}{path}");
        let inner = inner.strip_suffix('}').unwrap_or(inner);
        let (mut depth, mut from) = (0, 0);
        for (at, letter) in inner.char_indices() {
            match letter {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    expand(&prefix, inner.get(from..at).unwrap_or_default(), seen, found);
                    from = at + 1;
                }
                _ => {}
            }
        }
        expand(&prefix, inner.get(from..).unwrap_or_default(), seen, found);
        return;
    }
    let path = format!("{prefix}{tree}");
    let name = match path.rsplit_once(" as ") {
        Some((_, name)) => name.to_owned(),
        None => path
            .strip_suffix("::self")
            .unwrap_or(&path)
            .rsplit("::")
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    found.insert((name, seen.to_owned(), path));
}

/// A version 1 map: by path and function, the areas that reached it.
pub type AreaMap = HashMap<String, BTreeMap<String, Vec<String>>>;

pub fn parse_map(text: &str) -> AreaMap
{
    let mut map = AreaMap::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        if let ["fn", path, name, areas] = fields.as_slice() {
            let areas = areas.split(',').filter(|area| !area.is_empty()).map(str::to_owned).collect();
            map.entry((*path).to_owned()).or_default().insert((*name).to_owned(), areas);
        }
    }
    map
}

/// The changed lines of both versions, from 1: `git diff --no-index -U0`'s choice of them.
pub type Changed = (BTreeSet<usize>, BTreeSet<usize>);

/// Both versions of one path, classified.
struct Sides
{
    lines: [Vec<Line>; 2],
    changed: [BTreeSet<usize>; 2],
    /// How often each version has a function, or an item, of a name.
    defined: [HashMap<(bool, String), usize>; 2],
}

fn is_item(class: char) -> bool
{
    matches!(class, 'D' | 'K')
}

/// The areas a change to the engine reaches, or `<path>: <why>` when every test must run.
pub fn choose(
    map: &AreaMap,
    old: &Snapshot,
    new: &Snapshot,
    paths: &[&str],
    changed: &dyn Fn(&str) -> Changed,
) -> Result<BTreeSet<String>, String>
{
    let text = |snapshot: &Snapshot, path: &str| snapshot.get(path).map(ToString::to_string).unwrap_or_default();
    let mut gained = HashSet::new();
    for path in paths {
        if changed(path).0.is_empty() && changed(path).1.is_empty() {
            return Err(format!("{path}: no change to read"));
        }
        let methods = |snapshot| -> HashSet<String> {
            classify(&text(snapshot, path))
                .into_iter()
                .filter(|line| line.class == 'R')
                .map(|line| line.name)
                .collect()
        };
        gained.extend(methods(new).difference(&methods(old)).cloned().collect::<Vec<_>>());
    }
    let mut areas = BTreeSet::new();
    for path in paths {
        let (before, after) = (text(old, path), text(new, path));
        let lines = [classify(&before), classify(&after)];
        let (was, is) = (uses(&before, &lines[0]), uses(&after, &lines[1]));
        let rebound: Vec<_> = was.symmetric_difference(&is).cloned().collect();
        let (removed, added) = changed(path);
        let mut sides = Sides {
            lines,
            changed: [removed, added],
            defined: [HashMap::new(), HashMap::new()],
        };
        let wanted = wanted(path, &mut sides, &after, &rebound, &gained)?;
        let known = map.get(*path);
        for want in wanted {
            match want {
                Want::Own => {
                    areas.insert(path.split('/').nth(1).unwrap_or_default().to_owned());
                }
                Want::File => areas.extend(known.iter().flat_map(|known| known.values().flatten().cloned())),
                Want::Function(name) => match known.and_then(|known| known.get(&name)) {
                    Some(own) => areas.extend(own.iter().cloned()),
                    None => return Err(format!("{path}: {name} is not in the map")),
                },
            }
        }
    }
    Ok(areas)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Want
{
    Function(String),
    File,
    Own,
}

fn wanted(
    path: &str,
    sides: &mut Sides,
    after: &str,
    rebound: &[(String, String, String)],
    gained: &HashSet<String>,
) -> Result<BTreeSet<Want>, String>
{
    let mut derived: [BTreeMap<String, Vec<String>>; 2] = [BTreeMap::new(), BTreeMap::new()];
    // awk keeps the previous line and pending derives across the two files.
    let mut previous = String::new();
    for side in 0..2 {
        let mut pending: Vec<String> = Vec::new();
        for line in &sides.lines[side] {
            let whole = format!("{}{}{}", line.class, line.name, line.block);
            if !line.name.is_empty() && whole != previous {
                *sides.defined[side]
                    .entry((is_item(line.class), line.name.clone()))
                    .or_default() += 1;
            }
            previous = whole;
            if line.class == 'E' {
                pending.extend(line.name.split(',').map(str::to_owned));
            } else if !pending.is_empty() && is_item(line.class) {
                derived[side].entry(line.name.clone()).or_default().append(&mut pending);
            }
        }
    }
    for (name, traits) in &derived[0] {
        if !sides.defined[1].contains_key(&(true, name.clone())) {
            continue;
        }
        let kept = derived[1].get(name).map(Vec::as_slice).unwrap_or_default();
        if let Some(lost) = traits.iter().find(|of| !of.is_empty() && !kept.contains(of)) {
            return Err(format!("{path}: {name} no longer derives {lost}"));
        }
    }
    let mut wanted = BTreeSet::new();
    let names: BTreeSet<&str> = rebound.iter().map(|(name, ..)| name.as_str()).collect();
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for (index, text) in after.lines().enumerate() {
        let class = sides.lines[1].get(index).map_or('N', |line| line.class);
        if !sides.changed[1].contains(&(index + 1)) && !matches!(class, 'N' | 'U') {
            let words = text.split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_');
            used.extend(words.filter(|word| names.contains(word)));
        }
    }
    for name in names {
        let exported = rebound
            .iter()
            .filter(|(other, seen, _)| other == name && seen == "pub")
            .count();
        if exported > 1 || (name == "*" && exported > 0) {
            return Err(format!("{path}: the export {name}"));
        }
        if name == "*" || used.contains(name) {
            wanted.insert(Want::File);
        }
    }
    let test_file = path.ends_with("/tests.rs") || path.contains("/tests/");
    for side in 0..2 {
        for at in &sides.changed[side] {
            if let Some(want) = one(sides, side, *at, test_file, gained)
                .map_err(|why| format!("{path}:{at}{}: {why}", if side == 0 { " (removed)" } else { "" }))?
            {
                wanted.insert(want);
            }
        }
    }
    Ok(wanted)
}

fn one(sides: &Sides, side: usize, at: usize, test_file: bool, gained: &HashSet<String>) -> Result<Option<Want>, String>
{
    let Some(line) = sides.lines[side].get(at - 1) else {
        return Ok(None);
    };
    let other = 1 - side;
    let count = |side: usize, item: bool| {
        sides.defined[side]
            .get(&(item, line.name.clone()))
            .copied()
            .unwrap_or_default()
    };
    if test_file || line.class == 'T' {
        return Ok(Some(Want::Own));
    }
    match line.class {
        'N' | 'H' | 'E' | 'U' => return Ok(None),
        'X' => return Err("cannot tell its functions apart".to_owned()),
        'I' => return Err("not in a function".to_owned()),
        'A' => {
            let rest = sides.lines[side].iter().enumerate().skip(at);
            let next = rest
                .skip_while(|(_, line)| matches!(line.class, 'A' | 'E' | 'N'))
                .map(|(index, _)| index + 1)
                .next();
            let next = next.unwrap_or(sides.lines[side].len() + 1);
            return if sides.changed[side].contains(&next) {
                Ok(None)
            } else {
                Err("an attribute".to_owned())
            };
        }
        'C' if count(other, false) > 0 => return Err("a const fn".to_owned()),
        'K' if count(other, true) > 0 => return Err(format!("the constant or alias {}", line.name)),
        'D' if side == 0 && count(other, true) > 0 => return Err(format!("the type {}", line.name)),
        'C' | 'K' | 'D' => return Ok(None),
        _ => {}
    }
    if !matches!(line.class, 'F' | 'R') && count(0, false) != count(1, false) {
        let header = line
            .block
            .parse::<usize>()
            .is_ok_and(|header| sides.changed[1].contains(&header));
        if line.class == 'V' || side == 0 || (!header && !gained.contains(&line.name)) {
            return Err(format!("the trait method {}", line.name));
        }
    } else if count(other, false) > 0 || side == 0 {
        return Ok(Some(Want::Function(line.name.clone())));
    } else if line.block == "pub" {
        return Ok(Some(Want::File));
    }
    Ok(None)
}

/// `git diff --no-index -U0` of two texts: the changed lines of each.
pub fn changed_lines(repo: &crate::git::Repo, old: &str, new: &str, scratch: &std::path::Path) -> crate::Result<Changed>
{
    let (before, after) = (scratch.join("old.rs"), scratch.join("new.rs"));
    std::fs::write(&before, old)?;
    std::fs::write(&after, new)?;
    let output = repo
        .command(["diff", "--no-index", "--no-ext-diff", "--no-color", "-U0"])
        .arg(before)
        .arg(after)
        .output()?;
    let mut changed = Changed::default();
    for line in String::from_utf8(output.stdout)?.lines() {
        let Some(rest) = line.strip_prefix("@@ -") else { continue };
        let mut parts = rest.split(' ');
        for (side, sign) in [(&mut changed.0, ""), (&mut changed.1, "+")] {
            let part = parts.next().unwrap_or_default().trim_start_matches(sign);
            let (from, count) = part.split_once(',').unwrap_or((part, "1"));
            let from: usize = from.parse()?;
            side.extend(from..from + count.parse::<usize>()?);
        }
    }
    Ok(changed)
}
