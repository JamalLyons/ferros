//! Reading the versions of the repository a choice compares.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;

use crate::Result;

pub const JUST_FILE: &str = "JustFile";

/// The sources of one version that a choice reads, by path from the repository root.
pub type Snapshot = BTreeMap<String, Rc<str>>;

/// A repository. `env` is added to every `git` call: the replay writes its trees to an object
/// directory of its own.
#[derive(Clone, Debug, Default)]
pub struct Repo
{
    pub root: PathBuf,
    pub env: Vec<(String, PathBuf)>,
    /// Texts by object id, so that versions share the files they have in common.
    texts: Rc<RefCell<HashMap<String, Rc<str>>>>,
}

/// What a snapshot is read from.
#[derive(Clone, Copy, Debug)]
pub enum Version<'a>
{
    Commit(&'a str),
    WorkingTree,
}

impl Repo
{
    /// The repository that contains the current directory.
    pub fn discover() -> Result<Self>
    {
        let output = Command::new("git").args(["rev-parse", "--show-toplevel"]).output()?;
        if !output.status.success() {
            return Err("not in a git repository".into());
        }
        let root = String::from_utf8(output.stdout)?;
        Ok(Self {
            root: PathBuf::from(root.trim_end()),
            ..Self::default()
        })
    }

    pub fn at(root: PathBuf) -> Self
    {
        Self { root, ..Self::default() }
    }

    pub fn command<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command
    {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.root).args(args);
        for (name, value) in &self.env {
            command.env(name, value);
        }
        command
    }

    /// The output of a git command, or an error that names it.
    pub fn git(&self, args: &[&str]) -> Result<String>
    {
        let output = self.command(args).output()?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(format!("git {}: {}", args.join(" "), message.trim()).into());
        }
        Ok(String::from_utf8(output.stdout)?)
    }

    pub fn succeeds(&self, args: &[&str]) -> bool
    {
        self.command(args).output().is_ok_and(|output| output.status.success())
    }

    /// Paths, one per line of a git command's output that ends them with NUL.
    pub fn paths(&self, args: &[&str]) -> Result<BTreeSet<String>>
    {
        let output = self.git(args)?;
        Ok(output
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// The directory every worktree of this repository shares.
    pub fn common_dir(&self) -> Result<PathBuf>
    {
        let dir = self.git(&["rev-parse", "--git-common-dir"])?;
        Ok(self.root.join(dir.trim_end()))
    }

    /// The sources a choice reads.
    pub fn snapshot(&self, version: Version<'_>) -> Result<Snapshot>
    {
        match version {
            Version::Commit(commit) => self.blobs(&["ls-tree", "-rz", commit, "--", "crates", JUST_FILE]),
            Version::WorkingTree => {
                let mut paths = self.paths(&["ls-files", "-z", "--", "crates", JUST_FILE])?;
                paths.extend(self.paths(&["ls-files", "-z", "--others", "--exclude-standard", "--", "crates"])?);
                let read = |path: String| match fs::read_to_string(self.root.join(&path)) {
                    Ok(text) => Some(Ok((path, Rc::from(text)))),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => Some(Err(format!("{path}: {error}").into())),
                };
                paths.into_iter().filter(|path| is_read(path)).filter_map(read).collect()
            }
        }
    }

    /// `newer`, with the files that differ in `commit` replaced: cheaper than reading them all.
    pub fn snapshot_like(&self, commit: &str, newer: &Snapshot, differing: &BTreeSet<String>) -> Result<Snapshot>
    {
        let mut snapshot = newer.clone();
        snapshot.retain(|path, _| !differing.contains(path));
        let paths: Vec<&str> = differing.iter().map(String::as_str).filter(|path| is_read(path)).collect();
        if !paths.is_empty() {
            let mut args = vec!["ls-tree", "-rz", commit, "--"];
            args.extend(&paths);
            snapshot.extend(self.blobs(&args)?);
        }
        Ok(snapshot)
    }

    /// The Rust sources a `git ls-tree -z` lists.
    fn blobs(&self, list: &[&str]) -> Result<Snapshot>
    {
        let mut snapshot = Snapshot::new();
        let mut texts = self.texts.borrow_mut();
        let mut reader: Option<(Child, BufReader<ChildStdout>)> = None;
        for entry in self.git(list)?.split('\0').filter(|entry| !entry.is_empty()) {
            // `<mode> <type> <object id>\t<path>`
            let (object, path) = entry.split_once('\t').ok_or_else(|| format!("git ls-tree: {entry:?}"))?;
            let object = object.rsplit(' ').next().unwrap_or_default();
            if !is_read(path) {
                continue;
            }
            let text = if let Some(text) = texts.get(object) {
                Rc::clone(text)
            } else {
                if reader.is_none() {
                    let mut child = self
                        .command(["cat-file", "--batch"])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()?;
                    let output = child.stdout.take().ok_or("git cat-file has no output")?;
                    reader = Some((child, BufReader::new(output)));
                }
                let (child, output) = reader.as_mut().ok_or("git cat-file is not running")?;
                let text: Rc<str> = Rc::from(read_blob(child, output, object)?);
                texts.insert(object.to_owned(), Rc::clone(&text));
                text
            };
            snapshot.insert(path.to_owned(), text);
        }
        if let Some((mut child, _)) = reader {
            drop(child.stdin.take());
            child.wait()?;
        }
        Ok(snapshot)
    }
}

fn read_blob(child: &mut Child, output: &mut BufReader<ChildStdout>, object: &str) -> Result<String>
{
    writeln!(child.stdin.as_mut().ok_or("git cat-file has no input")?, "{object}")?;
    let mut header = String::new();
    output.read_line(&mut header)?;
    // `<object id> blob <size>`
    let size = header
        .trim_end()
        .rsplit(' ')
        .next()
        .and_then(|size| size.parse::<usize>().ok());
    // The blob and the newline after it.
    let mut bytes = vec![0; size.ok_or_else(|| format!("git cat-file: {}", header.trim_end()))? + 1];
    output.read_exact(&mut bytes)?;
    bytes.pop();
    Ok(String::from_utf8(bytes)?)
}

/// A Rust source, a manifest, which says what its package depends on, or the test recipes.
fn is_read(path: &str) -> bool
{
    let extension = Path::new(path).extension();
    path == JUST_FILE
        || (path.starts_with("crates/") && extension.is_some_and(|extension| extension == "rs" || extension == "toml"))
}
