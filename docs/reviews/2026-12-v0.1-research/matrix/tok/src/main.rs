use std::time::Duration;
async fn worker(id: usize, name: String) -> usize {
    let doubled = id * 2;
    tokio::time::sleep(Duration::from_millis(400)).await;
    doubled + name.len()
}
#[tokio::main]
async fn main() {
    let mut hs = Vec::new();
    for i in 0..3usize { hs.push(tokio::spawn(worker(i, format!("w{i}")))); }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let label = String::from("ready");
    println!("spawned {label}"); // STOP
    for h in hs { println!("{}", h.await.unwrap()); }
    let r: Result<u8, String> = Err("boom text".into());
    r.unwrap();
}
