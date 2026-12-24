//! Which item of the old sources is which of the new ones, and what differs around them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::reach::key;
use crate::sources::{Placed, Workspace};
use crate::syntax::{Item, Kind};

/// The `cfg` attributes of the modules around an item, inline ones and those of other files.
pub(super) fn gates(workspace: &Workspace<'_>, placed: &Placed) -> Result<Vec<String>, String>
{
    let module = key(&placed.path, &placed.item).0;
    let mut found = Vec::new();
    let names: Vec<&str> = module.split('/').collect();
    // From below `crates/<package>/src`.
    for depth in 3..names.len() {
        let parent = &*names.iter().take(depth).copied().collect::<Vec<_>>().join("/");
        let name = names.get(depth).copied().unwrap_or_default();
        // The file that declares `name` is the parent module's, or one of those around it.
        for file in std::iter::successors(Some(parent), |inner| inner.rsplit_once('/').map(|(outer, _)| outer)) {
            for path in ["", "/mod", "/lib", "/main"].map(|end| format!("{file}{end}.rs")) {
                if !workspace.files.contains_key(&path) {
                    continue;
                }
                let source = workspace.source(&path)?;
                let declares = |item: &&Item| item.kind == Kind::Import && item.name == name && key(&path, item).0 == parent;
                let attributes = source.items.iter().filter(declares).flat_map(|item| &item.attributes);
                found.extend(attributes.filter(|text| text.contains("cfg")).cloned());
            }
        }
    }
    Ok(found)
}

/// The fields that structs gained and that no derive looks at: only code that says a field's
/// name can tell it is there.
pub(super) fn new_fields(pairs: &Pairs) -> BTreeMap<String, BTreeSet<String>>
{
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut looked_at = BTreeSet::new();
    for (before, after) in pairs {
        let (Some(was), Some(is)) = (&before.item.shape, &after.item.shape) else {
            continue;
        };
        let blind = is
            .derives
            .iter()
            .all(|name| matches!(name.as_str(), "Clone" | "Copy" | "Default"));
        if was.is_enum || is.is_enum || !blind {
            looked_at.insert(&after.item.name);
            continue;
        }
        let is_new = |name: &String| was.parts.iter().all(|(other, _)| other != name);
        let new = is.parts.iter().map(|(name, _)| name.clone()).filter(is_new);
        found.entry(after.item.name.clone()).or_default().extend(new);
    }
    // Two types of one name: the literals do not say which.
    found.retain(|name, _| !looked_at.contains(name));
    found
}

pub(super) type Pairs = Vec<(Placed, Placed)>;

/// Matches the items of two versions: in the same module, then, for what is left, wherever one
/// of the same name and owner is. Returns the pairs, the removed and the new ones.
pub(super) fn pair(old: Vec<Placed>, new: Vec<Placed>) -> (Pairs, Vec<Placed>, Vec<Placed>)
{
    type Loose = (Kind, String, Option<String>, Option<String>, bool);
    let loose = |placed: &Placed| -> Loose {
        let item = &placed.item;
        let owner = item.owner_name().map(str::to_owned);
        (
            item.kind,
            item.name.clone(),
            owner,
            item.of_trait().map(str::to_owned),
            item.in_trait(),
        )
    };
    let mut pairs = Vec::new();
    let (old, new) = pair_by(old, new, |placed| key(&placed.path, &placed.item), &mut pairs);
    let (old, new) = pair_by(old, new, loose, &mut pairs);
    (pairs, old, new)
}

fn pair_by<K: Ord>(
    old: Vec<Placed>,
    new: Vec<Placed>,
    key: impl Fn(&Placed) -> K,
    pairs: &mut Pairs,
) -> (Vec<Placed>, Vec<Placed>)
{
    let mut waiting: BTreeMap<K, VecDeque<Placed>> = BTreeMap::new();
    for placed in old {
        waiting.entry(key(&placed)).or_default().push_back(placed);
    }
    let mut added = Vec::new();
    for placed in new {
        match waiting.get_mut(&key(&placed)).and_then(VecDeque::pop_front) {
            Some(before) => pairs.push((before, placed)),
            None => added.push(placed),
        }
    }
    (waiting.into_values().flatten().collect(), added)
}
