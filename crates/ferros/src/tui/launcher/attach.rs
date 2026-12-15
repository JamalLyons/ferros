//! The Attach tab's process list: fuzzy scoring and which rows offer a re-signed launch.

use std::path::Path;

use super::super::picker;
use crate::platform::{Attachability, NotAttachableReason, ProcessEntry};

/// The program of a `[system protected]` process that a re-signed copy can stand in for:
/// its path, when the OS reported one.
pub(super) fn resignable(entry: &ProcessEntry) -> Option<&Path>
{
    match entry.attachability {
        Attachability::NotAttachable(NotAttachableReason::SystemProtected) => entry.path.as_deref(),
        _ => None,
    }
}

/// Fuzzy-score one process against a lowercased query.
pub(super) fn score_process(entry: &ProcessEntry, query: &[u8]) -> Option<i32>
{
    let name_lower = entry.name.as_bytes().to_ascii_lowercase();
    let mut best = picker::score(&name_lower, query).map(|s| s + 1_000);

    let pid_text = entry.pid.raw().to_string();
    if pid_text.as_bytes() == query {
        best = Some(best.map_or(5_000, |current| current.max(5_000)));
    } else if let Some(s) = picker::score(pid_text.as_bytes(), query) {
        best = Some(best.map_or(s + 500, |current| current.max(s + 500)));
    }

    if let Some(path) = &entry.path {
        let path_lower = path.to_string_lossy().as_bytes().to_ascii_lowercase();
        if let Some(s) = picker::score(&path_lower, query) {
            best = Some(best.map_or(s, |current| current.max(s)));
        }
    }

    let user_lower = entry.user.as_bytes().to_ascii_lowercase();
    if let Some(s) = picker::score(&user_lower, query) {
        best = Some(best.map_or(s, |current| current.max(s)));
    }

    best
}
