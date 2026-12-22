use limb_vm::{add, to_hex};

fn main() {
    let left = [
        0x1f3a_9c04, 0x8e21_77d0, 0x0c5b_e913, 0xf00d_42a6, 0x7b19_03ee, 0x99c4_5d21, 0x2468_ace0,
        0x5a5a_1234,
    ];
    let right = [
        0x20c1_5fe2, 0x91de_8830, 0x1f00_7a45, 0x2c33_90bb, 0x04e6_fc11, 0x8a3b_a2df, 0x1357_9bdf,
        0x0fed_cba9,
    ];
    match add(&left, &right) {
        Ok(sum) => println!("{}", to_hex(&sum)),
        Err(fault) => println!("fault: {fault:?}"),
    }
}
