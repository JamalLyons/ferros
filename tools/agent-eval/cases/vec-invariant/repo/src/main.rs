use vec_invariant::{apply_pricing, build_orders, count_violations};

fn main() {
    let mut orders = build_orders(2_500);
    apply_pricing(&mut orders);
    let bad = count_violations(&orders);
    if bad > 0 {
        eprintln!("invariant failed: {bad} of {} orders exceed gross amount", orders.len());
        std::process::exit(1);
    }
    let sum: u64 = orders.iter().map(|o| o.total_cents).sum();
    println!("ok: {} orders priced, total = {sum} cents", orders.len());
}
