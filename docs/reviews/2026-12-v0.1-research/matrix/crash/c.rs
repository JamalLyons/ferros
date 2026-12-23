use std::os::unix::process::CommandExt;
#[inline(never)] fn recurse(n: u64) -> u64 { let b = [n; 64]; std::hint::black_box(&b); if n == u64::MAX { 0 } else { recurse(n + 1) + b[3] } }
fn main() { let k = std::env::args().nth(1).unwrap(); let marker = 42u32; println!("start {k} {marker}");
 match k.as_str() {
  "overflow" => { println!("{}", recurse(0)); }
  "segv" => unsafe { let p = 0x10 as *const u32; println!("{}", std::ptr::read_volatile(p)); },
  "abort" => std::process::abort(),
  "exec" => { let e = std::process::Command::new("./child").arg("x").exec(); println!("{e}"); }
  "threadpanic" => { let h = std::thread::Builder::new().name("wk".into()).spawn(|| { let v: Vec<u8> = vec![]; v[3] }).unwrap(); println!("{:?}", h.join().is_err()); }
  "unwrapnone" => { let o: Option<u8> = None; println!("{}", o.unwrap()); }
  "overflowadd" => { let a: u8 = std::hint::black_box(255); println!("{}", a + 1); }
  "doublepanic" => { struct D; impl Drop for D { fn drop(&mut self) { panic!("in drop") } } let _d = D; panic!("first"); }
  _ => {} } }
