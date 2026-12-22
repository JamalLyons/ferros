//! The assembler: one instruction or `label:` per line, `;` starts a comment.

use std::collections::HashMap;

use crate::isa::Op;

pub fn assemble(source: &str) -> Result<Vec<Op>, String> {
    let lines: Vec<&str> = source
        .lines()
        .map(|line| line.split(';').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .collect();

    let mut labels = HashMap::new();
    let mut address = 0;
    for line in &lines {
        match line.strip_suffix(':') {
            Some(label) => {
                labels.insert(label, address);
            }
            None => address += 1,
        }
    }

    lines
        .iter()
        .filter(|line| !line.ends_with(':'))
        .map(|line| {
            let (name, operand) = line.split_once(' ').unwrap_or((line, ""));
            Ok(match name {
                "lda" => Op::Lda,
                "ldb" => Op::Ldb,
                "sta" => Op::Sta,
                "seg" => Op::Seg(operand.trim().parse().map_err(|_| format!("bad segment: {line}"))?),
                "clr" => Op::Clr,
                "clc" => Op::Clc,
                "add" => Op::Add,
                "adc" => Op::Adc,
                "sub" => Op::Sub,
                "inc" => Op::Inc,
                "dec" => Op::Dec,
                "jnz" => Op::Jnz(
                    *labels.get(operand.trim()).ok_or_else(|| format!("unknown label: {line}"))?,
                ),
                "hlt" => Op::Hlt,
                _ => return Err(format!("unknown instruction: {line}")),
            })
        })
        .collect()
}
