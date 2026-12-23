// Move/init-state cases. "probe" markers are stop lines.
#[derive(Debug, Clone)] pub enum Msg { Text(String), Num(u64) }
pub struct Pair { l: String, r: String }
fn eat<T>(_v: T) {}
#[inline(never)] fn stop(_n: u32) {}
fn churn() { let v: Vec<String> = (0..64).map(|i| format!("CHURN{i:03}")).collect(); eat(v); }
fn conditional(flag: bool) {
    let s = String::from("cond");
    if flag { eat(s); }
    churn();
    stop(1); // s maybe moved
}
fn looped() {
    let mut cur = String::from("first");
    for i in 0..3 {
        stop(2); // cur init always (re-assigned)
        eat(cur);
        churn();
        stop(3); // cur moved always
        cur = format!("next{i}");
    }
    stop(4); // cur init
}
fn loop_break(k: u32) {
    let s = String::from("lb");
    for i in 0..3 {
        if i == k { eat(s); churn();
            stop(5); break; } // s moved here
        stop(6); // s init
    }
    stop(7); // maybe
}
fn partial() {
    let p = Pair { l: "left".into(), r: "right".into() };
    eat(p.l);
    churn();
    stop(8); // p.l moved, p.r live
    println!("{}", p.r);
}
fn partial_match() {
    let m = Msg::Text("inner".into());
    if let Msg::Text(t) = m {
        stop(9); println!("{t}"); } // m partially moved
    churn();
    stop(10);
}
fn shadow() {
    let x = String::from("outer");
    let x = {
        stop(11); x.len() }; // outer x live
    stop(12); // two x: usize shadows String; both live
    let y = String::from("y1");
    eat(y);
    let y = String::from("y2");
    stop(13); // inner y live, outer y moved
    drop((x, y));
}
fn closure_move() {
    let s = String::from("cap");
    let f = move || {
        stop(14); s.len() }; // s in env live; captured by move
    churn();
    stop(15); // outer s moved to f
    println!("{}", f());
    let g = move || { let inner = f;
        stop(16); eat(inner);
        stop(17); }; // f used up inside
    g();
    stop(18);
}
fn question(fail: bool) -> Result<usize, std::num::ParseIntError> {
    let txt = String::from(if fail { "x" } else { "42" });
    let r: Result<usize, _> = txt.parse::<usize>();
    let n = r?;
    stop(19); // n init, r Copy-or-moved
    eat(txt);
    stop(20);
    Ok(n)
}
fn generic<T: Clone + std::fmt::Debug>(t: T) {
    let u = t.clone();
    eat(t);
    churn();
    stop(21); // t moved for non-Copy T; for Copy T the memory is still valid
    println!("{u:?}");
}
fn late(b: bool) {
    let v: Vec<u8>;
    stop(22); // v unassigned
    if b { v = vec![1]; 
        stop(23); println!("{v:?}"); }
    churn();
    stop(24);
}
fn copy_types() {
    let a = 5u64; let r = &a;
    eat(a); eat(r);
    stop(25); // both still valid
}
fn raw_reinit() {
    let mut s = String::from("one");
    drop(s);
    stop(26);
    s = String::from("two");
    stop(27);
    let old = std::mem::take(&mut s);
    stop(28); // s live (empty)
    println!("{old}{s}");
}
async fn step_(n: u32) -> u32 { stop(100 + n); n }
async fn asyncy() {
    let a = String::from("async-a");
    let b = String::from("async-b");
    step_(1).await;
    eat(a);
    stop(29); // a moved, b live
    step_(2).await;
    churn();
    stop(30); // still
    println!("{b}");
}
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop { if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) { return v; } }
}
fn main() {
    conditional(true); conditional(false);
    looped(); loop_break(1); loop_break(9);
    partial(); partial_match(); shadow(); closure_move();
    let _ = question(false); let _ = question(true);
    generic(String::from("g")); generic(7u32);
    late(true); late(false); copy_types(); raw_reinit();
    block_on(asyncy());
}
