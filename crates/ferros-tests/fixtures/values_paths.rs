//! Values reached by `print <path>`: fields, tuple fields, indexes and dereferences,
//! through smart pointers, cells and containers. `value_tree` holds values the value-tree
//! test expands. `--overflow` panics on a subtraction whose operands the stop evaluates;
//! `--unwrap-err` and `--bad-index` panic with a message the standard library formats.
#![expect(dead_code, reason = "the debugger reads these fields; the program does not")]

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap, LinkedList, VecDeque};
use std::hint::black_box;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;

struct Inner
{
    x: i32,
    y: i32,
}

struct Point
{
    inner: Inner,
    label: &'static str,
}

struct Named
{
    name: String,
    id: u16,
}

struct Wrapper(u8, Inner);

struct Inventory
{
    label: &'static str,
    items: Vec<u32>,
    counts: HashMap<u8, Inner>,
    big: Vec<u64>,
}

enum Shape
{
    Circle
    {
        r: f64,
    },
    Square(u32, Inner),
    Empty,
}

enum Single
{
    Value(u16),
}

/// Over the debugger's 1 MiB value cap, so only the active variant can be read.
#[expect(clippy::large_enum_variant, reason = "the size is what the test needs")]
enum Huge
{
    Small(u8),
    Large([u8; 2 << 20]),
}

// Four MiB, with distinct values to check both small and large offsets.
static BIG: [u32; 1 << 20] = {
    let mut table = [0; 1 << 20];
    table[3] = 42;
    table[(1 << 20) - 1] = 99;
    table
};

#[repr(C)]
struct BigLocal
{
    padding: [u8; 1 << 20],
    field: u32,
}

#[inline(never)]
fn inspect_large_values()
{
    #[expect(clippy::large_stack_arrays, reason = "the test needs a local over the read limit")]
    let big_local = BigLocal {
        padding: [0; 1 << 20],
        field: 73,
    };
    black_box(&big_local); // BREAK: inspect_large_values
    black_box(&BIG);
}

struct Pair
{
    b: u32,
    d: u32,
}

/// `a.b - c.d` overflows: the stop's source-line operands are `a.b` (the shadowing `a`)
/// and `c.d`.
#[inline(never)]
fn subtract(c: &Pair) -> u32
{
    let a = Pair { b: 40, d: 41 };
    black_box(&a);
    let a = Pair { b: black_box(3), d: 0 };
    black_box(&a);
    a.b - c.d // BREAK: subtract_overflow
}

/// Panics with a message formatted from the error or the index (`black_box` hides both).
#[inline(never)]
fn formatted_panic(unwrap: bool) -> u32
{
    if unwrap {
        return black_box(Err::<u32, String>("no such job".to_owned())).unwrap();
    }
    let values = black_box([10_u32, 20, 30]);
    values[black_box(7)]
}

fn main()
{
    for (mode, unwrap) in [("--unwrap-err", true), ("--bad-index", false)] {
        if std::env::args().any(|arg| arg == mode) {
            std::panic::set_hook(Box::new(|_| {}));
            black_box(formatted_panic(unwrap));
            return;
        }
    }
    if std::env::args().any(|arg| arg == "--overflow") {
        std::panic::set_hook(Box::new(|_| {}));
        black_box(subtract(&Pair { b: 0, d: black_box(5) }));
        return;
    }
    if std::env::args().any(|arg| arg == "--large-values") {
        inspect_large_values();
        return;
    }
    let p = Point {
        inner: Inner { x: 5, y: -9 },
        label: "origin",
    };
    let v = vec![10_u32, 20, 30, 40];
    let boxed = Box::new(77_i64);
    let t = ('q', 314_u16, true);
    let named = Named {
        name: String::from("ferris"),
        id: 3,
    };
    let r = &named;
    let rr = &r;
    let arr = [1_i8, -2, 3];
    let slice: &[u32] = &v[1..];
    let raw = &raw const p.inner;
    let null: *const Inner = std::ptr::null();
    let wrapper = Wrapper(4, Inner { x: 8, y: 16 });
    let boxed_point = Box::new(Inner { x: -1, y: 2 });
    let grid = [[1_u8, 2], [3, 4]];
    let empty: Vec<u32> = Vec::new();
    let count = 6_u32;
    let vr = &v;
    let boxed_slice: Box<[u16]> = Box::new([11, 12, 13]);
    let mut storage = [5_i16, -6, 7];
    let mut_slice: &mut [i16] = &mut storage;
    let shape = Shape::Circle { r: 2.5 };
    let sq = Shape::Square(7, Inner { x: 70, y: 71 });
    let empty_shape = Shape::Empty;
    let opt = Some(42_u32);
    let none: Option<u32> = None;
    let res_ok: Result<u16, i32> = Ok(61);
    let res_err: Result<u16, i32> = Err(-71);
    let opt_ref = Some(&named);
    let ordering = Ordering::Less;
    let maybe_order = Some(Ordering::Greater);
    let opt_ptr = &opt;
    let single = Single::Value(51);
    let huge: Box<Huge> = Box::new(Huge::Small(5));
    let rc = Rc::new(Named {
        name: String::from("shared"),
        id: 9,
    });
    let arc: Arc<[u32]> = Arc::from([100_u32, 200, 300]);
    let pinned: Pin<Box<i64>> = Box::pin(-88);
    let cell = Cell::new(Inner { x: 21, y: 22 });
    let cell_struct = RefCell::new(Inner { x: 31, y: 32 });
    let weak = Rc::downgrade(&rc);
    let dangling: Weak<Named> = {
        let gone = Rc::new(Named {
            name: String::new(),
            id: 0,
        });
        Rc::downgrade(&gone)
    };
    let empty_weak: Weak<Named> = Weak::new();
    // Capacity 4 with the head moved to slot 2: logical [3, 4, 5, 6] is stored [5, 6, 3, 4].
    let mut vd: VecDeque<u32> = VecDeque::with_capacity(4);
    vd.extend([1, 2, 3]);
    vd.drain(..2);
    vd.extend([4, 5, 6]);
    let raw_slice: *const [u16] = storage_u16();
    let rc_raw = Rc::new(raw);
    let rc_raw_slice = Rc::new(raw_slice);
    let text = String::from("hey");
    let cow_borrowed: Cow<'_, str> = Cow::Borrowed("cow");
    let cow_owned: Cow<'_, [u8]> = Cow::Owned(vec![7, 8]);

    black_box(&p); // BREAK: inspect
    black_box((&v, &boxed, &t, &named, &r, &rr, &arr, &slice, &raw, &null));
    black_box((&wrapper, &boxed_point, &grid, &empty, &count));
    black_box((&vr, &boxed_slice, &mut_slice));
    black_box((&shape, &sq, &empty_shape, &opt, &none, &res_ok, &res_err, &opt_ref, &ordering));
    black_box((&maybe_order, &opt_ptr, &single, &huge));
    black_box((&rc, &arc, &pinned, &cell, &cell_struct, &weak, &dangling, &vd, &raw_slice));
    black_box((&empty_weak, &rc_raw, &rc_raw_slice));
    black_box((&text, &cow_borrowed, &cow_owned));
    collections();
    value_tree();
}

#[inline(never)]
fn value_tree()
{
    let inventory = Inventory {
        label: "stock",
        items: vec![1, 2, 3],
        // One entry, so the hash table's bucket order is the only order.
        counts: HashMap::from([(7, Inner { x: 70, y: 71 })]),
        big: (0..1000).collect(),
    };
    let circle = Shape::Circle { r: 1.5 };
    let square = Shape::Square(9, Inner { x: 90, y: 91 });
    let empty = Shape::Empty;
    let shared = Rc::new(Inner { x: 3, y: 4 });
    // Points into the unmapped zero page: its pointee cannot be read.
    let unmapped: *const Inner = std::ptr::without_provenance(0x10);
    // More buckets (131072) than a preview scans, so late pages lie past that prefix.
    let big_hash: HashMap<u32, u32> = (0..70_000).map(|n| (n, n + 1)).collect();
    let big_tree: BTreeMap<u32, u32> = (0..100_000).map(|n| (n, n + 1)).collect();

    black_box(&inventory); // BREAK: value_tree
    black_box((&circle, &square, &empty, &shared, &unmapped, &big_hash, &big_tree));
}

/// A slice that outlives `main`'s raw pointer to it.
fn storage_u16() -> &'static [u16]
{
    &[10, 20, 30]
}

#[inline(never)]
fn collections()
{
    let list: LinkedList<_> = [(9_i32,), (3,), (7,)].into_iter().collect();
    let empty_list = LinkedList::<u8>::new();
    let mut heap = BinaryHeap::new();
    for n in [9_i32, 1, 7, 3] {
        heap.push((n,));
    }
    let mut hash = HashMap::new();
    hash.insert(i128::MIN, Inner { x: 21, y: 22 });
    hash.insert(4, Inner { x: 41, y: 42 });
    let unsigned = HashMap::from([(u128::MAX, 11_u8)]);
    let tree: BTreeMap<u16, (u16,)> = (0..80).map(|n| (n, (n + 100,))).collect();
    let mut owned = HashMap::new();
    owned.insert(String::from("a \"β\""), [1_u8, 2]);
    owned.insert(String::new(), [3, 4]);
    let borrowed = BTreeMap::from([("key]", 31_u8), ("other", 32_u8)]);
    let boolean = HashMap::from([(false, 41_u8), (true, 42_u8)]);
    let character = BTreeMap::from([('雪', 51_u8), ('\n', 52_u8)]);
    let unsupported = HashMap::from([((1_u8, 2_u8), 61_u8)]);
    let empty_hash = HashMap::<u32, u32>::new();
    let empty_tree = BTreeMap::<&str, u32>::new();

    black_box((&list, &heap)); // BREAK: collections
    black_box((&empty_list, &hash, &unsigned, &tree, &owned, &borrowed));
    black_box((&boolean, &character, &unsupported, &empty_hash, &empty_tree));
}
