use generic_option_chain::default_resolver;

fn main() {
    let resolver = default_resolver();
    for key in ["retries", "cache_ports", "metrics_ports"] {
        let resolved = resolver.resolve_mapped(&key.to_string(), |res| res.map(|v| v.len()));
        match resolved {
            Some(env) => println!("{key}: {:?} (from {})", env.payload, env.source),
            None => println!("{key}: disabled"),
        }
    }
}
