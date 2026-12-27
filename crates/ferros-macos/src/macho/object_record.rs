//! What a debug-info cache entry's object files looked like when it was generated.
//!
//! A rebuild in the same directory that only moves lines keeps `LC_UUID` and the debug
//! map, so the entry's name cannot tell the two builds apart (#1371). The object files
//! can: the entry carries their sizes and modification times, appended after its DWARF
//! file so that both are published by one rename.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::hash::Fnv1a;

/// Ends an entry that has a record. The last byte is the format's version.
const MAGIC: [u8; 16] = *b"ferros-objects\0\x01";
/// Path hash, modification time (seconds, nanoseconds) and size, 8 bytes each.
const OBJECT_SIZE: usize = 32;
/// The object count and [`MAGIC`].
const FOOTER_SIZE: usize = 8 + MAGIC.len();

/// One object file, or the archive holding it, as it was on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ObjectState
{
    /// Hash of the path, which is long and only ever compared.
    path: u64,
    /// Seconds and nanoseconds since the epoch.
    modified: (i64, i64),
    size: u64,
}

fn path_hash(path: &Path) -> u64
{
    let mut hash = Fnv1a::default();
    hash.write(path.as_os_str().as_encoded_bytes());
    hash.finish()
}

/// The object files of one debug map that exist on disk, in debug-map order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ObjectRecord(Vec<ObjectState>);

impl ObjectRecord
{
    /// The current state of `objects`, leaving out those that cannot be read.
    pub(super) fn read(objects: &[PathBuf]) -> Self
    {
        Self(
            objects
                .iter()
                .filter_map(|path| {
                    let metadata = fs::metadata(path).ok()?;
                    Some(ObjectState {
                        path: path_hash(path),
                        modified: (metadata.mtime(), metadata.mtime_nsec()),
                        size: metadata.size(),
                    })
                })
                .collect(),
        )
    }

    /// Whether the object file at `path` was there.
    pub(super) fn has(&self, path: &Path) -> bool
    {
        let hash = path_hash(path);
        self.0.iter().any(|object| object.path == hash)
    }

    /// Whether an entry with the record `self` may be used for `executable`, whose object
    /// files are now `current`.
    ///
    /// A missing object file says nothing: the entry is what is left after `cargo clean`.
    /// Nor does one written after the executable: it belongs to a later build, and this
    /// is a kept copy of an earlier one that the later object files do not describe.
    pub(super) fn allows(&self, current: &Self, executable: &Path) -> bool
    {
        let Ok(linked) = fs::metadata(executable).map(|metadata| (metadata.mtime(), metadata.mtime_nsec())) else {
            return true;
        };
        current
            .0
            .iter()
            .filter(|object| object.modified <= linked)
            .all(|object| self.0.contains(object))
    }

    /// The bytes to append to the entry's DWARF file.
    pub(super) fn to_bytes(&self) -> Vec<u8>
    {
        let mut bytes = Vec::with_capacity(self.0.len() * OBJECT_SIZE + FOOTER_SIZE);
        for object in &self.0 {
            bytes.extend_from_slice(&object.path.to_le_bytes());
            bytes.extend_from_slice(&object.modified.0.to_le_bytes());
            bytes.extend_from_slice(&object.modified.1.to_le_bytes());
            bytes.extend_from_slice(&object.size.to_le_bytes());
        }
        bytes.extend_from_slice(&(self.0.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&MAGIC);
        bytes
    }

    /// Remove the record from the end of `entry` and return it. `None`, leaving `entry`
    /// as it is, for an entry without one: an older ferros wrote it.
    pub(super) fn split_from(entry: &mut Vec<u8>) -> Option<Self>
    {
        let (rest, count) = entry.strip_suffix(&MAGIC)?.split_last_chunk::<8>()?;
        let size = usize::try_from(u64::from_le_bytes(*count)).ok()?.checked_mul(OBJECT_SIZE)?;
        let dwarf_size = rest.len().checked_sub(size)?;
        let (fields, _) = rest[dwarf_size..].as_chunks::<8>();
        let (objects, _) = fields.as_chunks::<{ OBJECT_SIZE / 8 }>();
        let objects = objects
            .iter()
            .map(|&[path, seconds, nanoseconds, size]| ObjectState {
                path: u64::from_le_bytes(path),
                modified: (i64::from_le_bytes(seconds), i64::from_le_bytes(nanoseconds)),
                size: u64::from_le_bytes(size),
            })
            .collect();
        entry.truncate(dwarf_size);
        Some(Self(objects))
    }
}

#[cfg(test)]
mod tests
{
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn a_record_survives_the_round_trip_and_leaves_the_dwarf()
    {
        let state = |path| ObjectState {
            path,
            modified: (-1, 999),
            size: 7,
        };
        for record in [ObjectRecord::default(), ObjectRecord(vec![state(1), state(u64::MAX)])] {
            let mut entry = b"dwarf".to_vec();
            entry.extend(record.to_bytes());
            assert_eq!(ObjectRecord::split_from(&mut entry), Some(record));
            assert_eq!(entry, b"dwarf");
        }
    }

    #[test]
    fn an_entry_without_a_whole_record_is_left_alone()
    {
        let mut oversized = b"dwarf".to_vec();
        oversized.extend(u64::MAX.to_le_bytes());
        oversized.extend(MAGIC);
        let mut short = b"dwarf".to_vec();
        short.extend(1_u64.to_le_bytes());
        short.extend(MAGIC);
        for bytes in [b"dwarf".to_vec(), MAGIC.to_vec(), oversized, short] {
            let mut entry = bytes.clone();
            assert_eq!(ObjectRecord::split_from(&mut entry), None);
            assert_eq!(entry, bytes);
        }
    }

    #[test]
    fn only_a_changed_object_file_older_than_the_executable_disallows_an_entry()
    {
        let root = std::env::temp_dir().join(format!("ferros-object-record-{}", std::process::id()));
        fs::create_dir_all(&root).expect("create scratch directory");
        let write = |name: &str, contents: &str, seconds: u64| {
            let path = root.join(name);
            fs::write(&path, contents).expect("write file");
            fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)))
                .expect("set modification time");
            path
        };
        let objects = [write("a.o", "a", 10), write("b.o", "b", 10)];
        let executable = write("program", "", 20);
        let recorded = ObjectRecord::read(&objects);
        let allows = |record: &ObjectRecord| record.allows(&ObjectRecord::read(&objects), &executable);

        assert!(allows(&recorded), "unchanged");
        assert!(!allows(&ObjectRecord::default()), "never recorded");
        write("b.o", "b", 20);
        assert!(!allows(&recorded), "written again before the link");
        write("b.o", "b", 21);
        assert!(allows(&recorded), "written by a later build");
        write("b.o", "longer", 10);
        assert!(!allows(&recorded), "another size");
        fs::remove_file(&objects[1]).expect("remove object file");
        assert!(allows(&recorded), "one object file is gone");
        write("a.o", "a", 11);
        assert!(!allows(&recorded), "the remaining one changed");
        fs::remove_file(&executable).expect("remove executable");
        assert!(allows(&recorded), "no executable to compare with");
        let _ = fs::remove_dir_all(&root);
    }
}
