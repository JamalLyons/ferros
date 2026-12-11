//! Source files read from disk for the Source pane, cached by path and modification time.
//!
//! A file is read once and kept while its modification time and length stay the same; an
//! edit on disk (or a rebuilt file) is read again on the next lookup. A file that cannot be
//! read is not cached: the pane shows its no-source view and asks again at the next draw.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// The most files kept. A debugging session shows a handful; past this the cache starts over.
const CAPACITY: usize = 64;

/// The largest source file read, in bytes. Reads run on the UI thread; a larger file (a
/// generated one, or a line table that points at something that is not source) shows the
/// no-source hint instead of stalling the screen.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// One source file's lines, as read.
#[derive(Debug, PartialEq, Eq)]
pub struct SourceFile
{
    /// The file's lines without their line endings; line `n` is `lines[n - 1]`.
    pub lines: Vec<String>,
    /// When the file was last modified, when the file system says.
    pub modified: Option<SystemTime>,
}

impl SourceFile
{
    /// The text of 1-based line `line`, if the file has it.
    #[must_use]
    pub fn line(&self, line: u32) -> Option<&str>
    {
        let index = usize::try_from(line.checked_sub(1)?).ok()?;
        self.lines.get(index).map(String::as_str)
    }

    /// How many lines the file has.
    #[must_use]
    pub fn len(&self) -> u32
    {
        u32::try_from(self.lines.len()).unwrap_or(u32::MAX)
    }
}

/// What a cached file was read at.
#[derive(Debug)]
struct Cached
{
    modified: Option<SystemTime>,
    len: u64,
    file: Rc<SourceFile>,
}

/// Source files by path. Lookups take `&self` (the pane draws from `&self`).
#[derive(Debug, Default)]
pub struct SourceCache
{
    files: RefCell<HashMap<PathBuf, Cached>>,
}

impl SourceCache
{
    /// How many files are cached.
    #[cfg(test)]
    pub fn len(&self) -> usize
    {
        self.files.borrow().len()
    }

    /// The file at `path`: the cached copy while its modification time and length are those
    /// it was read at, otherwise read again. `None` when it cannot be read, is larger than
    /// [`MAX_BYTES`], or holds a NUL byte (a binary file, not source).
    pub fn get(&self, path: &Path) -> Option<Rc<SourceFile>>
    {
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let modified = metadata.modified().ok();
        let len = metadata.len();
        if len > MAX_BYTES {
            return None;
        }
        let mut files = self.files.borrow_mut();
        if let Some(cached) = files.get(path)
            && cached.modified == modified
            && cached.len == len
        {
            return Some(Rc::clone(&cached.file));
        }
        let bytes = fs::read(path).ok()?;
        if bytes.contains(&0) {
            return None;
        }
        let lines = String::from_utf8_lossy(&bytes).lines().map(str::to_owned).collect();
        let file = Rc::new(SourceFile { lines, modified });
        if files.len() >= CAPACITY {
            files.clear();
        }
        files.insert(
            path.to_owned(),
            Cached {
                modified,
                len,
                file: Rc::clone(&file),
            },
        );
        Some(file)
    }
}

#[cfg(test)]
mod tests
{
    use std::fs::File;
    use std::time::Duration;

    use super::*;
    use crate::tui::panes::source::tests::TempDir;

    #[test]
    fn a_file_too_large_or_with_a_nul_byte_is_not_source()
    {
        let dir = TempDir::new();
        let big = dir.path().join("big.rs");
        let file = File::create(&big).expect("create");
        file.set_len(MAX_BYTES + 1).expect("grow");
        let binary = dir.path().join("binary.rs");
        fs::write(&binary, b"fn main() {}\n\0\x01").expect("write");
        let cache = SourceCache::default();
        assert!(cache.get(&big).is_none(), "over the size cap");
        assert!(cache.get(&binary).is_none(), "a NUL byte");
    }

    #[test]
    fn a_file_is_read_once_and_again_after_it_changes_on_disk()
    {
        let dir = TempDir::new();
        let path = dir.write("a.rs", "fn main()\r\n{\n}\n");
        let cache = SourceCache::default();

        let first = cache.get(&path).expect("readable");
        assert_eq!(first.lines, ["fn main()", "{", "}"]);
        assert_eq!(first.len(), 3);
        assert_eq!(first.line(1), Some("fn main()"));
        assert_eq!(first.line(0), None);
        assert_eq!(first.line(4), None);
        let again = cache.get(&path).expect("readable");
        assert!(Rc::ptr_eq(&first, &again), "an unchanged file comes from the cache");

        // Same length, newer modification time: read again.
        fs::write(&path, "fn mian()\r\n{\n}\n").expect("write");
        let later = first.modified.expect("mtime") + Duration::from_secs(5);
        File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(later))
            .expect("set mtime");
        let changed = cache.get(&path).expect("readable");
        assert_eq!(changed.line(1), Some("fn mian()"));
    }

    #[test]
    fn a_missing_file_or_a_directory_has_no_source()
    {
        let dir = TempDir::new();
        let cache = SourceCache::default();
        assert_eq!(cache.get(&dir.path().join("missing.rs")), None);
        assert_eq!(cache.get(dir.path()), None);
    }

    #[test]
    fn bytes_that_are_not_utf8_are_replaced_not_refused()
    {
        let dir = TempDir::new();
        let path = dir.path().join("latin1.rs");
        fs::write(&path, b"// caf\xe9\n").expect("write");
        let file = SourceCache::default().get(&path).expect("readable");
        assert_eq!(file.line(1), Some("// caf\u{fffd}"));
    }
}
