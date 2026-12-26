//! Collections for `Session::query`: filter, project and count server-side (issue #1276),
//! and values that are no collection or hold one inside (issue #1418).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, LinkedList, VecDeque};
use std::ffi::CString;
use std::hint::black_box;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

#[expect(dead_code, reason = "read by the debugger, not the program")]
struct Job
{
    id: u32,
    name: &'static str,
    state: Result<u32, String>,
}

fn main()
{
    // Every 750th result is an `Err`.
    let results: Vec<Result<u32, String>> = (0..3000_u32)
        .map(|i| if i % 750 == 749 { Err(format!("e{i}")) } else { Ok(i) })
        .collect();
    let jobs = vec![
        Job {
            id: 4,
            name: "fetch",
            state: Ok(10),
        },
        Job {
            id: 1,
            name: "parse",
            state: Err("bad input".to_owned()),
        },
        Job {
            id: 9,
            name: "store",
            state: Ok(30),
        },
    ];
    let mut scores: HashMap<&str, u32> = HashMap::new();
    scores.insert("ann", 12);
    scores.insert("bob", 7);
    scores.insert("cy", 30);
    let list: LinkedList<u32> = (1..=4).collect();
    let cyclic: LinkedList<u32> = (1..=3).collect();

    let text: &str = "text";
    let owned = String::from("hello");
    let empty_text = String::new();
    let path = PathBuf::from("/tmp/x");
    let c_text = CString::new("abc").expect("no NUL inside");
    let shared_text: Arc<str> = Arc::from("shared");
    let raw_text: *const str = text;
    let cow_text: Cow<'_, str> = Cow::Borrowed("moo");
    let cow_owned: Cow<'_, str> = Cow::Owned("mooing".to_owned());
    let cow_slice: Cow<'_, [i32]> = Cow::Borrowed(&[1, 2, 3, 4]);

    let full = vec![1, 2, 3];
    let strong = Rc::new(vec![1, 2, 3]);
    let locked = Mutex::new(vec![1, 2, 3]);
    let rw_locked = RwLock::new(vec![1, 2, 3]);
    let guarded = Mutex::new(vec![1, 2, 3]);
    let guard = guarded.lock().expect("not poisoned");
    let locked_text = Mutex::new(String::from("hello"));
    let locked_cow: RefCell<Cow<'_, str>> = RefCell::new(Cow::Borrowed("moo"));
    let locked_number = Mutex::new(5_u32);
    let weak: Weak<Vec<i32>> = Rc::downgrade(&strong);
    let once: OnceLock<Vec<i32>> = OnceLock::from(vec![1, 2, 3]);
    let raw: *const [i32] = &raw const full[..];

    let empty: Vec<i32> = Vec::new();
    let empty_map: HashMap<u32, u32> = HashMap::new();
    let empty_set: HashSet<u32> = HashSet::new();
    let empty_tree: BTreeMap<u32, u32> = BTreeMap::new();
    let empty_deque: VecDeque<u32> = VecDeque::new();
    let empty_list: LinkedList<u32> = LinkedList::new();
    let empty_slice: &[i32] = &[];
    let empty_array: [i32; 0] = [];
    let empty_locked: Mutex<Vec<i32>> = Mutex::new(Vec::new());

    let dropped: Weak<Vec<i32>> = Rc::downgrade(&Rc::new(vec![1]));
    let never: Weak<Vec<i32>> = Weak::new();
    let null: *const Vec<i32> = std::ptr::null();
    let dangling: *const Vec<i32> = std::ptr::without_provenance(16);
    let null_slice: *const [i32] = std::ptr::slice_from_raw_parts(std::ptr::null(), 3);
    let vec_ref: &Vec<i32> = &full;
    let unset: OnceLock<Vec<i32>> = OnceLock::new();
    let atomic = AtomicU32::new(3);

    black_box((&text, &owned, &empty_text, &path, &c_text, &shared_text, &raw_text));
    black_box((&cow_text, &cow_owned, &cow_slice));
    black_box((
        &full,
        &strong,
        &locked,
        &rw_locked,
        &guard,
        &locked_text,
        &locked_cow,
        &locked_number,
    ));
    black_box((&weak, &once, &raw, &vec_ref));
    black_box((&empty, &empty_map, &empty_set, &empty_tree, &empty_deque, &empty_list));
    black_box((&empty_slice, &empty_array, &empty_locked));
    black_box((&dropped, &never, &null, &dangling, &null_slice, &unset, &atomic));

    black_box(&results); // BREAK: query
    black_box((&jobs, &scores, &list, &cyclic));
}
