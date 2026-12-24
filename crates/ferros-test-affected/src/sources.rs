//! Parsed sources, kept while a choice looks at them again and again, and which code can see
//! which: packages, modules and glob imports.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::git::Snapshot;
use crate::scopes::Scope;
use crate::syntax::{Binding, Item, Kind, Source};

/// A text and the hashes of its words.
type Words = (Rc<str>, Rc<HashSet<u64>>);

/// By source and where the function starts.
type Bodies = HashMap<(*const u8, u32), Option<Rc<Scope>>>;

/// Parsed sources, function bodies and the words of each text, by the text's address. The
/// texts are kept too, so an address stays its text's.
#[derive(Debug, Default)]
pub struct Cache
{
    parsed: RefCell<HashMap<*const u8, Rc<Source>>>,
    words: RefCell<HashMap<*const u8, Words>>,
    bodies: RefCell<Bodies>,
}

impl Cache
{
    pub fn parse(&self, path: &str, text: &Rc<str>) -> Result<Rc<Source>, String>
    {
        if let Some(source) = self.parsed.borrow().get(&text.as_ptr()) {
            return Ok(Rc::clone(source));
        }
        self.has_word(text, "");
        let source = Rc::new(Source::parse(text).map_err(|error| format!("{path}: {error}"))?);
        self.parsed.borrow_mut().insert(text.as_ptr(), Rc::clone(&source));
        Ok(source)
    }

    /// Parses several sources at once: [`Self::parse`] of each is then free. One that does not
    /// parse is left for it to report.
    fn prepare(&self, texts: &[(&String, &Rc<str>)])
    {
        let waiting: Vec<&Rc<str>> = {
            let parsed = self.parsed.borrow();
            texts
                .iter()
                .map(|(_, text)| *text)
                .filter(|text| !parsed.contains_key(&text.as_ptr()))
                .collect()
        };
        let threads = thread::available_parallelism().map_or(1, usize::from).min(waiting.len());
        if threads < 2 {
            return;
        }
        let waiting_texts: Vec<&str> = waiting.iter().map(|text| &***text).collect();
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            while let number = next.fetch_add(1, Ordering::Relaxed)
                && let Some(text) = waiting_texts.get(number)
            {
                done.push((number, Source::parse(text).ok()));
            }
            done
        };
        let done: Vec<(usize, Option<Source>)> = thread::scope(|scope| {
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .flatten()
                .collect()
        });
        for (number, source) in done {
            if let (Some(text), Some(source)) = (waiting.get(number), source) {
                self.has_word(text, "");
                self.parsed.borrow_mut().insert(text.as_ptr(), Rc::new(source));
            }
        }
    }

    pub fn body(&self, text: &Rc<str>, source: &Source, item: &Item) -> Option<Rc<Scope>>
    {
        let mut bodies = self.bodies.borrow_mut();
        bodies
            .entry((text.as_ptr(), item.code.start))
            .or_insert_with(|| source.body(item).map(Rc::new))
            .clone()
    }

    /// Whether `text` has `word` as a whole word, comments and strings included.
    pub fn has_word(&self, text: &Rc<str>, word: &str) -> bool
    {
        let words = {
            let mut words = self.words.borrow_mut();
            let (_, words) = words.entry(text.as_ptr()).or_insert_with(|| {
                let all = text.split(|letter: char| !letter.is_alphanumeric() && letter != '_');
                (
                    Rc::clone(text),
                    Rc::new(all.filter(|word| !word.is_empty()).map(hash).collect()),
                )
            });
            Rc::clone(words)
        };
        words.contains(&hash(word))
    }
}

fn hash(word: &str) -> u64
{
    let mut hasher = DefaultHasher::new();
    word.hash(&mut hasher);
    hasher.finish()
}

/// An item and the file it is in.
#[derive(Clone, Debug)]
pub struct Placed
{
    pub path: String,
    pub item: Item,
}

/// A source's package and its path from the package's folder.
pub fn package(path: &str) -> Option<(&str, &str)>
{
    path.strip_prefix("crates/")?.split_once('/')
}

/// Packages the map leaves out: the source lints, and this tool, whose tests reach only itself.
const UNCOVERED: &[&str] = &["ferros-lints", "ferros-test-affected"];

/// Whether the map covers a source: the workspace's own code and tests, not the debuggees,
/// build scripts or benchmarks.
pub fn is_code(path: &str) -> bool
{
    Path::new(path).extension().is_some_and(|extension| extension == "rs")
        && package(path).is_some_and(|(package, path)| {
            !UNCOVERED.contains(&package) && (path.starts_with("src/") || path.starts_with("tests/"))
        })
}

/// The module a file is, from its crate's root: `crates/a/src/b/mod.rs` is `crates/a/src/b`.
pub fn module_path(path: &str) -> &str
{
    let path = path.strip_suffix(".rs").unwrap_or(path);
    let root = ["/mod", "/lib", "/main"].iter().find_map(|name| path.strip_suffix(name));
    root.unwrap_or(path)
}

/// The sources of one version and what each can see.
#[derive(Debug)]
pub struct Workspace<'a>
{
    pub cache: &'a Cache,
    pub files: &'a Snapshot,
    /// By package, the packages it can name items of: itself and all it depends on.
    sees: BTreeMap<String, BTreeSet<String>>,
}

impl<'a> Workspace<'a>
{
    pub fn new(cache: &'a Cache, files: &'a Snapshot) -> Self
    {
        let mut direct: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, text) in files {
            if let Some((name, "Cargo.toml")) = package(path) {
                // `ferros-core = { path = ... }` or `ferros-core.workspace = true`
                let dependencies = text.lines().filter_map(|line| {
                    let name = line.split([' ', '=', '.']).next()?;
                    name.starts_with("ferros").then(|| name.to_owned())
                });
                direct.insert(name.to_owned(), dependencies.chain([name.to_owned()]).collect());
            }
        }
        let mut sees = direct.clone();
        loop {
            let before = sees.clone();
            for reached in sees.values_mut() {
                let more: Vec<String> = reached
                    .iter()
                    .filter_map(|name| before.get(name))
                    .flatten()
                    .cloned()
                    .collect();
                reached.extend(more);
            }
            if sees == before {
                break;
            }
        }
        Self { cache, files, sees }
    }

    pub fn source(&self, path: &str) -> Result<Rc<Source>, String>
    {
        let text = self.files.get(path).ok_or_else(|| format!("{path} is not in this version"))?;
        self.cache.parse(path, text)
    }

    /// Whether any source says `word`.
    pub fn says(&self, word: &str) -> bool
    {
        self.files
            .iter()
            .any(|(path, text)| is_code(path) && self.cache.has_word(text, word))
    }

    /// The covered sources that say one of `words`, parsed.
    pub fn saying(&self, words: &BTreeSet<String>) -> Vec<(&String, &Rc<str>)>
    {
        let says = |text: &Rc<str>| words.iter().any(|word| self.cache.has_word(text, word));
        let found: Vec<_> = self.files.iter().filter(|(path, text)| is_code(path) && says(text)).collect();
        self.cache.prepare(&found);
        found
    }

    /// The items of a kind and name, wherever they are.
    pub fn find(&self, kind: Kind, name: &str) -> Vec<Placed>
    {
        let words = BTreeSet::from([name.to_owned()]);
        let mut found = Vec::new();
        for (path, text) in self.saying(&words) {
            let Ok(source) = self.cache.parse(path, text) else { continue };
            let items = source.items.iter().filter(|item| item.kind == kind && item.name == name);
            found.extend(items.map(|item| Placed {
                path: path.clone(),
                item: item.clone(),
            }));
        }
        found
    }

    /// The types an `impl` in `path` for the type `name` can be of.
    pub fn types(&self, name: &str, path: &str) -> Vec<Placed>
    {
        let mut all = self.find(Kind::Type, name);
        if all.iter().any(|place| place.path == path) {
            all.retain(|place| place.path == path);
        } else if all.iter().any(|place| same_crate(&place.path, path)) {
            all.retain(|place| same_crate(&place.path, path));
        } else {
            all.retain(|place| self.can_see(path, &place.path));
        }
        all
    }

    /// The sources of the modules around a source's, closest first.
    pub fn around(&self, path: &str) -> Vec<String>
    {
        let mut found = Vec::new();
        let mut module = module_path(path);
        // Up to the crate's root, `crates/<package>/src`.
        while module.matches('/').count() > 2
            && let Some((outer, _)) = module.rsplit_once('/')
        {
            module = outer;
            let files = ["", "/mod", "/lib", "/main"].map(|end| format!("{module}{end}.rs"));
            found.extend(files.into_iter().filter(|file| self.files.contains_key(file)));
        }
        found
    }

    /// Whether code in `path` can name a public item of the file `of`.
    pub fn can_see(&self, path: &str, of: &str) -> bool
    {
        let (Some((from, _)), Some((to, inner))) = (package(path), package(of)) else {
            return true;
        };
        if same_crate(path, of) {
            return true;
        }
        // Nothing depends on a test binary.
        inner.starts_with("src/") && self.sees.get(from).is_none_or(|sees| sees.contains(to))
    }

    /// Whether the word at a token of `path` can mean the item `name` of the file `of`: not when
    /// an import or a full path takes it from a crate that cannot have it, or when the file
    /// has an item of that name itself.
    pub fn can_mean(&self, path: &str, source: &Source, index: usize, name: &str, of: &str) -> bool
    {
        if path == of {
            return true;
        }
        if !self.can_see(path, of) {
            return false;
        }
        let from = |root: &str| {
            let own = package(path).map(|(name, _)| name.replace('-', "_"));
            let root = if matches!(root, "crate" | "super" | "self" | "Self") {
                own.unwrap_or_default()
            } else {
                root.to_owned()
            };
            let to = package(of).map_or("", |(name, _)| name);
            // Another module's name, or a crate outside the workspace, says nothing.
            self.sees.get(&root.replace('_', "-")).is_none_or(|sees| sees.contains(to))
        };
        if source.neighbor(index, -1) == ":" {
            let mut root = index;
            while source.neighbor(root, -1) == ":" && source.neighbor(root, -2) == ":" && root >= 3 {
                root -= 3;
            }
            return from(source.neighbor(root, 0));
        }
        let mut imports = source.bindings.iter().filter(|binding| binding.name == name).peekable();
        if imports.peek().is_some() {
            return imports.any(|binding| from(binding.path.split("::").next().unwrap_or_default()));
        }
        let own = |item: &&Item| {
            matches!(item.kind, Kind::Type | Kind::Alias | Kind::Trait | Kind::Const)
                && item.owner.as_ref().is_none_or(|_| item.kind == Kind::Trait)
                && item.modules.is_empty()
        };
        !source.items.iter().filter(own).any(|item| item.name == name)
    }

    /// Whether a new or removed item of `of`'s module can be what a bare word in `path` means.
    pub fn is_in_scope(&self, path: &str, of: &Placed) -> bool
    {
        if path == of.path {
            return true;
        }
        let module = of.item.modules.last().cloned();
        let module = module.unwrap_or_else(|| module_path(&of.path).rsplit('/').next().unwrap_or_default().to_owned());
        self.can_see(path, &of.path)
            && self.source(path).is_ok_and(|source| {
                source
                    .bindings
                    .iter()
                    .any(|binding| binding.name == "*" && glob_reaches(binding, path, &of.path, &module))
            })
    }
}

/// Whether two files are of the same crate: a package's library and program count as one, and
/// so do its test binaries, which share files.
fn same_crate(one: &str, other: &str) -> bool
{
    let target = |path: &str| package(path).map(|(name, path)| (name.to_owned(), path.starts_with("tests/")));
    target(one) == target(other)
}

/// Whether a glob import in `path` can bring in names of the file `of`, whose module is `module`.
fn glob_reaches(binding: &Binding, path: &str, of: &str, module: &str) -> bool
{
    let from = binding.path.trim_end_matches("::*").rsplit("::").next().unwrap_or_default();
    match from {
        "super" | "self" => module_path(path).starts_with(module_path(of)),
        "crate" | "prelude" => true,
        // A crate's root goes by the crate's name.
        _ => from == module || (module == "src" && package(of).is_some_and(|(name, _)| name.replace('-', "_") == from)),
    }
}
