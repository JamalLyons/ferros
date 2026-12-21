//! Query stages over synthetic DWARF types and mock target memory.

use std::time::Duration;

use gimli::RunTimeEndian;
use gimli::constants::{
    DW_AT_artificial, DW_AT_byte_size, DW_AT_count, DW_AT_data_member_location, DW_AT_discr, DW_AT_discr_value,
    DW_AT_encoding, DW_AT_name, DW_AT_type, DW_ATE_unsigned, DW_TAG_array_type, DW_TAG_base_type, DW_TAG_member,
    DW_TAG_pointer_type, DW_TAG_structure_type, DW_TAG_subrange_type, DW_TAG_variant, DW_TAG_variant_part,
};
use gimli::write::{AttributeValue as W, DwarfUnit, UnitEntryId};

use super::super::{BudgetLimit, Query, QueryBudget, QueryOptions};
use super::{Outcome, Output, run};
use crate::backend::Backend;
use crate::backend::mock::MockBackend;
use crate::types::{Address, ProcessId};
use crate::values::format::{FormatOptions, ValueFormatter};
use crate::values::location::tests::{encoding, synthetic_dwarf};
use crate::values::path::{Place, Storage};
use crate::values::types::{TypeId, TypeTable};

/// Where the synthetic values live.
const RESULTS: u64 = 0x1_0000;
const PAIRS: u64 = 0x2_0000;
const POINTER: u64 = 0x3_0000;
const HUGE: u64 = 0x4_0000;
const RESULT_COUNT: u64 = 3000;
const PAIR_COUNT: u64 = 6;

struct Fixture
{
    types: TypeTable,
    backend: MockBackend,
}

fn add(unit: &mut DwarfUnit, parent: UnitEntryId, tag: gimli::DwTag, attributes: Vec<(gimli::DwAt, W)>) -> UnitEntryId
{
    let id = unit.unit.add(parent, tag);
    for (name, value) in attributes {
        unit.unit.get_mut(id).set(name, value);
    }
    id
}

fn name(text: &str) -> (gimli::DwAt, W)
{
    (DW_AT_name, W::String(text.as_bytes().to_vec()))
}

fn member(unit: &mut DwarfUnit, parent: UnitEntryId, text: &str, ty: UnitEntryId, offset: u8) -> UnitEntryId
{
    add(
        unit,
        parent,
        DW_TAG_member,
        vec![
            name(text),
            (DW_AT_type, W::UnitRef(ty)),
            (DW_AT_data_member_location, W::Data1(offset)),
        ],
    )
}

fn array(unit: &mut DwarfUnit, element: UnitEntryId, count: u64) -> UnitEntryId
{
    let root = unit.unit.root();
    let array = add(unit, root, DW_TAG_array_type, vec![(DW_AT_type, W::UnitRef(element))]);
    add(unit, array, DW_TAG_subrange_type, vec![(DW_AT_count, W::Udata(count))]);
    array
}

/// `u32`; `Res`, a Rust enum with `Ok(u32)` (tag 0) and `Err(u32)` (tag 1); `Pair { id:
/// u32, res: Res }`; `[Res; 3000]`, `[Pair; 6]`, `&[Pair; 6]` and a `[u32; 2^40]` whose
/// length no memory backs.
fn fixture() -> Fixture
{
    let endian = RunTimeEndian::Little;
    let mut unit = DwarfUnit::new(encoding(4));
    let root = unit.unit.root();
    let u32_ty = add(
        &mut unit,
        root,
        DW_TAG_base_type,
        vec![
            name("u32"),
            (DW_AT_encoding, W::Encoding(DW_ATE_unsigned)),
            (DW_AT_byte_size, W::Data1(4)),
        ],
    );
    let res = add(
        &mut unit,
        root,
        DW_TAG_structure_type,
        vec![name("q::Res"), (DW_AT_byte_size, W::Data1(8))],
    );
    let part = add(&mut unit, res, DW_TAG_variant_part, vec![]);
    let tag = add(
        &mut unit,
        part,
        DW_TAG_member,
        vec![
            (DW_AT_type, W::UnitRef(u32_ty)),
            (DW_AT_data_member_location, W::Data1(0)),
            (DW_AT_artificial, W::Flag(true)),
        ],
    );
    unit.unit.get_mut(part).set(DW_AT_discr, W::UnitRef(tag));
    for (value, variant_name) in [(0_u8, "Ok"), (1, "Err")] {
        let payload = add(
            &mut unit,
            res,
            DW_TAG_structure_type,
            vec![name(variant_name), (DW_AT_byte_size, W::Data1(8))],
        );
        member(&mut unit, payload, "__0", u32_ty, 4);
        let variant = add(&mut unit, part, DW_TAG_variant, vec![(DW_AT_discr_value, W::Data1(value))]);
        member(&mut unit, variant, variant_name, payload, 0);
    }
    let pair = add(
        &mut unit,
        root,
        DW_TAG_structure_type,
        vec![name("q::Pair"), (DW_AT_byte_size, W::Data1(12))],
    );
    member(&mut unit, pair, "id", u32_ty, 0);
    member(&mut unit, pair, "res", res, 4);
    let results = array(&mut unit, res, RESULT_COUNT);
    unit.unit
        .get_mut(results)
        .set(DW_AT_name, W::String(b"[q::Res; 3000]".to_vec()));
    let pairs = array(&mut unit, pair, PAIR_COUNT);
    unit.unit.get_mut(pairs).set(DW_AT_name, W::String(b"[q::Pair; 6]".to_vec()));
    let pointer = add(
        &mut unit,
        root,
        DW_TAG_pointer_type,
        vec![
            name("&[q::Pair; 6]"),
            (DW_AT_type, W::UnitRef(pairs)),
            (DW_AT_byte_size, W::Data1(8)),
        ],
    );
    let _ = pointer;
    let huge = array(&mut unit, u32_ty, 1 << 40);
    unit.unit.get_mut(huge).set(DW_AT_name, W::String(b"[u32; huge]".to_vec()));
    let types = TypeTable::build(synthetic_dwarf(unit, endian), endian);

    // Every 750th result is an `Err`; `Ok` payloads count up.
    let mut results = Vec::new();
    for index in 0..RESULT_COUNT {
        let tag = u32::from(index % 750 == 749);
        results.extend(tag.to_le_bytes());
        results.extend(u32::try_from(index).expect("small").to_le_bytes());
    }
    let ids = [7_u32, 3, 9, 3, 12, 5];
    let mut pairs = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        pairs.extend(id.to_le_bytes());
        pairs.extend(u32::from(index % 2 == 1).to_le_bytes());
        pairs.extend((id * 10).to_le_bytes());
    }
    let mut backend = MockBackend::new()
        .with_region(Address::new(RESULTS), "r--", results)
        .with_region(Address::new(PAIRS), "r--", pairs)
        .with_region(Address::new(POINTER), "r--", PAIRS.to_le_bytes().to_vec())
        .with_region(Address::new(HUGE), "r--", vec![0; 64]);
    backend.attach(ProcessId::new(1)).expect("stop mock target");
    Fixture { types, backend }
}

impl Fixture
{
    fn ty(&self, name: &str) -> TypeId
    {
        self.types.type_named(name).unwrap_or_else(|| panic!("no type {name}"))
    }

    fn run(&mut self, root: &str, address: u64, query: &str, options: QueryOptions) -> Outcome
    {
        self.try_run(root, address, query, options)
            .unwrap_or_else(|error| panic!("{query}: {error}"))
    }

    fn try_run(&mut self, root: &str, address: u64, query: &str, options: QueryOptions) -> Result<Outcome, String>
    {
        let ty = self.ty(root);
        let query = Query::parse(query).map_err(|error| error.to_string())?;
        let place = Place {
            ty,
            storage: Storage::Memory(Address::new(address)),
        };
        let backend = &mut self.backend;
        let mut read = |address, len| Ok(backend.read_memory(address, len)?);
        let mut formatter = ValueFormatter::reading(&self.types, RunTimeEndian::Little, options.format, &mut read);
        run(&query, place, &self.types, &options, &mut formatter).map_err(|error| error.to_string())
    }
}

fn summaries(output: &Output) -> Vec<(String, String)>
{
    match output {
        Output::Items(items) => items.iter().map(|item| (item.name.clone(), item.summary.clone())).collect(),
        Output::Extreme(Some(item)) | Output::Root(item) => vec![(item.name.clone(), item.summary.clone())],
        _ => panic!("not nodes"),
    }
}

fn count(output: &Output) -> u64
{
    match output {
        Output::Count(count) => *count,
        _ => panic!("not a count"),
    }
}

fn pairs(text: &[(&str, &str)]) -> Vec<(String, String)>
{
    text.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

/// A budget no test reaches by time, so results do not depend on the machine's speed.
fn untimed() -> QueryOptions
{
    QueryOptions {
        budget: QueryBudget {
            max_time: Duration::from_secs(3600),
            ..QueryBudget::DEFAULT
        },
        ..QueryOptions::default()
    }
}

#[test]
fn len_reads_the_header_without_visiting()
{
    let mut f = fixture();
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | len", untimed());
    assert_eq!(count(&outcome.value), RESULT_COUNT);
    assert_eq!((outcome.visited, outcome.total), (0, Some(RESULT_COUNT)));
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | where .id == 3 | len", untimed());
    assert_eq!(count(&outcome.value), 2, "after a stage, len counts what reached it");
}

#[test]
fn variants_counts_each_variant()
{
    let mut f = fixture();
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | variants", untimed());
    let Output::Variants(counts, other) = outcome.value else {
        panic!("variants");
    };
    assert_eq!(counts, [("Ok".to_owned(), 2996), ("Err".to_owned(), 4)]);
    assert_eq!(other, 0);
    assert_eq!((outcome.visited, outcome.exceeded), (RESULT_COUNT, None));
}

#[test]
fn where_is_filters_by_variant_and_count_counts()
{
    let mut f = fixture();
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | where is Err", untimed());
    assert_eq!(
        summaries(&outcome.value),
        pairs(&[
            ("[749]", "Err(749)"),
            ("[1499]", "Err(1499)"),
            ("[2249]", "Err(2249)"),
            ("[2999]", "Err(2999)")
        ])
    );
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | where is q::Res::Ok | count", untimed());
    assert_eq!(count(&outcome.value), 2996);
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | where .res is Err | map .id", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[1]", "3"), ("[3]", "3"), ("[5]", "5")]));
}

#[test]
fn first_and_slice_select_positions_without_visiting_the_rest()
{
    let mut f = fixture();
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | slice 2998..", untimed());
    assert_eq!(
        summaries(&outcome.value),
        pairs(&[("[2998]", "Ok(2998)"), ("[2999]", "Err(2999)")])
    );
    assert_eq!(outcome.visited, 2);
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | first 2", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[0]", "Ok(0)"), ("[1]", "Ok(1)")]));
    assert_eq!(outcome.visited, 2);
    // After a filter, `first` stops the walk once it has its elements.
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | where is Err | first 1", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[749]", "Err(749)")]));
    assert_eq!(outcome.visited, 750);
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | map .id | slice 1..3", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[1]", "3"), ("[2]", "9")]));
    assert_eq!(outcome.visited, 3);
}

#[test]
fn map_projects_and_keeps_failures_unavailable()
{
    let mut f = fixture();
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | first 2 | map .res.0", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[0]", "70"), ("[1]", "30")]));
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | first 1 | map .nope", untimed());
    let Output::Items(items) = &outcome.value else {
        panic!("items");
    };
    assert_eq!(items[0].unavailable.as_deref(), Some("`.nope`: no field `nope` in q::Pair"));
    assert_eq!(items[0].summary, "<unavailable: `.nope`: no field `nope` in q::Pair>");
}

#[test]
fn where_compares_and_skips_elements_it_cannot_compare()
{
    let mut f = fixture();
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | where .id >= 7 | map .id", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[0]", "7"), ("[2]", "9"), ("[4]", "12")]));
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | where .res == 1 | count", untimed());
    assert_eq!(count(&outcome.value), 0);
    assert_eq!(outcome.skipped, 6);
    let error = outcome.first_error.expect("a reason");
    assert!(error.starts_with("[0]: unsupported type q::Res"), "{error}");
}

#[test]
fn min_max_keys_and_a_pointer_to_the_collection()
{
    let mut f = fixture();
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | map .id | min", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[1]", "3")]), "ties keep the first");
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | map .id | max", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[4]", "12")]));
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | max", untimed());
    assert!(matches!(outcome.value, Output::Extreme(None)));
    assert_eq!(outcome.skipped, 6, "a struct has no order");
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p | first 1 | keys", untimed());
    assert!(matches!(&outcome.value, Output::Keys(keys) if keys == &["[0]"]));
    // A struct's elements are its fields.
    let outcome = f.run("q::Pair", PAIRS, "p | keys", untimed());
    assert!(matches!(&outcome.value, Output::Keys(keys) if keys == &["id", "res"]));
    // A reference to the array is followed.
    let outcome = f.run("&[q::Pair; 6]", POINTER, "p | map .id | max", untimed());
    assert_eq!(summaries(&outcome.value), pairs(&[("[4]", "12")]));
    let outcome = f.run("[q::Pair; 6]", PAIRS, "p", untimed());
    assert_eq!(summaries(&outcome.value)[0].0, "p");
    let error = f.try_run("u32", PAIRS, "x | count", untimed()).err().expect("a scalar");
    assert_eq!(error, "`x`: u32 has no elements");
}

#[test]
fn an_element_budget_stops_with_a_partial_result_and_a_cursor_to_resume()
{
    let mut f = fixture();
    let mut options = untimed();
    options.budget.max_visited = 1000;
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | variants", options);
    let Output::Variants(counts, _) = &outcome.value else {
        panic!("variants");
    };
    assert_eq!(counts, &[("Ok".to_owned(), 999), ("Err".to_owned(), 1)]);
    let exceeded = outcome.exceeded.expect("over budget");
    assert_eq!((exceeded.limit, exceeded.cursor), (BudgetLimit::Elements, 1000));
    assert_eq!((outcome.visited, outcome.total), (1000, Some(RESULT_COUNT)));

    options.start = exceeded.cursor;
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | where is Err", options);
    assert_eq!(
        summaries(&outcome.value),
        pairs(&[("[1499]", "Err(1499)")]),
        "the second run starts at the cursor"
    );
    assert_eq!(outcome.exceeded.map(|exceeded| exceeded.cursor), Some(2000));
}

#[test]
fn byte_and_time_budgets_stop_the_walk()
{
    let mut f = fixture();
    let mut options = untimed();
    options.budget.max_bytes = 64;
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | where is Err | count", options);
    let exceeded = outcome.exceeded.expect("over the byte budget");
    assert_eq!(exceeded.limit, BudgetLimit::Bytes);
    assert!(outcome.visited < RESULT_COUNT, "{}", outcome.visited);
    assert_eq!(exceeded.cursor, outcome.visited);

    let mut options = QueryOptions::default();
    options.budget.max_time = Duration::ZERO;
    let outcome = f.run("[q::Res; 3000]", RESULTS, "r | count", options);
    assert_eq!(outcome.exceeded.map(|exceeded| exceeded.limit), Some(BudgetLimit::Time));
    assert_eq!((count(&outcome.value), outcome.visited), (0, 0));
}

#[test]
fn a_corrupt_length_is_cut_by_the_default_element_budget()
{
    let mut f = fixture();
    let outcome = f.run("[u32; huge]", HUGE, "h | count", untimed());
    assert_eq!(outcome.total, Some(1 << 40));
    assert_eq!(count(&outcome.value), QueryBudget::DEFAULT.max_visited);
    let exceeded = outcome.exceeded.expect("over budget");
    assert_eq!((exceeded.limit, exceeded.cursor), (BudgetLimit::Elements, 100_000));
    // Unbacked elements are skipped, not fatal.
    let outcome = f.run("[u32; huge]", HUGE, "h | slice 10..30 | where == 0 | count", untimed());
    assert_eq!(count(&outcome.value), 6, "16 zero bytes back elements 10..16");
    assert_eq!(outcome.skipped, 14);
    let formatted = FormatOptions::default();
    assert_eq!(untimed().format, formatted);
}
