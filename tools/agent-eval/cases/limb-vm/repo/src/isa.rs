//! The instruction set.
//!
//! Registers: `a` and `b` (values), `i` (index), `n` (counter), and `base`,
//! which is added to `i` to form an address. Flags: `carry` and `zero`.
//!
//! | Instruction | Effect |
//! |---|---|
//! | `lda`, `ldb` | load `a` or `b` from `base + i` |
//! | `sta` | store `a` at `base + i` |
//! | `seg k` | `base = k * limbs` |
//! | `clr` | `a = 0` |
//! | `clc` | clear the carry |
//! | `add`, `adc` | `a = a + b`, `adc` adds the carry too |
//! | `sub` | `a = a - b` |
//! | `inc`, `dec` | `i = i + 1`, `n = n - 1` |
//! | `jnz label` | jump unless `zero` |
//! | `hlt` | stop |
//!
//! Every instruction that changes a register other than `base`, except a
//! load, sets `zero` from the new value. `carry` belongs to `a`: `add`, `adc`
//! and `sub` set it, and only `clc` clears it otherwise.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Lda,
    Ldb,
    Sta,
    Seg(u32),
    Clr,
    Clc,
    Add,
    Adc,
    Sub,
    Inc,
    Dec,
    Jnz(usize),
    Hlt,
}
