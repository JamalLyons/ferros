//! A program that awaits a future whose coroutine a `dlopen`ed library defines (issue
//! #1099).
//!
//! `async_dylib_future` in `lib.rs` returns a `Pin<Box<dyn Future>>` holding that
//! library's `loaded_leaf` coroutine. `awaits_loaded` awaits it; one poll with a no-op
//! waker leaves both suspended at the `inspect` marker, so the logical async call chain of
//! `outer` crosses from this program's types into the library's.
//!
//! Markers:
//! - `outer_await` (the `.await` of the library's future in `awaits_loaded`)
//! - `inspect` (both coroutines suspended; `outer` holds the chain)

use std::ffi::{CString, c_char, c_int, c_void};
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

type MakeFuture = fn(u32) -> Pin<Box<dyn Future<Output = u32>>>;

#[inline(never)]
async fn awaits_loaded(inner: Pin<Box<dyn Future<Output = u32>>>) -> u32
{
    inner.await + 1 // BREAK: outer_await
}

fn main()
{
    let path = CString::new(env!("FERROS_DLOPEN_LIB_PATH")).expect("library path");
    // SAFETY: `path` is a valid NUL-terminated path to the built cdylib.
    let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
    assert!(!handle.is_null(), "dlopen failed for {}", env!("FERROS_DLOPEN_LIB_PATH"));
    let symbol = CString::new("async_dylib_future").expect("symbol name");
    // SAFETY: `handle` is a valid dlopen handle and `symbol` is NUL-terminated.
    let raw = unsafe { dlsym(handle, symbol.as_ptr()) };
    assert!(!raw.is_null(), "dlsym(async_dylib_future) failed");
    // SAFETY: the library defines `async_dylib_future` with this signature, built by the
    // same compiler. The library stays loaded: its code drops the future.
    let make: MakeFuture = unsafe { std::mem::transmute::<*mut c_void, MakeFuture>(raw) };

    let mut outer = Box::pin(awaits_loaded(make(black_box(4))));
    let mut cx = Context::from_waker(Waker::noop());
    let first = outer.as_mut().poll(&mut cx);
    black_box(&outer); // BREAK: inspect
    assert!(first.is_pending());
    let Poll::Ready(result) = outer.as_mut().poll(&mut cx) else {
        panic!("the second poll finishes");
    };
    println!("async_dylib: {result}");
}
