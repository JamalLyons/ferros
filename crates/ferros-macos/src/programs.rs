//! What a program file on disk holds, read without starting the program.

use std::path::Path;
use std::{fs, io};

use object::{Object as _, ObjectSymbol as _};

use crate::macho::debuginfo::universal_slices;

/// Whether the symbol table of the program at `path` has a name that `wanted` accepts. Names
/// are as the linker wrote them: mangled, with the leading underscore. Of a universal file, a
/// match in any architecture counts.
///
/// A symbol of a library the program links counts too. A stripped program has few names or
/// none.
///
/// # Errors
///
/// The file cannot be read, or [`io::ErrorKind::InvalidData`] when it is not a program.
pub fn has_symbol(path: &Path, wanted: impl Fn(&str) -> bool) -> io::Result<bool>
{
    let bad = |error: object::Error| io::Error::new(io::ErrorKind::InvalidData, error.to_string());
    let bytes = fs::read(path)?;
    let slices = match universal_slices(&bytes) {
        Some(slices) => slices
            .map_err(bad)?
            .into_iter()
            .map(|slice| slice.data.map_err(bad))
            .collect::<io::Result<Vec<_>>>()?,
        None => vec![bytes.as_slice()],
    };
    for slice in slices {
        let file = object::File::parse(slice).map_err(bad)?;
        if file.symbols().any(|symbol| symbol.name().is_ok_and(&wanted)) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn this_test_program_has_the_symbols_it_is_linked_from()
    {
        let program = std::env::current_exe().expect("this program");
        assert!(has_symbol(&program, |name| name.contains("has_the_symbols_it_is_linked_from")).expect("symbols"));
        assert!(!has_symbol(&program, |name| name == "no such symbol").expect("symbols"));
    }

    #[test]
    fn a_file_that_is_no_program_is_an_error()
    {
        let manifest = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let error = has_symbol(manifest, |_| true).expect_err("text has no symbols");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
