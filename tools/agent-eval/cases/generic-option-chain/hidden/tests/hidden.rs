use generic_option_chain::{Envelope, Layer, Resolver, default_resolver};

#[test]
fn primary_tombstone_suppresses_fallback() {
    let resolver = default_resolver();
    assert_eq!(resolver.resolve(&"cache_ports".to_string()), None);
}

#[test]
fn primary_value_and_fallback_still_work() {
    let resolver = default_resolver();
    assert_eq!(
        resolver.resolve(&"retries".to_string()),
        Some(Envelope { source: "override", payload: Ok(vec![100, 200]) })
    );
    assert_eq!(
        resolver.resolve(&"metrics_ports".to_string()),
        Some(Envelope { source: "default", payload: Ok(vec![9090]) })
    );
}

#[test]
fn generic_numeric_resolver_honors_tombstone() {
    let resolver: Resolver<u32, i64> = Resolver {
        primary: Layer { entries: vec![(1, None), (2, Some(Envelope { source: "p", payload: 42 }))] },
        fallback: Layer {
            entries: vec![
                (1, Some(Envelope { source: "f", payload: 99 })),
                (3, Some(Envelope { source: "f", payload: 7 })),
            ],
        },
    };
    assert_eq!(resolver.resolve(&1), None);
    assert_eq!(resolver.resolve(&2).map(|e| e.payload), Some(42));
    assert_eq!(resolver.resolve(&3).map(|e| e.payload), Some(7));
    assert_eq!(resolver.resolve(&4), None);
}
