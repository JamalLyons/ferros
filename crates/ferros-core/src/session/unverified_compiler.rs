//! Whether a program comes from a Rust release newer than the last one the value printers were
//! verified with (issue #1403).

use std::fmt;
use std::path::PathBuf;

use super::Session;
use crate::symbols::frames::find_producer;
use crate::values::release::{NEWEST_VERIFIED, unverified_version};

/// A program or library with code from a compiler newer than the newest Rust release this
/// Ferros was verified with ([`Session::take_unverified_compiler`]). It says nothing about a
/// value being wrong: most releases change no layout. [`Display`](fmt::Display) is one line
/// that says what it means and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct UnverifiedCompiler
{
    /// The file of the image.
    pub image: PathBuf,
    /// The compiler's version as it names itself, such as `1.102.0` or `1.102.0-beta.3`.
    pub version: String,
}

impl fmt::Display for UnverifiedCompiler
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let (major, minor) = (NEWEST_VERIFIED.major, NEWEST_VERIFIED.minor);
        write!(
            f,
            "{} has code built with Rust {}, and this ferros was verified up to Rust {major}.{minor}: if a standard \
             library value shows as raw fields, update ferros or build with Rust {major}.{minor}",
            self.image.display(),
            self.version
        )
    }
}

impl Session
{
    /// The next loaded image with code from a Rust release newer than the last one Ferros was
    /// verified with. Each image is answered for once, so `None` means that nothing new was
    /// found since the last call.
    ///
    /// Only images whose debug information this session has read are looked at, because
    /// nothing prints a value without it: a program that is only started costs nothing here,
    /// and a library counts once a breakpoint, a stack trace or a value needs it. Never asks
    /// the backend. Code that names no rustc release (C, or a compiler that hides its
    /// version) does not count.
    #[must_use]
    pub fn take_unverified_compiler(&mut self) -> Option<UnverifiedCompiler>
    {
        for image in &mut self.loaded_images {
            if image.compilers_read {
                continue;
            }
            let Some(symbols) = image.symbols().and_then(|id| self.symbols.image_by_id(id)) else {
                continue;
            };
            // Debug information that is found later loads as new symbols.
            image.compilers_read = true;
            let Ok(dwarf) = symbols.dwarf() else {
                continue;
            };
            if let Some(version) = find_producer(dwarf, |producer| unverified_version(producer).map(str::to_owned)) {
                return Some(UnverifiedCompiler {
                    image: symbols.path().to_owned(),
                    version,
                });
            }
        }
        None
    }
}
