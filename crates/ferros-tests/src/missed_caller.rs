//! Programs in which the frame-pointer chain leaves a function out, so the next frame it finds is
//! not the one that made the call (issue #1401).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// A `dynamic_cast` of a pointer to no object. The system's `__dynamic_cast` calls on without
/// pointing `x29` to its frame, so the chain goes from it to the caller of `radius`.
const CAST: &str = r"struct Shape { virtual ~Shape() {} };
struct Circle : Shape { int r = 3; };

__attribute__((noinline)) int radius(Shape *shape)
{
    Circle *circle = dynamic_cast<Circle *>(shape); // BREAK: call
    return circle ? circle->r : 0;
}

__attribute__((noinline)) int area(Shape *shape)
{
    int r = radius(shape);
    return r * r;
}

int main() { return area((Shape *)0x1000); }
";

/// A library whose static functions have one entry in the unwind table and, once stripped, no
/// names. `lookup` crashes before it builds a frame. The function before it ends in a call that
/// does not return, so following its code runs on into `lookup` with a frame.
const LIBRARY: &str = r"extern void exit(int) __attribute__((noreturn));

__attribute__((noinline, noreturn)) void library_die(int code) { exit(code); }

static long check(long *p, long n)
{
    long b = p ? n * 3 : n;
    if (b < 7777) return b;
    library_die((int)b);
}

static long lookup(long *p, long n)
{
    if (!n) return 0;
    long s = p[0];
    if (s < 7777) return s;
    library_die((int)s);
}

long library_last(long n) { return n * 3; }

struct ops { long (*check)(long *, long); long (*lookup)(long *, long); };
const struct ops library_ops = { check, lookup };
";

/// The program that uses [`LIBRARY`].
const LIBRARY_USER: &str = r"struct ops { long (*check)(long *, long); long (*lookup)(long *, long); };
extern const struct ops library_ops;
volatile long sink;

__attribute__((noinline)) long user_call(long *p, long n)
{
    long r = library_ops.lookup(p, n); // BREAK: call
    sink++;
    return r + 1;
}

__attribute__((noinline)) long outer(long *p, long n)
{
    long r = user_call(p, n);
    return r * 2;
}

int main(void) { return (int)outer((long *)0x1000, 5); }
";

/// A panic in a crate without debug information, called by assembly that saves only `x30`, so
/// the chain leaves out `caller`, which called the assembly.
const PANIC: &str = r#"extern crate boom;

std::arch::global_asm!(
    ".globl _trampoline",
    ".p2align 2",
    "_trampoline:",
    "str x30, [sp, #-16]!",
    "bl _boom",
    "ldr x30, [sp], #16",
    "ret"
);

extern "C" {
    fn trampoline();
}

#[inline(never)]
fn caller()
{
    unsafe { trampoline() }; // BREAK: call
    println!("after");
}

fn main()
{
    caller();
    println!("done");
}
"#;

/// The crate that panics.
const BOOM: &str = r#"#[no_mangle]
pub extern "C-unwind" fn boom()
{
    panic!("boom {}", std::hint::black_box(3));
}
"#;

/// Calls a function of a library with a bad pointer and the address after `never_called`, which
/// the function puts into `x30`. The arguments are the function and the library.
const LINK_REGISTER: &str = r#"#include <dlfcn.h>
#include <string.h>
#include <unistd.h>

__attribute__((noinline)) void never_called(void) { __asm__ volatile("nop"); }
__attribute__((noinline)) void after_never_called(void) { __asm__ volatile("nop"); }

__attribute__((noinline)) void caller(void (*function)(long *, void *))
{
    function((long *)0x1000, (void *)after_never_called); // BREAK: call
    __asm__ volatile("nop");
}

int main(int argc, char **argv)
{
    void *library = dlopen(argv[2], RTLD_NOW);
    void *function = dlsym(library, argv[1]);
    if (strcmp(argv[1], "outer_part") == 0) {
        // Without the file, only the mapped symbols and function starts describe the library.
        unlink(argv[2]);
    }
    caller((void (*)(long *, void *))function);
    return 0;
}
"#;

/// A library for [`LINK_REGISTER`]. The function is `naked`, so the unwind entry says that it
/// is a leaf that never changes `x30`.
const SCRATCH: &str = r#"__attribute__((naked, noinline)) void scratch(long *bad, void *other)
{
    __asm__("cbz x0, 1f\n mov x19, x30\n mov x30, x1\n ldr x0, [x0]\n mov x30, x19\n 1: ret");
}
"#;

/// A library for [`LINK_REGISTER`]. `outer_part` jumps into `inner_part` with its frame, and that
/// is a function of its own in the list of function starts.
const PARTS: &str = r".globl _outer_part
.p2align 2
_outer_part:
    str x30, [sp, #-16]!
    mov x30, x1
    b _inner_part
.globl _inner_part
_inner_part:
    ldr x0, [x0]
    ldr x30, [sp], #16
    ret
.subsections_via_symbols
";

/// One of the programs, built in a scratch directory removed when the test ends.
#[derive(Debug)]
pub struct MissedCaller
{
    source: &'static str,
    /// The built program.
    pub fixture: Fixture,
}

impl MissedCaller
{
    /// The program with the bad `dynamic_cast`.
    ///
    /// # Panics
    /// Panics if a file cannot be written or the compiler fails.
    #[must_use]
    pub fn dynamic_cast(t: &TestContext) -> Self
    {
        let directory = directory(t);
        write(&directory.join("main.cpp"), CAST);
        run(&directory, "c++ -g -O0 main.cpp -o app");
        Self::built(&directory, CAST)
    }

    /// The program that crashes in a static function of a stripped library built at
    /// `opt_level`.
    ///
    /// # Panics
    /// Panics if a file cannot be written, or the compiler or `strip` fails.
    #[must_use]
    pub fn stripped_library(t: &TestContext, opt_level: &str) -> Self
    {
        let directory = directory(t);
        write(&directory.join("library.c"), LIBRARY);
        write(&directory.join("main.c"), LIBRARY_USER);
        let install_name = directory.join("liblibrary.dylib");
        let install_name = install_name.to_str().expect("UTF-8 path");
        run(
            &directory,
            &format!("cc -O{opt_level} -dynamiclib library.c -o liblibrary.dylib -install_name {install_name}"),
        );
        run(&directory, "strip -x liblibrary.dylib");
        // `strip` can leave a signature that arm64 macOS does not accept.
        run(&directory, "codesign --force --sign - liblibrary.dylib");
        run(&directory, "cc -g -O0 main.c liblibrary.dylib -o app");
        Self::built(&directory, LIBRARY_USER)
    }

    /// The program that panics below assembly without a frame record.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn panic(t: &TestContext) -> Self
    {
        let directory = directory(t);
        write(&directory.join("boom.rs"), BOOM);
        write(&directory.join("main.rs"), PANIC);
        rustc(&directory, "boom", "boom.rs", "rlib", &["-Cdebuginfo=0"]);
        rustc(&directory, "app", "main.rs", "bin", &["-L."]);
        Self::built(&directory, PANIC)
    }

    /// The program that calls a library function that changes `x30`, and the paths of the
    /// libraries with `scratch` and with `outer_part`. Its arguments are a function and its
    /// library; it deletes the second library once it is loaded.
    ///
    /// # Panics
    /// Panics if a file cannot be written or the compiler fails.
    #[must_use]
    pub fn link_register(t: &TestContext) -> (Self, String, String)
    {
        let directory = directory(t);
        write(&directory.join("main.c"), LINK_REGISTER);
        write(&directory.join("scratch.c"), SCRATCH);
        write(&directory.join("parts.s"), PARTS);
        run(&directory, "cc -g -O0 main.c -o app");
        run(&directory, "cc -O2 -dynamiclib scratch.c -o libscratch.dylib");
        run(&directory, "cc -dynamiclib parts.s -o libparts.dylib");
        let path = |library: &str| directory.join(library).to_str().expect("UTF-8 path").to_owned();
        (
            Self::built(&directory, LINK_REGISTER),
            path("libscratch.dylib"),
            path("libparts.dylib"),
        )
    }

    fn built(directory: &Path, source: &'static str) -> Self
    {
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            source,
            fixture: Fixture::from_built("missed_caller", Box::leak(app.into_boxed_str())),
        }
    }

    /// The line of the call that the chain leaves out.
    ///
    /// # Panics
    /// Panics if the program does not mark it.
    #[must_use]
    pub fn call_line(&self) -> u32
    {
        find_marker(self.source, "call").expect("the marker `call`")
    }
}

fn directory(t: &TestContext) -> PathBuf
{
    let directory = scratch::create_dir("ferros-missed-caller");
    t.remove_on_cleanup(directory.clone());
    directory.canonicalize().expect("resolve the scratch directory")
}

/// Run `command`, whose words have no spaces, in `directory`.
fn run(directory: &Path, command: &str)
{
    let mut words = command.split(' ');
    let output = Command::new(words.next().expect("a program"))
        .current_dir(directory)
        .args(words)
        .output()
        .unwrap_or_else(|error| panic!("{command}: {error}"));
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{command}: {errors}");
}
