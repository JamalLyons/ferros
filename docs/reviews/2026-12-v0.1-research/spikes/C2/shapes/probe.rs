// One value of every std type Ferros has a printer for. Only its DWARF is read; it is never run.
use std::collections::*; use std::rc::{Rc, Weak as RcWeak}; use std::sync::{*, atomic::*, Weak as ArcWeak}; use std::cell::*; use std::borrow::Cow; use std::path::PathBuf; use std::time::Duration;
pub fn probe(a: (String, Vec<u8>, VecDeque<u8>, LinkedList<u8>, BinaryHeap<u8>), b: (HashMap<u8, u8>, HashSet<u8>, BTreeMap<u8, u8>, BTreeSet<u8>),
  c: (Rc<u8>, Arc<u8>, RcWeak<u8>, ArcWeak<u8>, Box<str>), d: (Cell<u8>, RefCell<u8>, Mutex<u8>, RwLock<u8>, OnceLock<u8>, OnceCell<u8>),
  e: (AtomicUsize, AtomicBool, Cow<'static, str>, PathBuf, Duration, std::num::NonZeroUsize), f: (&str, &[u8], usize, Option<Box<u8>>), g: std::mem::ManuallyDrop<u8>, h: std::ffi::OsString) {
    let x = (&a, &b, &c, &d, &e, &f, &g, &h); std::hint::black_box(x); }
