//! Golden JSON tests: each pins a type's exact wire form (field names, order, encoding)
//! and checks that the JSON reads back to the same value.

mod conversions;
mod envelopes;
mod failure_report;
mod notices;
mod objects;
mod open;
mod params;
mod payloads;

use std::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Assert `value` serializes to exactly `expected` (compact, in field order) and that
/// `expected` deserializes back to `value`.
#[track_caller]
pub(crate) fn golden<T>(value: &T, expected: &str)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let json = serde_json::to_string(value).expect("serialize");
    assert_eq!(json, expected, "wire form changed");
    let back: T = serde_json::from_str(expected).expect("deserialize golden");
    assert_eq!(&back, value, "golden does not read back");
}
