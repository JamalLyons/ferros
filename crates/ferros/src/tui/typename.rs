//! Short Rust type names for the Variables tree.
//!
//! Design: `docs/design/tui.md`, section 2 ("Long type names"). Display only: the tree shows
//! `Vec<u64>` for `alloc::vec::Vec<u64, alloc::alloc::Global>` and `HashMap<&str, u32>` for a
//! map with the default hasher and allocator. The detail line and `:print` keep the full name.
//!
//! Two rules, applied at every nesting level:
//!
//! - a path under `std`, `core` or `alloc` is cut to its last segment (`alloc::string::String`
//!   is `String`); other paths (the program's own types) are kept whole;
//! - a generic argument after the first that is the default allocator or hasher
//!   ([`DEFAULTS`]) is dropped.
//!
//! A name that does not parse (an unmatched `<`) is returned unchanged.

/// The crates whose paths are cut to their last segment.
const STD_CRATES: &[&str] = &["std", "core", "alloc"];

/// Default generic arguments, dropped from every list they are not first in.
const DEFAULTS: &[&str] = &[
    "alloc::alloc::Global",
    "std::alloc::Global",
    "std::hash::random::RandomState",
    "std::collections::hash::map::RandomState",
];

/// `name` shortened for the tree; see the module docs.
#[must_use]
pub fn short(name: &str) -> String
{
    shorten(name).unwrap_or_else(|| name.to_owned())
}

/// `text` shortened, or `None` when a `<` has no matching `>`.
fn shorten(text: &str) -> Option<String>
{
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_alphabetic() || c == '_' {
            // Every offset below ends a whole char (or an ASCII `<`/`>`), so the checked
            // splits never fail; were one to, the name is kept as written.
            let (path, after) = rest.split_at_checked(path_len(rest))?;
            out.push_str(&short_path(path));
            rest = after;
        } else if c == '<' {
            let close = matching_close(rest)?;
            let args = generic_args(rest.get(1..close)?)?;
            if !args.is_empty() {
                out.push('<');
                out.push_str(&args.join(", "));
                out.push('>');
            }
            rest = rest.get(close + 1..)?;
        } else {
            out.push(c);
            rest = rest.get(c.len_utf8()..)?;
        }
    }
    Some(out)
}

/// The byte length of the path at the start of `text`: identifier characters joined by `::`.
fn path_len(text: &str) -> usize
{
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut len = 0;
    loop {
        // `len` only ever ends a char run or an ASCII `::`, so it is a char boundary.
        let tail = text.get(len..).unwrap_or_default();
        len += tail.find(|c: char| !ident(c)).unwrap_or(tail.len());
        let next = text.get(len..).unwrap_or_default();
        if next
            .strip_prefix("::")
            .is_some_and(|after| after.starts_with(|c: char| c.is_alphabetic() || c == '_'))
        {
            len += 2;
        } else {
            return len;
        }
    }
}

/// `path` cut to its last segment when it is under one of [`STD_CRATES`].
fn short_path(path: &str) -> String
{
    match path.split_once("::") {
        Some((head, _)) if STD_CRATES.contains(&head) => path.rsplit("::").next().unwrap_or(path).to_owned(),
        _ => path.to_owned(),
    }
}

/// The byte index of the `>` that closes the `<` at the start of `text`. A `>` after `-` (a
/// function type's `->`) does not close.
fn matching_close(text: &str) -> Option<usize>
{
    let mut depth = 0_usize;
    let mut previous = None;
    for (i, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if previous != Some('-') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        previous = Some(c);
    }
    None
}

/// The generic arguments in `list` (between `<` and `>`), each shortened, defaults after the
/// first dropped.
fn generic_args(list: &str) -> Option<Vec<String>>
{
    let mut args = Vec::new();
    for (index, arg) in split_top_level(list).into_iter().enumerate() {
        let arg = arg.trim();
        if index > 0 && DEFAULTS.contains(&arg) {
            continue;
        }
        args.push(shorten(arg)?);
    }
    Some(args)
}

/// `list` split at the commas outside any `<>`, `()` or `[]`.
fn split_top_level(list: &str) -> Vec<&str>
{
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    let mut previous = None;
    for (i, c) in list.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if previous != Some('-') => depth -= 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                // `start` and `i` come from `char_indices` around an ASCII `,`.
                parts.push(list.get(start..i).unwrap_or_default());
                start = i + 1;
            }
            _ => {}
        }
        previous = Some(c);
    }
    parts.push(list.get(start..).unwrap_or_default());

    parts
}

#[cfg(test)]
mod tests
{
    use super::{path_len, short, split_top_level};

    #[test]
    fn path_len_stops_at_whole_chars()
    {
        assert_eq!(path_len("日本::型<é>"), "日本::型".len());
        assert_eq!(path_len("é::"), "é".len(), "`::` not followed by a name ends the path");
        assert_eq!(path_len("é::<ü>"), "é".len());
        assert_eq!(path_len("ünï"), "ünï".len());
    }

    #[test]
    fn top_level_commas_split_non_ascii_arguments()
    {
        assert_eq!(split_top_level("é, 日<a, b>, ü"), ["é", " 日<a, b>", " ü"]);
        assert_eq!(split_top_level("(é, ü)"), ["(é, ü)"]);
        assert_eq!(split_top_level("é"), ["é"]);
    }

    /// Real type names from the `values_*` fixtures and the engine tests, and their short form.
    const CASES: &[(&str, &str)] = &[
        // Non-ASCII identifiers (target data): cut at char boundaries, never mid-char
        ("alloc::vec::Vec<crème::Brûlée, alloc::alloc::Global>", "Vec<crème::Brûlée>"),
        ("core::option::Option<日本::型<é>>", "Option<日本::型<é>>"),
        ("ünï::Τύπος<(), [é; 2]>", "ünï::Τύπος<(), [é; 2]>"),
        // Vec and other collections
        ("alloc::vec::Vec<u64, alloc::alloc::Global>", "Vec<u64>"),
        ("alloc::vec::Vec<u8>", "Vec<u8>"),
        (
            "alloc::collections::vec_deque::VecDeque<u32, alloc::alloc::Global>",
            "VecDeque<u32>",
        ),
        ("alloc::collections::linked_list::LinkedList<u8>", "LinkedList<u8>"),
        ("alloc::collections::binary_heap::BinaryHeap<u8>", "BinaryHeap<u8>"),
        ("alloc::collections::btree::set::BTreeSet<u8>", "BTreeSet<u8>"),
        ("alloc::vec::into_iter::IntoIter<u32, alloc::alloc::Global>", "IntoIter<u32>"),
        ("core::array::iter::IntoIter<u8, 3>", "IntoIter<u8, 3>"),
        // maps
        (
            "std::collections::hash::map::HashMap<&str, u32, std::hash::random::RandomState>",
            "HashMap<&str, u32>",
        ),
        ("std::collections::hash::map::HashMap<u8, u8>", "HashMap<u8, u8>"),
        (
            "std::collections::hash::set::HashSet<u32, std::hash::random::RandomState>",
            "HashSet<u32>",
        ),
        (
            "alloc::collections::btree::map::BTreeMap<u32, &str, alloc::alloc::Global>",
            "BTreeMap<u32, &str>",
        ),
        (
            "std::collections::hash::map::HashMap<alloc::string::String, u32, std::hash::random::RandomState>",
            "HashMap<String, u32>",
        ),
        // strings
        ("alloc::string::String", "String"),
        ("alloc::ffi::c_str::CString", "CString"),
        ("core::ffi::c_str::CStr", "CStr"),
        ("&str", "&str"),
        // Box, Rc, Arc
        (
            "alloc::boxed::Box<values_std::Point, alloc::alloc::Global>",
            "Box<values_std::Point>",
        ),
        ("alloc::boxed::Box<[u8], alloc::alloc::Global>", "Box<[u8]>"),
        (
            "alloc::boxed::Box<dyn values_dyn::Shape, alloc::alloc::Global>",
            "Box<dyn values_dyn::Shape>",
        ),
        ("alloc::rc::Rc<Payload, alloc::alloc::Global>", "Rc<Payload>"),
        ("alloc::rc::Weak<u8, alloc::alloc::Global>", "Weak<u8>"),
        (
            "alloc::sync::Arc<alloc::vec::Vec<u32, alloc::alloc::Global>, alloc::alloc::Global>",
            "Arc<Vec<u32>>",
        ),
        ("alloc::sync::Arc<str, alloc::alloc::Global>", "Arc<str>"),
        ("alloc::rc::Rc<[[u8; 2]], alloc::alloc::Global>", "Rc<[[u8; 2]]>"),
        // Option and Result
        ("core::option::Option<u32>", "Option<u32>"),
        (
            "core::option::Option<alloc::vec::Vec<&str, alloc::alloc::Global>>",
            "Option<Vec<&str>>",
        ),
        ("core::option::Option<NonNull<Node<u8>>>", "Option<NonNull<Node<u8>>>"),
        ("core::result::Result<u16, i32>", "Result<u16, i32>"),
        ("core::result::Result<u16, i32>::Ok", "Result<u16, i32>::Ok"),
        // slices, arrays, references, pointers
        ("&[i64]", "&[i64]"),
        ("&[u8; 2]", "&[u8; 2]"),
        ("&mut alloc::vec::Vec<u8, alloc::alloc::Global>", "&mut Vec<u8>"),
        ("&[alloc::string::String]", "&[String]"),
        ("*const alloc::rc::RcInner<Payload>", "*const RcInner<Payload>"),
        ("*const [u8]", "*const [u8]"),
        ("[u8; 1000]", "[u8; 1000]"),
        // nested generics and tuples
        ("core::cell::Cell<core::option::Option<u16>>", "Cell<Option<u16>>"),
        ("core::cell::RefCell<i32>", "RefCell<i32>"),
        ("core::cell::UnsafeCell<[[u8; 2]]>", "UnsafeCell<[[u8; 2]]>"),
        (
            "alloc::vec::Vec<alloc::vec::Vec<(u8, alloc::string::String), alloc::alloc::Global>, alloc::alloc::Global>",
            "Vec<Vec<(u8, String)>>",
        ),
        (
            "std::sync::mutex::Mutex<alloc::collections::btree::map::BTreeMap<u8, u8, alloc::alloc::Global>>",
            "Mutex<BTreeMap<u8, u8>>",
        ),
        ("core::marker::PhantomData<u8>", "PhantomData<u8>"),
        ("fn(u8) -> alloc::string::String", "fn(u8) -> String"),
        (
            "alloc::boxed::Box<dyn core::ops::function::Fn<(u8,), Output=u8>, alloc::alloc::Global>",
            "Box<dyn Fn<(u8,), Output=u8>>",
        ),
        // the first argument is never dropped, even when it looks like a default
        ("core::marker::PhantomData<alloc::alloc::Global>", "PhantomData<Global>"),
    ];

    /// Names that are not shortened.
    const UNCHANGED: &[&str] = &[
        "u64",
        "values_basic::Point",
        "dx_demo::Inventory",
        "values_enums::Shape",
        "()",
        "!",
        "{closure_env#0}",
        "values_newtypes::Meters",
        "",
        // an unmatched `<` does not parse
        "alloc::vec::Vec<u8",
    ];

    #[test]
    fn std_names_lose_their_path_and_default_arguments()
    {
        for &(full, expected) in CASES {
            assert_eq!(short(full), expected, "{full}");
        }
    }

    #[test]
    fn unknown_names_pass_through_unchanged()
    {
        for &name in UNCHANGED {
            assert_eq!(short(name), name);
        }
    }

    #[test]
    fn a_short_name_is_already_short()
    {
        for &(_, expected) in CASES {
            assert_eq!(short(expected), expected);
        }
    }
}
