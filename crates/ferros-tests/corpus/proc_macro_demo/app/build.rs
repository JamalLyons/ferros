use std::collections::HashMap;

#[derive(Debug)]
struct Config
{
    name: String,
    items: Vec<i32>,
}

fn generate_config(label: &str) -> Config
{
    let mut items = Vec::new();
    for i in 1..=3 {
        items.push(i * 10);
    }
    Config {
        name: label.to_string(),
        items,
    }
}

fn main()
{
    let mut map: HashMap<String, Vec<Config>> = HashMap::new();
    let cfg = generate_config("ferros");
    map.entry("primary".to_string()).or_default().push(cfg);
    println!("cargo:rustc-env=BUILD_TAG={}", map["primary"][0].name);
}
