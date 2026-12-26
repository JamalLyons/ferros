//! A call that unwinds past its caller: `inner` panics (marker `in_inner`), `middle`
//! (marker `call_inner`) never gets the call back, and `main`'s `catch_unwind` catches
//! it. `after_catch` is the first line after `catch_unwind` returns.
//!
//! Then `outer` calls the `#[inline(always)]` `holds`, which owns a value to drop when `burst`
//! (marker `in_burst`) panics: the unwinder lands in `holds`' cleanup code, in `outer`'s
//! physical frame, and goes on to a second `catch_unwind` in `main` (issue #1440).

#[inline(never)]
fn inner(value: u64) -> u64
{
    if std::hint::black_box(value) > 0 {
        std::panic::panic_any(value); // BREAK: in_inner
    }
    value
}

#[inline(never)]
fn middle(value: u64) -> u64
{
    let result = inner(value); // BREAK: call_inner
    std::hint::black_box(result)
}

struct Guard(u64);

impl Drop for Guard
{
    #[inline(never)]
    fn drop(&mut self)
    {
        std::hint::black_box(self.0);
    }
}

#[inline(never)]
fn burst(value: u64) -> u64
{
    if std::hint::black_box(value) > 0 {
        std::panic::panic_any(value); // BREAK: in_burst
    }
    value
}

#[expect(clippy::inline_always, reason = "the fixture needs an inlined frame in a debug build")]
#[inline(always)]
fn holds(value: u64) -> u64
{
    let guard = Guard(value);
    burst(value).wrapping_add(guard.0)
}

#[inline(never)]
fn outer(value: u64) -> u64
{
    let held = holds(value);
    std::hint::black_box(held)
}

fn main()
{
    // The default hook prints the panic; keep stderr quiet.
    std::panic::set_hook(Box::new(|_| {}));
    let caught = std::panic::catch_unwind(|| middle(std::hint::black_box(5)));
    let failed = std::hint::black_box(caught.is_err()); // BREAK: after_catch
    println!("caught panic: {failed}");
    let caught = std::panic::catch_unwind(|| outer(std::hint::black_box(6)));
    std::hint::black_box(caught.is_err());
}
