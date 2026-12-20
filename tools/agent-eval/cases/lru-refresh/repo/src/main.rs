use lru_refresh::Lru;

/// Replays `set k v` and `get k` operations given as arguments, such as
/// `set a 1 get a`.
fn main() {
    let mut cache = Lru::new(2);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut it = args.iter();
    while let Some(op) = it.next() {
        match op.as_str() {
            "set" => {
                let key = it.next().expect("set needs a key");
                let value = it.next().expect("set needs a value").parse().expect("value is an integer");
                cache.put(key, value);
            }
            "get" => {
                let key = it.next().expect("get needs a key");
                match cache.get(key) {
                    Some(v) => println!("{key} = {v}"),
                    None => println!("{key} missing"),
                }
            }
            other => panic!("unknown operation {other}"),
        }
    }
}
