//! A small register machine and the big-number routines written for it.

pub mod alu;
pub mod asm;
pub mod isa;
pub mod machine;
pub mod programs;

pub use machine::{Fault, run};

/// Adds two equally long little-endian numbers on the machine. The result has
/// one more limb than the inputs, for the final carry.
pub fn add(left: &[u32], right: &[u32]) -> Result<Vec<u32>, Fault> {
    assert_eq!(left.len(), right.len(), "operands must have the same length");
    let limbs = left.len();
    let mut memory = Vec::with_capacity(limbs * 3 + 1);
    memory.extend_from_slice(left);
    memory.extend_from_slice(right);
    memory.resize(limbs * 3 + 1, 0);
    let code = asm::assemble(programs::ADD_LIMBS).expect("built-in program assembles");
    run(&code, &mut memory, limbs as u32)?;
    Ok(memory.split_off(limbs * 2))
}

pub fn to_hex(limbs: &[u32]) -> String {
    limbs.iter().rev().map(|limb| format!("{limb:08x}")).collect::<Vec<_>>().join("_")
}
