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
//!
//! # `..` components
//!
//! A module loaded with `#[path = "../x.rs"]` is recorded as `/w/app/src/../x.rs` (issue
//! #1545). An editor asks for `/w/app/x.rs`, and would open a second copy of a file it is told
//! about under the other name. Dropping `src/..` from the text is wrong when `src` is a symbolic
//! link: `..` is then the parent of the directory the link leads to. So the file system says
//! what each `..` is, here too where the path leaves the debug info ([`SourcePaths::resolved`]).
//! Without the directories on this machine nobody can say, and the path stays as recorded. The
//! file itself need not exist.
//!
//! # What is kept, and what is asked again
//!
//! A breakpoint never binds silently in another file than the one it names, also when a symbolic
//! link changes during the session. So:
//!
//! - What a *recorded* path means is asked once per image and kept ([`SourcePaths::resolved`],
//!   [`SourcePaths::identity`]). The program was built from the file the path led to then, and a
//!   link that leads elsewhere now does not change that. A path that led nowhere is kept too: it
//!   has no other name, and only its own text finds it.
//! - What a *typed* path means is asked for every lookup and never kept
//!   ([`resolve_parents`], and `crate::symbols::lines::SourceQuery`).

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
    /// By the start of a path up to its last `..`: the directory that is, without `..`. `None`
    /// when the file system cannot say. Asked once, as `found` is.
    parents: Mutex<HashMap<String, Option<String>>>,
    /// By recorded path, as [`local`](Self::local) returned it: the file it named, if any.
    identities: Mutex<HashMap<String, Option<PathBuf>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T>
{
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The directory `path` names, as an absolute path without `..`. `path` is absolute,
/// normalized and ends in `..`. `None` when a directory in it does not exist.
///
/// Only the parts that `..` leaves are dropped, so that the rest is spelled as in the paths of
/// the files beside it; behind a symbolic link the path is the canonical one.
fn without_parents(path: &str) -> Option<String>
{
    let canonical = |path: &str| std::fs::canonicalize(if path.is_empty() { "/" } else { path }).ok();
    let mut directory = String::new();
    for part in components(path) {
        if part != ".." {
            directory.push('/');
            directory.push_str(part);
            continue;
        }
        let parent = canonical(&format!("{directory}/.."))?;
        let kept = directory.rsplit_once('/').map_or("", |(kept, _)| kept);
        if canonical(kept).as_ref() == Some(&parent) {
            directory.truncate(kept.len());
        } else {
            directory = normalize_path(parent.to_str().filter(|parent| parent.starts_with('/'))?);
        }
    }
    Some(directory.trim_end_matches('/').to_owned())
}

/// The absolute path `path` without its `..` components, as the file system resolves them now;
/// `path` itself when it has none, is relative, or leads through a directory that does not exist
/// (see the module documentation).
pub(crate) fn resolve_parents(path: String) -> String
{
    resolve_through(path, |start| without_parents(&start))
}

/// `path` with its start up to the last `..` replaced by what `directory` says it is.
fn resolve_through(path: String, directory: impl FnOnce(String) -> Option<String>) -> String
{
    if !path.starts_with('/') || !path.contains("..") {
        return path;
    }
    let normalized = normalize_path(&path);
    let parts = components(&normalized);
    let Some(last) = parts.iter().rposition(|part| *part == "..") else {
        return path;
    };
    let (start, rest) = parts.split_at(last + 1);
    match directory(format!("/{}", start.join("/"))) {
        Some(directory) => normalize_path(&format!("{directory}/{}", rest.join("/"))),
        None => path,
    }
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

    /// The name of the file `recorded` everywhere outside the debug info: the local file a map
    /// leads to, else `recorded` itself, [`resolved`](Self::resolved).
    pub(crate) fn local(&self, recorded: String) -> String
    {
        self.resolved(self.mapped(recorded))
    }

    /// The local file a map leads to from `recorded`; `recorded` itself without one.
    pub(crate) fn mapped(&self, recorded: String) -> String
    {
        if self.finder.is_none() || self.map().is_empty() {
            return recorded;
        }
        lock(&self.found)
            .entry(normalize_path(&recorded))
            .or_insert_with_key(|path| {
                let candidates = self.map().candidates(path);
                candidates.into_iter().find(|candidate| Path::new(candidate).is_file())
            })
            .clone()
            .unwrap_or(recorded)
    }

    /// The recorded path `path` with its `..` [resolved](resolve_parents), as they were when
    /// first asked about.
    pub(crate) fn resolved(&self, path: String) -> String
    {
        resolve_through(path, |start| {
            lock(&self.parents)
                .entry(start)
                .or_insert_with_key(|start| without_parents(start))
                .clone()
        })
    }

    /// The file that the recorded path `path`, as [`local`](Self::local) returned it, named when
    /// first asked about, whatever its name: through a symbolic link, or in another letter case
    /// where the file system ignores it. `None` when there was none, and for a relative path: it
    /// is relative to the build, not to ferros.
    pub(crate) fn identity(&self, path: &str) -> Option<PathBuf>
    {
        if !path.starts_with('/') {
            return None;
        }
        if let Some(file) = lock(&self.identities).get(path) {
            return file.clone();
        }
        let file = std::fs::canonicalize(path).ok();
        lock(&self.identities).insert(path.to_owned(), file.clone());
        file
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
pub(super) mod tests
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

    /// A new directory under the system's temporary one, removed when dropped.
    pub(crate) struct Scratch(PathBuf);

    impl Scratch
    {
        pub(crate) fn new(name: &str) -> Self
        {
            let path = std::env::temp_dir().join(format!("ferros-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create a scratch directory");
            Self(path.canonicalize().expect("resolve it"))
        }

        pub(crate) fn path(&self, name: &str) -> String
        {
            self.0.join(name).to_str().expect("UTF-8 path").to_owned()
        }

        /// Create the directory `name`, and an empty file `file` in it.
        pub(crate) fn file(&self, name: &str, file: &str)
        {
            let directory = self.0.join(name);
            std::fs::create_dir_all(&directory).expect("create a directory");
            std::fs::write(directory.join(file), "").expect("create a file");
        }

        /// Make `link` a symbolic link to `target`, also when it already is one to another.
        #[expect(deprecated, reason = "the crate names no operating system's own function")]
        pub(crate) fn link(&self, target: &str, link: &str)
        {
            let _ = std::fs::remove_file(self.0.join(link));
            std::fs::soft_link(self.0.join(target), self.0.join(link)).expect("create a link");
        }
    }

    impl Drop for Scratch
    {
        fn drop(&mut self)
        {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Issue #1545: each `..` is dropped with the directory before it when that is a directory.
    /// The rest of the path need not exist, and what cannot be asked about stays.
    #[test]
    fn parent_components_are_resolved_where_their_directories_exist()
    {
        let scratch = Scratch::new("parents");
        scratch.file("app/src/deep", "x.rs");
        let root = scratch.path("app");
        let root = root.strip_suffix("/app").expect("the scratch directory");
        let paths = SourcePaths::default();
        let resolved = |path: &str| paths.resolved(path.to_owned());
        for (recorded, expected) in [
            ("app/src/../x.rs", "app/x.rs"),
            ("app/./src//../x.rs", "app/x.rs"),
            ("app/src/../../x.rs", "x.rs"),
            ("app/../app/src/deep/../y/x.rs", "app/src/y/x.rs"),
        ] {
            assert_eq!(
                resolved(&format!("{root}/{recorded}")),
                format!("{root}/{expected}"),
                "{recorded}"
            );
        }
        for path in [
            "/no/such/directory/src/../x.rs",
            "src/../x.rs",
            "../x.rs",
            "/w/./src/a..b/x.rs",
            "C:/w/src/../x.rs",
        ] {
            assert_eq!(resolved(path), path);
        }
        assert_eq!(resolved("/../x.rs"), "/x.rs");
        assert_eq!(resolved(&format!("{root}/app/src/..")), format!("{root}/app"));
        assert_eq!(resolved("/.."), "/");
    }

    /// Issue #1545: `..` after a symbolic link leaves the directory the link leads to, not the
    /// one that holds the link. A link that `..` does not leave stays in the path. What a
    /// recorded path led to first is what it means for the rest of the session.
    #[test]
    fn a_parent_component_after_a_symbolic_link_follows_it()
    {
        let scratch = Scratch::new("parent-links");
        scratch.file("app", "x.rs");
        scratch.file("deep/directory", "y.rs");
        scratch.file("deep", "x.rs");
        scratch.link("deep/directory", "app/link");
        scratch.link("app", "alias");
        let paths = SourcePaths::default();
        let resolved = |path: &str| paths.resolved(scratch.path(path));
        assert_eq!(resolved("app/link/../x.rs"), scratch.path("deep/x.rs"));
        assert_eq!(resolved("app/link/../../app/x.rs"), scratch.path("app/x.rs"));
        assert_eq!(resolved("app/link/../directory/../x.rs"), scratch.path("deep/x.rs"));
        assert_eq!(
            resolved("alias/new/../x.rs"),
            scratch.path("alias/new/../x.rs"),
            "no such directory"
        );
        std::fs::create_dir(scratch.path("app/new")).expect("create a directory");
        assert_eq!(resolved("alias/new/../x.rs"), scratch.path("alias/new/../x.rs"), "asked once");
        assert_eq!(
            resolved("alias/./new/deep/../../x.rs"),
            scratch.path("alias/./new/deep/../../x.rs")
        );
        assert_eq!(
            SourcePaths::default().resolved(scratch.path("alias/new/../x.rs")),
            scratch.path("alias/x.rs")
        );

        let file = |path: &str| Some(PathBuf::from(scratch.path(path)));
        assert_eq!(paths.identity(&scratch.path("alias/x.rs")), file("app/x.rs"));
        assert_eq!(paths.identity(&scratch.path("alias/later.rs")), None);
        scratch.file("app", "later.rs");
        scratch.link("deep", "alias");
        scratch.link("deep", "app/link");
        assert_eq!(resolved("app/link/../x.rs"), scratch.path("deep/x.rs"), "kept");
        assert_eq!(paths.identity(&scratch.path("alias/x.rs")), file("app/x.rs"), "kept");
        assert_eq!(paths.identity(&scratch.path("alias/later.rs")), None, "kept");
        assert_eq!(
            resolve_parents(scratch.path("app/link/../app/x.rs")),
            scratch.path("app/x.rs")
        );
    }
}
