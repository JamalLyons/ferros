//! Layered generic configuration resolver with explicit `None` tombstones.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope<T> {
    pub source: &'static str,
    pub payload: T,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer<K, V> {
    pub entries: Vec<(K, Option<Envelope<V>>)>,
}

impl<K: PartialEq, V> Layer<K, V> {
    pub fn find_entry(&self, key: &K) -> Option<&Option<Envelope<V>>> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone)]
pub struct Resolver<K, V> {
    pub primary: Layer<K, V>,
    pub fallback: Layer<K, V>,
}

impl<K: PartialEq, V: Clone> Resolver<K, V> {
    /// Resolves `key` from `primary` first, then `fallback`.
    ///
    /// A key present in `primary` with `None` is an explicit tombstone that
    /// disables the setting and must NOT fall back to `fallback`.
    pub fn resolve(&self, key: &K) -> Option<Envelope<V>> {
        let primary_hit: Option<Envelope<V>> =
            self.primary.find_entry(key).and_then(|entry| entry.clone());
        let fallback_hit: Option<Envelope<V>> =
            self.fallback.find_entry(key).and_then(|entry| entry.clone());
        primary_hit.or(fallback_hit)
    }

    pub fn resolve_mapped<U, F>(&self, key: &K, map_fn: F) -> Option<Envelope<U>>
    where
        F: FnOnce(V) -> U,
    {
        self.resolve(key)
            .map(|env| Envelope { source: env.source, payload: map_fn(env.payload) })
    }
}

pub fn default_resolver() -> Resolver<String, Result<Vec<u32>, String>> {
    Resolver {
        primary: Layer {
            entries: vec![
                (
                    "retries".to_string(),
                    Some(Envelope { source: "override", payload: Ok(vec![100, 200]) }),
                ),
                ("cache_ports".to_string(), None),
            ],
        },
        fallback: Layer {
            entries: vec![
                (
                    "retries".to_string(),
                    Some(Envelope { source: "default", payload: Ok(vec![50]) }),
                ),
                (
                    "cache_ports".to_string(),
                    Some(Envelope { source: "default", payload: Ok(vec![6379, 6380]) }),
                ),
                (
                    "metrics_ports".to_string(),
                    Some(Envelope { source: "default", payload: Ok(vec![9090]) }),
                ),
            ],
        },
    }
}
