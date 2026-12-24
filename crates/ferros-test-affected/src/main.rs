//! Chooses the tests a change can affect.

mod choose;
mod compare;
mod filter;
mod git;
mod lines;
mod map;
mod plan;
mod record;
mod replay;
mod syntax;
mod table;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn main() -> Result<()>
{
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo = git::Repo::discover()?;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["record", raw, llvm, binaries, out] => {
            let recording = record::Recording {
                raw: raw.into(),
                llvm: llvm.into(),
                binaries: binaries.into(),
                root: repo.root.clone(),
            };
            let map = record::record(&recording, &repo.snapshot(git::Version::Commit("HEAD"))?)?;
            map.write(out.as_ref())?;
            let (regions, entered) = map.coverage();
            println!("{} tests, {entered} of {regions} regions entered", map.tests.len());
        }
        ["replay", sample, maps, times, scratch] => {
            let mut replay = replay::Replay::new(repo, maps.into(), times.as_ref(), scratch.as_ref())?;
            let mut kinds: std::collections::BTreeMap<String, Vec<replay::Outcome>> = std::collections::BTreeMap::new();
            for case in replay::cases(sample.as_ref())? {
                let outcome = replay.run(&case)?;
                println!(
                    "{:5.1}% map {:>4} {} missed: {} {}",
                    outcome.skipped * 100.0,
                    outcome.map,
                    outcome.missed.len(),
                    outcome.name,
                    outcome
                        .everything
                        .as_ref()
                        .map(|why| format!("[full: {why}]"))
                        .unwrap_or_default()
                );
                for missed in &outcome.missed {
                    println!("       MISSED {missed}");
                }
                let mut reasons = outcome.reasons.clone();
                reasons.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                for (what, count) in reasons.iter().take(4) {
                    println!("       {count:5} {what}");
                }
                kinds.entry(outcome.kind.clone()).or_default().push(outcome);
            }
            for (kind, outcomes) in kinds {
                let count = outcomes.len();
                println!(
                    "{kind}: {count} changes, {} with a miss, {:.1}% of test CPU skipped on average, {} ran everything",
                    outcomes.iter().filter(|o| !o.missed.is_empty()).count(),
                    outcomes.iter().map(|o| o.skipped).sum::<f64>() * 100.0 / count as f64,
                    outcomes.iter().filter(|o| o.everything.is_some()).count()
                );
            }
        }
        ["moved", sample, area_map, maps, times, scratch] => {
            let mut replay = replay::Replay::new(repo, maps.into(), times.as_ref(), scratch.as_ref())?;
            let areas = lines::parse_map(&std::fs::read_to_string(area_map)?);
            for case in replay::cases(sample.as_ref())? {
                let choice = replay.moved_rules(&case, &areas, scratch.as_ref())?;
                let (why, areas) = match choice {
                    Ok(areas) => (None, areas),
                    Err(why) => (Some(why), Default::default()),
                };
                println!("{}", serde_json::json!({"name": case.name, "why": why, "areas": areas}));
            }
        }
        ["rows"] => {
            for path in std::io::stdin().lines() {
                let path = path?;
                let (kind, unit, integration) = match table::row(&path) {
                    table::Row::Everything => ("all", None, None),
                    table::Row::Scripts => ("scripts", None, None),
                    table::Row::Tests(filters) => {
                        let (unit, integration) =
                            filter::render(&filters.into_iter().collect(), &[], &map::TestSet::default());
                        ("tests", unit, integration)
                    }
                };
                println!(
                    "{path}\t{kind}\t{}\t{}",
                    unit.unwrap_or_default(),
                    integration.unwrap_or_default()
                );
            }
        }
        _ => return Err("usage".into()),
    }
    Ok(())
}
