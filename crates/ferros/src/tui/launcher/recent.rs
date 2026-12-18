//! Persisted list of recently launched targets for `ferros tui`.

use std::fs;
use std::path::PathBuf;

use ferros_utils::warn;
use serde::{Deserialize, Serialize};

/// Maximum number of recent launch entries persisted across sessions.
const MAX_RECENT: usize = 20;

/// One persisted launch entry in the recent list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry
{
    pub program: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub env: String,
    /// Launched as a re-signed copy (`--resign`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub resign: bool,
    /// Launched with interactive stdin (`--stdin tty`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub stdin_tty: bool,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool
{
    !*value
}

impl RecentEntry
{
    pub(super) fn label(&self) -> String
    {
        let mut label = self.program.clone();
        if !self.args.is_empty() {
            label.push_str("  ");
            label.push_str(&self.args);
        }
        if self.resign {
            label.push_str("  [--resign]");
        }
        if self.stdin_tty {
            label.push_str("  [--stdin tty]");
        }
        label
    }
}

/// Persisted list of recently launched targets.
#[derive(Debug, Clone, Default)]
pub struct RecentStore
{
    path: Option<PathBuf>,
    entries: Vec<RecentEntry>,
}

impl RecentStore
{
    /// Load recent entries from `path`; missing or unreadable files produce an empty store.
    #[must_use]
    pub fn load(path: Option<PathBuf>) -> Self
    {
        let entries = path
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str::<Vec<RecentEntry>>(&text).ok())
            .unwrap_or_default();
        Self { path, entries }
    }

    /// The stored entries, most recent first.
    #[must_use]
    pub fn entries(&self) -> &[RecentEntry]
    {
        &self.entries
    }

    /// Move or insert `entry` at the front, trim to [`MAX_RECENT`], and persist.
    pub fn record(&mut self, entry: RecentEntry)
    {
        self.entries.retain(|existing| existing != &entry);
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_RECENT);
        self.save();
    }

    fn save(&self)
    {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            warn!("tui launcher: could not create {}: {error}", parent.display());
            return;
        }
        match serde_json::to_string_pretty(&self.entries) {
            Ok(json) => {
                if let Err(error) = fs::write(path, json) {
                    warn!("tui launcher: could not write {}: {error}", path.display());
                }
            }
            Err(error) => warn!("tui launcher: could not serialize recent launches: {error}"),
        }
    }
}
