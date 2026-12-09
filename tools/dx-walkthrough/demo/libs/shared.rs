//! `libdx_shared.dylib`: linked into `dx-demo` at build time, so it is loaded before
//! `main` and appears in `images` from the first stop.

/// Sum of `len` bytes at `ptr`, each weighted by its position plus one.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dx_shared_checksum(ptr: *const u8, len: usize) -> u64
{
    // SAFETY: the caller passes a valid byte slice.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut total = 0_u64;
    for (index, byte) in bytes.iter().enumerate() {
        total += u64::from(*byte) * (index as u64 + 1); // BP-SHARED: breakpoint in a linked shared library
    }
    total
}
