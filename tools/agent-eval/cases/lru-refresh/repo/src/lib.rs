//! A small least-recently-used cache for parsed config values.

use std::collections::{HashMap, VecDeque};

pub struct Lru {
    capacity: usize,
    values: HashMap<String, i64>,
    /// Keys from least to most recently used.
    order: VecDeque<String>,
}

impl Lru {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "capacity must be positive");
        Self { capacity, values: HashMap::new(), order: VecDeque::new() }
    }

    pub fn get(&mut self, key: &str) -> Option<i64> {
        let value = *self.values.get(key)?;
        self.touch(key);
        Some(value)
    }

    /// Inserts or updates `key`; a write counts as a use.
    pub fn put(&mut self, key: &str, value: i64) {
        if self.values.insert(key.to_string(), value).is_none() {
            self.order.push_back(key.to_string());
            if self.order.len() > self.capacity {
                let evicted = self.order.pop_front().expect("order is not empty");
                self.values.remove(&evicted);
            }
        }
    }

    pub fn keys(&self) -> Vec<String> {
        self.order.iter().cloned().collect()
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let k = self.order.remove(pos).expect("position is in range");
            self.order.push_back(k);
        }
    }
}
