//! Where the source files of a program built with replaced paths are: `--source-map`, the map
//! Cargo writes beside a program for its `trim-paths` profile setting, and config
//! `[source.map]`, in that order.
//!
//! The engine asks for the map of each image whose debug information it reads
//! ([`SourceMaps::of_image`]) and applies it ([`ferros_controller::SourceMap`]), so every front
//! end names the local file. Nothing here fails a session: a file that cannot be used is a map
//! without prefixes, with the reason for the message about a source file that is not found.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ferros_controller::{SourceMap, SourcePrefix};
use serde_json::Value;

/// What follows a program's file name in the name of its map. Cargo's documentation calls it
/// an unremap file: <https://doc.rust-lang.org/cargo/reference/profiles.html#unremap-files>.
const SUFFIX: &str = ".trim-paths.json";

/// The format version this module reads.
const VERSION: u64 = 1;

/// The largest map read, in bytes. Cargo writes a line for each package, a few hundred bytes.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// The settings a session's source maps come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceMaps
{
    /// `--source-map`: over the map beside the program.
    pub flag: SourceMap,
    /// `[source.map]`: under it, because it is for every program.
    pub config: SourceMap,
    /// The `--resign` copy that is debugged, and the program it was made from, which has the
    /// map beside it.
    pub resigned: Option<(PathBuf, PathBuf)>,
}

impl SourceMaps
{
    /// The map of the image whose file is `image`: the flag's prefixes, then those Cargo wrote
    /// for it, then the config file's.
    pub fn of_image(&self, image: &Path) -> SourceMap
    {
        let image = match &self.resigned {
            Some((copy, original)) if same_file(copy, image) => original,
            _ => image,
        };
        self.flag.clone().or(beside(image)).or(self.config.clone())
    }
}

/// Whether two paths name one file. The loader can list a program under another path than the
/// one it was started by, such as `/private/tmp/app` for `/tmp/app`.
fn same_file(a: &Path, b: &Path) -> bool
{
    let resolved = |path| std::fs::canonicalize(path).ok();
    a == b || resolved(a).is_some_and(|a| resolved(b) == Some(a))
}

/// The map Cargo wrote beside `image`, or beside the file it is a symbolic link to.
fn beside(image: &Path) -> SourceMap
{
    let path = map_path(image);
    let result = match read(&path) {
        Err(Unusable::Absent) => match std::fs::canonicalize(image) {
            Ok(file) if file != image => read(&map_path(&file)),
            _ => Err(Unusable::Absent),
        },
        result => result,
    };
    result.unwrap_or_else(|unusable| {
        let mut map = SourceMap::default();
        map.problem = Some(match unusable {
            Unusable::Absent => format!("there is no {}, Cargo's map of the directories it removed", path.display()),
            Unusable::Because(reason) => {
                let problem = format!("cannot use {}: {reason}", path.display());
                ferros_utils::warn!("{problem}");
                problem
            }
        });
        map
    })
}

/// `<image>.trim-paths.json`.
fn map_path(image: &Path) -> PathBuf
{
    let mut name = OsString::from(image);
    name.push(SUFFIX);
    PathBuf::from(name)
}

/// Why a map beside a program gives no prefix.
#[derive(Debug, PartialEq, Eq)]
enum Unusable
{
    /// There is no such file: the program was not built with `trim-paths`, or was moved.
    Absent,
    /// It cannot be read or is not a map.
    Because(String),
}

fn read(path: &Path) -> Result<SourceMap, Unusable>
{
    let because = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => Unusable::Absent,
        _ => Unusable::Because(error.to_string()),
    };
    // Before opening it: opening a FIFO would wait for a writer.
    if !std::fs::metadata(path).map_err(because)?.is_file() {
        return Err(Unusable::Because("it is not a file".to_owned()));
    }
    let mut text = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut text))
        .map_err(because)?;
    if text.len() as u64 > MAX_BYTES {
        return Err(Unusable::Because(format!("it is larger than {MAX_BYTES} bytes")));
    }
    parse(&text).map_err(Unusable::Because)
}

/// The prefixes of a map's `text`. A record without an absolute `to` leads nowhere and is left
/// out; one with a field this version does not know is read all the same.
fn parse(text: &[u8]) -> Result<SourceMap, String>
{
    let map: Value = serde_json::from_slice(text).map_err(|error| format!("it is not JSON: {error}"))?;
    match map.get("v") {
        Some(version) if version.as_u64() == Some(VERSION) => {}
        Some(version) => return Err(format!("its format version is {version}, and this ferros reads {VERSION}")),
        None => return Err("it has no format version".to_owned()),
    }
    let remaps = map
        .get("remaps")
        .and_then(Value::as_array)
        .ok_or_else(|| "it has no list of remaps".to_owned())?;
    Ok(SourceMap::new(remaps.iter().filter_map(|remap| {
        let text = |key| remap.get(key).and_then(Value::as_str);
        let (from, to) = (text("from")?, text("to")?);
        (!from.is_empty() && Path::new(to).is_absolute()).then(|| SourcePrefix {
            from: from.to_owned(),
            to: to.to_owned(),
        })
    })))
}

/// Parse a `FROM=DIR` argument of `--source-map`. A relative DIR is under the current
/// directory, and `~/` is read under `HOME`: a shell leaves it alone after the `=`.
pub fn parse_prefix(text: &str) -> Result<SourcePrefix, String>
{
    let Some((from, to)) = text.split_once('=') else {
        return Err(format!("expected FROM=DIR, got '{text}'"));
    };
    if from.is_empty() || to.is_empty() {
        return Err(format!("expected FROM=DIR with a path on both sides, got '{text}'"));
    }
    let to = match crate::config::expand_home(to, crate::config::home_from_env().as_deref())? {
        Some(path) => path,
        None if Path::new(to).is_absolute() => PathBuf::from(to),
        // Resolved, so that `../app` does not show in every path.
        None => std::fs::canonicalize(to).unwrap_or_else(|_| crate::launch_options::absolute(Path::new(to))),
    };
    prefix(from, &to)
}

/// The prefix `from` that stands for the directory `to`.
pub fn prefix(from: &str, to: &Path) -> Result<SourcePrefix, String>
{
    let to = to.to_str().ok_or_else(|| format!("{} is not valid UTF-8", to.display()))?;
    Ok(SourcePrefix {
        from: from.to_owned(),
        to: to.to_owned(),
    })
}

#[cfg(test)]
mod tests;
