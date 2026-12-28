//! Where the source files that debug info names are on this machine (issue #1406).
//!
//! A build can replace the start of every path it records, as Cargo's `trim-paths` does:
//! `/home/me/app/src/main.rs` becomes `./src/main.rs`. A [`SourceMap`] is the way back, a list
//! of prefixes and the directories they stand for. The session asks its [`SourceMapFinder`] for
//! the map of each image, once, when it first reads a path of that image; this module applies
//! it where the path leaves the debug info, so a stop, a breakpoint, a stack frame and a file
//! list all name the local file.
//!
//! A path is replaced only when the file it leads to exists. Otherwise it stays as recorded: a
//! map from another machine, or of a directory that has moved, changes nothing but
//! [`MissingSource::tried`]. An image without a map has the paths its debug info records.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use once_cell::sync::OnceCell;

use crate::types::origin::{components, is_removed_directory, normalize_path};

/// Finds the [`SourceMap`] of the image whose file is at the path given. Called from the
/// thread that uses the session, at most once per loaded image.
pub type SourceMapFinder = dyn Fn(&Path) -> SourceMap + Send + Sync;

/// One prefix of the paths in debug info, and the local directory it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePrefix
{
    /// The prefix, matched on whole path components. `.` is the start of every relative path.
    pub from: String,
    /// The directory (or, for the whole path of a file, the file), as an absolute path.
    pub to: String,
}

/// The way back from recorded source paths to local ones: groups of [`SourcePrefix`]es, tried
/// in order. In a group the longest matching prefix is tried first. The first file that exists
/// is the one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceMap
{
    groups: Vec<Vec<SourcePrefix>>,
    /// Why the map is empty or incomplete, for the message about a file it does not lead to.
    pub problem: Option<String>,
}

impl SourceMap
{
    /// A map of one group.
    #[must_use]
    pub fn new(prefixes: impl IntoIterator<Item = SourcePrefix>) -> Self
    {
        let mut group: Vec<_> = prefixes.into_iter().collect();
        group.sort_by_key(|prefix| std::cmp::Reverse(components(&prefix.from).len()));
        Self {
            groups: if group.is_empty() { Vec::new() } else { vec![group] },
            problem: None,
        }
    }

    /// This map, then the groups of `later` for a file that this one does not lead to.
    #[must_use]
    pub fn or(mut self, later: Self) -> Self
    {
        self.groups.extend(later.groups);
        self.problem = self.problem.or(later.problem);
        self
    }

    /// Whether the map has no prefix.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.groups.is_empty()
    }

    /// The local paths `recorded` can stand for, in the order to try them.
    fn candidates(&self, recorded: &str) -> Vec<String>
    {
        let wanted = components(recorded);
        let mut candidates = Vec::new();
        if wanted.is_empty() {
            return candidates;
        }
        for prefix in self.groups.iter().flatten() {
            if prefix.from.starts_with('/') != recorded.starts_with('/') {
                continue;
            }
            let Some(rest) = wanted.strip_prefix(components(&prefix.from).as_slice()) else {
                continue;
            };
            let path = normalize_path(&format!("{}/{}", prefix.to, rest.join("/")));
            if !candidates.contains(&path) {
                candidates.push(path);
            }
        }
        candidates
    }
}

/// A source file that is not where debug info, or a [`SourceMap`], says it is
/// ([`Session::missing_source`](crate::Session::missing_source)).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct MissingSource
{
    /// The path the debug info records.
    pub recorded: String,
    /// Every local path tried, in order. Empty for a relative path that no prefix matches:
    /// there is nothing to join it to.
    pub tried: Vec<String>,
    /// Why there is no map, or not a whole one, when its finder says so.
    pub problem: Option<String>,
}

impl fmt::Display for MissingSource
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "no source for {}: ", self.recorded)?;
        if self.tried.is_empty() {
            f.write_str("the build removed its directory")?;
        } else {
            write!(f, "tried {}", self.tried.join(", "))?;
        }
        self.problem.iter().try_for_each(|problem| write!(f, "; {problem}"))
    }
}

/// The source paths of one image: its map, and what each recorded path led to.
#[derive(Default)]
pub(crate) struct SourcePaths
{
    finder: Option<Arc<SourceMapFinder>>,
    image: PathBuf,
    map: OnceCell<SourceMap>,
    /// By recorded path, normalized: the file it leads to. Asked once, so that the indexes
    /// built at different times name a file the same way.
    found: Mutex<HashMap<String, Option<String>>>,
}

impl SourcePaths
{
    pub(crate) fn new(image: &Path, finder: Option<Arc<SourceMapFinder>>) -> Self
    {
        Self {
            finder,
            image: image.to_owned(),
            ..Self::default()
        }
    }

    fn map(&self) -> &SourceMap
    {
        self.map.get_or_init(|| {
            let finder = self.finder.as_ref();
            finder.map_or_else(SourceMap::default, |find| find(&self.image))
        })
    }

    fn found(&self) -> MutexGuard<'_, HashMap<String, Option<String>>>
    {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The local file `recorded` leads to; `recorded` itself without one.
    pub(crate) fn local(&self, recorded: String) -> String
    {
        if self.finder.is_none() || self.map().is_empty() {
            return recorded;
        }
        self.found()
            .entry(normalize_path(&recorded))
            .or_insert_with_key(|path| {
                let candidates = self.map().candidates(path);
                candidates.into_iter().find(|candidate| Path::new(candidate).is_file())
            })
            .clone()
            .unwrap_or(recorded)
    }

    /// The file a map leads to that is `query` under another name: through a symbolic link,
    /// or in another letter case where the file system ignores it. Before the map, the
    /// recorded relative path matched `query` by its last components (issue #1451).
    pub(crate) fn same_file(&self, query: &str) -> Option<String>
    {
        if self.finder.is_none() || self.map().is_empty() {
            return None;
        }
        let file = std::fs::canonicalize(query).ok()?;
        self.found()
            .values()
            .flatten()
            .find(|local| {
                let name = |path: &Path| path.file_name().map(std::ffi::OsStr::to_ascii_lowercase);
                name(Path::new(local)) == name(&file) && std::fs::canonicalize(local).is_ok_and(|local| local == file)
            })
            .cloned()
    }

    /// Why `file`, as [`local`](Self::local) returned it, is not there. `None` when it is, and
    /// for an absolute path that no map or known replacement is about: that path is where the
    /// program was built, and says so itself.
    pub(crate) fn missing(&self, file: &str) -> Option<MissingSource>
    {
        self.finder.as_ref()?;
        let absolute = file.starts_with('/');
        if absolute && Path::new(file).is_file() {
            return None;
        }
        let mut tried = self.map().candidates(file);
        if tried.is_empty() {
            if !is_removed_directory(file) {
                return None;
            }
            tried.extend(absolute.then(|| file.to_owned()));
        }
        Some(MissingSource {
            recorded: normalize_path(file),
            tried,
            problem: self.map().problem.clone(),
        })
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn prefix(from: &str, to: &str) -> SourcePrefix
    {
        SourcePrefix {
            from: from.to_owned(),
            to: to.to_owned(),
        }
    }

    #[test]
    fn prefixes_match_whole_components_and_the_longest_goes_first()
    {
        let map = SourceMap::new([
            prefix(".", "/w"),
            prefix("/cargo/deps", "/any"),
            prefix("/cargo/deps/a-1", "/a/"),
            prefix("vendor", "/v"),
        ]);
        assert_eq!(map.candidates("./src/main.rs"), ["/w/src/main.rs"]);
        assert_eq!(map.candidates("src/main.rs"), ["/w/src/main.rs"]);
        assert_eq!(map.candidates("vendor/x.rs"), ["/v/x.rs", "/w/vendor/x.rs"]);
        assert_eq!(
            map.candidates("/cargo/deps/a-1/src/lib.rs"),
            ["/a/src/lib.rs", "/any/a-1/src/lib.rs"]
        );
        assert_eq!(map.candidates("/cargo/deps/a-10/lib.rs"), ["/any/a-10/lib.rs"]);
        // A relative prefix is no prefix of an absolute path, nor the reverse.
        assert!(map.candidates("/src/main.rs").is_empty());
        assert!(map.candidates("").is_empty());
    }

    #[test]
    fn an_earlier_group_goes_first_even_with_a_shorter_prefix()
    {
        let map = SourceMap::new([prefix(".", "/flag")]).or(SourceMap::new([prefix("./src", "/file")]));
        assert_eq!(map.candidates("src/main.rs"), ["/flag/src/main.rs", "/file/main.rs"]);
    }

    /// This file and its directory, found through the crate's own.
    const HERE: &str = "src/symbols/source_map.rs";

    fn paths(map: SourceMap) -> SourcePaths
    {
        SourcePaths::new(Path::new("/bin/app"), Some(Arc::new(move |_| map.clone())))
    }

    #[test]
    fn a_path_is_replaced_only_by_a_file_that_exists()
    {
        let root = env!("CARGO_MANIFEST_DIR");
        let paths = paths(SourceMap::new([prefix(".", "/no/such/directory")]).or(SourceMap::new([prefix(".", root)])));
        assert_eq!(paths.local(format!("./{HERE}")), format!("{root}/{HERE}"));
        assert_eq!(paths.missing(&format!("{root}/{HERE}")), None);

        assert_eq!(paths.local("./gone.rs".to_owned()), "./gone.rs");
        let missing = paths.missing("./gone.rs").expect("no such file");
        assert_eq!(
            missing.to_string(),
            format!("no source for gone.rs: tried /no/such/directory/gone.rs, {root}/gone.rs")
        );
    }

    #[test]
    fn a_missing_file_is_reported_only_when_its_path_was_replaced()
    {
        let paths = paths(SourceMap {
            problem: Some("there is no map".to_owned()),
            ..SourceMap::default()
        });
        let text = |file: &str| paths.missing(file).map(|missing| missing.to_string());
        assert_eq!(
            text("src/main.rs").as_deref(),
            Some("no source for src/main.rs: the build removed its directory; there is no map")
        );
        assert_eq!(
            text("/cargo/deps/a-1/src/lib.rs").as_deref(),
            Some("no source for /cargo/deps/a-1/src/lib.rs: tried /cargo/deps/a-1/src/lib.rs; there is no map")
        );
        assert_eq!(text("/home/ci/app/src/main.rs"), None);
        assert_eq!(text("/rustc/0123/library/core/src/lib.rs"), None);
        // Without a finder nobody could answer with a map.
        assert_eq!(SourcePaths::default().missing("src/main.rs"), None);
    }
}
