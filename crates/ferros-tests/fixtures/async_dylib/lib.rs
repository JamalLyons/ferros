//! The dynamically loaded library of the `async_dylib` fixture (issue #1099).
//!
//! `build.rs` compiles it as a `cdylib` named `async_dylib` with
//! `-Csplit-debuginfo=packed`, so the coroutine of `loaded_leaf` and its `dyn Future`
//! vtable are described only in this library's DWARF. `main.rs` loads it with `dlopen`
//! and awaits the boxed future `async_dylib_future` returns.
//!
//! Markers:
//! - `loaded_await` (the `.await` `loaded_leaf` is suspended at)

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Pending on its first poll, ready on the next.
struct YieldOnce
{
    yielded: bool,
}

impl Future for YieldOnce
{
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()>
    {
        if self.yielded {
            Poll::Ready(())
        } else {
            self.yielded = true;
            Poll::Pending
        }
    }
}

#[inline(never)]
async fn loaded_leaf(seed: u32) -> u32
{
    let tripled = seed * 3;
    YieldOnce { yielded: false }.await; // BREAK: loaded_await
    tripled + 1
}

/// `loaded_leaf(seed)` as a trait object. Rust ABI: the program is built by the same
/// compiler and calls it through `dlsym`.
#[unsafe(no_mangle)]
pub fn async_dylib_future(seed: u32) -> Pin<Box<dyn Future<Output = u32>>>
{
    Box::pin(loaded_leaf(seed))
}
