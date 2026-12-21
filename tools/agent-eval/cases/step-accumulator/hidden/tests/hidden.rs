use step_accumulator::{Event, Summary, sample_events, simulate};

#[test]
fn sample_events_match_expected_summary() {
    let summary = simulate(&sample_events());
    assert_eq!(
        summary,
        Summary { balance: 166, ema: 154, peak: 184, max_drawdown: 29, total_fees: 16 }
    );
}

#[test]
fn bonus_stops_after_streak_breaks() {
    let events = [
        Event { delta: 10, fee: 0 },
        Event { delta: 10, fee: 0 },
        Event { delta: 10, fee: 0 }, // streak 3 -> +15 bonus -> 145
        Event { delta: 0, fee: 0 },  // streak resets -> +0 bonus -> 145
        Event { delta: 5, fee: 0 },  // streak 1 -> +0 bonus -> 150
    ];
    let summary = simulate(&events);
    assert_eq!(summary.balance, 150);
}
