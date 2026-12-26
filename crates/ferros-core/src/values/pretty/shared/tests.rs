//! Shared pointers and cells over the debug info of Rust 1.101 and newer (#1387).

use gimli::constants::{
    DW_AT_byte_size, DW_AT_data_member_location, DW_AT_encoding, DW_AT_name, DW_AT_type, DW_ATE_signed, DW_ATE_unsigned,
    DW_TAG_base_type, DW_TAG_member, DW_TAG_pointer_type, DW_TAG_structure_type, DW_TAG_typedef,
};
use gimli::write::{AttributeValue as W, DwarfUnit, UnitEntryId};
use gimli::{DwAte, DwTag, RunTimeEndian};

use crate::backend::Backend;
use crate::backend::mock::MockBackend;
use crate::types::{Address, ProcessId};
use crate::values::format::{FormatOptions, ValueFormatter};
use crate::values::location::tests::{encoding, synthetic_dwarf};
use crate::values::path::{Path, Place, Storage, evaluate};
use crate::values::query::{Output, Query, QueryOptions, run};
use crate::values::types::TypeTable;

/// The value under test, which holds a pointer to `ALLOCATION`.
const VALUE: u64 = 0x1000;
/// Three words: the strong count, the weak count and the payload.
const ALLOCATION: u64 = 0x2000;

struct Dwarf(DwarfUnit);

impl Dwarf
{
    fn add(&mut self, tag: DwTag, name: &str, size: Option<u8>) -> UnitEntryId
    {
        let id = self.0.unit.add(self.0.unit.root(), tag);
        let entry = self.0.unit.get_mut(id);
        entry.set(DW_AT_name, W::String(name.as_bytes().to_vec()));
        if let Some(size) = size {
            entry.set(DW_AT_byte_size, W::Data1(size));
        }
        id
    }

    fn base(&mut self, name: &str, size: u8, kind: DwAte) -> UnitEntryId
    {
        let id = self.add(DW_TAG_base_type, name, Some(size));
        self.0.unit.get_mut(id).set(DW_AT_encoding, W::Encoding(kind));
        id
    }

    /// `alias`, a typedef of the 8-byte integer `name`, as rustc 1.101 describes `usize`.
    fn typedef(&mut self, alias: &str, name: &str, kind: DwAte) -> UnitEntryId
    {
        let target = self.base(name, 8, kind);
        let id = self.add(DW_TAG_typedef, alias, None);
        self.0.unit.get_mut(id).set(DW_AT_type, W::UnitRef(target));
        id
    }

    fn structure(&mut self, name: &str, size: u8, members: &[(&str, UnitEntryId, u8)]) -> UnitEntryId
    {
        let id = self.add(DW_TAG_structure_type, name, Some(size));
        for &(name, ty, offset) in members {
            let member = self.0.unit.add(id, DW_TAG_member);
            let entry = self.0.unit.get_mut(member);
            entry.set(DW_AT_name, W::String(name.as_bytes().to_vec()));
            entry.set(DW_AT_type, W::UnitRef(ty));
            entry.set(DW_AT_data_member_location, W::Data1(offset));
        }
        id
    }

    /// `name { ptr: NonNull { pointer: *const <allocation> } }`, the layout of an `Rc`, `Arc`
    /// or `Weak`.
    fn shared(&mut self, name: &str, allocation: UnitEntryId)
    {
        let pointer = self.add(DW_TAG_pointer_type, "*const allocation", Some(8));
        self.0.unit.get_mut(pointer).set(DW_AT_type, W::UnitRef(allocation));
        let non_null = self.structure("NonNull", 8, &[("pointer", pointer, 0)]);
        self.structure(name, 8, &[("ptr", non_null, 0)]);
    }
}

/// `usize` and `isize` as typedefs, `RefCell<u32>`, and shared pointers in the modules
/// Rust 1.101 moved them to, in a module no release has used, and with an unknown layout.
fn types() -> TypeTable
{
    let mut dwarf = Dwarf(DwarfUnit::new(encoding(4)));
    let u32_ty = dwarf.base("u32", 4, DW_ATE_unsigned);
    let usize_ty = dwarf.typedef("usize", "u64", DW_ATE_unsigned);
    let isize_ty = dwarf.typedef("isize", "i64", DW_ATE_signed);

    let cell = |dwarf: &mut Dwarf, prefix: &str, value, size| {
        let inner = dwarf.structure(&format!("UnsafeCell<{prefix}>"), size, &[("value", value, 0)]);
        (
            inner,
            dwarf.structure(&format!("core::cell::Cell<{prefix}>"), size, &[("value", inner, 0)]),
        )
    };
    let (_, borrow) = cell(&mut dwarf, "isize", isize_ty, 8);
    let (value, _) = cell(&mut dwarf, "u32", u32_ty, 4);
    dwarf.structure("core::cell::RefCell<u32>", 16, &[("borrow", borrow, 0), ("value", value, 8)]);

    let (counter, count) = cell(&mut dwarf, "usize", usize_ty, 8);
    let rc = dwarf.structure(
        "RcInner",
        24,
        &[("strong", count, 0), ("weak", count, 8), ("value", u32_ty, 16)],
    );
    let atomic = dwarf.structure("Atomic<usize>", 8, &[("v", counter, 0)]);
    let arc = dwarf.structure(
        "ArcInner",
        24,
        &[("strong", atomic, 0), ("weak", atomic, 8), ("data", u32_ty, 16)],
    );
    let unknown = dwarf.structure("Unknown", 24, &[("counts", count, 0), ("payload", u32_ty, 16)]);
    for (name, allocation) in [
        ("alloc::rcs::rc::Rc<u32, alloc::alloc::Global>", rc),
        ("alloc::rcs::arc::Arc<u32, alloc::alloc::Global>", arc),
        ("alloc::rcs::rc::Weak<u32, alloc::alloc::Global>", rc),
        ("alloc::rcs::arc::Weak<u32, alloc::alloc::Global>", arc),
        ("alloc::moved::again::Weak<u32, alloc::alloc::Global>", arc),
        ("alloc::rcs::rc::Rc<i8, alloc::alloc::Global>", unknown),
        ("alloc::rcs::arc::Arc<i8, alloc::alloc::Global>", unknown),
        ("alloc::rcs::arc::Weak<i8, alloc::alloc::Global>", unknown),
    ] {
        dwarf.shared(name, allocation);
    }
    TypeTable::build(synthetic_dwarf(dwarf.0, RunTimeEndian::Little), RunTimeEndian::Little)
}

/// Run `body` with a formatter over `value` at `VALUE`, and an allocation with two strong
/// owners, one `Weak` and the payload 11.
fn with_formatter<R>(types: &TypeTable, value: Vec<u8>, body: impl FnOnce(&mut ValueFormatter<'_>) -> R) -> R
{
    let allocation = [2_u64, 2, 11].map(u64::to_le_bytes).concat();
    let mut backend = MockBackend::new().with_region(Address::new(VALUE), "r--", value).with_region(
        Address::new(ALLOCATION),
        "r--",
        allocation,
    );
    backend.attach(ProcessId::new(1)).expect("stop mock target");
    let mut read = |address, len| Ok(backend.read_memory(address, len)?);
    body(&mut ValueFormatter::reading(
        types,
        RunTimeEndian::Little,
        FormatOptions::default(),
        &mut read,
    ))
}

fn print(types: &TypeTable, name: &str, value: Vec<u8>) -> String
{
    let ty = types.type_named(name).unwrap_or_else(|| panic!("no type {name}"));
    with_formatter(types, value, |formatter| formatter.format_at(ty, Address::new(VALUE)))
}

fn query(types: &TypeTable, name: &str, text: &str) -> Result<Output, String>
{
    let place = Place {
        ty: types.type_named(name).unwrap_or_else(|| panic!("no type {name}")),
        storage: Storage::Memory(Address::new(VALUE)),
    };
    let query = Query::parse(text).expect("query");
    with_formatter(types, ALLOCATION.to_le_bytes().to_vec(), |formatter| {
        run(&query, place, types, &QueryOptions::default(), formatter)
            .map(|outcome| outcome.value)
            .map_err(|error| error.to_string())
    })
}

#[test]
fn typedef_isize_and_usize_read_as_borrow_state_and_counts()
{
    let types = types();
    let ref_cell = |borrow: i64| {
        let bytes = [borrow.to_le_bytes(), 7_u64.to_le_bytes()].concat();
        print(&types, "core::cell::RefCell<u32>", bytes)
    };
    assert_eq!(ref_cell(0), "7 (unborrowed)");
    assert_eq!(ref_cell(2), "7 (shared borrows: 2)");
    assert_eq!(ref_cell(-1), "7 (mutably borrowed)");
}

#[test]
fn shared_pointers_print_from_any_alloc_module()
{
    let types = types();
    for (name, expected) in [
        ("alloc::rcs::rc::Rc<u32, alloc::alloc::Global>", "Rc(strong: 2, weak: 1) 11"),
        (
            "alloc::rcs::arc::Arc<u32, alloc::alloc::Global>",
            "Arc(strong: 2, weak: 1) 11",
        ),
        (
            "alloc::rcs::rc::Weak<u32, alloc::alloc::Global>",
            "Weak(strong: 2, weak: 1) 11",
        ),
        (
            "alloc::rcs::arc::Weak<u32, alloc::alloc::Global>",
            "Weak(strong: 2, weak: 1) 11",
        ),
        (
            "alloc::moved::again::Weak<u32, alloc::alloc::Global>",
            "Weak(strong: 2, weak: 1) 11",
        ),
    ] {
        assert_eq!(print(&types, name, ALLOCATION.to_le_bytes().to_vec()), expected, "{name}");
    }
}

#[test]
fn an_unknown_shared_layout_says_so_and_has_no_length()
{
    let types = types();
    for name in [
        "alloc::rcs::rc::Rc<i8, alloc::alloc::Global>",
        "alloc::rcs::arc::Arc<i8, alloc::alloc::Global>",
        "alloc::rcs::arc::Weak<i8, alloc::alloc::Global>",
    ] {
        let text = print(&types, name, ALLOCATION.to_le_bytes().to_vec());
        assert!(text.ends_with(" <unrecognized layout>"), "{text}");
        for stage in ["len", "count", "first 1"] {
            let error = query(&types, name, &format!("p | {stage}"))
                .err()
                .expect("no elements to list");
            assert_eq!(error, format!("`p`: unrecognized layout of {name}"), "{stage}");
        }
    }
    // A known layout is followed to its payload, a scalar.
    let known = query(&types, "alloc::rcs::rc::Rc<u32, alloc::alloc::Global>", "p | len");
    assert_eq!(known.err().as_deref(), Some("`p`: u32 has no elements"));
}

#[test]
fn a_shared_trait_object_is_found_at_its_own_alignment()
{
    const VTABLE: u64 = 0x3000;
    let mut dwarf = Dwarf(DwarfUnit::new(encoding(4)));
    let usize_ty = dwarf.typedef("usize", "u64", DW_ATE_unsigned);
    let counter = dwarf.structure("UnsafeCell<usize>", 8, &[("value", usize_ty, 0)]);
    let atomic = dwarf.structure("Atomic<usize>", 8, &[("v", counter, 0)]);
    let erased = dwarf.structure("(dyn app::Shape + core::marker::Send)", 0, &[]);
    let inner = dwarf.structure(
        "ArcInner<(dyn app::Shape + core::marker::Send)>",
        16,
        &[("strong", atomic, 0), ("weak", atomic, 8), ("data", erased, 16)],
    );
    let mut pointer = |name: &str, target| {
        let id = dwarf.add(DW_TAG_pointer_type, name, Some(8));
        dwarf.0.unit.get_mut(id).set(DW_AT_type, W::UnitRef(target));
        id
    };
    let (data, table) = (pointer("data", inner), pointer("table", usize_ty));
    let wide = dwarf.structure("*const ArcInner", 16, &[("pointer", data, 0), ("vtable", table, 8)]);
    let non_null = dwarf.structure("NonNull", 16, &[("pointer", wide, 0)]);
    let name = |kind: &str| format!("alloc::rcs::arc::{kind}<(dyn app::Shape + core::marker::Send), alloc::alloc::Global>");
    for kind in ["Arc", "Weak"] {
        dwarf.structure(&name(kind), 16, &[("ptr", non_null, 0)]);
    }
    let types = TypeTable::build(synthetic_dwarf(dwarf.0, RunTimeEndian::Little), RunTimeEndian::Little);

    let words = |words: &[u64]| words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<_>>();
    // Drop glue, then the size and alignment of the concrete type: 64 bytes at 64.
    let mut backend = MockBackend::new()
        .with_region(Address::new(VALUE), "r--", words(&[ALLOCATION, VTABLE]))
        .with_region(Address::new(ALLOCATION), "r--", words(&[2, 2]))
        .with_region(Address::new(VTABLE), "r--", words(&[0, 64, 64]));
    backend.attach(ProcessId::new(1)).expect("stop mock target");
    let object = "dyn { data: 0x0000000000002040, vtable: 0x0000000000003000 }";
    for kind in ["Arc", "Weak"] {
        let name = name(kind);
        let ty = types.type_named(&name).expect("shared pointer");
        let mut read = |address, len| Ok(backend.read_memory(address, len)?);
        let mut formatter = ValueFormatter::reading(&types, RunTimeEndian::Little, FormatOptions::default(), &mut read);
        assert_eq!(
            formatter.format_at(ty, Address::new(VALUE)),
            format!("{kind}(strong: 2, weak: 1) {object}")
        );
        let mut run = |text: &str| {
            let place = Place {
                ty,
                storage: Storage::Memory(Address::new(VALUE)),
            };
            let query = Query::parse(text).expect("query");
            run(&query, place, &types, &QueryOptions::default(), &mut formatter)
                .err()
                .expect("no such value")
                .to_string()
        };
        // Alive, but nothing names its type.
        assert_eq!(run("p | len"), format!("`p`: {name} has no elements"));
        let root = Place {
            ty,
            storage: Storage::Memory(Address::new(VALUE)),
        };
        let path = Path::parse("*p").expect("path");
        let mut read = |address, len| Ok(backend.read_memory(address, len)?);
        let error = evaluate(&path, root, &types, RunTimeEndian::Little, &mut read).expect_err("no concrete type");
        assert_eq!(error.to_string(), format!("`*p`: cannot dereference {name}, a trait object"));
    }
}
