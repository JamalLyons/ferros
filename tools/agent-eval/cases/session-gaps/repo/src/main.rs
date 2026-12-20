use session_gaps::{parse, sessions};

const LOG: &str = include_str!("../clicks.csv");

fn main() {
    let idle: u64 = std::env::args().nth(1).map_or(300, |a| a.parse().expect("idle seconds"));
    for (user, count) in sessions(&parse(LOG), idle) {
        println!("user {user}: {count} sessions");
    }
}
