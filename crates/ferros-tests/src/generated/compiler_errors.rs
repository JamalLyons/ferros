//! Wrong values that ferros is right to show, because the compiler's debug info says so.
//!
//! Each row was checked against the location list and the machine code, and LLDB shows the
//! same value at the same address. Before adding one, do the same (`just generated-check`
//! prints LLDB's reading); a value that LLDB reads correctly is a ferros bug, which does not
//! belong here.

use super::baseline::Row;
use super::compare::Wrong;

/// LLVM unrolled the loop that changes the variable. The debug info still gives the value
/// from before the loop, or from an earlier round.
const LOOP: &str = "the debug info gives the value from before an unrolled loop";

/// The location list names a register before the value is loaded into it, or after another
/// value replaced it.
const REGISTER: &str = "the debug info names a register that holds another value here";

/// LLVM folded the variable into an expression over another value and got it wrong: a missing
/// division, a lost wrap to 32 bits, an unsigned `DW_OP_mod` for a signed remainder.
const EXPRESSION: &str = "the debug info computes another value";

/// The stop's address is before the instructions that write the variable's stack slot, or LLVM
/// removed them.
const STORE: &str = "the debug info names a stack slot that is not written yet";

/// The program's seed, the optimization levels, the tags (ten times the function's number,
/// plus the stage), the variable, and what is wrong with its debug info in rustc 1.100.
/// Every field must match, so another wrong value in the same program still fails.
const COMPILER_ERRORS: &[(u64, &str, &[u32], &str, &str)] = &[
    (1, "123s", &[81, 82], "v11", EXPRESSION),
    (1, "1s", &[232], "v12", LOOP),
    (1, "1s", &[241, 242], "v10", EXPRESSION),
    (2, "23", &[72], "v01", REGISTER),
    (2, "23", &[72], "v20", REGISTER),
    (2, "23", &[91], "p1", REGISTER),
    (3, "23", &[71], "p1", REGISTER),
    (3, "23", &[82], "v21", REGISTER),
    (3, "23", &[100], "v02", REGISTER),
    (3, "123s", &[130, 131, 132], "v00", EXPRESSION),
    (3, "23", &[181, 182], "v10", LOOP),
    (3, "23", &[210], "v00", STORE),
    (3, "23", &[210], "v01", STORE),
    (4, "123s", &[2], "v21", EXPRESSION),
    (4, "23", &[42], "p1", REGISTER),
    (4, "23", &[42], "v20", REGISTER),
    (4, "23", &[72], "p1", REGISTER),
    (4, "1", &[82], "v00", LOOP),
    (4, "123s", &[100, 101, 102], "v01", EXPRESSION),
    (4, "23", &[141], "v11", REGISTER),
    (4, "1s", &[191, 192], "v10", LOOP),
    (4, "23", &[201], "v11", STORE),
    (5, "123s", &[12], "v20", EXPRESSION),
    (5, "23", &[120], "v00", STORE),
    (6, "123", &[12], "v01", LOOP),
    (6, "1", &[30], "v01", LOOP),
    (6, "123s", &[161, 162], "v11", EXPRESSION),
    (7, "123s", &[1, 2], "v10", LOOP),
    (7, "23", &[130], "v01", STORE),
    (7, "23", &[211, 212], "v12", EXPRESSION),
    (8, "23", &[101], "v10", STORE),
];

/// Why `wrong` is expected in the program `row` describes, or `None` when it is not.
pub fn reason(wrong: &Wrong, row: &Row) -> Option<&'static str>
{
    COMPILER_ERRORS
        .iter()
        .find(|(seed, levels, tags, variable, _)| {
            *seed == row.seed
                && levels.contains(&row.level)
                && tags.contains(&wrong.tag)
                && *variable == wrong.variable
                && wrong.function == format!("generated::f{}", wrong.tag / 10)
        })
        .map(|(.., reason)| *reason)
}
