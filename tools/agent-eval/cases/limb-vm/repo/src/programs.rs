//! Built-in programs.

/// Adds the numbers in segments 0 and 1 into segment 2, lowest limb first.
/// `n` holds the number of limbs.
pub const ADD_LIMBS: &str = "
        clc
next:
        seg 0
        lda
        seg 1
        ldb
        adc             ; a = left + right + carry
        seg 2
        sta
        inc
        dec
        jnz next
        clr             ; the last carry becomes the top limb
        ldb
        adc
        sta
        hlt
";
