use std::collections::HashMap;
#[derive(Debug)] enum Msg { Text(String), Num(u64) }
fn eat(v: Vec<u64>) -> usize { v.len() }
fn churn() -> Vec<String> { (0..64).map(|i| format!("CHURN{i:03}")).collect() }
fn main() {
    let a = vec![111u64, 222, 333];
    let s = String::from("secret-string");
    let n = eat(a); // S1 before call; a live, n unassigned
    let c = churn();
    println!("{n} {}", c.len()); // S2 a moved+freed
    drop(s);
    let d = churn();
    println!("{}", d.len()); // S3 s dropped
    let m = Msg::Text("inner".to_string());
    if let Msg::Text(t) = m { println!("{t}"); } // m partially moved
    let e = churn();
    println!("{}", e.len()); // S4 m moved
    let late: Vec<u8>;
    println!("not yet"); // S5 late unassigned
    late = vec![7, 8];
    let mut map: HashMap<u32, String> = HashMap::new(); map.insert(1, "one".into());
    let map2 = map;
    println!("{} {}", late.len(), map2.len()); // S6 map moved
    let q = Msg::Num(5); println!("{q:?}");
}
