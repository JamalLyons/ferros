//! The `notices` list: warnings that go with a `launched`, `attached`, `stop` or `locals`
//! message instead of failing it.
//!
//! [`Notice`] and [`NoticeCode`] are the controller's own types, shared by every front end.
//! This module is their wire form, `[{"code": "source_stale", "message": "..."}]`, for a
//! field marked `#[serde(with = "crate::notice")]` that is left out when the list is empty.

use std::borrow::Cow;

pub use ferros_controller::{Notice, NoticeCode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One notice as JSON.
#[derive(Serialize, Deserialize)]
struct Wire<'a>
{
    code: Cow<'a, str>,
    message: Cow<'a, str>,
}

/// Write `notices` as an array of objects.
pub(crate) fn serialize<S: Serializer>(notices: &[Notice], serializer: S) -> Result<S::Ok, S::Error>
{
    serializer.collect_seq(notices.iter().map(|notice| Wire {
        code: notice.code.as_str().into(),
        message: notice.message.as_str().into(),
    }))
}

/// Read an array of objects. A code this build does not know keeps its text ([`open`](crate::open)).
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Notice>, D::Error>
{
    let notices = Vec::<Wire<'_>>::deserialize(deserializer)?;
    Ok(notices
        .into_iter()
        .map(|notice| Notice::new(notice.code.into_owned().into(), notice.message))
        .collect())
}
