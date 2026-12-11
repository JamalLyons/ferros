//! A program that loads a Rust shared library at runtime with `dlopen` (issue #599).
//!
//! Unlike `shared_lib`, this binary does not link `libdlopen_lib.dylib`: the library is
//! absent at launch and mapped only when `dlopen` runs inside `main`.
//!
//! Markers:
//! - `before_dlopen` (before calling `dlopen`)
//! - `after_dlopen` (after `dlopen` returns, before calling into the library)
//! - `symbol_name` (the first line with code after a blank line inside `main`)
//! - `call_loaded_entry` (calling the resolved `dlopen_lib_entry` function pointer)

use std::ffi::{CString, c_char, c_int, c_void};
use std::hint::black_box;

const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

fn main()
{
    let path = CString::new(env!("FERROS_DLOPEN_LIB_PATH")).expect("library path");
    let input = black_box(5_u64); // BREAK: before_dlopen
    // SAFETY: `path` is a valid NUL-terminated path to the built cdylib.
    let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
    assert!(!handle.is_null(), "dlopen failed for {}", env!("FERROS_DLOPEN_LIB_PATH"));

    let symbol = CString::new("dlopen_lib_entry").expect("symbol name"); // BREAK: symbol_name
    // SAFETY: `handle` is a valid dlopen handle and `symbol` is NUL-terminated.
    let raw = unsafe { dlsym(handle, symbol.as_ptr()) }; // BREAK: after_dlopen
    assert!(!raw.is_null(), "dlsym(dlopen_lib_entry) failed");

    // SAFETY: `dlopen_lib_entry` has signature `extern "C" fn(u64) -> u64`.
    let entry: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(raw) };
    let result = entry(input); // BREAK: call_loaded_entry
    println!("dlopen_lib: {result}");

    // SAFETY: `handle` was opened by `dlopen` above and is no longer used afterwards.
    let closed = unsafe { dlclose(handle) };
    assert_eq!(closed, 0, "dlclose failed");
}
