// the obvious design: a cdylib that links the user's library crate and reads a local by address
use std::io::Write;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferros_eval(lp: *const applib::LibPoint, out: *mut u8, cap: usize) -> usize {
    let lp = unsafe { &*lp };
    let mut c = std::io::Cursor::new(unsafe { std::slice::from_raw_parts_mut(out, cap) });
    let _ = write!(c, "norm1={} {:?} bump()={}", lp.norm1(), lp, applib::bump());
    c.position() as usize
}
