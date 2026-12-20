//! Groups click events into per-user sessions split by idle gaps.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub user: u32,
    pub ts: u64,
}

/// Counts sessions per user: a new session starts when a user's next event
/// comes more than `idle` seconds after their previous one. Returns
/// `(user, sessions)` sorted by user.
pub fn sessions(events: &[Event], idle: u64) -> Vec<(u32, usize)> {
    let mut sorted = events.to_vec();
    sorted.sort_unstable_by_key(|e| e.user);

    let mut out: Vec<(u32, usize)> = Vec::new();
    let mut prev: Option<Event> = None;
    for e in sorted {
        match prev {
            Some(p) if p.user == e.user => {
                let gap = e.ts - p.ts;
                if gap > idle {
                    out.last_mut().expect("user has a session").1 += 1;
                }
            }
            _ => out.push((e.user, 1)),
        }
        prev = Some(e);
    }
    out
}

/// Parses `user,timestamp` lines; blank lines are skipped.
pub fn parse(input: &str) -> Vec<Event> {
    input
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (user, ts) = l.split_once(',').expect("line is user,timestamp");
            Event { user: user.trim().parse().expect("user id"), ts: ts.trim().parse().expect("timestamp") }
        })
        .collect()
}
