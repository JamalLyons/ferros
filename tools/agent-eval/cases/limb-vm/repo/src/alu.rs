//! Arithmetic on machine words. Every operation returns the word and the
//! flags it produces.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    pub carry: bool,
    pub zero: bool,
}

pub fn add(left: u32, right: u32, carry_in: bool) -> (u32, Flags) {
    let wide = u64::from(left) + u64::from(right) + u64::from(carry_in);
    let word = wide as u32;
    (word, Flags { carry: wide > u64::from(u32::MAX), zero: word == 0 })
}

pub fn sub(left: u32, right: u32) -> (u32, Flags) {
    let (word, borrow) = left.overflowing_sub(right);
    (word, Flags { carry: borrow, zero: word == 0 })
}
