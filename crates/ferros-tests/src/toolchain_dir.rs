//! Where `build.rs` puts the value fixtures built with `FERROS_FIXTURE_TOOLCHAIN`.
//!
//! `build.rs` includes this file with `#[path]`; the crate compiles it only for its unit
//! tests. Each build goes into `<root>/<key>`, where the key hashes the compiler's
//! `rustc -vV` output and every input of the fixture build. The same compiler and inputs
//! reuse their directory (and its incremental cache); a different key gets its own
//! directory. No directory is ever removed, so a saved test binary keeps the fixtures it
//! embeds the path of until `cargo clean`.

use std::fs;
use std::path::{Path, PathBuf};

/// A stable 64-bit FNV-1a hash of `parts`, each length-prefixed, as 16 hex digits.
pub fn build_key<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String
{
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET;
    let mut feed = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    for part in parts {
        feed(&part.len().to_le_bytes());
        feed(part);
    }
    format!("{hash:016x}")
}

/// Creates (or reuses) `<root>/<key>` and returns its canonical path. Leaves every other
/// directory under `root` untouched.
///
/// # Panics
/// Panics if the directory cannot be created or resolved.
pub fn keyed_directory(root: &Path, key: &str) -> PathBuf
{
    let directory = root.join(key);
    fs::create_dir_all(&directory).unwrap_or_else(|err| panic!("create {}: {err}", directory.display()));
    // Loader-reported image paths are compared with fixture paths.
    directory
        .canonicalize()
        .unwrap_or_else(|err| panic!("resolve {}: {err}", directory.display()))
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::scratch;

    #[test]
    fn fixture_builds_get_one_directory_per_key_and_keep_the_others()
    {
        let root = scratch::create_dir("ferros-toolchain-dir");
        let oldest = build_key([b"rustc 1.85.0".as_slice(), b"fixtures".as_slice()]);
        let middle = build_key([b"rustc 1.92.0".as_slice(), b"fixtures".as_slice()]);
        assert_ne!(oldest, middle);
        // Length prefixes keep part boundaries in the key.
        assert_ne!(
            build_key([b"ab".as_slice(), b"c".as_slice()]),
            build_key([b"a".as_slice(), b"bc".as_slice()])
        );

        let first = keyed_directory(&root, &oldest);
        fs::write(first.join("ferros-fixture-values_shared"), b"oldest").unwrap();
        let second = keyed_directory(&root, &middle);
        assert_ne!(first, second, "two keys share one directory");
        fs::write(second.join("ferros-fixture-values_shared"), b"middle").unwrap();

        let again = keyed_directory(&root, &oldest);
        assert_eq!(again, first, "the same key must reuse its directory");
        assert_eq!(fs::read(first.join("ferros-fixture-values_shared")).unwrap(), b"oldest");
        assert_eq!(fs::read(second.join("ferros-fixture-values_shared")).unwrap(), b"middle");
        fs::remove_dir_all(&root).unwrap();
    }
}
