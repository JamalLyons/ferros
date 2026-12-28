//! The full name of a function that debug info names without its path.
//!
//! A build with line tables only (`debug = "line-tables-only"`) records `work` for
//! `my_crate::inner::work`: no linkage name, and no enclosing namespace. The linker's
//! symbols at the function's entry have the whole path
//! ([`LinkerNames`](crate::objfile::LinkerNames)). [`complete`] picks the one that names
//! the function, and only when it is certain: a short true name is better than a long wrong
//! one.
//!
//! - A symbol counts when it demangles as a Rust path of several segments whose last one is
//!   the name in the debug info. The symbol of a C or `#[no_mangle]` function has no path,
//!   so the name in the debug info stays.
//! - Functions with the same code can share one address (merged by the compiler, folded by
//!   the linker), and then every one of them has a symbol there. When several fit, only what
//!   they agree on is used: the path without the generic arguments, or nothing.
//!
//! The function index names every function this way, and a frame only the ones on its stack,
//! without the index. Both follow the same rules, so every place that shows or matches a
//! function's name has the same one:
//!
//! - Only a function without a linkage name, in a unit that [`lacks_paths`], is looked up. A
//!   build with full debug info has none, not even the `#[no_mangle]` functions that have no
//!   linkage name there either, and never reads the symbols.
//! - The symbols at the entry of a function's own code name it.
//! - An inlined call has the name of the functions with code that refer to the same entry of
//!   the debug info as it does, in the unit of that entry, when they agree on one.

use gimli::{AttributeValue, Unit, constants};
use rustc_demangle::try_demangle;

use super::OwnedReader;
use super::demangle::make_symbol_name;
use super::functions::{normalize, split_top, strip_generics};
use crate::types::{SymbolName, SymbolSource};

/// What the linker's symbols say about one function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FullName
{
    /// The function's name with its path.
    Known(SymbolName),
    /// The function is one of these normalized paths, sorted: functions of the same name
    /// that were merged into one, which no longer says whose code it was.
    OneOf(Vec<Vec<String>>),
}

/// Whether `unit` was compiled from Rust and says of no function what encloses it, as with line
/// tables only. rustc puts every function of a unit with more in the namespace of its module,
/// so such a unit has a namespace. `false` for a unit that cannot be read.
pub(super) fn lacks_paths(unit: &Unit<OwnedReader>) -> bool
{
    let has_namespace = || {
        let mut entries = unit.entries_raw(None)?;
        while !entries.is_empty() {
            if let Some(abbreviation) = entries.read_abbreviation()? {
                if abbreviation.tag() == constants::DW_TAG_namespace {
                    return Ok(true);
                }
                entries.skip_attributes(abbreviation.attributes())?;
            }
        }
        Ok::<_, gimli::Error>(false)
    };
    let is_rust = || {
        let mut entries = unit.entries();
        let (_, root) = entries.next_dfs().ok()??;
        let language = root.attr_value(constants::DW_AT_language).ok()??;
        Some(language == AttributeValue::Language(constants::DW_LANG_Rust))
    };
    is_rust() == Some(true) && has_namespace() == Ok(false)
}

/// The full name of the function that debug info calls `short`, from the `symbols` at its
/// entry. `None` when none of them names it.
pub(super) fn complete(short: &str, symbols: &[String]) -> Option<FullName>
{
    let wanted = strip_generics(short)?;
    // (demangled name, normalized path of what encloses the function, normalized path, symbol)
    let mut found: Vec<(String, Vec<String>, Vec<String>, &String)> = symbols
        .iter()
        .filter_map(|symbol| {
            let name = format!("{:#}", try_demangle(symbol).ok()?);
            let path = normalize(&name)?;
            let scope = enclosing(&name, &wanted, symbol)?;
            Some((name, scope, path, symbol))
        })
        .collect();
    found.sort_unstable();
    found.dedup_by(|a, b| a.0 == b.0);
    let (_, scope, path, symbol) = found.first()?;
    if found.len() == 1 {
        return Some(FullName::Known(make_symbol_name((*symbol).clone(), SymbolSource::DebugInfo)));
    }
    if found
        .iter()
        .all(|(_, other_scope, other, _)| other == path && other_scope == scope)
    {
        // The generic arguments in `short` are the function's own.
        let name = format!("{}::{short}", scope.join("::"));
        return Some(FullName::Known(make_symbol_name(name, SymbolSource::DebugInfo)));
    }
    let mut paths: Vec<_> = found.into_iter().map(|(_, _, path, _)| path).collect();
    paths.sort_unstable();
    paths.dedup();
    Some(FullName::OneOf(paths))
}

/// The normalized path in front of the last segment of the demangled `name` of `symbol`, when
/// that segment is `wanted`.
fn enclosing(name: &str, wanted: &str, symbol: &str) -> Option<Vec<String>>
{
    let mut segments = split_top(name)?;
    // Generic arguments (`work::<u8>`), and the marker of a compiler-made shim, whose debug
    // info has the name of the function it is for.
    segments.pop_if(|last| last.starts_with("{shim:"));
    segments.pop_if(|last| last.starts_with('<'));
    let last = strip_generics(segments.pop()?)?;
    let last = last.strip_suffix("{{vtable.shim}}").unwrap_or(&last);
    if segments.is_empty() || !(same_function(last, wanted) || is_constructor(symbol, wanted)) {
        return None;
    }
    normalize(&segments.join("::"))
}

/// Whether a symbol's last segment and the name in debug info are the same function. A
/// closure or coroutine is `{closure#1}` in a v0 symbol and `{{closure}}` in a legacy one,
/// while debug info also says which kind it is (`{async_fn#0}`, `{async_block#0}`).
fn same_function(symbol: &str, debug_info: &str) -> bool
{
    let number = |name: &str| {
        let (_, number) = name.strip_prefix('{')?.strip_suffix('}')?.split_once('#')?;
        Some(number.to_owned())
    };
    symbol == debug_info
        || number(debug_info).is_some_and(|wanted| {
            symbol == "{{closure}}"
                || (symbol.starts_with("{closure#") && number(symbol).is_some_and(|found| found == wanted))
        })
}

/// Whether `symbol` and the name in debug info are both the function that makes a tuple
/// struct or enum variant: `{constructor#0}` in debug info, named after the variant in a v0
/// symbol, which marks it with the namespace `c`.
fn is_constructor(symbol: &str, debug_info: &str) -> bool
{
    debug_info.starts_with("{constructor#") && (symbol.starts_with("_RNc") || symbol.starts_with("_RINc"))
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn known(short: &str, symbols: &[&str]) -> Option<String>
    {
        let symbols: Vec<_> = symbols.iter().map(|&symbol| symbol.to_owned()).collect();
        match complete(short, &symbols)? {
            FullName::Known(name) => Some(name.display_name().to_owned()),
            FullName::OneOf(paths) => panic!("{short}: one of {paths:?}"),
        }
    }

    #[test]
    fn the_symbol_with_the_same_last_segment_names_the_function()
    {
        for (short, symbol, full) in [
            ("work", "_RNvNtCs8taJvbrgsMz_2lt5inner4work", "lt::inner::work"),
            ("work", "_ZN2lt5inner4work17h4bb8adb59f611c14E", "lt::inner::work"),
            (
                "generic<u8>",
                "_RINvNtCs8taJvbrgsMz_2lt5inner7generichEB4_",
                "lt::inner::generic::<u8>",
            ),
            (
                "bump",
                "_RNvMNtCs8taJvbrgsMz_2lt5innerNtB2_7Counter4bump",
                "<lt::inner::Counter>::bump",
            ),
            (
                "fmt",
                "_ZN57_$LT$lt..inner..Counter$u20$as$u20$core..fmt..Display$GT$3fmt17hcafb8f6e49d97234E",
                "<lt::inner::Counter as core::fmt::Display>::fmt",
            ),
            ("{closure#0}", "_RNCNvCs8taJvbrgsMz_2lt4main0B3_", "lt::main::{closure#0}"),
            // Debug info says which kind of closure it is.
            ("{async_block#0}", "_RNCNvCs8taJvbrgsMz_2lt4main0B3_", "lt::main::{closure#0}"),
            (
                "{closure#3}",
                "_ZN2lt4main28_$u7b$$u7b$closure$u7d$$u7d$17he90c3cb0523dd9b5E",
                "lt::main::{{closure}}",
            ),
            (
                "{constructor#0}",
                "_RNcNtNtNtCsfa4hys6Xjg6_10serde_json5value5Value6Number0B7_",
                "serde_json::value::Value::Number",
            ),
        ] {
            assert_eq!(known(short, &[symbol]).as_deref(), Some(full), "{short} {symbol}");
        }
        let shim = "_ZN4core3ops8function6FnOnce40call_once$u7b$$u7b$vtable.shim$u7d$$u7d$17h34b72d3d280129baE";
        assert_eq!(
            known("call_once<fn(), ()>", &[shim]).as_deref(),
            Some("core::ops::function::FnOnce::call_once{{vtable.shim}}")
        );
    }

    #[test]
    fn another_functions_symbol_does_not_name_it()
    {
        for (short, symbols) in [
            ("work", &[][..]),
            ("work", &["work"]),
            ("plain_c", &["plain_c"]),
            // Folded with a function of another name, whose symbol is the only one left.
            ("work", &["_RNvNtCs8taJvbrgsMz_2lt5inner5other"]),
            ("work", &["_RNvNtCs8taJvbrgsMz_2lt4work5other"]),
            // C++, which only its own demangler reads.
            ("work", &["_ZN5inner4workEi"]),
            ("{closure#1}", &["_RNCNvCs8taJvbrgsMz_2lt4main0B3_"]),
            ("{constructor#0}", &["_RNvNtCs8taJvbrgsMz_2lt5inner4work"]),
        ] {
            assert_eq!(known(short, symbols), None, "{short} {symbols:?}");
        }
        // The one that fits, of several at the address.
        assert_eq!(
            known(
                "work",
                &["_RNvNtCs8taJvbrgsMz_2lt5inner5other", "_RNvNtCs8taJvbrgsMz_2lt5inner4work"]
            )
            .as_deref(),
            Some("lt::inner::work")
        );
    }

    #[test]
    fn merged_functions_keep_what_their_names_agree_on()
    {
        // Two instances of one function: the debug info has the type arguments of its own.
        let instances = [
            "_RINvNtCs8taJvbrgsMz_2lt5inner7generichEB4_",
            "_RINvNtCs8taJvbrgsMz_2lt5inner7genericaEB4_",
        ];
        assert_eq!(known("generic<i8>", &instances).as_deref(), Some("lt::inner::generic<i8>"));

        let twins = ["_RNvNtCseFruLpx1uB7_3dep1b4work", "_RNvNtCseFruLpx1uB7_3dep1a4work"].map(str::to_owned);
        let path = |module: &str| ["dep", module, "work"].map(str::to_owned).to_vec();
        assert_eq!(complete("work", &twins), Some(FullName::OneOf(vec![path("a"), path("b")])));
    }
}
