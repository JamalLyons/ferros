//! Collections for `Session::query`: filter, project and count server-side (issue #1276).

use std::collections::{HashMap, LinkedList};
use std::hint::black_box;

#[expect(dead_code, reason = "read by the debugger, not the program")]
struct Job
{
    id: u32,
    name: &'static str,
    state: Result<u32, String>,
}

fn main()
{
    // Every 750th result is an `Err`.
    let results: Vec<Result<u32, String>> = (0..3000_u32)
        .map(|i| if i % 750 == 749 { Err(format!("e{i}")) } else { Ok(i) })
        .collect();
    let jobs = vec![
        Job {
            id: 4,
            name: "fetch",
            state: Ok(10),
        },
        Job {
            id: 1,
            name: "parse",
            state: Err("bad input".to_owned()),
        },
        Job {
            id: 9,
            name: "store",
            state: Ok(30),
        },
    ];
    let mut scores: HashMap<&str, u32> = HashMap::new();
    scores.insert("ann", 12);
    scores.insert("bob", 7);
    scores.insert("cy", 30);
    let list: LinkedList<u32> = (1..=4).collect();
    let cyclic: LinkedList<u32> = (1..=3).collect();

    black_box(&results); // BREAK: query
    black_box((&jobs, &scores, &list, &cyclic));
}
