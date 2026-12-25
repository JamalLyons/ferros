//! Platform ownership across workspace dependencies and source files (ADR 0001).
//!
//! These checks read Cargo metadata and source files without launching any debuggees.
//! The same tests run on Linux and macOS, including through `just check-boundary`.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

/// Third-party crates that would give `ferros-core` access to an OS API.
const OS_DEPENDENCIES: &[&str] = &["mach2", "libproc", "libc"];

/// Source text that marks an operating-system switch. Checked on every line, comments
/// included. `ferros-core` also rejects the other OS `cfg` predicates in
/// [`core_os_violation`]: `unix`, `windows`, `target_family`, `target_vendor`,
/// `target_env`, and the `std::os::unix` / `std::os::windows` modules. A scan for
/// `target_os` alone missed `cfg(unix)` (#360, #365).
const OS_SWITCH: &str = "target_os";

/// Text that marks Mach-O knowledge, which belongs in `ferros-macos` only (ADR 0001).
/// Matched case-insensitively anywhere on a line, comments included.
const MACH_O_TEXT: &[&str] = &[
    "mach-o",
    "macho",
    "mach_o",
    "machheader",
    "mh_magic",
    "feedfacf",
    "feed_facf",
    "mach_uuid",
    "__linkedit",
    "__pagezero",
    "__unwind_info",
    "compact unwind",
    "compact_unwind",
    "dsymutil",
    "n_oso",
    "mh_execute",
    "mh_dylib",
    "cpu_type_",
    "cpu_subtype_",
    "cafebabe",
    "cafe_babe",
    "feedface",
    "feed_face",
    "cffaedfe",
    "cefaedfe",
    "bebafeca",
    "fat_arch",
    "fat_header",
    "segment_command",
    "dyld_info",
    "uuidcommand",
    "uuid_command",
    "unwind_arm64_mode",
    "s_attr_",
    "\"__text\"",
    "\"__data\"",
    "__text,",
];

/// Mach-O text matched with its case, where a case-insensitive match would flag neutral
/// words (`MappedSymbols` contains `dsym`).
const MACH_O_CASED: &[&str] = &["dSYM"];

/// Mach-O words that are only Mach-O as a whole word start: `LC_*` load commands and the
/// `nlist` symbol entry. A plain substring would flag words such as `unlisted`. An
/// underscore does not end a word, so `struct_nlist` is not caught, but `_nlist` is
/// (see [`starts_word`]).
const MACH_O_WORD_STARTS: &[&str] = &["LC_", "lc_", "Lc_", "lC_", "nlist", "Nlist", "NLIST"];

/// Text that marks macOS operating-system knowledge: its system libraries and the xnu
/// signal frame. The platform supplies these through `runtime::TargetRuntime` (#201).
/// Matched case-insensitively anywhere on a line, comments included.
const MACOS_RUNTIME_TEXT: &[&str] = &[
    "dylib",
    "dyld",
    "sigtramp",
    "ucontext",
    "mcontext",
    "sigframe",
    "uc_mcsize",
    "xnu",
    "libunwind",
    "libsystem_",
    "unw_resume",
    "__longjmp",
];

/// Crates that parse object-file containers. `ferros-core` takes DWARF and CFI as bytes
/// from its `ObjectFormat`, so it never needs one.
const FORMAT_DEPENDENCIES: &[&str] = &["object", "goblin", "macho", "mach_object", "elf", "pelite", "coff"];

// Use parser paths and identifiers so prose about ELF or PE build IDs stays legal.
const ELF_MARKERS: &[&str] = &[
    "elf::",
    "object::elf",
    "object::read::elf",
    "ElfFile",
    "Elf32",
    "Elf64",
    "ELFMAG",
    "ELFCLASS",
    "PT_LOAD",
    "SHT_",
    "NT_GNU_BUILD_ID",
];
const PE_MARKERS: &[&str] = &[
    "pe::",
    "coff::",
    "object::pe",
    "object::coff",
    "object::read::pe",
    "object::read::coff",
    "PeFile",
    "Pe32",
    "Pe64",
    "CoffFile",
    "ImageDosHeader",
    "ImageNtHeaders",
    "IMAGE_DOS_SIGNATURE",
    "IMAGE_NT_SIGNATURE",
    "IMAGE_FILE_MACHINE_",
    "IMAGE_SCN_",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>)
{
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn unsafe_on_code_line(line: &str) -> bool
{
    const KEYWORDS: &[&str] = &["fn", "impl", "extern", "trait"];
    !line.trim_start().starts_with("//")
        && line.match_indices("unsafe").any(|(offset, token)| {
            let left = line[..offset].chars().next_back();
            let right = &line[offset + token.len()..];
            let next = right.trim_start();
            !left.is_some_and(identifier_char)
                && (next.is_empty()
                    || next.starts_with('{')
                    || (next.len() != right.len() && KEYWORDS.iter().any(|keyword| next.starts_with(keyword))))
        })
}

fn identifier_char(c: char) -> bool
{
    c.is_alphanumeric() || c == '_'
}

/// Whether `token` starts a word in `line` and (for `LC_`) is followed by a letter.
fn starts_word(line: &str, token: &str) -> bool
{
    line.match_indices(token).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + token.len()..].chars().next();
        let boundary = !before.is_some_and(|c| c.is_ascii_alphanumeric());
        let named = !token.ends_with('_') || after.is_some_and(|c| c.is_ascii_alphabetic());
        boundary && named
    })
}

/// The Mach-O marker a source line contains, if any. Comments are checked too: the rule
/// is that no Mach-O knowledge, described or implemented, lives in `ferros-core`.
fn mach_o_marker(line: &str) -> Option<&'static str>
{
    let lower = line.to_ascii_lowercase();
    MACH_O_TEXT
        .iter()
        .copied()
        .find(|token| lower.contains(token))
        .or_else(|| MACH_O_CASED.iter().copied().find(|token| line.contains(token)))
        .or_else(|| MACH_O_WORD_STARTS.iter().copied().find(|token| starts_word(line, token)))
}

/// The Mach-O marker of `line` from the substring lists only, without the word rules
/// (`LC_`, `nlist`) that also match ordinary words on other platforms.
fn mach_o_parser_marker(line: &str) -> Option<&'static str>
{
    let lower = line.to_ascii_lowercase();
    MACH_O_TEXT
        .iter()
        .copied()
        .find(|token| lower.contains(token))
        .or_else(|| MACH_O_CASED.iter().copied().find(|token| line.contains(token)))
}

/// The macOS runtime marker a source line contains, if any (comments included).
fn macos_runtime_marker(line: &str) -> Option<&'static str>
{
    let lower = line.to_ascii_lowercase();
    MACOS_RUNTIME_TEXT.iter().copied().find(|token| lower.contains(token))
}

fn parser_marker(line: &str, markers: &[&'static str]) -> Option<&'static str>
{
    markers.iter().copied().find(|marker| {
        line.match_indices(marker)
            .any(|(at, _)| !line[..at].chars().next_back().is_some_and(identifier_char))
    })
}

/// The one CLI file, relative to the crate directory, that may switch on the OS and name
/// a platform crate.
const CLI_PLATFORM_FILE: &str = "src/platform.rs";

/// The library facade crate that selects and wires the host platform crate via
/// `cfg(target_os)` (ADR 0002). It may depend on platform crates and switch on
/// `target_os`, while still forbidding `unsafe`, OS API crates, and object-file parsers.
const SDK_CRATE: &str = "ferros-sdk";

/// Platform backend crates, today's and the planned ones. A new platform crate is added
/// here; a new portable `ferros-*` crate is not a platform crate.
const PLATFORM_CRATES: &[&str] = &["ferros-macos", "ferros-linux", "ferros-windows"];

fn is_platform_crate(name: &str) -> bool
{
    PLATFORM_CRATES.contains(&name)
}

/// The rule texts of one portable crate. Each portable crate holds the same rules as
/// `ferros-core` (ADR 0001): no OS crate, no OS `cfg`, no `unsafe`, no object-file
/// parser, no Mach-O or macOS runtime text. The texts name the crate so a report says
/// which one broke them.
struct PortableRules
{
    platform_dependency: &'static str,
    os_dependency: &'static str,
    format_dependency: &'static str,
    target_os: &'static str,
    os_cfg: &'static str,
    os_std_module: &'static str,
    unsafe_code: &'static str,
    missing_forbid: &'static str,
}

macro_rules! portable_rules {
    ($name:literal) => {
        PortableRules {
            platform_dependency: concat!($name, " must not depend on a platform crate"),
            os_dependency: concat!($name, " must not depend on OS crates"),
            format_dependency: concat!($name, " must not depend on an object-file parser"),
            target_os: concat!($name, " must not contain target_os"),
            os_cfg: concat!($name, " must not contain an OS cfg"),
            os_std_module: concat!($name, " must not name an OS-specific std module"),
            unsafe_code: concat!($name, " must not contain unsafe code"),
            missing_forbid: concat!($name, " must forbid unsafe code: missing #![forbid(unsafe_code)]"),
        }
    };
}

/// Portable crates held to core's rules: `ferros-core`, `ferros-controller` (#526), and
/// `ferros-protocol` (#629). A new portable crate is added here.
const PORTABLE_CRATES: &[(&str, PortableRules)] = &[
    ("ferros-core", portable_rules!("ferros-core")),
    ("ferros-controller", portable_rules!("ferros-controller")),
    ("ferros-protocol", portable_rules!("ferros-protocol")),
];

/// The rules of `name` if it is a portable crate.
fn portable_rules(name: &str) -> Option<&'static PortableRules>
{
    PORTABLE_CRATES
        .iter()
        .find(|(crate_name, _)| *crate_name == name)
        .map(|(_, rules)| rules)
}

fn packages(metadata: &Value) -> &[Value]
{
    metadata["packages"].as_array().expect("metadata packages")
}

fn dependencies(package: &Value) -> &[Value]
{
    package["dependencies"].as_array().expect("package dependencies")
}

fn package_name(package: &Value) -> &str
{
    package["name"].as_str().expect("package name")
}

#[derive(Debug)]
struct DependencyViolation<'a>
{
    owner: &'a Value,
    dependency: &'a Value,
    rule: &'static str,
}

fn check_platform_edges(metadata: &Value) -> Vec<DependencyViolation<'_>>
{
    let mut violations = Vec::new();
    for owner in packages(metadata) {
        let owner_name = package_name(owner);
        for dependency in dependencies(owner) {
            // Cargo records the package name separately from its manifest alias. Every
            // declared edge counts, including optional, target-specific, build and dev edges.
            let name = package_name(dependency);
            let platform = is_platform_crate(name);
            let portable = portable_rules(owner_name);
            let rule = match owner_name {
                _ if let Some(rules) = portable
                    && (platform || name == SDK_CRATE) =>
                {
                    rules.platform_dependency
                }
                _ if let Some(rules) = portable
                    && OS_DEPENDENCIES.contains(&name) =>
                {
                    rules.os_dependency
                }
                _ if let Some(rules) = portable
                    && FORMAT_DEPENDENCIES.contains(&name) =>
                {
                    rules.format_dependency
                }
                SDK_CRATE if OS_DEPENDENCIES.contains(&name) => "ferros-sdk must not depend on OS crates",
                SDK_CRATE if FORMAT_DEPENDENCIES.contains(&name) => "ferros-sdk must not depend on an object-file parser",
                SDK_CRATE if platform && dependency["rename"].is_string() => {
                    "ferros-sdk must not rename a platform dependency"
                }
                "ferros" if platform && dependency["rename"].is_string() => "the CLI must not rename a platform dependency",
                _ if platform && owner_name != name && is_platform_crate(owner_name) => {
                    "a platform crate must not depend on another platform crate"
                }
                _ => continue,
            };
            violations.push(DependencyViolation { owner, dependency, rule });
        }
    }
    violations
}

/// Read a bare or quoted TOML key, leaving the following delimiter unconsumed.
fn manifest_key(input: &mut &str) -> Option<String>
{
    let key = input.trim_start();
    let (value, rest) = if let Some(literal) = key.strip_prefix('\'') {
        let (value, rest) = literal.split_once('\'')?;
        (value.to_owned(), rest)
    } else if key.starts_with('"') {
        // Decode escaped double quotes in Cargo cfg expressions.
        let mut string = serde_json::Deserializer::from_str(key).into_iter::<String>();
        (string.next()?.ok()?, &key[string.byte_offset()..])
    } else {
        let end = key
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(key.len());
        if end == 0 {
            return None;
        }
        (key[..end].to_owned(), &key[end..])
    };
    *input = rest.trim_start();
    Some(value)
}

/// Cargo normalizes cfg expressions in metadata. Ignore whitespace outside string values.
fn target_tokens(target: &str) -> impl Iterator<Item = char> + '_
{
    let mut quoted = false;
    target.chars().filter(move |&c| {
        if c == '"' {
            quoted = !quoted;
        }
        quoted || !c.is_whitespace()
    })
}

/// Locate the declaration of this Cargo edge, using its key, target and dependency kind.
fn dependency_location<'a>(manifest: &'a str, key: &str, dependency: &Value) -> Option<(usize, &'a str)>
{
    let kind = match dependency["kind"].as_str() {
        Some("build") => "build-dependencies",
        Some("dev") => "dev-dependencies",
        _ => "dependencies",
    };
    let target = dependency["target"].as_str();
    let mut in_table = false;
    manifest.lines().enumerate().find_map(|(index, line)| {
        let matches = if let Some(mut header) = line.trim_start().strip_prefix('[') {
            in_table = false;
            let first = manifest_key(&mut header)?;
            let table = if let Some(target) = target {
                if first != "target" {
                    return None;
                }
                header = header.strip_prefix('.')?;
                let platform = manifest_key(&mut header)?;
                if !target_tokens(&platform).eq(target_tokens(target)) {
                    return None;
                }
                header = header.strip_prefix('.')?;
                manifest_key(&mut header)?
            } else {
                first
            };
            if table != kind && table.replace('_', "-") != kind {
                return None;
            }
            in_table = header.starts_with(']');
            header
                .strip_prefix('.')
                .and_then(|mut tail| manifest_key(&mut tail).filter(|_| tail.starts_with(']')))
                .is_some_and(|name| name == key)
        } else if in_table {
            let mut assignment = line;
            manifest_key(&mut assignment).is_some_and(|name| name == key && assignment.starts_with(['=', '.']))
        } else {
            false
        };
        matches.then_some((index + 1, line))
    })
}

fn manifest_path(package: &Value) -> &Path
{
    Path::new(package["manifest_path"].as_str().expect("package manifest path"))
}

fn dependency_diagnostic(root: &Path, violation: &DependencyViolation<'_>) -> String
{
    let path = manifest_path(violation.owner);
    let manifest = read_text(path);
    let name = package_name(violation.dependency);
    let key = violation.dependency["rename"].as_str().unwrap_or(name);
    let (number, line) = dependency_location(&manifest, key, violation.dependency).unwrap_or((1, key));
    let file = path.strip_prefix(root).unwrap_or(path).display();
    let mut diagnostic = format!("{file}:{number}: {}: ", violation.rule);
    write!(diagnostic, "{line} (package `{name}`)").expect("write diagnostic");
    diagnostic
}

/// The CLI's own rule, enforced on its own: only `src/platform.rs` may hold a
/// `cfg(target_os)` switch or name a platform crate. `path` is relative to the crate
/// directory, so `build.rs`, `examples/`, `tests/` and other `src/` files are all checked.
fn cli_violation<'a>(path: &Path, line: &str, cli_platform_names: &'a BTreeSet<String>) -> Option<(&'static str, &'a str)>
{
    if path == Path::new(CLI_PLATFORM_FILE) {
        return None;
    }
    if line.contains(OS_SWITCH) {
        return Some(("only platform.rs may contain target_os in the CLI", OS_SWITCH));
    }
    cli_platform_names
        .iter()
        .find(|name| line.contains(name.as_str()))
        .map(|name| ("only platform.rs may name a platform crate in the CLI", name.as_str()))
}

/// An OS `cfg` or OS-specific standard-library path on a portable crate's line.
///
/// `target_os` anywhere on the line, including a comment. `unix` and `windows` only as
/// predicates of `cfg`, `cfg!` or `cfg_attr`, so a feature named `"unix"` and prose about
/// a timestamp stay legal. `std::os::unix` and `std::os::windows` are the modules those
/// predicates were importing.
fn core_os_violation(rules: &PortableRules, line: &str) -> Option<(&'static str, &'static str)>
{
    if line.contains(OS_SWITCH) {
        return Some((rules.target_os, OS_SWITCH));
    }
    for marker in ["target_family", "target_vendor", "target_env"] {
        if line.contains(marker) {
            return Some((rules.os_cfg, marker));
        }
    }
    for marker in ["std::os::unix", "std::os::windows"] {
        if line.contains(marker) {
            return Some((rules.os_std_module, marker));
        }
    }
    cfg_os_predicate(line).map(|marker| (rules.os_cfg, marker))
}

/// `unix` or `windows` used as a predicate inside `cfg(...)`, `cfg!(...)` or
/// `cfg_attr(...)` on `line`.
fn cfg_os_predicate(line: &str) -> Option<&'static str>
{
    let bytes = line.as_bytes();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let word_start = index == 0 || !is_ident_byte(bytes[index - 1]);
        if word_start && bytes[index..].starts_with(b"cfg") {
            let mut cursor = index + 3;
            if bytes.get(cursor..).is_some_and(|rest| rest.starts_with(b"_attr")) {
                cursor += 5;
            }
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if bytes.get(cursor) == Some(&b'!') {
                cursor += 1;
                while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                    cursor += 1;
                }
            }
            if bytes.get(cursor) == Some(&b'(')
                && let Some(name) = os_predicate_in(cfg_arguments(&line[cursor + 1..]))
            {
                return Some(name);
            }
        }
        index += 1;
    }
    None
}

fn is_ident_byte(byte: u8) -> bool
{
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The text inside the parentheses that start at the beginning of `args`, which is the
/// first byte after `(`.
fn cfg_arguments(args: &str) -> &str
{
    let mut depth = 1i32;
    let mut in_string = false;
    let mut escape = false;
    for (index, character) in args.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if character == '\\' {
                escape = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &args[..index];
                }
            }
            _ => {}
        }
    }
    args
}

/// The first `unix` or `windows` identifier in a `cfg` argument list. Text inside a
/// string is not an identifier, so `feature = "unix"` does not match.
fn os_predicate_in(body: &str) -> Option<&'static str>
{
    const NAMES: &[&str] = &["unix", "windows"];
    let bytes = body.as_bytes();
    let mut index = 0;
    let mut in_string = false;
    let mut escape = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            index += 1;
            continue;
        }
        if is_ident_byte(byte) {
            let start = index;
            index += 1;
            while index < bytes.len() && is_ident_byte(bytes[index]) {
                index += 1;
            }
            let word = &body[start..index];
            if let Some(name) = NAMES.iter().copied().find(|name| *name == word) {
                return Some(name);
            }
            continue;
        }
        index += 1;
    }
    None
}

/// Checks `path` (relative to the crate directory) against the rules for crate `owner`.
fn source_violation<'a>(
    owner: &str,
    path: &Path,
    line: &str,
    cli_platform_names: &'a BTreeSet<String>,
) -> Option<(&'static str, &'a str)>
{
    if owner == "ferros" {
        return cli_violation(path, line, cli_platform_names);
    }
    if owner == SDK_CRATE {
        if unsafe_on_code_line(line) {
            return Some(("ferros-sdk must not contain unsafe code", "unsafe"));
        }
        for marker in ["std::os::unix", "std::os::windows"] {
            if line.contains(marker) {
                return Some(("ferros-sdk must not name an OS-specific std module", marker));
            }
        }
    }
    let portable = portable_rules(owner);
    if let Some(rules) = portable {
        if let Some((rule, marker)) = core_os_violation(rules, line) {
            return Some((rule, marker));
        }
        if unsafe_on_code_line(line) {
            return Some((rules.unsafe_code, "unsafe"));
        }
    }
    if portable.is_some() {
        if let Some(marker) = mach_o_marker(line) {
            return Some(("Mach-O knowledge belongs in ferros-macos", marker));
        }
        if let Some(marker) = macos_runtime_marker(line) {
            return Some(("macOS runtime knowledge belongs in ferros-macos", marker));
        }
    } else if owner != "ferros-macos"
        && let Some(marker) = mach_o_parser_marker(line)
    {
        // Another platform crate may name its own signal frame, locale variables and
        // libc symbols, which share words with the macOS runtime and `LC_` rules; only
        // Mach-O parsing is reserved to ferros-macos there.
        return Some(("Mach-O parsing belongs in ferros-macos", marker));
    }
    if owner != "ferros-linux"
        && let Some(marker) = parser_marker(line, ELF_MARKERS)
    {
        return Some(("ELF parsing belongs in ferros-linux", marker));
    }
    if owner != "ferros-windows"
        && let Some(marker) = parser_marker(line, PE_MARKERS)
    {
        return Some(("PE/COFF parsing belongs in ferros-windows", marker));
    }
    None
}

fn read_text(path: &Path) -> String
{
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// A place Cargo compiles from: a directory of Rust files, or one file that sits directly
/// in the crate directory (`build.rs`, a root-level `main.rs`).
#[derive(Debug, PartialEq, Eq)]
enum TargetRoot
{
    Dir(PathBuf),
    File(PathBuf),
}

/// Every target root of `package`, from Cargo metadata: library, binaries, examples,
/// tests, benches and the custom build script. A `build.rs` is its own root, so the whole
/// crate directory (with `target/`) is never walked.
fn target_roots(package: &Value) -> Vec<TargetRoot>
{
    let package_dir = manifest_path(package).parent().expect("manifest directory");
    let mut roots = BTreeSet::new();
    for target in package["targets"].as_array().expect("package targets") {
        let src_path = Path::new(target["src_path"].as_str().expect("target src_path"));
        let parent = src_path.parent().expect("target source directory");
        roots.insert(if parent == package_dir {
            TargetRoot::File(src_path.to_path_buf())
        } else {
            TargetRoot::Dir(parent.to_path_buf())
        });
    }
    roots.into_iter().collect()
}

impl Ord for TargetRoot
{
    fn cmp(&self, other: &Self) -> std::cmp::Ordering
    {
        self.path().cmp(other.path())
    }
}

impl PartialOrd for TargetRoot
{
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering>
    {
        Some(self.cmp(other))
    }
}

impl TargetRoot
{
    fn path(&self) -> &Path
    {
        match self {
            Self::Dir(path) | Self::File(path) => path,
        }
    }
}

/// The sorted, deduplicated Rust files under `roots`.
fn target_files(roots: &[TargetRoot]) -> Vec<PathBuf>
{
    let mut files = Vec::new();
    for root in roots {
        match root {
            TargetRoot::Dir(dir) => rust_files(dir, &mut files),
            TargetRoot::File(file) => files.push(file.clone()),
        }
    }
    files.sort_unstable();
    files.dedup();
    files
}

/// Checks the source files of one crate. `files` pairs each file's path with its text;
/// nothing here touches the file system, so tests feed it synthetic input. Paths must lie
/// under `package_dir`; diagnostics print them relative to `root`.
fn check_sources(
    root: &Path,
    owner: &str,
    package_dir: &Path,
    files: &[(PathBuf, String)],
    cli_platform_names: &BTreeSet<String>,
) -> Vec<String>
{
    let mut offending = Vec::new();
    for (path, text) in files {
        let file = path.strip_prefix(root).unwrap_or(path).display();
        let relative = path.strip_prefix(package_dir).expect("source path relative to its crate");
        if let Some(rules) = portable_rules(owner)
            && relative == Path::new("src/lib.rs")
            && !text.lines().any(|line| line.starts_with("#![forbid(unsafe_code)]"))
        {
            offending.push(format!("{file}:1: {}", rules.missing_forbid));
        } else if owner == SDK_CRATE
            && relative == Path::new("src/lib.rs")
            && !text.lines().any(|line| line.starts_with("#![forbid(unsafe_code)]"))
        {
            offending.push(format!(
                "{file}:1: ferros-sdk must forbid unsafe code: missing #![forbid(unsafe_code)]"
            ));
        }
        for (index, line) in text.lines().enumerate() {
            if let Some((rule, marker)) = source_violation(owner, relative, line, cli_platform_names) {
                let mut diagnostic = format!("{file}:{}: ", index + 1);
                write!(diagnostic, "{rule} ({marker}): {line}").expect("write diagnostic");
                offending.push(diagnostic);
            }
        }
    }
    offending
}

fn platform_crate_names(metadata: &Value) -> BTreeSet<String>
{
    packages(metadata)
        .iter()
        .flat_map(|package| std::iter::once(package).chain(dependencies(package)))
        .map(package_name)
        .filter(|name| is_platform_crate(name))
        .map(|name| name.replace('-', "_"))
        .collect()
}

fn check_workspace(root: &Path, metadata: &Value) -> Vec<String>
{
    let mut offending = check_platform_edges(metadata)
        .iter()
        .map(|violation| dependency_diagnostic(root, violation))
        .collect::<Vec<_>>();
    let cli_platform_names = platform_crate_names(metadata);

    for package in packages(metadata) {
        let owner = package_name(package);
        if owner != "ferros" && owner != SDK_CRATE && portable_rules(owner).is_none() && !is_platform_crate(owner) {
            continue;
        }
        let package_dir = manifest_path(package).parent().expect("manifest directory");
        let paths = target_files(&target_roots(package));
        assert!(!paths.is_empty(), "no .rs files found for {owner}");
        let files = paths
            .into_iter()
            .map(|path| {
                let text = read_text(&path);
                (path, text)
            })
            .collect::<Vec<_>>();
        offending.extend(check_sources(root, owner, package_dir, &files, &cli_platform_names));
    }
    offending
}

fn cargo_metadata(root: &Path) -> Value
{
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into()))
        .arg("metadata")
        .args(["--format-version", "1", "--no-deps"])
        .current_dir(root)
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("parse Cargo metadata")
}

fn workspace_root() -> &'static Path
{
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf()
    })
}

fn workspace_metadata() -> &'static Value
{
    static METADATA: OnceLock<Value> = OnceLock::new();
    METADATA.get_or_init(|| cargo_metadata(workspace_root()))
}

fn create_temp_dir(stem: &str) -> PathBuf
{
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let count = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{stem}-{}-{count}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => panic!("create {}: {error}", path.display()),
        }
    }
}

#[test]
fn workspace_boundary()
{
    let offending = check_workspace(workspace_root(), workspace_metadata());
    assert!(offending.is_empty(), "\n{}", offending.join("\n"));
}

fn dependency_report(declarations: &str) -> Vec<String>
{
    const CRATES: &[(&str, &str)] = &[("core", "ferros-core"), ("platform", "ferros-macos")];

    struct Workspace(PathBuf);

    impl Drop for Workspace
    {
        fn drop(&mut self)
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let workspace = Workspace(create_temp_dir("ferros-platform-boundary"));
    let root = workspace.0.canonicalize().expect("absolute workspace path");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"core\", \"platform\"]\n",
    )
    .expect("write the workspace manifest");
    for &(dir, name) in CRATES {
        fs::create_dir_all(root.join(dir).join("src")).expect("create the crate source directory");
        fs::write(root.join(dir).join("src/lib.rs"), "#![forbid(unsafe_code)]\n").expect("write library source");
        let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n");
        if dir == "core" {
            manifest.push_str(declarations);
        }
        fs::write(root.join(dir).join("Cargo.toml"), manifest).expect("write the crate manifest");
    }
    check_workspace(&root, &cargo_metadata(&root))
}

#[test]
fn workspace_reports_a_forbidden_dependency_with_its_location()
{
    let report = dependency_report("\n[dependencies]\nplatform = { package = \"ferros-macos\", path = \"../platform\" }\n");
    assert_eq!(
        report,
        [
            "core/Cargo.toml:6: ferros-core must not depend on a platform crate: platform = { package = \"ferros-macos\", \
             path = \"../platform\" } (package `ferros-macos`)"
        ]
    );
}

#[test]
fn workspace_reports_each_repeated_dependency_at_its_own_declaration()
{
    let mut report = dependency_report(
        r#"
[target.'cfg(target_os="macos")'.dependencies.platform]
package = "ferros-macos"
path = "../platform"

[target."cfg(target_os = \"linux\")".dependencies]
platform = { package = "ferros-macos", path = "../platform" }

[target.'cfg(target_os = "macos")'.dev-dependencies]
platform.package = "ferros-macos"
platform.path = "../platform"
"#,
    );
    report.sort_unstable();
    assert_eq!(
        report,
        [
            "core/Cargo.toml:10: ferros-core must not depend on a platform crate: platform = { package = \"ferros-macos\", \
             path = \"../platform\" } (package `ferros-macos`)",
            "core/Cargo.toml:13: ferros-core must not depend on a platform crate: platform.package = \"ferros-macos\" \
             (package `ferros-macos`)",
            "core/Cargo.toml:5: ferros-core must not depend on a platform crate: \
             [target.'cfg(target_os=\"macos\")'.dependencies.platform] (package `ferros-macos`)",
        ]
    );
}

const SOURCE_LINES_FORBIDDEN: &[&str] = &[
    "#[cfg(target_os = \"macos\")]",
    "// see cfg(target_os)",
    "    #[cfg(unix)]",
    "    #[cfg(not(unix))]",
    "    if cfg!(windows) {}",
    "    #[cfg_attr(unix, allow(dead_code))]",
    "    #[cfg(target_family = \"unix\")]",
    "        use std::os::unix::fs::MetadataExt;",
    "    unsafe { run() }",
    "unsafe fn f() {}",
    "unsafe{ run() }",
    "unsafe\timpl Trait for T {}",
    "unsafe",
];
const SOURCE_LINES_ALLOWED: &[&str] = &[
    "/// Never write unsafe { ... } here",
    "#![forbid(unsafe_code)]",
    "let x = 1;",
    "#[cfg(target_arch = \"aarch64\")]",
    "#[cfg(any(test, feature = \"test-util\"))]",
    "#[cfg(feature = \"unix\")]",
    "#[cfg(notunix)]",
    "/// a unix timestamp is not an OS cfg",
    "let windows = 1;",
];
const MACH_O_LINES_FORBIDDEN: &[&str] = &[
    "const MH_MAGIC_64: u32 = 0xfeed_facf;",
    "if magic == 0xfeedfacf {",
    "LC_SYMTAB => {}",
    "let cmd = LC_UUID;",
    "use object::macho::MachHeader64;",
    "/// Reads the Mach-O header.",
    "// skip __PAGEZERO",
    "let linkedit = \"__LINKEDIT\";",
    "let info = section(\"__unwind_info\");",
    "mod compact_unwind;",
    "/// uses compact unwind first",
    "let n = nlist.len();",
    "struct Nlist64;",
    "let uuid = mach_uuid(file);",
    "/// the .dSYM bundle",
    "// run dsymutil",
    "N_OSO entries",
    "const MH_EXECUTE: u32 = 2;",
    "let arm = CPU_TYPE_ARM64;",
    "const FAT_MAGIC: u32 = 0xcafebabe;",
    "0xCAFE_BABE",
    "const MH_MAGIC: u32 = 0xfeedface;",
    "b\"\\xcf\\xfa\\xed\\xfe\" // cffaedfe",
    "struct FatArch; // fat_arch",
    "segment_command_64",
    "UuidCommand",
    "UNWIND_ARM64_MODE_FRAME",
    "S_ATTR_PURE_INSTRUCTIONS",
    "section(\"__TEXT\")",
    "let s = \"__TEXT,__text\";",
    "NLIST_64",
    "lc_uuid",
    "LC_segment",
];
const MACOS_RUNTIME_LINES_FORBIDDEN: &[&str] = &[
    "image: \"libunwind.dylib\",",
    "/// in `_sigtramp`",
    "const UCONTEXT: u64 = 104;",
    "let mcontext = frame + 160;",
    "mod sigframe {",
    "// uc_mcsize is 816",
    "\"/usr/lib/libSystem.B.DYLIB\"",
    "/// xnu's sendsig",
    "const RESUME: &str = \"unw_resume\";",
    "image: \"libsystem_platform\",",
    "// libunwind resumes here",
    "if name == \"__longjmp\" {",
    "/// If dyld has not published it",
];
const MACOS_RUNTIME_LINES_ALLOWED: &[&str] = &[
    "/// the signal trampoline",
    "let context = runtime.signal_context(memory, &frame);",
    "/// a dynamic library",
    "\"libexits.so.1\"",
];
const MACH_O_LINES_ALLOWED: &[&str] = &[
    "/// An unlisted image",
    "fn unlisted_image_alignment()",
    "let calc_offset = 1;",
    "/// The DWARF unwind table",
    "use crate::objfile::MappedSymbols;",
    "let text_section = 1;",
    "/// the text segment",
    "fn calc_uuid()",
];

#[test]
fn renamed_optional_platform_dependency_is_rejected()
{
    const EXPECTED: &[(&str, &str)] = &[("ferros-core", "ferros-linux"), ("ferros-linux", "ferros-macos")];
    let metadata = json!({
        "version": 1,
        "packages": [
            {
                "name": "ferros-core",
                "dependencies": [{
                    "name": "ferros-linux",
                    "rename": "os",
                    "optional": true,
                    "target": "cfg(target_os = \"linux\")",
                    "kind": "normal",
                }],
            },
            {
                "name": "ferros-linux",
                "dependencies": [{
                    "name": "ferros-macos",
                    "rename": null,
                    "optional": false,
                    "target": null,
                    "kind": "normal",
                }],
            },
            {"name": "ferros-macos", "dependencies": []},
        ],
    });
    let violations = check_platform_edges(&metadata);
    let edges = violations
        .iter()
        .map(|violation| (package_name(violation.owner), package_name(violation.dependency)))
        .collect::<Vec<_>>();
    assert_eq!(edges, EXPECTED);
}

#[test]
fn allowed_platform_and_portable_dependencies_pass()
{
    let metadata = json!({
        "version": 1,
        "packages": [
            {"name": "ferros", "dependencies": [
                {"name": "ferros-macos", "target": "cfg(target_os = \"macos\")"},
                {"name": "ferros-windows", "target": "cfg(target_os = \"windows\")"},
            ]},
            {"name": "ferros-tests", "dependencies": [
                {"name": "ferros-macos", "kind": "dev", "target": "cfg(target_os = \"macos\")"},
            ]},
            {"name": "ferros-core", "dependencies": [
                {"name": "gimli"}, {"name": "libcore-like"}, {"name": "objects"}, {"name": "ferros-utils"},
            ]},
            {"name": "ferros-macos", "dependencies": [
                {"name": "ferros-core"}, {"name": "mach2"}, {"name": "object"},
            ]},
        ],
    });
    let violations = check_platform_edges(&metadata);
    assert!(violations.is_empty(), "{violations:?}");
}

#[test]
fn os_and_format_dependencies_and_cli_renames_are_rejected()
{
    const EXPECTED: &[&str] = &["libc", "mach2", "libproc", "object", "ferros-windows", "ferros-macos"];
    let metadata = json!({
        "version": 1,
        "packages": [
            {"name": "ferros-core", "dependencies": [
                {"name": "libc", "rename": "sys"},
                {"name": "mach2"},
                {"name": "libproc", "target": "cfg(unix)"},
                {"name": "object", "kind": "dev"},
                {"name": "ferros-windows", "kind": "build"},
            ]},
            {"name": "ferros", "dependencies": [
                {"name": "ferros-macos", "rename": "adapter", "target": "cfg(target_os = \"macos\")"},
            ]},
        ],
    });
    let violations = check_platform_edges(&metadata);
    let names = violations
        .iter()
        .map(|violation| package_name(violation.dependency))
        .collect::<Vec<_>>();
    assert_eq!(names, EXPECTED);
}

#[test]
fn dependency_locations_use_cargo_keys()
{
    const DECLARATIONS: &[(&str, &str, Option<&str>)] = &[
        ("libc", "libc = \"0.2\"", None),
        ("mach2", "mach2 = { version = \"0.6\" }", None),
        ("libc", "[dependencies.libc]", None),
        ("libproc", "[target.'cfg(unix)'.dependencies.libproc]", Some("cfg(unix)")),
        ("libc", "libc.workspace = true", None),
        ("sys", "sys = { package = \"libc\", version = \"0.2\" }", None),
        ("ferros-macos", "ferros-macos = { path = \"../ferros-macos\" }", None),
        ("object", "object = { version = \"0.41\", features = [\"read\"] }", None),
        ("object", "object.workspace = true", None),
        ("object", "[dependencies.object]", None),
        (
            "os",
            "[target.'cfg(target_os = \"linux\")'.dependencies.os]",
            Some("cfg(target_os = \"linux\")"),
        ),
    ];
    for &(key, declaration, target) in DECLARATIONS {
        let table = if declaration.starts_with('[') {
            ""
        } else {
            "[dependencies]\n"
        };
        let manifest = format!("{table}# {declaration}\n{declaration}");
        let dependency = json!({ "target": target });
        assert_eq!(
            dependency_location(&manifest, key, &dependency).map(|(_, line)| line),
            Some(declaration)
        );
    }
}

#[test]
fn ferros_utils_forbids_unsafe_code()
{
    let manifest = include_str!("../../ferros-utils/Cargo.toml");
    let rust_lints = manifest
        .split_once("[lints.rust]")
        .map(|(_, lints)| lints.lines().take_while(|line| !line.trim_start().starts_with('[')));
    assert!(
        rust_lints.is_some_and(|mut lints| lints.any(|line| line.trim() == "unsafe_code = \"forbid\"")),
        "ferros-utils must forbid unsafe code in its rustc lints"
    );
}

/// The lines PR #360 added under `cfg(unix)`. A checker that only searches for
/// `target_os` accepts every one of them (#365).
#[test]
fn unix_cfg_in_core_is_rejected()
{
    const LEAK: &[&str] = &[
        "    #[cfg(unix)]",
        "    #[cfg(not(unix))]",
        "        use std::os::unix::fs::MetadataExt;",
        "    if cfg!(unix) {}",
        "    if cfg!(not(windows)) {}",
        "    #[cfg_attr(unix, allow(dead_code))]",
        "    #[cfg(target_family = \"unix\")]",
        "    #[cfg(any(unix, windows))]",
        "    #[cfg(all(not(windows), feature = \"x\"))]",
    ];
    const FILE: &str = "\
#[cfg(unix)]
fn of(metadata: &fs::Metadata) -> Option<Self> {
    use std::os::unix::fs::MetadataExt;
    Some(())
}
#[cfg(not(unix))]
fn of(_: &fs::Metadata) -> Option<Self> {
    None
}
";
    const FILES: &[(&str, &str)] = &[
        ("src/lib.rs", "#![forbid(unsafe_code)]\n"),
        ("src/objfile/load_inputs.rs", FILE),
    ];
    let names = BTreeSet::new();
    let path = Path::new("src/objfile/load_inputs.rs");
    for line in LEAK {
        assert!(
            !line.contains(OS_SWITCH),
            "a target_os scan already rejects this line, so it does not prove the gap: {line}"
        );
        let violation = source_violation("ferros-core", path, line, &names);
        assert!(violation.is_some(), "not rejected: {line}");
    }

    let report = synthetic_report("ferros-core", "crates/ferros-core", FILES);
    assert!(
        report
            .iter()
            .any(|line| line.starts_with("crates/ferros-core/src/objfile/load_inputs.rs:1:")),
        "{report:?}"
    );
    assert!(report.iter().any(|line| line.contains("std::os::unix")), "{report:?}");
    assert!(report.iter().any(|line| line.contains("not(unix)")), "{report:?}");
}

#[test]
fn checks_recognise_what_they_forbid()
{
    let cli_platform_names = BTreeSet::new();
    let path = Path::new("lib.rs");
    for line in SOURCE_LINES_FORBIDDEN
        .iter()
        .chain(MACH_O_LINES_FORBIDDEN)
        .chain(MACOS_RUNTIME_LINES_FORBIDDEN)
    {
        assert!(
            source_violation("ferros-core", path, line, &cli_platform_names).is_some(),
            "not recognised: {line}"
        );
    }
    for line in SOURCE_LINES_ALLOWED
        .iter()
        .chain(MACH_O_LINES_ALLOWED)
        .chain(MACOS_RUNTIME_LINES_ALLOWED)
    {
        assert_eq!(
            source_violation("ferros-core", path, line, &cli_platform_names),
            None,
            "wrongly flagged: {line}"
        );
    }
}

#[test]
fn object_format_parsing_stays_with_its_platform()
{
    const OWNERS: &[&str] = &["ferros-core", "ferros-macos", "ferros-linux", "ferros-windows"];
    const FORMAT_FIXTURES: &[(&str, [&str; 2])] = &[
        (
            "ferros-macos",
            ["use object::macho::MachHeader64;", "fn read(header: &MachHeader64) {}"],
        ),
        (
            "ferros-linux",
            ["use object::read::elf::ElfFile64;", "fn read(header: &Elf64_Ehdr) {}"],
        ),
        (
            "ferros-windows",
            ["use object::read::pe::PeFile64;", "fn read(header: &ImageNtHeaders64) {}"],
        ),
    ];
    let cli_platform_names = BTreeSet::new();
    let path = Path::new("image.rs");
    for &(format_owner, lines) in FORMAT_FIXTURES {
        for &owner in OWNERS {
            for line in lines {
                assert_eq!(
                    source_violation(owner, path, line, &cli_platform_names).is_some(),
                    owner != format_owner,
                    "{owner}: {line}"
                );
            }
        }
    }
    for &owner in OWNERS {
        for line in [
            "/// Accepts ELF or PE build IDs.",
            "use gimli::EhFrame;",
            "let entry = Scope::new();",
        ] {
            assert_eq!(
                source_violation(owner, path, line, &cli_platform_names),
                None,
                "{owner}: {line}"
            );
        }
    }
}

#[test]
fn other_platforms_may_use_words_the_macos_rules_reserve_in_core()
{
    const LINES: &[&str] = &[
        "let regs = &frame.uc_mcontext;",
        "struct rt_sigframe;",
        "cmd.env(\"LC_ALL\", \"C\");",
        "extern \"C\" { fn nlist(); }",
    ];
    let cli_platform_names = BTreeSet::new();
    let path = Path::new("signal.rs");
    for line in LINES {
        assert_eq!(
            source_violation("ferros-linux", path, line, &cli_platform_names),
            None,
            "ferros-linux: {line}"
        );
        assert!(
            source_violation("ferros-core", path, line, &cli_platform_names).is_some(),
            "ferros-core: {line}"
        );
    }
}

#[test]
fn portable_crates_are_not_platform_crates()
{
    let metadata = serde_json::json!({
        "packages": [{
            "name": "ferros-core",
            "manifest_path": "crates/ferros-core/Cargo.toml",
            "dependencies": [{ "name": "ferros-dwarf", "rename": null, "optional": false, "target": null, "kind": null }]
        }]
    });
    assert!(check_platform_edges(&metadata).is_empty());
    let metadata = serde_json::json!({
        "packages": [{
            "name": "ferros-core",
            "manifest_path": "crates/ferros-core/Cargo.toml",
            "dependencies": [{ "name": "ferros-linux", "rename": null, "optional": false, "target": null, "kind": null }]
        }]
    });
    let violations = check_platform_edges(&metadata);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].rule, "ferros-core must not depend on a platform crate");
}

#[test]
fn cli_platform_names_stay_in_the_factory()
{
    let cli_platform_names = BTreeSet::from(["ferros_macos".to_owned(), "ferros_linux".to_owned()]);
    for line in ["use ferros_macos::new_session;", "use ferros_linux::new_session;"] {
        assert!(source_violation("ferros", Path::new("src/main.rs"), line, &cli_platform_names).is_some());
        assert_eq!(
            source_violation("ferros", Path::new("src/platform.rs"), line, &cli_platform_names),
            None
        );
    }
}

/// A synthetic crate: its directory and `(file, text)` pairs, as `check_sources` takes them.
fn synthetic_files(package_dir: &str, files: &[(&str, &str)]) -> (PathBuf, Vec<(PathBuf, String)>)
{
    let dir = PathBuf::from(package_dir);
    let files = files.iter().map(|&(name, text)| (dir.join(name), text.to_owned())).collect();
    (dir, files)
}

fn synthetic_report(owner: &str, package_dir: &str, files: &[(&str, &str)]) -> Vec<String>
{
    let (dir, files) = synthetic_files(package_dir, files);
    let names = BTreeSet::from(["ferros_macos".to_owned()]);
    check_sources(Path::new(""), owner, &dir, &files, &names)
}

#[test]
fn cli_target_os_outside_platform_rs_is_rejected()
{
    const SWITCH: &str = "#[cfg(target_os = \"macos\")]\nfn only_here() {}\n";
    const FILES: &[(&str, &str)] = &[
        ("src/platform.rs", SWITCH),
        ("src/main.rs", "fn main() {}\n"),
        ("src/repl.rs", SWITCH),
    ];
    let report = synthetic_report("ferros", "crates/ferros", FILES);
    assert_eq!(report.len(), 1, "{report:?}");
    assert!(
        report[0].starts_with("crates/ferros/src/repl.rs:1: only platform.rs may contain target_os"),
        "{report:?}"
    );
}

#[test]
fn cli_platform_crate_names_outside_platform_rs_are_rejected()
{
    const FILES: &[(&str, &str)] = &[
        ("src/platform.rs", "use ferros_macos::new_session;\n"),
        ("src/commands/launch.rs", "use ferros_macos::MacOSBackend;\n"),
    ];
    let report = synthetic_report("ferros", "crates/ferros", FILES);
    assert_eq!(report.len(), 1, "{report:?}");
    assert!(
        report[0].starts_with("crates/ferros/src/commands/launch.rs:1: "),
        "{report:?}"
    );
}

#[test]
fn cli_files_besides_platform_rs_are_checked_in_every_target_root()
{
    // Only `src/platform.rs` is exempt: a same-named file elsewhere is not.
    const FILES: &[(&str, &str)] = &[
        ("src/bin/platform.rs", "#[cfg(target_os = \"linux\")]\n"),
        ("examples/platform.rs", "#[cfg(target_os = \"linux\")]\n"),
        ("tests/probe.rs", "use ferros_macos::new_session;\n"),
        ("build.rs", "fn main() { if cfg!(target_os = \"macos\") {} }\n"),
    ];
    let report = synthetic_report("ferros", "crates/ferros", FILES);
    assert_eq!(report.len(), 4, "{report:?}");
}

#[test]
fn build_script_violations_are_reported()
{
    const CORE: &[(&str, &str)] = &[
        ("src/lib.rs", "#![forbid(unsafe_code)]\n"),
        ("build.rs", "fn main() { if cfg!(target_os = \"macos\") {} }\n"),
    ];
    let core = synthetic_report("ferros-core", "crates/ferros-core", CORE);
    assert_eq!(core.len(), 1, "{core:?}");
    assert!(
        core[0].starts_with("crates/ferros-core/build.rs:1: ferros-core must not contain target_os"),
        "{core:?}"
    );
    let linux = synthetic_report(
        "ferros-linux",
        "crates/ferros-linux",
        &[("build.rs", "use object::macho::MachHeader64;\n")],
    );
    assert_eq!(linux.len(), 1, "{linux:?}");
    assert!(linux[0].contains("Mach-O parsing belongs in ferros-macos"), "{linux:?}");
}

#[test]
fn core_example_bench_and_test_roots_are_checked()
{
    const FILES: &[(&str, &str)] = &[
        ("src/lib.rs", "#![forbid(unsafe_code)]\n"),
        ("benches/speed.rs", "let k = LC_SYMTAB;\n"),
        ("examples/demo.rs", "unsafe { run() }\n"),
        ("tests/probe/main.rs", "// via dyld\n"),
    ];
    let report = synthetic_report("ferros-core", "crates/ferros-core", FILES);
    assert_eq!(report.len(), 3, "{report:?}");
}

/// `ferros-controller` (#526) is held to core's rules: every line core rejects, it rejects
/// too, with its own name in the report; its `lib.rs` must forbid unsafe code; and it must
/// not depend on an OS crate, an object-file parser or a platform crate.
#[test]
fn controller_is_held_to_core_rules()
{
    const FILES: &[(&str, &str)] = &[
        ("src/lib.rs", "pub mod worker;\n"),
        ("src/worker.rs", "#[cfg(target_os = \"macos\")]\nfn f() { unsafe { g() } }\n"),
    ];
    const DEPENDENCY_RULES: &[(&str, &str)] = &[
        ("libc", "ferros-controller must not depend on OS crates"),
        ("object", "ferros-controller must not depend on an object-file parser"),
        ("ferros-macos", "ferros-controller must not depend on a platform crate"),
    ];
    let cli_platform_names = BTreeSet::new();
    let path = Path::new("src/worker.rs");
    for line in SOURCE_LINES_FORBIDDEN
        .iter()
        .chain(MACH_O_LINES_FORBIDDEN)
        .chain(MACOS_RUNTIME_LINES_FORBIDDEN)
        .chain(["    #[cfg(unix)]", "use std::os::unix::io::AsRawFd;", "    unsafe { run() }"].iter())
    {
        let violation = source_violation("ferros-controller", path, line, &cli_platform_names);
        assert!(violation.is_some(), "not recognised in ferros-controller: {line}");
    }
    for line in SOURCE_LINES_ALLOWED
        .iter()
        .chain(MACH_O_LINES_ALLOWED)
        .chain(MACOS_RUNTIME_LINES_ALLOWED)
    {
        assert_eq!(
            source_violation("ferros-controller", path, line, &cli_platform_names),
            None,
            "wrongly flagged in ferros-controller: {line}"
        );
    }

    let report = synthetic_report("ferros-controller", "crates/ferros-controller", FILES);
    assert_eq!(
        report,
        [
            "crates/ferros-controller/src/lib.rs:1: ferros-controller must forbid unsafe code: missing \
             #![forbid(unsafe_code)]",
            "crates/ferros-controller/src/worker.rs:1: ferros-controller must not contain target_os (target_os): \
             #[cfg(target_os = \"macos\")]",
            "crates/ferros-controller/src/worker.rs:2: ferros-controller must not contain unsafe code (unsafe): fn f() { \
             unsafe { g() } }",
        ]
    );

    let metadata = json!({
        "version": 1,
        "packages": [
            {"name": "ferros-controller", "dependencies": [
                {"name": "ferros-core"},
                {"name": "libc"},
                {"name": "object", "kind": "dev"},
                {"name": "ferros-macos", "target": "cfg(target_os = \"macos\")"},
            ]},
        ],
    });
    let rules = check_platform_edges(&metadata)
        .iter()
        .map(|violation| (package_name(violation.dependency), violation.rule))
        .collect::<Vec<_>>();
    assert_eq!(rules, DEPENDENCY_RULES);
}

/// `ferros-protocol` (#629) is held to core's rules: every line core rejects, it rejects
/// too, with its own name in the report; its `lib.rs` must forbid unsafe code; and it must
/// not depend on an OS crate, an object-file parser or a platform crate.
#[test]
fn protocol_is_held_to_core_rules()
{
    const FILES: &[(&str, &str)] = &[
        ("src/lib.rs", "pub mod envelope;\n"),
        (
            "src/envelope.rs",
            "#[cfg(target_os = \"macos\")]\nfn f() { unsafe { g() } }\n",
        ),
    ];
    const DEPENDENCY_RULES: &[(&str, &str)] = &[
        ("libc", "ferros-protocol must not depend on OS crates"),
        ("object", "ferros-protocol must not depend on an object-file parser"),
        ("ferros-macos", "ferros-protocol must not depend on a platform crate"),
    ];
    let cli_platform_names = BTreeSet::new();
    let path = Path::new("src/envelope.rs");
    for line in SOURCE_LINES_FORBIDDEN
        .iter()
        .chain(MACH_O_LINES_FORBIDDEN)
        .chain(MACOS_RUNTIME_LINES_FORBIDDEN)
        .chain(["    #[cfg(unix)]", "use std::os::unix::io::AsRawFd;", "    unsafe { run() }"].iter())
    {
        let violation = source_violation("ferros-protocol", path, line, &cli_platform_names);
        assert!(violation.is_some(), "not recognised in ferros-protocol: {line}");
    }
    for line in SOURCE_LINES_ALLOWED
        .iter()
        .chain(MACH_O_LINES_ALLOWED)
        .chain(MACOS_RUNTIME_LINES_ALLOWED)
    {
        assert_eq!(
            source_violation("ferros-protocol", path, line, &cli_platform_names),
            None,
            "wrongly flagged in ferros-protocol: {line}"
        );
    }

    let report = synthetic_report("ferros-protocol", "crates/ferros-protocol", FILES);
    assert_eq!(
        report,
        [
            "crates/ferros-protocol/src/lib.rs:1: ferros-protocol must forbid unsafe code: missing #![forbid(unsafe_code)]",
            "crates/ferros-protocol/src/envelope.rs:1: ferros-protocol must not contain target_os (target_os): \
             #[cfg(target_os = \"macos\")]",
            "crates/ferros-protocol/src/envelope.rs:2: ferros-protocol must not contain unsafe code (unsafe): fn f() { \
             unsafe { g() } }",
        ]
    );

    let metadata = json!({
        "version": 1,
        "packages": [
            {"name": "ferros-protocol", "dependencies": [
                {"name": "ferros-core"},
                {"name": "ferros-controller"},
                {"name": "libc"},
                {"name": "object", "kind": "dev"},
                {"name": "ferros-macos", "target": "cfg(target_os = \"macos\")"},
            ]},
        ],
    });
    let rules = check_platform_edges(&metadata)
        .iter()
        .map(|violation| (package_name(violation.dependency), violation.rule))
        .collect::<Vec<_>>();
    assert_eq!(rules, DEPENDENCY_RULES);
}

/// `ferros-sdk` (ADR 0002) is the library host-selection facade: it may switch on
/// `cfg(target_os)` and depend on platform crates, while still forbidding `unsafe`,
/// OS API crates, object-file parsers, and OS-specific `std` modules. Portable crates
/// must not depend on `ferros-sdk`.
#[test]
fn sdk_facade_allows_platform_switch_and_forbids_unsafe_and_os_deps()
{
    const FILES: &[(&str, &str)] = &[
        (
            "src/lib.rs",
            "#[cfg(target_os = \"macos\")]\npub fn f() { let _ = ferros_macos::new_session(); }\n",
        ),
        (
            "src/bad.rs",
            "fn f() { unsafe { g() } }\nuse std::os::unix::fs::MetadataExt;\n",
        ),
    ];
    const EXPECTED_EDGES: &[(&str, &str, &str)] = &[
        ("ferros-sdk", "libc", "ferros-sdk must not depend on OS crates"),
        ("ferros-sdk", "object", "ferros-sdk must not depend on an object-file parser"),
        (
            "ferros-controller",
            "ferros-sdk",
            "ferros-controller must not depend on a platform crate",
        ),
    ];
    let report = synthetic_report(SDK_CRATE, "crates/ferros-sdk", FILES);
    assert_eq!(
        report,
        [
            "crates/ferros-sdk/src/lib.rs:1: ferros-sdk must forbid unsafe code: missing #![forbid(unsafe_code)]",
            "crates/ferros-sdk/src/bad.rs:1: ferros-sdk must not contain unsafe code (unsafe): fn f() { unsafe { g() } }",
            "crates/ferros-sdk/src/bad.rs:2: ferros-sdk must not name an OS-specific std module (std::os::unix): use \
             std::os::unix::fs::MetadataExt;",
        ]
    );

    let metadata = json!({
        "version": 1,
        "packages": [
            {"name": "ferros-sdk", "dependencies": [
                {"name": "ferros-controller"},
                {"name": "ferros-macos", "target": "cfg(target_os = \"macos\")"},
                {"name": "libc"},
                {"name": "object", "kind": "dev"},
            ]},
            {"name": "ferros-controller", "dependencies": [
                {"name": "ferros-sdk"},
            ]},
        ],
    });
    let rules = check_platform_edges(&metadata)
        .iter()
        .map(|violation| {
            (
                package_name(violation.owner),
                package_name(violation.dependency),
                violation.rule,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(rules, EXPECTED_EDGES);
}

/// The workspace check reaches every portable crate: a crate renamed or dropped from the
/// workspace would otherwise pass `workspace_boundary` by not being checked at all.
#[test]
fn portable_crates_are_workspace_members()
{
    let members = packages(workspace_metadata())
        .iter()
        .map(package_name)
        .collect::<BTreeSet<_>>();
    for (name, _) in PORTABLE_CRATES {
        assert!(members.contains(name), "{name} is not a workspace member");
    }
}

/// The names in `ferros-controller`'s "Core types in this API" list (#526).
fn controller_core_types() -> BTreeSet<String>
{
    let text = include_str!("../../ferros-controller/src/lib.rs");
    let start = text.find("<!-- core-types:start -->").expect("core-types start marker");
    let end = text.find("<!-- core-types:end -->").expect("core-types end marker");
    text[start..end]
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|name| name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .map(str::to_owned)
        .collect()
}

/// Find the byte index of the matching `}` for the `{` at `text.as_bytes()[open]`.
fn matching_brace(text: &str, open: usize) -> usize
{
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                let mut comment_depth = 1usize;
                while i + 1 < bytes.len() && comment_depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        comment_depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        comment_depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            // A character literal (`'{'`, `b'}'`, `'\''`); a lifetime (`'a`) has no closing
            // quote within reach and is left alone.
            b'\'' => {
                let end = if bytes.get(i + 1) == Some(&b'\\') {
                    bytes[i + 2..].iter().take(10).position(|&b| b == b'\'').map(|at| i + 2 + at)
                } else {
                    text[i + 1..]
                        .chars()
                        .next()
                        .map(|c| i + 1 + c.len_utf8())
                        .filter(|&at| bytes.get(at) == Some(&b'\''))
                };
                i = end.map_or(i + 1, |at| at + 1);
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    panic!("unclosed brace in source");
}

/// Remove inline `#[cfg(test)] mod <name> { ... }` blocks while keeping `mod <name>;`
/// declarations and any production code that follows them.
fn strip_inline_test_modules(text: &str) -> String
{
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find("#[cfg(test)]") {
        let attr_start = cursor + rel;
        let after_attr = attr_start + "#[cfg(test)]".len();
        let rest = &text[after_attr..];
        let trimmed_ws = rest.trim_start_matches(char::is_whitespace);
        if let Some(after_mod) = trimmed_ws.strip_prefix("mod")
            && after_mod.starts_with(char::is_whitespace)
        {
            let after_mod_ws = after_mod.trim_start_matches(char::is_whitespace);
            let ident_len = after_mod_ws
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(after_mod_ws.len());
            let after_ident = after_mod_ws[ident_len..].trim_start_matches(char::is_whitespace);
            if ident_len > 0 && after_ident.starts_with('{') {
                let open = text.len() - after_ident.len();
                let close = matching_brace(text, open);
                out.push_str(&text[cursor..attr_start]);
                cursor = close + 1;
                continue;
            }
        }
        out.push_str(&text[cursor..after_attr]);
        cursor = after_attr;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Collect imported item names from the body of a `use` group `{ ... }`, handling nested
/// groups.
fn collect_use_group_names(prefix_last: Option<&str>, body: &str, names: &mut BTreeSet<String>)
{
    let mut depth = 0usize;
    let mut item_start = 0;
    for (idx, ch) in body.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                collect_use_group_item(prefix_last, &body[item_start..idx], names);
                item_start = idx + 1;
            }
            _ => {}
        }
    }
    collect_use_group_item(prefix_last, &body[item_start..], names);
}

fn collect_use_group_item(prefix_last: Option<&str>, raw: &str, names: &mut BTreeSet<String>)
{
    let item = raw.trim();
    if item.is_empty() {
        return;
    }
    if let Some(open) = item.find('{') {
        let close = matching_brace(item, open);
        let sub_prefix = item[..open].trim().trim_end_matches("::");
        let sub_last = sub_prefix
            .rsplit("::")
            .next()
            .filter(|segment| !segment.is_empty())
            .or(prefix_last);
        collect_use_group_names(sub_last, &item[open + 1..close], names);
        return;
    }
    let item = item.split(" as ").next().unwrap_or(item).trim();
    if item == "self" {
        if let Some(name) = prefix_last {
            names.insert(name.to_owned());
        }
        return;
    }
    if let Some(name) = item.rsplit("::").next().filter(|name| !name.is_empty()) {
        names.insert(name.to_owned());
    }
}

/// The last segment of every `ferros_core::` path in `text`, nested `use` groups included.
fn core_names(text: &str) -> BTreeSet<String>
{
    let mut names = BTreeSet::new();
    for (at, _) in text.match_indices("ferros_core::") {
        let rest = &text[at + "ferros_core::".len()..];
        let path_end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
            .unwrap_or(rest.len());
        let path = &rest[..path_end];
        let segments = path.split("::").filter(|s| !s.is_empty()).collect::<Vec<_>>();
        if rest[path_end..].starts_with('{') {
            let close = matching_brace(rest, path_end);
            let body = &rest[path_end + 1..close];
            collect_use_group_names(segments.last().copied(), body, &mut names);
            continue;
        }
        // `ferros_core::backend::ProcessGroup` names `ProcessGroup`; a variant or method
        // path (`DebuggerError::Backend`) names its type.
        if let Some(name) = segments
            .iter()
            .find(|segment| segment.chars().next().is_some_and(char::is_uppercase))
            .or_else(|| segments.last())
        {
            names.insert((*name).to_owned());
        }
    }
    names
}

/// The CLI's only `ferros-core` imports outside its unit tests are types the controller
/// API exposes, as `ferros-controller` lists them (#526). Test modules may use the mocks.
#[test]
fn cli_core_imports_are_controller_api_types()
{
    let allowed = controller_core_types();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ferros/src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut offending = Vec::new();
    for path in files {
        let relative = path.strip_prefix(&src).unwrap_or(&path);
        if is_test_module(relative) {
            continue;
        }
        let text = read_text(&path);
        let code = strip_inline_test_modules(&text);
        for name in core_names(&code) {
            if !allowed.contains(&name) {
                offending.push(format!("{}: ferros_core::{name}", path.display()));
            }
        }
    }
    assert!(
        offending.is_empty(),
        "the CLI names ferros-core items the controller API does not list (add them to the \"Core types in this API\" list \
         in ferros-controller/src/lib.rs if the API exposes them):\n{}",
        offending.join("\n")
    );
}

#[test]
fn core_names_reads_paths_and_groups()
{
    const EXPECTED: &[&str] = &[
        "DebuggerError",
        "DetachMode",
        "LaunchSpec",
        "Result",
        "StdioSpec",
        "SymbolCache",
    ];
    let names = core_names(
        "use ferros_core::backend::{DetachMode, StdioSpec as Spec};\nuse ferros_core::{backend::{LaunchSpec}, \
         symbols::SymbolCache};\nlet e = ferros_core::DebuggerError::Backend(x);\nfn f() -> ferros_core::Result<()> {}",
    );
    assert_eq!(names, EXPECTED.iter().map(|name| (*name).to_owned()).collect());
}

#[test]
fn strip_inline_test_modules_keeps_code_after_mod_decl_and_inline_block()
{
    let src = "\
#[cfg(test)]
mod tests;

use ferros_core::symbols::SymbolCache;

#[cfg(test)]
mod inline_tests {
    use ferros_core::backend::mock::MockBackend;
    fn helper() {
        let _ = \"}\";
    }
}

use ferros_core::Session;
";
    let stripped = strip_inline_test_modules(src);
    let names = core_names(&stripped);
    assert!(names.contains("SymbolCache"), "{names:?}");
    assert!(names.contains("Session"), "{names:?}");
    assert!(!names.contains("MockBackend"), "{names:?}");
}

#[test]
fn strip_inline_test_modules_skips_brace_char_literals()
{
    let src = "\
#[cfg(test)]
mod tests {
    const OPEN: char = '{';
    const QUOTE: char = '\\'';
    fn f<'a>(_: &'a str) {}
}

const LEFT: u8 = b'{';
use ferros_core::symbols::SymbolCache;
const RIGHT: char = '}';
";
    let stripped = strip_inline_test_modules(src);
    let names = core_names(&stripped);
    assert!(names.contains("SymbolCache"), "{names:?}");
}

#[test]
fn core_lib_must_still_forbid_unsafe_code()
{
    let report = synthetic_report("ferros-core", "crates/ferros-core", &[("src/lib.rs", "pub mod a;\n")]);
    assert_eq!(report.len(), 1, "{report:?}");
    assert!(report[0].contains("missing #![forbid(unsafe_code)]"), "{report:?}");
}

#[test]
fn target_roots_cover_every_cargo_target()
{
    let package = json!({
        "name": "ferros",
        "manifest_path": "/w/crates/ferros/Cargo.toml",
        "targets": [
            {"kind": ["bin"], "src_path": "/w/crates/ferros/src/main.rs"},
            {"kind": ["bin"], "src_path": "/w/crates/ferros/src/bin/other.rs"},
            {"kind": ["example"], "src_path": "/w/crates/ferros/examples/demo.rs"},
            {"kind": ["test"], "src_path": "/w/crates/ferros/tests/probe/main.rs"},
            {"kind": ["bench"], "src_path": "/w/crates/ferros/benches/speed.rs"},
            {"kind": ["custom-build"], "src_path": "/w/crates/ferros/build.rs"},
            {"kind": ["custom-build"], "src_path": "/w/crates/ferros/scripts/setup.rs"},
        ],
    });
    let roots = target_roots(&package);
    let expected_roots = vec![
        TargetRoot::File(PathBuf::from("/w/crates/ferros/build.rs")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/src")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/src/bin")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/examples")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/tests/probe")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/benches")),
        TargetRoot::Dir(PathBuf::from("/w/crates/ferros/scripts")),
    ];
    for expected in expected_roots {
        assert!(roots.contains(&expected), "missing {expected:?} in {roots:?}");
    }
    assert_eq!(roots.len(), 7, "{roots:?}");
}

/// Line budget for one implementation file. Past it, a reader needs a table of contents
/// before opening the file, so its module docs must carry a `Map of this file` heading (#195).
/// 1,000 lines fits every map-less implementation file in the workspace today; the largest
/// files (about 1,100 to 1,900 lines) all carry a map.
const FILE_LINE_BUDGET: usize = 1_000;

/// Implementation files over budget that may go without a map, with the reason for each.
/// Paths are relative to the workspace root. Empty: every large file has a map.
const MAP_EXEMPT: &[(&str, &str)] = &[];

/// Whether `relative` (a path under a crate's `src/`) holds only unit tests: a file named
/// `tests.rs` or `test_util.rs` (helpers declared `#[cfg(test)] mod test_util;`), or a file
/// inside a `tests/` module directory. Such files are a list of
/// independent cases, not code a reader navigates top-down, so the budget skips them.
fn is_test_module(relative: &Path) -> bool
{
    relative
        .file_name()
        .is_some_and(|name| name == "tests.rs" || name == "test_util.rs")
        || relative
            .parent()
            .is_some_and(|parent| parent.iter().any(|part| part == "tests"))
}

/// Whether the leading `//!` module docs of `text` contain a heading, at any level, whose
/// text is `Map of this file`.
fn has_file_map(text: &str) -> bool
{
    text.lines()
        .map_while(|line| line.trim_start().strip_prefix("//!"))
        .filter_map(|doc| doc.trim().strip_prefix('#'))
        .any(|heading| heading.trim_start_matches('#').trim() == "Map of this file")
}

/// Extract the section name from a `// ---- <section> ----` marker line.
fn parse_section_marker_line(line: &str) -> Option<&str>
{
    let inner = line.trim().strip_prefix("// ---- ")?.strip_suffix(" ----")?;
    let name = inner.trim();
    (!name.is_empty() && name == inner && !name.contains("----")).then_some(name)
}

/// Extract every `---- <section> ----` marker from one `//!` doc line.
fn extract_map_markers(doc_line: &str, out: &mut Vec<String>)
{
    let mut rest = doc_line;
    while let Some(start) = rest.find("---- ") {
        let after_prefix = &rest[start + "---- ".len()..];
        let Some(end) = after_prefix.find(" ----") else {
            break;
        };
        let candidate = &after_prefix[..end];
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && trimmed == candidate && !candidate.contains('`') && !candidate.contains("----") {
            out.push(trimmed.to_owned());
        }
        rest = &after_prefix[end + " ----".len()..];
    }
}

/// Section markers listed under the `Map of this file` heading in `text`'s leading `//!` docs.
fn map_section_markers(text: &str) -> Vec<String>
{
    let mut in_map = false;
    let mut markers = Vec::new();
    for doc in text.lines().map_while(|line| line.trim_start().strip_prefix("//!")) {
        let trimmed = doc.trim();
        if let Some(heading) = trimmed.strip_prefix('#') {
            if heading.trim_start_matches('#').trim() == "Map of this file" {
                in_map = true;
                continue;
            }
            if in_map {
                break;
            }
        } else if in_map {
            extract_map_markers(doc, &mut markers);
        }
    }
    markers
}

/// Section marker lines (`// ---- <section> ----`) in `text`, in source order.
fn file_section_markers(text: &str) -> Vec<String>
{
    text.lines()
        .filter_map(parse_section_marker_line)
        .map(str::to_owned)
        .collect()
}

/// Every mismatch between a `Map of this file` section list and the `// ---- <section> ----`
/// marker lines in that file.
fn file_map_marker_mismatches(files: &[(PathBuf, String)]) -> Vec<String>
{
    let mut errors = Vec::new();
    for (path, text) in files {
        if !has_file_map(text) {
            continue;
        }
        let map_markers = map_section_markers(text);
        let file_markers = file_section_markers(text);
        if map_markers.is_empty() {
            errors.push(format!(
                "{}: Map of this file lists no section markers (`---- <section> ----`)",
                path.display()
            ));
            continue;
        }
        let mut had_set_mismatch = false;
        for marker in &map_markers {
            if !file_markers.contains(marker) {
                errors.push(format!(
                    "{}: map names section `---- {marker} ----` with no matching `// ---- {marker} ----` line",
                    path.display()
                ));
                had_set_mismatch = true;
            }
        }
        for marker in &file_markers {
            if !map_markers.contains(marker) {
                errors.push(format!(
                    "{}: file has `// ---- {marker} ----` not listed in Map of this file",
                    path.display()
                ));
                had_set_mismatch = true;
            }
        }
        if !had_set_mismatch && map_markers != file_markers {
            errors.push(format!(
                "{}: Map of this file section order ({map_markers:?}) does not match file order ({file_markers:?})",
                path.display()
            ));
        }
    }
    errors
}

/// Every file in `files` (paths relative to `root`, with their text) that is over
/// [`FILE_LINE_BUDGET`] lines, has no map, and is not in `exempt`, as `path: N lines`.
fn files_missing_a_map(files: &[(PathBuf, String)], exempt: &[(&str, &str)]) -> Vec<String>
{
    files
        .iter()
        .filter_map(|(path, text)| {
            let lines = text.lines().count();
            let exempted = exempt.iter().any(|&(name, _)| path == Path::new(name));
            (lines > FILE_LINE_BUDGET && !exempted && !has_file_map(text))
                .then(|| format!("{}: {lines} lines", path.display()))
        })
        .collect()
}

/// The implementation files of every workspace member: Rust files under each crate's
/// `src/`, without unit-test modules ([`is_test_module`]). Integration tests (`tests/`),
/// fixtures, examples, benches and build scripts are outside `src/` and are not covered:
/// they are test inputs or one-off programs, not engine code a reader navigates.
/// Crates outside the workspace are not walked.
fn implementation_files(root: &Path, metadata: &Value) -> Vec<(PathBuf, String)>
{
    let mut out = Vec::new();
    for package in packages(metadata) {
        let src = manifest_path(package).parent().expect("manifest directory").join("src");
        if !src.is_dir() {
            continue;
        }
        let mut paths = Vec::new();
        rust_files(&src, &mut paths);
        paths.sort_unstable();
        for path in paths {
            let relative = path.strip_prefix(&src).expect("path under src");
            if is_test_module(relative) {
                continue;
            }
            let text = read_text(&path);
            out.push((path.strip_prefix(root).unwrap_or(&path).to_path_buf(), text));
        }
    }
    out
}

#[test]
fn large_files_have_a_map()
{
    let files = implementation_files(workspace_root(), workspace_metadata());
    assert!(!files.is_empty(), "no implementation files found");
    for &(name, reason) in MAP_EXEMPT {
        assert!(!reason.is_empty(), "{name}: an exemption needs a reason");
        assert!(
            files.iter().any(|(path, _)| path == Path::new(name)),
            "{name}: exempt file no longer exists"
        );
    }
    let offending = files_missing_a_map(&files, MAP_EXEMPT);
    assert!(
        offending.is_empty(),
        "\nThese files exceed {FILE_LINE_BUDGET} lines and their `//!` module docs have no `Map of this file` heading. Add \
         one that names the items in source order, or split the file:\n{}",
        offending.join("\n")
    );
}

#[test]
fn file_map_check_flags_only_large_files_without_a_map()
{
    let long_body = "fn f() {}\n".repeat(FILE_LINE_BUDGET);
    let mapped = format!("//! Docs.\n//!\n//! # Map of this file\n//!\n//! - `f`.\n\n{long_body}");
    let deep_heading = format!("//! Docs.\n//! ### Map of this file\n{long_body}");
    let unmapped = format!("//! Docs.\n\n{long_body}");
    let map_after_docs = format!("//! Docs.\n\n// ## Map of this file\n//! ## Map of this file\n{long_body}");
    let prose_mention = format!("//! See the Map of this file below.\n{long_body}");
    let files = vec![
        (PathBuf::from("a/mapped.rs"), mapped),
        (PathBuf::from("a/deep.rs"), deep_heading),
        (PathBuf::from("a/unmapped.rs"), unmapped.clone()),
        (PathBuf::from("a/late.rs"), map_after_docs),
        (PathBuf::from("a/prose.rs"), prose_mention),
        (PathBuf::from("a/exempt.rs"), unmapped),
        (PathBuf::from("a/small.rs"), "//! Small.\nfn f() {}\n".to_owned()),
    ];
    let report = files_missing_a_map(&files, &[("a/exempt.rs", "reason")]);
    let budget_plus = FILE_LINE_BUDGET + 2;
    let late_lines = FILE_LINE_BUDGET + 4;
    assert_eq!(
        report,
        vec![
            format!("a/unmapped.rs: {budget_plus} lines"),
            format!("a/late.rs: {late_lines} lines"),
            format!("a/prose.rs: {} lines", FILE_LINE_BUDGET + 1),
        ]
    );
    assert!(is_test_module(Path::new("session/tests.rs")));
    assert!(is_test_module(Path::new("session/tests/stepping.rs")));
    assert!(is_test_module(Path::new("tui/test_util.rs")));
    assert!(!is_test_module(Path::new("session/stepping.rs")));
}

#[test]
fn file_map_markers_match_their_files()
{
    let files = implementation_files(workspace_root(), workspace_metadata());
    assert!(!files.is_empty(), "no implementation files found");
    let mismatches = file_map_marker_mismatches(&files);
    assert!(
        mismatches.is_empty(),
        "\nFile map section markers do not match their files:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn file_map_marker_check_flags_drift()
{
    let matching = "\
//! Docs.
//!
//! ## Map of this file
//!
//! - `---- Alpha ----`: `a`.
//! - `---- Beta ----`: `b`.

// ---- Alpha ----
fn a() {}

// ---- Beta ----
fn b() {}
";
    let missing_marker = "\
//! Docs.
//!
//! ## Map of this file
//!
//! - `---- Alpha ----`: `a`.
//! - `---- Missing ----`: `b`.

// ---- Alpha ----
fn a() {}
";
    let unlisted_marker = "\
//! Docs.
//!
//! ## Map of this file
//!
//! - `---- Alpha ----`: `a`.

// ---- Alpha ----
fn a() {}

// ---- Extra ----
fn b() {}
";
    let wrong_order = "\
//! Docs.
//!
//! ## Map of this file
//!
//! - `---- Beta ----`: `b`.
//! - `---- Alpha ----`: `a`.

// ---- Alpha ----
fn a() {}

// ---- Beta ----
fn b() {}
";
    let no_markers_in_map = "\
//! Docs.
//!
//! ## Map of this file
//!
//! - `a`.

fn a() {}
";
    let no_map = "//! Docs.\nfn f() {}\n";

    let files = vec![
        (PathBuf::from("a/matching.rs"), matching.to_owned()),
        (PathBuf::from("a/missing_marker.rs"), missing_marker.to_owned()),
        (PathBuf::from("a/unlisted_marker.rs"), unlisted_marker.to_owned()),
        (PathBuf::from("a/wrong_order.rs"), wrong_order.to_owned()),
        (PathBuf::from("a/no_markers_in_map.rs"), no_markers_in_map.to_owned()),
        (PathBuf::from("a/no_map.rs"), no_map.to_owned()),
    ];
    let report = file_map_marker_mismatches(&files);
    assert_eq!(
        report,
        vec![
            "a/missing_marker.rs: map names section `---- Missing ----` with no matching `// ---- Missing ----` line"
                .to_owned(),
            "a/unlisted_marker.rs: file has `// ---- Extra ----` not listed in Map of this file".to_owned(),
            "a/wrong_order.rs: Map of this file section order ([\"Beta\", \"Alpha\"]) does not match file order \
             ([\"Alpha\", \"Beta\"])"
                .to_owned(),
            "a/no_markers_in_map.rs: Map of this file lists no section markers (`---- <section> ----`)".to_owned(),
        ]
    );
}

#[test]
fn ferros_macos_test_util_is_not_enabled_by_production_crates()
{
    let metadata = workspace_metadata();

    let macos = packages(metadata)
        .iter()
        .find(|pkg| package_name(pkg) == "ferros-macos")
        .expect("ferros-macos package in workspace metadata");
    let features = macos["features"].as_object().expect("ferros-macos features");
    assert!(
        features.contains_key("test-util"),
        "ferros-macos must define a `test-util` feature"
    );
    if let Some(default) = features.get("default").and_then(Value::as_array) {
        assert!(
            !default.iter().any(|item| item.as_str() == Some("test-util")),
            "ferros-macos default features must not enable `test-util`"
        );
    }

    for pkg in packages(metadata) {
        let owner = package_name(pkg);
        if owner == "ferros-tests" {
            continue;
        }
        for dep in dependencies(pkg) {
            if dep["name"].as_str() != Some("ferros-macos") {
                continue;
            }
            if dep["kind"].as_str() == Some("dev") {
                continue;
            }
            let enabled = dep["features"]
                .as_array()
                .is_some_and(|list| list.iter().any(|feat| feat.as_str() == Some("test-util")));
            assert!(
                !enabled,
                "{owner} must not enable `ferros-macos/test-util` in a normal dependency"
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn ferros_macos_test_hooks_are_unreachable_without_test_util()
{
    const GATED_HOOKS: &[&str] = &[
        "ReplyFaultInjector",
        "DetachReplay",
        "DEFAULT_STOP_PUBLICATION_DEADLINE",
        "reply_fault_injector",
        "memory_write_fault_injector",
        "memory_store_fault_injector",
        "interrupt_fault_injector",
        "hold_suspend_fault_injector",
        "register_read_fault_injector",
        "launch_task_fault_injector",
        "fail_next_exception_reply",
        "fail_next_task_for_pid",
        "miss_next_tracer",
        "override_next_target_cpu_type",
        "fail_next_arm64_neon_write",
        "BirthEntryWrite",
        "emulate_birth_entry_with_fault",
        "emulate_birth_entry_with_faults",
        "write_with_short_snapshot",
        "install_sigcont_observer",
        "sigcont_observed",
        "enter_own_process_group",
        "install_sigtstp_observer",
        "sigtstp_observed",
        "install_sigusr1_observer",
        "sigusr1_observed",
        "register_signal_worker",
        "signal_workers_handled",
        "install_sigusr1_handler",
        "run_with_sigusr1_on_alternate_stack",
        "raise_sigusr1",
        "send_sigusr1",
        "thread_count",
        "send_sigusr1_to_thread",
        "read_step_fixture_byte",
        "single_step_enabled",
        "thread_suspend_count",
        "thread_is_waiting",
        "ThreadBasicState",
        "ProcessSuspendCounts",
        "process_suspend_counts",
        "ThreadSuspendState",
        "thread_suspend_states",
        "current_thread_unique_id",
        "thread_unique_id",
    ];
    const RUSTDOC_ARGS: &[&str] = &[
        "rustdoc",
        "--quiet",
        "-p",
        "ferros-macos",
        "--lib",
        "--",
        "-Z",
        "unstable-options",
        "--output-format",
        "json",
        "--document-hidden-items",
    ];

    let root = workspace_root();
    let target_dir = PathBuf::from(workspace_metadata()["target_directory"].as_str().expect("target_directory"));
    // Dedicated target dir: RUSTC_BOOTSTRAP would otherwise dirty the shared build graph.
    let rustdoc_json_dir = target_dir.join("rustdoc-json");

    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into()))
        .env("RUSTC_BOOTSTRAP", "1")
        .arg("rustdoc")
        .arg("--target-dir")
        .arg(&rustdoc_json_dir)
        .args(&RUSTDOC_ARGS[1..])
        .current_dir(root)
        .output()
        .expect("run cargo rustdoc for ferros-macos");
    assert!(
        output.status.success(),
        "cargo rustdoc -p ferros-macos failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let json_path = rustdoc_json_dir.join("doc/ferros_macos.json");
    let raw = fs::read_to_string(&json_path).unwrap_or_else(|err| panic!("read {}: {err}", json_path.display()));
    let doc: Value = serde_json::from_str(&raw).expect("parse ferros_macos rustdoc json");
    let index = doc["index"].as_object().expect("rustdoc index");

    let mut exposed: BTreeSet<String> = BTreeSet::new();
    for item in index.values() {
        let Some(name) = item["name"].as_str() else {
            continue;
        };
        if GATED_HOOKS.contains(&name) || name.ends_with("_fault_injector") || name.starts_with("fail_next_") {
            exposed.insert(name.to_owned());
        }
    }

    assert!(
        exposed.is_empty(),
        "ferros-macos exposed test hooks without the `test-util` feature: {exposed:?}"
    );
}
