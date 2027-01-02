//! The library of [`QuestionMarks`](super::QuestionMarks), and a program in C that loads it.

/// The library that the program loads.
pub(super) const LIBRARY: &str = r#"#[inline(never)]
fn refuse(n: u32) -> Result<u32, String>
{
    if n > 0 { Err(format!("library refuses {n}")) } else { Ok(0) }
}

#[inline(never)]
fn relay(n: u32) -> Result<u32, String>
{
    let value = refuse(n)?; // BREAK: relay
    Ok(value + 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn plugin_entry(n: u32) -> u32
{
    relay(n).unwrap_or(77)
}
"#;

/// A program in C that loads the library named first, if any, and calls it.
pub(super) const C_HOST: &str = r#"#include <dlfcn.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv)
{
    if (argc > 1 && strstr(argv[1], ".dylib")) {
        void *library = dlopen(argv[1], RTLD_NOW);
        unsigned (*entry)(unsigned) = (unsigned (*)(unsigned))dlsym(library, "plugin_entry");
        printf("%u\n", entry(6));
    }
    return 0;
}
"#;
