fn main() {
    let report = slot_drift::simulate(9_000, 96, 7);
    println!("events: {}", report.events);
    println!("succeeded: {} gave up: {}", report.succeeded, report.gave_up);
    println!("slots still in use: {}", report.in_use);
}
