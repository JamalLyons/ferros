//! Multi-step account simulator tracking streak bonuses, fees, EMA, and drawdown.

#[derive(Debug, Clone, Copy)]
pub struct Event {
    pub delta: i64,
    pub fee: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub balance: i64,
    pub ema: i64,
    pub peak: i64,
    pub max_drawdown: i64,
    pub total_fees: i64,
}

/// Simulates a sequence of account events.
///
/// A streak of 3 or more consecutive positive deltas awards a +15 bonus on each
/// qualifying event; any non-positive delta resets the streak and awards no bonus.
pub fn simulate(events: &[Event]) -> Summary {
    let mut balance = 100i64;
    let mut ema = 100i64;
    let mut peak = 100i64;
    let mut max_drawdown = 0i64;
    let mut streak = 0u32;
    let mut bonus = 0i64;
    let mut penalty = 0i64;
    let mut total_fees = 0i64;

    for event in events {
        balance += event.delta;
        if event.delta > 0 {
            streak += 1;
        } else {
            streak = 0;
        }
        if streak >= 3 {
            bonus = 15;
        }
        balance += bonus;

        penalty = if balance < 0 { 10 } else { 0 };
        balance -= event.fee + penalty;
        total_fees += event.fee + penalty;

        ema = (ema * 3 + balance) / 4;
        if balance > peak {
            peak = balance;
        }
        let drawdown = peak - balance;
        if drawdown > max_drawdown {
            max_drawdown = drawdown;
        }
    }

    let _ = penalty;
    Summary { balance, ema, peak, max_drawdown, total_fees }
}

pub fn sample_events() -> Vec<Event> {
    vec![
        Event { delta: 20, fee: 2 },
        Event { delta: 25, fee: 2 },
        Event { delta: 30, fee: 2 },
        Event { delta: -10, fee: 2 },
        Event { delta: -15, fee: 2 },
        Event { delta: 10, fee: 2 },
        Event { delta: -5, fee: 2 },
        Event { delta: 12, fee: 2 },
    ]
}
