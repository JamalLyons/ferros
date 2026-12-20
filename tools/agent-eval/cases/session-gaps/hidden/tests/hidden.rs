use session_gaps::{Event, sessions};

fn ev(user: u32, ts: u64) -> Event {
    Event { user, ts }
}

#[test]
fn interleaved_users_out_of_order() {
    let events = [ev(2, 100), ev(1, 50), ev(2, 10), ev(1, 1000), ev(2, 900), ev(1, 60), ev(2, 950)];
    assert_eq!(sessions(&events, 300), vec![(1, 2), (2, 2)]);
}

#[test]
fn many_events_do_not_panic() {
    let mut events = Vec::new();
    for i in 0..200u64 {
        events.push(ev((i % 3) as u32, 10_000 - i * 37));
    }
    // Each user's events are 111 s apart, so every event starts a session.
    assert_eq!(sessions(&events, 30), vec![(0, 67), (1, 67), (2, 66)]);
}

#[test]
fn single_user_gaps() {
    let events = [ev(7, 0), ev(7, 10), ev(7, 400), ev(7, 405), ev(7, 2000)];
    assert_eq!(sessions(&events, 300), vec![(7, 3)]);
}
