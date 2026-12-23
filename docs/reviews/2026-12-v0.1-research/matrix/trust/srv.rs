use std::{io::Write,thread,time::Duration};
#[inline(never)] fn tick(n: u64) -> u64 { let x = n * 2; std::hint::black_box(x) } // TICK
#[inline(never)] fn rare(n: u64) -> u64 { std::hint::black_box(n) + 1 } // RARE
fn main(){ let mut o=std::fs::File::create(std::env::args().nth(1).unwrap()).unwrap(); for i in 0..60u64 { let v=tick(i); if i%20==19 { rare(i); } writeln!(o,"{i} {v}").unwrap(); thread::sleep(Duration::from_millis(100)); } writeln!(o,"done").unwrap(); }
