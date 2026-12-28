//! The Rust release that compiled a unit, and the window of releases whose standard
//! library layouts the pretty-printers know.
//!
//! Pretty-printers read private standard library layouts (`RawVec`, `RcInner`, hashbrown,
//! B-tree nodes, `Once`), which change between releases. Each change gets a layout probe
//! arm in its printer. Arms are kept only for a rolling window of releases: from
//! [`OLDEST_SUPPORTED`], about one year (eight or nine stable releases) before the newest
//! stable, to the newest stable. A type from a unit that an older release compiled shows
//! its raw fields and a note instead (see [`older_release_note`]): a layout probe may
//! match an old layout and still read it wrong, as `Once` state did before Rust 1.90.
//!
//! [`NEWEST_VERIFIED`] is the newest release the printers were tested with. A program from a
//! newer one still prints, since most releases change no layout, and
//! [`Session::take_unverified_compiler`](crate::Session::take_unverified_compiler) says so.
//!
//! rustc names its release in each unit's `DW_AT_producer`, such as
//! `clang LLVM (rustc version 1.92.0 (ded5c06cf 2025-12-08))`. A unit with no producer, or
//! one that names no rustc release (C code), is not limited.

use std::fmt;

/// A Rust release, `major.minor.patch`. Pre-release suffixes (`-nightly`, `-beta.3`) are
/// ignored, so a nightly compares as the release it becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RustRelease
{
    /// `1` for every Rust release so far.
    pub major: u32,
    /// The stable release number, such as `92` in `1.92.0`.
    pub minor: u32,
    /// The point release.
    pub patch: u32,
}

/// The oldest release whose standard library layouts the pretty-printers read. Move it
/// forward with the fixture toolchains in `JustFile`; see "Debuggee toolchains" in
/// `crates/ferros-tests/README.md`.
pub const OLDEST_SUPPORTED: RustRelease = RustRelease::new(1, 92, 0);

/// The newest release whose standard library layouts the pretty-printers were verified
/// with: the final release `just test-values stable` last passed with. Raise it only after
/// that passes with a newer one ("Debuggee toolchains" in `crates/ferros-tests/README.md`);
/// `values_release::the_newest_verified_release_is_current` fails until then. Point releases
/// count as the same release.
pub const NEWEST_VERIFIED: RustRelease = RustRelease::new(1, 101, 0);

impl RustRelease
{
    /// The release `major.minor.patch`.
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self
    {
        Self { major, minor, patch }
    }

    /// Parse a release such as `1.92.0`, `1.100.1` or `1.102.0-nightly`. A missing patch
    /// number reads as `0`.
    ///
    /// ```
    /// use ferros_core::test_util::RustRelease;
    ///
    /// assert_eq!(
    ///     RustRelease::parse("1.92.0"),
    ///     Some(RustRelease::new(1, 92, 0))
    /// );
    /// assert_eq!(
    ///     RustRelease::parse("1.102.0-nightly"),
    ///     Some(RustRelease::new(1, 102, 0))
    /// );
    /// assert_eq!(RustRelease::parse("1.92"), Some(RustRelease::new(1, 92, 0)));
    /// assert_eq!(RustRelease::parse("stable"), None);
    /// ```
    #[must_use]
    pub fn parse(text: &str) -> Option<Self>
    {
        let version = text.split(['-', '+']).next()?;
        let mut parts = version.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next().map_or(Some(0), |patch| patch.parse().ok())?;
        parts.next().is_none().then_some(Self { major, minor, patch })
    }

    /// The release a `DW_AT_producer` string names, such as
    /// `clang LLVM (rustc version 1.92.0 (ded5c06cf 2025-12-08))`. `None` when it names no
    /// rustc release.
    ///
    /// ```
    /// use ferros_core::test_util::RustRelease;
    ///
    /// let producer = "clang LLVM (rustc version 1.86.0 (05f9846f8 2025-03-31))";
    /// assert_eq!(
    ///     RustRelease::from_producer(producer),
    ///     Some(RustRelease::new(1, 86, 0))
    /// );
    /// assert_eq!(
    ///     RustRelease::from_producer("Apple clang version 17.0.0"),
    ///     None
    /// );
    /// ```
    #[must_use]
    pub fn from_producer(producer: &str) -> Option<Self>
    {
        Self::parse(rustc_version(producer)?)
    }

    /// Whether the pretty-printers know this release's standard library layouts.
    #[must_use]
    pub fn is_supported(self) -> bool
    {
        self >= OLDEST_SUPPORTED
    }

    /// Whether this release is newer than [`NEWEST_VERIFIED`]. A point release is not: it
    /// fixes bugs and keeps layouts. A beta or nightly counts as the release it becomes.
    ///
    /// ```
    /// use ferros_core::test_util::{NEWEST_VERIFIED, RustRelease};
    ///
    /// let RustRelease { major, minor, .. } = NEWEST_VERIFIED;
    /// assert!(!RustRelease::new(major, minor, 1).is_unverified());
    /// assert!(RustRelease::new(major, minor + 1, 0).is_unverified());
    /// ```
    #[must_use]
    pub fn is_unverified(self) -> bool
    {
        (self.major, self.minor) > (NEWEST_VERIFIED.major, NEWEST_VERIFIED.minor)
    }
}

/// The version rustc gave itself in a `DW_AT_producer` string, with any suffix:
/// `1.102.0-beta.3`.
fn rustc_version(producer: &str) -> Option<&str>
{
    let (_, rest) = producer.split_once("rustc version ")?;
    rest.split([' ', ')']).next()
}

/// The version of the compiler `producer` names, when its release
/// [is unverified](RustRelease::is_unverified).
pub(crate) fn unverified_version(producer: &str) -> Option<&str>
{
    rustc_version(producer).filter(|version| RustRelease::parse(version).is_some_and(RustRelease::is_unverified))
}

impl fmt::Display for RustRelease
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The note after the raw fields of a standard library value that `release` laid out,
/// when that release is older than [`OLDEST_SUPPORTED`].
///
/// ```
/// use ferros_core::test_util::{RustRelease, older_release_note};
///
/// assert_eq!(
///     older_release_note(RustRelease::new(1, 86, 0)),
///     "<Rust 1.86.0 std layout: pretty-printing needs 1.92.0 or newer>"
/// );
/// ```
#[must_use]
pub fn older_release_note(release: RustRelease) -> String
{
    format!("<Rust {release} std layout: pretty-printing needs {OLDEST_SUPPORTED} or newer>")
}

#[cfg(test)]
mod tests
{
    use super::{NEWEST_VERIFIED, OLDEST_SUPPORTED, RustRelease, unverified_version};

    #[test]
    fn releases_order_numerically()
    {
        let parse = |text| RustRelease::parse(text).expect(text);
        assert!(parse("1.100.0") > parse("1.99.1"));
        assert!(parse("1.92.0") > parse("1.91.1"));
        assert!(parse("1.102.0-nightly") > parse("1.100.1"));
        assert!(!parse("1.91.1").is_supported());
        assert!(OLDEST_SUPPORTED.is_supported());
    }

    #[test]
    fn only_a_later_minor_release_is_unverified()
    {
        let RustRelease { major, minor, .. } = NEWEST_VERIFIED;
        let version = |minor: u32, rest: &str| {
            let version = format!("{major}.{minor}.{rest}");
            let producer = format!("clang LLVM (rustc version {version} (0123456789 2026-01-01))");
            let found = unverified_version(&producer).map(str::to_owned);
            assert!(found.is_none() || found == Some(version), "{found:?}");
            found.is_some()
        };
        for rest in ["0", "1", "0-beta.7", "0-nightly", "0-dev"] {
            assert!(!version(minor, rest), "{rest}");
            assert!(!version(minor - 1, rest), "{rest}");
            assert!(version(minor + 1, rest), "{rest}");
        }
        for other in ["Apple clang version 17.0.0", "my rustc 9.9.0", "rustc version later"] {
            assert_eq!(unverified_version(other), None);
        }
        const { assert!(NEWEST_VERIFIED.minor > OLDEST_SUPPORTED.minor) };
    }

    #[test]
    fn malformed_releases_do_not_parse()
    {
        for text in ["", "1", "1.x.0", "1.92.0.1", "beta"] {
            assert_eq!(RustRelease::parse(text), None, "{text}");
        }
        assert_eq!(RustRelease::from_producer("rustc version"), None);
    }
}
