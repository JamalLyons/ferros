//! What a function's mangled name proves about the types in its debug info.
//!
//! Debug info does not say which crate a type is from, and two versions of a crate have types
//! of one name. Rust's v0 mangling writes an id with every crate (`dep[1c9a]::Thing`), so a
//! generic function's name says exactly which types it was made for. Its debug info refers to
//! the same types. [`argument_for`] pairs the two, only where both are certain to mean the
//! same argument.

use std::collections::{HashMap, HashSet};

use crate::symbols::functions::{find_top, group_end};

/// The crates of the standard library.
const STANDARD: [&str; 3] = ["core", "alloc", "std"];

/// `mangled` as Rust writes it, with the id of every crate (`<dep[1c9a]::Thing>::new`). `None`
/// for a name mangled another way, which has no crate ids, and for one too long to be written
/// in full.
pub(in crate::values) fn name_with_crate_ids(mangled: &str) -> Option<String>
{
    let mangled = mangled.starts_with("_R").then_some(mangled)?;
    let name = rustc_demangle::try_demangle(mangled).ok()?.to_string();
    (!name.contains(" limit reached}")).then_some(name)
}

/// Whether `mangled` can mention an item declared inside a function or a constant, besides the
/// function it names. One function can declare several of one name, and a module can have the
/// function's name, and [`name_with_crate_ids`] tells none of them apart. A name that only
/// looks as if it did counts too.
///
/// A coroutine is itself inside its function. With `coroutine`, that one level does not count.
pub(in crate::values) fn mentions_local_item(mangled: &str, coroutine: bool) -> bool
{
    let function = ["_RNv", "_RINv", "_RNCNv"].iter().find_map(|kind| mangled.strip_prefix(kind));
    let Some(rest) = function else {
        return true;
    };
    // `Nv` is a path to a value and `NK` one to a constant: what encloses the item after it.
    let encloses = |text: &str| {
        ["Nv", "NK"].iter().any(|kind| {
            let mut after = text.split(kind).skip(1);
            after.any(|path| path.starts_with(['C', 'N', 'M', 'X', 'Y', 'I', 'B']))
        })
    };
    if !coroutine {
        return encloses(rest);
    }
    // `NtNCNv` is a type declared inside a coroutine.
    rest.contains("NtNCNv") || rest.split("NCNv").any(encloses)
}

/// `T` and `Trait` of `name`, a method `<T as Trait>::method`.
pub(in crate::values) fn implementation(name: &str) -> Option<(&str, &str)>
{
    let end = group_end(name)?;
    let qualifier = name
        .get(1..end)
        .filter(|_| name.starts_with('<') && name.get(end + 1..).is_some_and(|rest| rest.starts_with("::")))?;
    let separator = find_top(qualifier, " as ")?;
    Some((qualifier.get(..separator)?, qualifier.get(separator + " as ".len()..)?))
}

/// Which type parameter of the function `mangled` is the type `owner`, written as
/// [`name_with_crate_ids`] does. `parameters` are the names of all its type parameters, in the
/// order of its debug info.
///
/// The name lists the arguments of the function's own path, the debug info also those of what
/// encloses it, and the name leaves out arguments that are a parameter's default. So this
/// answers only for three forms, where a parameter's place in one gives its place in the other:
///
/// - `<owner as Trait>::method`: a method with a default body. Its parameter `Self` is the type
///   before `as`; no other parameter can have that name.
/// - `path::function::<A, B>`: a function inside modules only, so nothing around it has
///   parameters, and functions cannot have defaults. When the name lists as many arguments as
///   the debug info has type parameters, none is a constant or a lifetime, and both lists are
///   the same list.
/// - `<Pointer<owner>>::method`: a method of a generic type of the standard library, with a
///   single type parameter. An impl's parameter has to occur in the type it is for: in the one
///   argument that is written, or in a default, which in the library is one of its own types.
///   The caller knows the parameter's type by the name of `owner`, and no type contains
///   another of its own name. So it is the argument itself.
///
/// The caller also has to know that the parameter's type has the name of `owner`.
pub(super) fn argument_for(
    mangled: &str,
    parameters: &[&str],
    owner: &str,
    library: &Library,
    coroutine: bool,
) -> Option<usize>
{
    if mentions_local_item(mangled, coroutine) {
        return None;
    }
    let name = name_with_crate_ids(mangled)?;
    // Constants and lifetimes: a constant can hold any text, brackets and commas included.
    if name.contains(['\'', '"']) {
        return None;
    }
    if let Some((ty, _)) = implementation(&name) {
        return parameters
            .iter()
            .position(|&parameter| parameter == "Self")
            .filter(|_| ty == owner);
    }
    if name.starts_with('<') {
        let end = group_end(&name)?;
        let method = name.get(end + 1..)?.strip_prefix("::")?;
        let (path, arguments) = generic(name.get(1..end)?)?;
        let sound = is_identifier(method) && library.has_item(path) && parameters.len() == 1 && arguments == [owner];
        return sound.then_some(0);
    }
    let (path, arguments) = generic(&name)?;
    if !path.ends_with("::") || arguments.len() != parameters.len() {
        return None;
    }
    arguments.iter().position(|&argument| argument == owner)
}

/// The path of `name`, up to its first `<`, and the arguments that end it. `None` when
/// anything follows them, or when it starts with something else than a path.
fn generic(name: &str) -> Option<(&str, Vec<&str>)>
{
    let (path, _) = name.split_once('<')?;
    let list = name.get(path.len()..)?;
    let is_path = path.chars().all(|c| is_identifier_char(c) || matches!(c, ':' | '[' | ']'));
    if !is_path || path.starts_with('[') || group_end(list)? + 1 != list.len() {
        return None;
    }
    let mut rest = list.get(1..list.len() - 1)?;
    let mut arguments = Vec::new();
    while let Some(end) = find_top(rest, ", ") {
        arguments.push(rest.get(..end)?);
        rest = rest.get(end + ", ".len()..)?;
    }
    arguments.push(rest);
    Some((path, arguments))
}

/// The crates in one image that are the standard library, which a program has once.
///
/// A crate's name does not say so: a program's own crate can be called `alloc`. Where its code
/// comes from does. The compiler records the library's source under `/rustc/<commit>/library/`,
/// or where the toolchain keeps it, and no build of another crate has its source there.
#[derive(Debug, Default)]
pub(in crate::values) struct Library
{
    /// Name and id, as `core[1c9a]`: at most one of a name.
    crates: HashSet<String>,
    /// The names that a crate from elsewhere has too.
    shared: HashSet<&'static str>,
}

impl Library
{
    /// From the mangled names of functions and whether each is from the library's source.
    pub(super) fn new(functions: impl Iterator<Item = (String, bool)>) -> Self
    {
        let mut ids = HashMap::<&'static str, HashSet<String>>::new();
        let mut shared = HashSet::new();
        for (mangled, from_library) in functions {
            let Some((krate, id)) = defining_crate(&mangled) else {
                continue;
            };
            if !from_library {
                shared.insert(krate);
            } else if let Some(id) = id {
                ids.entry(krate).or_default().insert(id);
            }
        }
        // A library macro can put library code into another crate.
        let (one, several): (Vec<_>, Vec<_>) = ids.into_iter().partition(|(_, ids)| ids.len() == 1);
        shared.extend(several.into_iter().map(|(krate, _)| krate));
        Self {
            crates: one.into_iter().flat_map(|(_, ids)| ids).collect(),
            shared,
        }
    }

    /// Whether `path` (`alloc[1c9a]::boxed::Box`) is in the library.
    fn has_item(&self, path: &str) -> bool
    {
        path.split_once("::").is_some_and(|(krate, _)| self.crates.contains(krate))
    }

    /// Whether the type `owner`, as [`name_with_crate_ids`] writes it, is made of types of the
    /// library alone, and `name`, as debug info writes it, can only mean that type.
    pub(in crate::values) fn has_type(&self, owner: &str, name: &str) -> bool
    {
        let mut crates = crates_with_ids(owner);
        crates.all(|krate| self.crates.contains(krate)) && self.is_unambiguous(name)
    }

    /// Whether every path in the type name `name` starts with a crate name of the library that
    /// no other crate here has.
    pub(in crate::values) fn is_unambiguous(&self, name: &str) -> bool
    {
        crate_roots(name).all(|root| STANDARD.contains(&root) && !self.shared.contains(root))
    }
}

/// Whether `mangled` is the name of a function in a crate that is called as one of the standard
/// library's.
pub(super) fn is_in_standard_name(mangled: &str) -> bool
{
    defining_crate(mangled).is_some()
}

/// The crate that defines the function `mangled`, when it is called as one of the standard
/// library's: its name, and the name with its id if the mangling has one.
fn defining_crate(mangled: &str) -> Option<(&'static str, Option<String>)>
{
    let krate = |path: &str| {
        STANDARD.into_iter().find(|krate| {
            let rest = path.strip_prefix(&krate.len().to_string());
            let rest = rest.and_then(|rest| rest.strip_prefix(krate));
            // A longer name has another length, so nothing else needs to be ruled out.
            rest.is_some()
        })
    };
    if let Some(path) = mangled.strip_prefix("_ZN") {
        return Some((krate(path)?, None));
    }
    // The path of a function starts with its crate, after a letter or two for each step. That of
    // an impl (`M`, `X`) has a number before it.
    let mut rest = mangled.strip_prefix("_R")?;
    loop {
        if let Some(path) = rest.strip_prefix('C') {
            let name = match path.strip_prefix('s') {
                Some(id) => id.split_once('_')?.1,
                None => path,
            };
            let krate = krate(name)?;
            let end = rest.len() - name.len() + krate.len().to_string().len() + krate.len();
            let root = name_with_crate_ids(&format!("_R{}", rest.get(..end)?))?;
            return Some((krate, Some(root)));
        }
        rest = if let Some(path) = rest.strip_prefix('I') {
            path
        } else if let Some(path) = rest.strip_prefix('N') {
            path.strip_prefix(|namespace: char| namespace.is_ascii_alphabetic())?
        } else {
            let path = rest.strip_prefix(['M', 'X'])?;
            match path.strip_prefix('s') {
                Some(number) => number.split_once('_')?.1,
                None => path,
            }
        };
    }
}

/// Each crate that `name` ([`name_with_crate_ids`]) mentions, as `dep[1c9a]`.
fn crates_with_ids(name: &str) -> impl Iterator<Item = &str>
{
    name.match_indices("]::").filter_map(|(end, _)| {
        let (before, id) = name.get(..end)?.rsplit_once('[')?;
        let krate = last_identifier(before);
        let start = before.len() - krate.len();
        (!krate.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| name.get(start..=end))?
    })
}

/// The crates whose items the type name `name` mentions: the first segment of each path.
fn crate_roots(name: &str) -> impl Iterator<Item = &str>
{
    // What follows the last `::` starts no path.
    let paths = name.rsplit_once("::").map(|(paths, _)| paths);
    let pieces = paths.into_iter().flat_map(|paths| paths.split("::").enumerate());
    pieces.filter_map(|(index, piece)| {
        let segment = last_identifier(piece);
        // A later segment of a path is all there is between two `::`, and `{impl#0}` or
        // `Vec<T>` ends in a bracket.
        (!segment.is_empty() && (index == 0 || segment.len() < piece.len())).then_some(segment)
    })
}

/// Whether the type name `name` mentions no crate: `u32`, `&str`, `(u8, bool)`.
pub(in crate::values) fn has_no_path(name: &str) -> bool
{
    crate_roots(name).next().is_none()
}

/// The identifier `text` ends with, or nothing.
fn last_identifier(text: &str) -> &str
{
    text.rsplit(|c| !is_identifier_char(c)).next().unwrap_or_default()
}

pub(in crate::values) fn is_identifier(text: &str) -> bool
{
    !text.is_empty() && text.chars().all(is_identifier_char)
}

fn is_identifier_char(c: char) -> bool
{
    c == '_' || c.is_alphanumeric()
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// `dep::Q` of two crates `dep`.
    const OLD: &str = "dep[3]::Q";
    const NEW: &str = "dep[4]::Q";

    fn library() -> Library
    {
        let functions = [("_RNvNtCs3_5alloc5alloc5alloc", true), ("_RNvCs4_3dep4main", false)];
        Library::new(functions.into_iter().map(|(name, library)| (name.to_owned(), library)))
    }

    #[test]
    fn a_function_proves_its_own_arguments_only()
    {
        let library = library();
        let place = |mangled: &str, parameters: &[&str], owner: &str| {
            assert!(name_with_crate_ids(mangled).is_some(), "{mangled}");
            argument_for(mangled, parameters, owner, &library, false)
        };
        let q = ["NtCs1_3dep1Q", "NtCs2_3dep1Q"];
        let [old, new] = q;
        // `dep::f::<..>`.
        let free = |arguments: &str| format!("_RINvCs1_3dep1f{arguments}E");
        assert_eq!(place(&free(old), &["T"], OLD), Some(0));
        assert_eq!(place(&free(old), &["T"], NEW), None);
        let both = free(&q.concat());
        assert_eq!(place(&both, &["A", "B"], OLD), Some(0));
        assert_eq!(place(&both, &["A", "B"], NEW), Some(1));
        // Inside another argument, or behind a trait object.
        assert_eq!(place(&free(&format!("INtCs1_3dep1W{old}E")), &["T"], OLD), None);
        assert_eq!(place(&free(&format!("R{old}")), &["T"], OLD), None);
        assert_eq!(place(&free("DNtCs1_3dep1QEL_"), &["T"], OLD), None);
        // A constant or a lifetime takes a place in the name, not in the debug info.
        assert_eq!(place(&free(&format!("{old}Kj3_")), &["T"], OLD), None);
        assert_eq!(place(&free(&format!("{old}Kc2c_")), &["U", "T"], OLD), None);
        assert_eq!(place(&free(&format!("L_{old}")), &["U", "T"], OLD), None);
        // `<dep::P<..>>::f::<..>`: the debug info also has the impl's parameters.
        let method = format!("_RINvMCs1_3depINtB3_1P{new}E1f{old}E");
        assert_eq!(place(&method, &["T"], OLD), None);
        assert_eq!(place(&method, &["U", "T"], OLD), None);
        // `<dep::Q as dep::S>::f`, with a default body or without.
        let default = format!("_RNvY{old}NtB4_1S1f");
        assert_eq!(place(&default, &["Self"], OLD), Some(0));
        assert_eq!(place(&default, &["Self"], NEW), None);
        assert_eq!(place(&default, &["T"], OLD), None);
        // `<alloc::boxed::Box<dep::Q>>::new`, and the same of a type that is not the library's:
        // its other argument can be a default, which the name leaves out.
        let boxed = |krate: &str| format!("_RNvMNt{krate}5boxedINtB2_3Box{old}E3new");
        assert_eq!(place(&boxed("Cs3_5alloc"), &["T"], OLD), Some(0));
        assert_eq!(place(&boxed("Cs3_5alloc"), &["T"], NEW), None);
        assert_eq!(place(&boxed("Cs3_5alloc"), &["T", "A"], OLD), None);
        assert_eq!(place(&boxed("Cs1_3dep"), &["T"], OLD), None);
        assert_eq!(place(&boxed("Cs9_5alloc"), &["T"], OLD), None, "another crate of that name");
        // A closure has the parameters of what encloses it.
        assert_eq!(place(&format!("_RNCINvCs1_3dep1f{old}E0"), &["T"], OLD), None);
        // `dep::Q` declared in a function: not the one of the module.
        assert_eq!(place(&free("NtNvCs1_3dep1g1Q"), &["T"], "dep[3]::g::Q"), None);
        assert_eq!(place(&free("NtNtCs1_3dep1g1Q"), &["T"], "dep[3]::g::Q"), Some(0));
    }

    #[test]
    fn an_item_in_a_function_is_recognized()
    {
        // `<dep::Q as dep::Shape>::area` and `dep::wait::{closure#0}`.
        for name in ["_RNvXCs1_3depNtB2_1QNtB2_5Shape4area", "_RNCNvCs1_3dep4wait0B3_"] {
            assert!(!mentions_local_item(name, false), "{name}");
        }
        for name in [
            // `<dep::local::Q as dep::Shape>::area` and `dep::local::wait::{closure#0}`.
            "_RNvXNvCs1_3dep5localNtB2_1QNtB4_5Shape4area",
            "_RNvXs_NvCs1_3dep5localNts_B2_1QNtB4_5Shape4area",
            "_RNCNvNvCs1_3dep5local4wait0B5_",
            // In the constant of an array's length.
            "_RNvXNKNtCs1_3dep1S0NtB2_1QNtB6_5Shape4area",
        ] {
            assert!(mentions_local_item(name, false), "{name}");
            assert!(mentions_local_item(name, true), "{name}");
        }
        // `drop_glue::<dep::wait::{closure#0}>`, and one for a type declared in that coroutine.
        let coroutine = "_RINvNtCs5_4core3ptr9drop_glueNCNvCs1_3dep4wait0E";
        assert!(mentions_local_item(coroutine, false));
        assert!(!mentions_local_item(coroutine, true));
        assert!(mentions_local_item(
            "_RINvNtCs5_4core3ptr9drop_glueNtNCNvCs1_3dep4wait01QE",
            true
        ));
        assert!(mentions_local_item(
            "_RINvNtCs5_4core3ptr9drop_glueNCNvNvCs1_3dep1f4wait0E",
            true
        ));
    }

    #[test]
    fn the_library_is_known_by_its_source()
    {
        let library =
            |functions: &[(&str, bool)]| Library::new(functions.iter().map(|&(name, library)| (name.to_owned(), library)));
        const REAL: (&str, bool) = ("_RNvNtCs3_5alloc5alloc5alloc", true);
        let string = ("alloc[5]::string::String", "alloc::string::String");
        let has = |library: &Library, (owner, name): (&str, &str)| library.has_type(owner, name);
        assert!(has(&library(&[REAL]), string));
        assert!(has(&library(&[]), ("u32", "u32")));
        assert!(!has(&library(&[]), string), "nothing says which crate this is");
        assert!(!has(&library(&[REAL]), ("alloc[6]::string::String", string.1)));
        assert!(!has(
            &library(&[REAL]),
            ("alloc[5]::vec::Vec<dep[3]::Q>", "alloc::vec::Vec<dep::Q>")
        ));
        // The program has its own `alloc`, with or without crate ids in its names.
        for own in [
            "_RNvCs4_5alloc4make",
            "_RINvMs_NtCs4_5alloc1mNtB2_1Q1fhE",
            "_ZN5alloc4make17h0123456789abcdefE",
        ] {
            assert!(!has(&library(&[REAL, (own, false)]), string), "{own}");
        }
        assert!(!has(&library(&[REAL, ("_RNvCs4_5alloc4make", true)]), string), "two ids");
        // Crates of other names, and impls whose crate the name does not say.
        for other in [
            "_RNvCs4_6alloc24make",
            "_ZN6alloc24make17h0123456789abcdefE",
            "_RNvYhNtCs4_5alloc1S1f",
        ] {
            assert!(has(&library(&[REAL, (other, false)]), string), "{other}");
        }
    }

    #[test]
    fn crates_are_read_from_names()
    {
        let crates: Vec<_> = crates_with_ids("<alloc[1]::vec::Vec<dep[2f]::Q, [u8; 4]> as x[3]::S>::area").collect();
        assert_eq!(crates, ["alloc[1]", "dep[2f]", "x[3]"]);
        let roots = |name| crate_roots(name).collect::<Vec<_>>();
        assert_eq!(
            roots("alloc::vec::Vec<core::option::Option<u8>, alloc::alloc::Global>"),
            ["alloc", "core", "alloc"]
        );
        assert_eq!(roots("core::option::Option<(u8, dep::std::Q)>"), ["core", "dep"]);
        assert_eq!(roots("&dyn dep::Shape"), ["dep"]);
        for name in ["u32", "&str", "(u8, [bool; 2])"] {
            assert!(has_no_path(name), "{name}");
        }
        assert_eq!(name_with_crate_ids("_ZN3dep5Thing4area17h0123456789abcdefE"), None);
    }
}
