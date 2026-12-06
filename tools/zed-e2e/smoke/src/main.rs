//! Smoke target for `ferros dap` editor testing (issue #462).
//! Runs ~60s, printing once a second, so you can set breakpoints while it runs
//! and attach by PID.

use std::{thread, time::Duration};

#[derive(Debug)]
struct Point {
    x: i32,
    y: i32,
}

fn add(a: i32, b: i32) -> i32 {
    let sum = a + b; // BP-STEP-IN: step into lands here
    sum
}

fn tick(n: u32, items: &mut Vec<u64>) -> u64 {
    items.push(u64::from(n) * 10);
    let total: u64 = items.iter().sum(); // BP-RUNNING: set this while the program runs
    total
}

fn main() {
    println!("smoke pid={}", std::process::id());
    let name = String::from("ferros");
    let numbers: Vec<i32> = vec![1, 2, 3, 4, 5];
    let point = Point { x: 3, y: 4 };
    let r = add(point.x, point.y); // BP-START: inspect name, numbers, point; step in / over / out
    println!("add = {r}");

    let mut items: Vec<u64> = Vec::new();
    for n in 0..60 {
        let total = tick(n, &mut items);
        println!("tick {n} total={total} len={}", items.len());
        eprintln!("stderr tick {n}");
        thread::sleep(Duration::from_secs(1));
    }
    println!("done {name} {numbers:?}");
}
