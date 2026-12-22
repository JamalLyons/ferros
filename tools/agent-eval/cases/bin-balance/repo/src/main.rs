fn main() {
    let audit = bin_balance::run_shift(5_000, 12_000, 30);
    println!("movements posted: {}", audit.posted);
    println!("units on hand: {}", audit.on_hand);
    println!("units by journal: {}", audit.by_journal);
    println!("bins out of balance: {}", audit.out_of_balance());
}
