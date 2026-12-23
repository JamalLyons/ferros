#[derive(Debug)] #[allow(dead_code)] struct P { x: i32 }
struct Show; impl std::fmt::Debug for Show { #[inline(never)] fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("s") } }
#[inline(never)] fn takes(a: std::fmt::Arguments<'_>) -> usize { std::hint::black_box(&a); 1 }
fn main() { println!("{:?} {:?} {}", P { x: 1 }, Show, takes(format_args!("{}", 1))); println!("{}", format!("{:?}", P { x: 2 })); }
