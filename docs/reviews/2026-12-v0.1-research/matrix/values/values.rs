use std::collections::*; use std::rc::Rc; use std::sync::{Arc,Mutex,RwLock}; use std::cell::{Cell,RefCell}; use std::borrow::Cow;
use std::sync::atomic::*; use std::path::PathBuf; use std::time::Duration;
trait Speak { fn speak(&self) -> u32; }
struct Dog { age: usize } impl Speak for Dog { fn speak(&self) -> u32 { self.age as u32 } }
#[derive(Debug)] enum Niche { A(Box<u32>), B, C(char) }
fn main() {
    let count: usize = 7; let neg: isize = -3; let tup = (1usize, 'x', true, 2.5f64);
    let s = String::from("héllo"); let st: &str = "text"; let bx: Box<str> = "boxed".into();
    let v = vec![10usize, 20, 30]; let vs = vec!["a".to_string(), "b".to_string()]; let sl: &[u8] = &[1, 2, 3]; let arr = [4usize; 3];
    let mut hm = HashMap::new(); hm.insert("k", 5usize); let mut bm = BTreeMap::new(); bm.insert(9usize, "nine");
    let hs: HashSet<u8> = [8u8].into(); let bs: BTreeSet<char> = ['z'].into();
    let vd: VecDeque<u16> = [1u16, 2].into(); let ll: LinkedList<u16> = [3u16, 4].into(); let bh: BinaryHeap<u16> = [6u16].into();
    let rc = Rc::new(11usize); let ar = Arc::new(String::from("arc")); let wk = Arc::downgrade(&ar);
    let ce = Cell::new(12usize); let rf = RefCell::new(vec![1u8]); let mx = Mutex::new(13usize); let rw = RwLock::new("rw");
    let at = AtomicUsize::new(14); let ab = AtomicBool::new(true); let cow: Cow<str> = Cow::Borrowed("cow");
    let dy: Box<dyn Speak> = Box::new(Dog { age: 15 }); let so = Some(16usize); let ss: Option<&str> = Some("opt"); let er: Result<u8, String> = Err("bad".into());
    let na = Niche::A(Box::new(17)); let nb = Niche::B; let nc = Niche::C('q'); let pb = PathBuf::from("/tmp/x"); let du = Duration::from_millis(1500);
    let nz = std::num::NonZeroUsize::new(18).unwrap(); let r = 1usize..5; let big: u128 = 1 << 100; let fp: fn(u32) -> u32 = |x| x + 1;
    println!("stop {}", count); // STOP
    std::hint::black_box((&neg,&tup,&s,&st,&bx,&v,&vs,&sl,&arr,&hm,&bm,&hs,&bs,&vd,&ll,&bh));
    std::hint::black_box((&rc,&ar,&wk,&ce,&rf,&mx,&rw,&at,&ab,&cow,&ss,&er,&na,&nb,&nc,&pb,&du,&nz,&r,&big,&fp,&so)); println!("{}", dy.speak());
}
