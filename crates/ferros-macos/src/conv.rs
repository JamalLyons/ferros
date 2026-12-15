//! Integer conversions that `clippy::cast_possible_truncation` cannot prove lossless on
//! its own, each made lossless by a compile-time check instead of a silent `as`.

use libc::c_int;

// The crate builds only for 64-bit macOS (arm64, x86_64): `usize` holds every `u64`.
const _: () = assert!(usize::BITS == u64::BITS, "ferros-macos supports 64-bit targets only");

/// `value` as a `usize`. Lossless: `usize` is 64 bits wide here (checked above).
#[allow(clippy::cast_possible_truncation, reason = "usize is 64 bits on every supported target")]
pub(crate) const fn usize_from_u64(value: u64) -> usize
{
    value as usize
}

/// `size_of::<T>()` as the `u32` a Mach message or count field takes. A type too large
/// for it fails to compile.
#[allow(clippy::cast_possible_truncation, reason = "bounded by the inline const assertion")]
pub(crate) const fn size_of_u32<T>() -> u32
{
    const { assert!(size_of::<T>() <= u32::MAX as usize) };
    size_of::<T>() as u32
}

/// `size_of::<T>()` as the `c_int` buffer size `proc_pidinfo` takes. A type too large for
/// it fails to compile.
#[allow(clippy::cast_possible_truncation, reason = "bounded by the inline const assertion")]
pub(crate) const fn size_of_c_int<T>() -> c_int
{
    const { assert!(size_of::<T>() <= c_int::MAX as usize) };
    size_of::<T>() as c_int
}
