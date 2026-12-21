use step_accumulator::{sample_events, simulate};

fn main() {
    let summary = simulate(&sample_events());
    println!(
        "balance={} ema={} peak={} max_drawdown={} total_fees={}",
        summary.balance, summary.ema, summary.peak, summary.max_drawdown, summary.total_fees
    );
}
