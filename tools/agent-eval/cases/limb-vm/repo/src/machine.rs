//! The interpreter.

use crate::alu::{self, Flags};
use crate::isa::Op;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// A load or store outside memory.
    Address { pc: usize, address: u32 },
    /// Execution ran past the last instruction.
    NoHalt,
    /// The program did not halt within the step budget.
    Budget,
}

const BUDGET: u32 = 1_000_000;

/// Runs `code` with `n = limbs` until it halts and returns the step count.
pub fn run(code: &[Op], memory: &mut [u32], limbs: u32) -> Result<u32, Fault> {
    let mut pc = 0usize;
    let mut a = 0u32;
    let mut b = 0u32;
    let mut i = 0u32;
    let mut n = limbs;
    let mut base = 0u32;
    let mut flags = Flags::default();

    for step in 1..=BUDGET {
        let op = *code.get(pc).ok_or(Fault::NoHalt)?;
        let address = base + i;
        pc += 1;
        match op {
            Op::Lda => a = *memory.get(address as usize).ok_or(Fault::Address { pc, address })?,
            Op::Ldb => b = *memory.get(address as usize).ok_or(Fault::Address { pc, address })?,
            Op::Sta => {
                *memory.get_mut(address as usize).ok_or(Fault::Address { pc, address })? = a;
            }
            Op::Seg(k) => base = k * limbs,
            Op::Clr => {
                a = 0;
                flags.zero = true;
            }
            Op::Clc => flags.carry = false,
            Op::Add => (a, flags) = alu::add(a, b, false),
            Op::Adc => (a, flags) = alu::add(a, b, flags.carry),
            Op::Sub => (a, flags) = alu::sub(a, b),
            Op::Inc => {
                i = i.wrapping_add(1);
                flags.zero = i == 0;
            }
            Op::Dec => (n, flags) = alu::sub(n, 1),
            Op::Jnz(target) => {
                if !flags.zero {
                    pc = target;
                }
            }
            Op::Hlt => return Ok(step),
        }
    }
    Err(Fault::Budget)
}
