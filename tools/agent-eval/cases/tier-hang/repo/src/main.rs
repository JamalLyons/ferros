use tier_lookup::{THRESHOLDS, tier_for};

fn main() {
    for arg in std::env::args().skip(1) {
        let rate: u32 = arg.parse().expect("each argument is a requests-per-day rate");
        println!("{rate}/day -> tier {}", tier_for(&THRESHOLDS, rate));
    }
}
