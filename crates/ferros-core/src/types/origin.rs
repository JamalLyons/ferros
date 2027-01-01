//! Whose code a stack frame runs: the program's, the standard library's, or a dependency's.
//!
//! The classifier here is shared: the panic stop's first user frame, the `file:line`
//! preference for the program's own files (issue #772) and [`StackFrame::origin`] all
//! ask the same questions of a symbol name and a source path.
//!
//! [`StackFrame::origin`]: super::StackFrame::origin

/// Whose code a frame runs, judged from its function name and source path
/// ([`StackFrame::origin`](super::StackFrame::origin)).
///
/// Front ends use it to fold runtime frames and de-emphasize library code; it is a
/// best-effort label, not a guarantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameOrigin
{
    /// The program's own code: a source file outside the standard library and Cargo's
    /// dependency checkouts.
    User,
    /// Rust's standard library (`std`, `core`, `alloc` and the panic runtimes), by
    /// function name or by a `/rustc/<hash>/` or `library/<crate>/` source path.
    Std,
    /// A dependency's code: a source file Cargo unpacked from a registry or git source.
    Dependency,
    /// Not known: no source location and a name that is not the standard library's
    /// (system libraries, the dynamic loader, code without debug information).
    Unknown,
}

impl FrameOrigin
{
    /// Classify a frame from its function's display name and its source file, if known.
    #[must_use]
    pub fn classify(function: Option<&str>, file: Option<&str>) -> Self
    {
        if function.is_some_and(is_std_symbol) {
            return Self::Std;
        }
        let Some(file) = file else {
            return Self::Unknown;
        };
        let path = normalize_path(file);
        if is_std_source_path(&path) {
            Self::Std
        } else if is_dependency_source(&path) {
            Self::Dependency
        } else {
            Self::User
        }
    }
}

/// Which callees source-line `step` runs over instead of entering
/// ([`Session::set_step_filter`](crate::Session::set_step_filter)), judged by the
/// callee's [`FrameOrigin`]. Instruction steps are never filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StepFilter
{
    /// Enter every callee with line information.
    Off,
    /// Run over the Rust standard library ([`FrameOrigin::Std`]). The default.
    #[default]
    Std,
    /// Run over the standard library and dependencies ([`FrameOrigin::Std`] and
    /// [`FrameOrigin::Dependency`]).
    Deps,
}

impl StepFilter
{
    /// Every filter level, from least to most filtering.
    pub const ALL: [Self; 3] = [Self::Off, Self::Std, Self::Deps];

    /// Whether `step` runs over a callee of `origin`.
    #[must_use]
    pub fn skips(self, origin: FrameOrigin) -> bool
    {
        match self {
            Self::Off => false,
            Self::Std => origin == FrameOrigin::Std,
            Self::Deps => matches!(origin, FrameOrigin::Std | FrameOrigin::Dependency),
        }
    }

    /// The level's name: `off`, `std` or `deps`.
    #[must_use]
    pub fn as_str(self) -> &'static str
    {
        match self {
            Self::Off => "off",
            Self::Std => "std",
            Self::Deps => "deps",
        }
    }
}

impl std::fmt::Display for StepFilter
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for StepFilter
{
    type Err = String;

    /// Parse `off`, `std` or `deps`.
    fn from_str(text: &str) -> Result<Self, Self::Err>
    {
        Self::ALL
            .into_iter()
            .find(|level| level.as_str() == text)
            .ok_or_else(|| format!("unknown step filter '{text}' (use off, std or deps)"))
    }
}

/// Path components, ignoring empty and `.` components; `/` and `\` both separate.
pub(crate) fn components(path: &str) -> Vec<&str>
{
    path.split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect()
}

/// A rendered path's [`components`] joined with `/`, with a leading `/` when the path is
/// absolute. `..` components are kept.
pub(crate) fn normalize_path(path: &str) -> String
{
    let joined = components(path).join("/");
    if path.starts_with('/') { format!("/{joined}") } else { joined }
}

/// Whether a normalized source path is a dependency's rather than the program's own: a
/// file Cargo unpacked from a registry or git source (`.cargo/registry/`, `.cargo/git/`
/// under any directory, or the remapped `/cargo/registry/`, `/cargo/git/` and
/// `/cargo/deps/`), the standard library's (`/rustc/<hash>/` or a `rustlib/src/rust/`
/// checkout). In a `CARGO_HOME` of another name they are known by the hash that Cargo ends the
/// name of an index or a repository with: `registry/src/<index>-<hash>/` and
/// `git/checkouts/<name>-<hash>/`. A short `file:line` suffix prefers the program's own files
/// over these (issue #772).
pub(crate) fn is_dependency_source(path: &str) -> bool
{
    let parts = components(path);
    let rooted = path.starts_with('/');
    (rooted && parts.first() == Some(&"rustc"))
        || (rooted && parts.first() == Some(&"cargo") && matches!(parts.get(1), Some(&("registry" | "git" | "deps"))))
        || parts
            .windows(2)
            .any(|pair| pair[0] == ".cargo" && matches!(pair[1], "registry" | "git"))
        || parts.windows(3).any(|triple| {
            triple == ["rustlib", "src", "rust"]
                || (matches!(triple[..2], ["registry", "src"] | ["git", "checkouts"]) && ends_with_cargo_hash(triple[2]))
        })
}

/// Whether `name` ends with `-` and a hash as Cargo writes it: 16 lower-case hexadecimal digits.
fn ends_with_cargo_hash(name: &str) -> bool
{
    let hash = name.rsplit_once('-').map(|(_, hash)| hash);
    hash.is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

/// Whether a normalized source path is one a build recorded without its directory, as Cargo's
/// `trim-paths` does: a relative path, or one under `/cargo/`. The standard library's
/// `/rustc/<hash>/` is not: every build has it.
pub(crate) fn is_removed_directory(path: &str) -> bool
{
    !path.starts_with('/') || path.starts_with("/cargo/")
}

/// Whether a demangled function name is in Rust's standard library, including a
/// `<std::...>` or `<core::...>` impl.
pub(crate) fn is_std_symbol(name: &str) -> bool
{
    const PREFIXES: &[&str] = &["std::", "core::", "alloc::", "__rustc::", "panic_unwind::", "panic_abort::"];
    let inner = name.strip_prefix('<').unwrap_or(name);
    PREFIXES.iter().any(|prefix| inner.starts_with(prefix))
}

/// Whether a normalized source path is in Rust's standard library sources.
pub(crate) fn is_std_source_path(path: &str) -> bool
{
    path.starts_with("/rustc/")
        || path.starts_with("library/std/")
        || path.starts_with("library/core/")
        || path.starts_with("library/alloc/")
        || path.starts_with("library/panic_unwind/")
        || path.starts_with("library/panic_abort/")
        || path.contains("/rustlib/src/rust/library/")
        || path.contains("/library/std/src/")
        || path.contains("/library/core/src/")
        || path.contains("/library/alloc/src/")
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn step_filter_levels_skip_by_origin()
    {
        use FrameOrigin::{Dependency, Std, Unknown, User};
        assert!(!StepFilter::Off.skips(Std));
        assert!(StepFilter::Std.skips(Std) && !StepFilter::Std.skips(Dependency));
        assert!(StepFilter::Deps.skips(Std) && StepFilter::Deps.skips(Dependency));
        for level in StepFilter::ALL {
            assert!(!level.skips(User) && !level.skips(Unknown));
            assert_eq!(level.as_str().parse::<StepFilter>(), Ok(level));
        }
        assert_eq!(StepFilter::default(), StepFilter::Std);
        assert!("all".parse::<StepFilter>().is_err());
    }

    #[test]
    fn std_names_and_paths_are_std()
    {
        assert_eq!(
            FrameOrigin::classify(Some("std::rt::lang_start_internal"), None),
            FrameOrigin::Std
        );
        assert_eq!(
            FrameOrigin::classify(Some("<core::option::Option<i32>>::unwrap"), Some("/w/src/main.rs")),
            FrameOrigin::Std
        );
        // The same file, where Cargo's map of a `trim-paths` build leads.
        for root in ["/rustc/abc", "/Users/me/.rustup/toolchains/stable/lib/rustlib/src/rust"] {
            for file in [
                "std/src/rt.rs",
                "panic_unwind/src/lib.rs",
                "stdarch/crates/core_arch/src/lib.rs",
            ] {
                let path = format!("{root}/library/{file}");
                assert_eq!(FrameOrigin::classify(Some("app::f"), Some(&path)), FrameOrigin::Std, "{path}");
            }
        }
        assert_eq!(
            FrameOrigin::classify(
                Some("x"),
                Some("/Users/me/.rustup/toolchains/stable/lib/rustlib/src/rust/library/core/src/lib.rs")
            ),
            FrameOrigin::Std
        );
    }

    #[test]
    fn registry_and_git_sources_are_dependencies()
    {
        for path in [
            "/Users/me/.cargo/registry/src/index.crates.io-1/serde-1.0.0/src/lib.rs",
            "/home/ci/.cargo/git/checkouts/x-1/src/lib.rs",
            "/cargo/registry/src/index.crates.io-1/serde-1.0.0/src/lib.rs",
        ] {
            assert_eq!(
                FrameOrigin::classify(Some("serde::de::f"), Some(path)),
                FrameOrigin::Dependency,
                "{path}"
            );
        }
    }

    #[test]
    fn program_files_are_user_and_bare_names_unknown()
    {
        assert_eq!(
            FrameOrigin::classify(Some("app::main"), Some("/w/src/main.rs")),
            FrameOrigin::User
        );
        assert_eq!(FrameOrigin::classify(None, Some("src/main.rs")), FrameOrigin::User);
        assert_eq!(FrameOrigin::classify(Some("start"), None), FrameOrigin::Unknown);
        assert_eq!(FrameOrigin::classify(None, None), FrameOrigin::Unknown);
    }

    #[test]
    fn dependency_sources_are_recognized_by_path()
    {
        for path in [
            "/Users/me/.cargo/registry/src/index.crates.io-1/serde-1.0.0/src/lib.rs",
            "/home/ci/.cargo/git/checkouts/x-1/src/lib.rs",
            "/cargo/registry/src/index.crates.io-1/serde-1.0.0/src/lib.rs",
            "/cargo/deps/hashbrown-0.17.1/src/lib.rs",
            "/opt/rust/registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.0/src/lib.rs",
            "/opt/rust/git/checkouts/serde-0123456789abcdef/1a2b3c4/src/lib.rs",
            "/rustc/0123abc/library/std/src/lib.rs",
            "/Users/me/.rustup/toolchains/stable/lib/rustlib/src/rust/library/core/src/lib.rs",
        ] {
            assert!(is_dependency_source(path), "{path}");
        }
        for path in [
            "/Users/me/app/src/lib.rs",
            "/Users/me/cargo/src/lib.rs",
            "src/lib.rs",
            "/w/registry/src/lib.rs",
            "/w/registry/src/index-client/lib.rs",
            "/w/registry/src/index-0123456789ABCDEF/lib.rs",
            "/w/git/checkouts/lib-0123456789abcde/lib.rs",
            "/w/src/checkouts/lib-0123456789abcdef/lib.rs",
            "/work/rustc/src/lib.rs",
        ] {
            assert!(!is_dependency_source(path), "{path}");
        }
    }

    /// `normalize_path` drops empty and `.` components and keeps `..`.
    #[test]
    fn paths_normalize_without_resolving_parent_components()
    {
        assert_eq!(normalize_path("/w/./src//lib.rs"), "/w/src/lib.rs");
        assert_eq!(normalize_path("/w/a/../lib.rs"), "/w/a/../lib.rs");
        assert_eq!(normalize_path("./src/lib.rs"), "src/lib.rs");
        assert_eq!(normalize_path(""), "");
    }
}
