//! Async fn and async block state machines for the coroutine formatter test (#1075).
//!
//! Polls each future by hand with a no-op waker, so every coroutine state is on the stack
//! at the marker: one never polled (`Unresumed`), ones suspended at an `.await` (`Suspend0`,
//! `Suspend1`), one finished (`Returned`), and one whose poll panicked (`Panicked`). `nested`
//! is a three-deep chain of awaited coroutines for the logical async call chain test
//! (#1076); the `.await` lines carry markers. `shadowed` is suspended in a coroutine whose
//! local shadows its parameter. The `in_*` futures sit inside standard library wrappers
//! (`ManuallyDrop`, `UnsafeCell`, `Cell`, `RefCell`) for the wrapper-following test
//! (#1097); safe code cannot poll a future through a wrapper, so those held inline are
//! never polled. `consume` awaits a parameter with drop glue, so rustc saves a drop flag
//! for it in its state (an unnamed field), and `running` breaks inside a polled `async fn`
//! body, whose resume function takes rustc's `_task_context` (#1234).

use std::cell::{Cell, RefCell, UnsafeCell};
use std::future::Future;
use std::hint::black_box;
use std::mem::ManuallyDrop;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

/// A user struct of one field: not a wrapper the async chain walk sees through.
#[expect(dead_code, reason = "the debugger reads this field; the program does not")]
struct Holder<F>
{
    value: F,
}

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

fn yield_once() -> YieldOnce
{
    YieldOnce { yielded: false }
}

#[inline(never)]
async fn leaf(seed: u32) -> u32
{
    let doubled = seed * 2;
    yield_once().await; // BREAK: leaf_await
    doubled + 1
}

#[inline(never)]
async fn middle(base: u32) -> u32
{
    let first = leaf(base).await; // BREAK: middle_first_await
    let second = leaf(first).await; // BREAK: middle_second_await
    first + second
}

/// The outermost of a three-deep chain: `outer` awaits `middle`, which awaits `leaf`.
#[inline(never)]
async fn outer(start: u32) -> u32
{
    let offset = start + 100;
    let value = middle(start).await; // BREAK: outer_await
    value + offset
}

/// Awaits a boxed trait object, so its `__awaitee` is a `Pin<Box<dyn Future>>`.
#[inline(never)]
async fn dynamic(seed: u32) -> u32
{
    let inner: Pin<Box<dyn Future<Output = u32>>> = Box::pin(leaf(seed));
    inner.await + 1 // BREAK: dynamic_await
}

/// Shadows its parameter with a local that is live across the `.await`.
#[inline(never)]
async fn shadow(id: u32) -> u32
{
    let id = id + 1;
    yield_once().await; // BREAK: shadow_await
    id
}

/// Pending on its first poll, ready with its payload on the next; owns heap memory, so a
/// coroutine holding one keeps a drop flag for it.
struct Gate
{
    yielded: bool,
    payload: Box<u32>,
}

impl Future for Gate
{
    type Output = u32;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<u32>
    {
        if self.yielded {
            Poll::Ready(*self.payload)
        } else {
            self.yielded = true;
            Poll::Pending
        }
    }
}

/// Awaits its own parameter: the `.await` moves `gate`, so rustc tracks whether it still
/// owns it with a drop flag saved across the suspension point.
#[inline(never)]
async fn consume(index: u32, gate: Gate) -> u32
{
    let scaled = index * 10;
    let woken = gate.await; // BREAK: consume_await
    scaled + woken
}

/// Breaks inside a polled `async fn` body, whose resume function takes `_task_context`.
#[inline(never)]
async fn running(seed: u32) -> u32
{
    let bumped = black_box(seed + 1); // BREAK: running_body
    yield_once().await;
    bumped
}

#[inline(never)]
async fn explode(fuse: u32) -> u32
{
    yield_once().await;
    assert!(black_box(fuse) == 0, "fuse lit");
    fuse
}

fn poll_once<F: Future + ?Sized>(future: Pin<&mut F>) -> Poll<F::Output>
{
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn main()
{
    let unresumed = middle(3);

    // Suspended in `leaf(5)`'s `yield_once().await`, inside `middle`'s first `.await`.
    let mut first_await = Box::pin(middle(5));
    let _ = poll_once(first_await.as_mut());

    // Suspended at `middle`'s second `.await`: the first leaf returned 11.
    let mut second_await = Box::pin(middle(5));
    let _ = poll_once(second_await.as_mut());
    let _ = poll_once(second_await.as_mut());

    let mut boxed: Pin<Box<dyn Future<Output = u32>>> = Box::pin(middle(7));
    let _ = poll_once(boxed.as_mut());

    // Three coroutines deep: `outer` at its `.await` of `middle`, `middle` at its first
    // `.await`, `leaf` at its `yield_once().await`.
    let mut nested = Box::pin(outer(4));
    let _ = poll_once(nested.as_mut());

    let mut awaits_dyn = Box::pin(dynamic(9));
    let _ = poll_once(awaits_dyn.as_mut());

    let mut shadowed = Box::pin(shadow(20));
    let _ = poll_once(shadowed.as_mut());

    let mut consuming = Box::pin(consume(
        2,
        Gate {
            yielded: false,
            payload: Box::new(5),
        },
    ));
    let _ = poll_once(consuming.as_mut());

    let mut run = Box::pin(running(50));
    let _ = poll_once(run.as_mut());

    let mut finished = Box::pin(leaf(1));
    while poll_once(finished.as_mut()).is_pending() {}

    let mut panicked = Box::pin(explode(1));
    let _ = poll_once(panicked.as_mut());
    panic::set_hook(Box::new(|_| {}));
    let _ = panic::catch_unwind(AssertUnwindSafe(|| poll_once(panicked.as_mut())));
    let _ = panic::take_hook();

    let label = black_box(40_u32);
    let mut block = Box::pin(async move {
        let inner = label + 2;
        yield_once().await; // BREAK: block_await
        inner
    });
    let _ = poll_once(block.as_mut());

    // Coroutines inline in wrappers, nested, and inside a pointer.
    let in_manually_drop = Box::pin(ManuallyDrop::new(leaf(31)));
    let in_unsafe_cell = UnsafeCell::new(middle(32));
    let in_cell = Cell::new(leaf(33));
    let in_ref_cell = RefCell::new(ManuallyDrop::new(middle(34)));
    // A suspended chain behind a wrapper around its pointer.
    let mut polled = Box::pin(outer(6));
    let _ = poll_once(polled.as_mut());
    let in_ref_cell_box = RefCell::new(polled);
    // A user struct of one field around a coroutine.
    let in_user_struct = Holder { value: leaf(35) };
    // A wrapper that holds no coroutine.
    let not_a_future = RefCell::new(ManuallyDrop::new(label));

    let wrapped = (
        &in_manually_drop,
        &in_unsafe_cell,
        &in_cell,
        &in_ref_cell,
        &in_ref_cell_box,
        &in_user_struct,
        &not_a_future,
    );
    let futures = (&unresumed, &first_await, &second_await, &boxed, &awaits_dyn, &nested);
    let finished_futures = (&finished, &panicked, &block, &shadowed, &consuming, &run);
    black_box((futures, finished_futures, wrapped)); // BREAK: inspect
}
