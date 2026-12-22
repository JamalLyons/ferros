use limb_vm::isa::Op;
use limb_vm::{add, run};

/// Schoolbook addition, as the reference.
fn reference(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut carry = 0u64;
    let mut sum: Vec<u32> = left
        .iter()
        .zip(right)
        .map(|(l, r)| {
            let wide = u64::from(*l) + u64::from(*r) + carry;
            carry = wide >> 32;
            wide as u32
        })
        .collect();
    sum.push(carry as u32);
    sum
}

#[test]
fn carries_cross_every_limb() {
    assert_eq!(add(&[u32::MAX; 5], &[1, 0, 0, 0, 0]).unwrap(), [0, 0, 0, 0, 0, 1]);
    assert_eq!(add(&[u32::MAX; 3], &[u32::MAX; 3]).unwrap(), [u32::MAX - 1, u32::MAX, u32::MAX, 1]);
}

#[test]
fn sums_match_the_reference() {
    let mut state = 0x2545_f491u32;
    let mut word = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for limbs in 1..20 {
        let left: Vec<u32> = (0..limbs).map(|_| word()).collect();
        let right: Vec<u32> = (0..limbs).map(|_| word()).collect();
        assert_eq!(add(&left, &right).unwrap(), reference(&left, &right), "{limbs} limbs");
    }
}

#[test]
fn dec_still_drives_jnz() {
    // Counts `n` down from 3 and stores nothing: 3 rounds of dec and jnz, then hlt.
    assert_eq!(run(&[Op::Dec, Op::Jnz(0), Op::Hlt], &mut [], 3), Ok(7));
}
