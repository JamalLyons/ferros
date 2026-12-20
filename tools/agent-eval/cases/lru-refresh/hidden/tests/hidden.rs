use lru_refresh::Lru;

#[test]
fn update_refreshes_recency() {
    let mut c = Lru::new(2);
    c.put("a", 1);
    c.put("b", 2);
    c.put("a", 3);
    c.put("c", 4);
    assert_eq!(c.get("a"), Some(3));
    assert_eq!(c.get("b"), None);
    assert_eq!(c.get("c"), Some(4));
}

#[test]
fn get_refreshes_recency() {
    let mut c = Lru::new(2);
    c.put("a", 1);
    c.put("b", 2);
    assert_eq!(c.get("a"), Some(1));
    c.put("c", 3);
    assert_eq!(c.get("b"), None);
    assert_eq!(c.keys(), vec!["a".to_string(), "c".to_string()]);
}

#[test]
fn update_keeps_one_entry_per_key() {
    let mut c = Lru::new(3);
    for v in 0..5 {
        c.put("k", v);
    }
    assert_eq!(c.keys(), vec!["k".to_string()]);
    assert_eq!(c.get("k"), Some(4));
}
