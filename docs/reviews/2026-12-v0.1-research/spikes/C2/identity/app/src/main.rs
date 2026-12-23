fn take(v: Vec<u32>) -> usize { v.len() }
#[inline(never)] fn stop() {}
fn main() {
    let a = vec![1, 2, 3];
    let n = take(a);
    stop();
    println!("{n}");
}
