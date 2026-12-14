//! The checked-in sample image the benches read: `benches/data/sample.mock`.
//!
//! It is a [`MockObjectFile`] (the neutral test format): one segment at [`FILE_BASE`],
//! loaded at [`LOAD_ADDRESS`] (slid by [`SLIDE`]), holding:
//!
//! - DWARF 4 from [`UNITS`] compilation units (`src/m<u>.rs`), each with
//!   [`FUNCTIONS_PER_UNIT`] functions `bench::m<u>::f<f>` and one line-table row per
//!   instruction ([`ROWS_PER_FUNCTION`] lines per function in units `0..LARGE_SEQ_UNIT`,
//!   and [`LARGE_SEQ_ROWS_PER_FUNCTION`] lines per function in [`LARGE_SEQ_UNIT`] to
//!   exercise a large multi-function `LineSequence`);
//! - in unit 0, the types the value benches format: `bench::Point { x: i64, y: i64 }`,
//!   `bench::Color` (a C-like enumeration), `bench::Segment { a: Point, b: Point, tag:
//!   u32, color: Color }`, the array `[bench::Point; 16]`, `alloc::vec::Vec<bench::Point>`,
//!   and the static `bench::POINTS_VEC` at [`STATIC_POINTS_VEC`];
//! - an `eh_frame` with one FDE for [`RECURSIVE`] (`CFA = sp + 16`, return address at
//!   `CFA - 8`) and an unwind hint naming that FDE, so the unwind bench takes the hinted
//!   CFI path a real arm64 image takes.
//!
//! [`generate`] writes the bytes. The file is checked in so a run measures fixed input;
//! [`load`] fails when it no longer matches the generator, and
//! `FERROS_BENCH_REGENERATE=1 just bench-micro` rewrites it.

use std::path::PathBuf;

use ferros_core::objfile::mock::MockObjectFile;
use ferros_core::objfile::{DwarfSection, UnwindHint};
use gimli::write::{
    Address as DwarfAddress, AttributeValue as Attr, Dwarf, DwarfUnit, EndianVec, LineProgram, LineString, Sections, Unit,
    UnitEntryId,
};
use gimli::{Encoding, Format, LineEncoding, LittleEndian};

/// Link-time address of the image's one segment.
pub const FILE_BASE: u64 = 0x1_0000_0000;
/// ASLR slide applied at load.
pub const SLIDE: u64 = 0x4000;
/// Runtime address of the image.
pub const LOAD_ADDRESS: u64 = FILE_BASE + SLIDE;
/// Size of the segment.
pub const SEGMENT_SIZE: u64 = 0x10_0000;
/// File address of the first function.
const CODE_START: u64 = FILE_BASE + 0x1_0000;
/// File address of `eh_frame`.
const EH_FRAME_AT: u64 = FILE_BASE + 0x1000;
/// File address of the static `bench::POINTS_VEC` header.
pub const STATIC_POINTS_VEC: u64 = FILE_BASE + 0x2000;
/// Runtime address of the static `bench::POINTS_VEC` header.
pub const RUNTIME_STATIC_POINTS_VEC: u64 = STATIC_POINTS_VEC + SLIDE;

/// Compilation units.
pub const UNITS: u64 = 64;
/// Unit with a larger multi-function `LineSequence` for `statement_at_address_large_seq`.
pub const LARGE_SEQ_UNIT: u64 = UNITS - 1;
/// Functions in each unit.
pub const FUNCTIONS_PER_UNIT: u64 = 32;
/// Bytes of code per function in regular units.
pub const FUNCTION_SIZE: u64 = 0x80;
/// Line-table rows (and source lines) per function in regular units: one per 4-byte instruction.
pub const ROWS_PER_FUNCTION: u64 = FUNCTION_SIZE / 4;
/// Line-table rows per function in [`LARGE_SEQ_UNIT`].
pub const LARGE_SEQ_ROWS_PER_FUNCTION: u64 = 128;
/// Bytes of code per function in [`LARGE_SEQ_UNIT`].
pub const LARGE_SEQ_FUNCTION_SIZE: u64 = LARGE_SEQ_ROWS_PER_FUNCTION * 4;
/// First source line of a unit's first function.
const FIRST_LINE: u64 = 10;

/// File address of function `f` of unit `u`.
pub const fn function_address(unit: u64, function: u64) -> u64
{
    if unit < LARGE_SEQ_UNIT {
        CODE_START + (unit * FUNCTIONS_PER_UNIT + function) * FUNCTION_SIZE
    } else {
        let base = CODE_START + LARGE_SEQ_UNIT * FUNCTIONS_PER_UNIT * FUNCTION_SIZE;
        base + ((unit - LARGE_SEQ_UNIT) * FUNCTIONS_PER_UNIT + function) * LARGE_SEQ_FUNCTION_SIZE
    }
}

/// Runtime address of function `f` of unit `u`.
pub const fn runtime_function(unit: u64, function: u64) -> u64
{
    function_address(unit, function) + SLIDE
}

/// Source line of row `row` of function `f` in a regular unit (lines are numbered per unit).
pub const fn line_of(function: u64, row: u64) -> u64
{
    line_of_with_rows(function, row, ROWS_PER_FUNCTION)
}

/// Source line of row `row` of function `f` for a unit with `rows_per_function` rows per function.
const fn line_of_with_rows(function: u64, row: u64, rows_per_function: u64) -> u64
{
    FIRST_LINE + function * (rows_per_function + 2) + row
}

/// File address of the function the unwind bench recurses through (in the middle of the
/// image, so hint and FDE lookups are not trivially the first entry).
pub const RECURSIVE: u64 = function_address(UNITS / 2, 7);

const ENCODING: Encoding = Encoding {
    format: Format::Dwarf32,
    version: 4,
    address_size: 8,
};

/// Where the checked-in sample lives.
pub fn path() -> PathBuf
{
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("benches/data/sample.mock")
}

/// The sample's path, after checking that the checked-in bytes are what [`generate`]
/// writes (rewriting them under `FERROS_BENCH_REGENERATE=1`).
///
/// # Panics
/// When the file is missing or stale and regeneration was not asked for.
pub fn load() -> PathBuf
{
    let path = path();
    let expected = generate();
    if std::env::var_os("FERROS_BENCH_REGENERATE").is_some_and(|value| value != "0") {
        std::fs::write(&path, &expected).expect("write the bench sample");
        eprintln!("wrote {} ({} bytes)", path.display(), expected.len());
    }
    let actual = std::fs::read(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{} is missing or stale; rewrite it with `FERROS_BENCH_REGENERATE=1 just bench-micro`",
        path.display()
    );
    path
}

/// The sample's bytes.
pub fn generate() -> Vec<u8>
{
    let mut dwarf = Dwarf::new();
    for unit in 0..UNITS {
        dwarf.units.add(code_unit(unit));
    }
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let mut file = MockObjectFile::new(FILE_BASE, SEGMENT_SIZE)
        .with_eh_frame(EH_FRAME_AT, &eh_frame())
        .with_hint(RECURSIVE, UnwindHint::Cfi { eh_frame_offset: 24 })
        .with_hint(
            RECURSIVE + FUNCTION_SIZE,
            UnwindHint::Leaf {
                stack_size: 0,
                saved: ferros_core::objfile::SavedRegisterSlots::default(),
            },
        );
    sections
        .for_each(|id, data| {
            if let Some(section) = DwarfSection::from_name(id.name())
                && !data.slice().is_empty()
            {
                file = std::mem::replace(&mut file, MockObjectFile::new(0, 0)).with_dwarf(section, data.slice());
            }
            Ok::<_, ()>(())
        })
        .expect("collect DWARF");
    debug_assert!(sections.get(gimli::SectionId::DebugInfo).is_some());
    file.to_bytes()
}

/// Unit `u`: its line program, functions and (in unit 0) the value types.
fn code_unit(unit: u64) -> Unit
{
    let file_name = format!("src/m{unit}.rs");
    let mut program = LineProgram::new(
        ENCODING,
        LineEncoding::default(),
        LineString::String(b"/bench".to_vec()),
        None,
        LineString::String(file_name.clone().into_bytes()),
        None,
    );
    let directory = program.default_directory();
    let file = program.add_file(LineString::String(file_name.clone().into_bytes()), directory, None);
    let rows_per_function = if unit == LARGE_SEQ_UNIT {
        LARGE_SEQ_ROWS_PER_FUNCTION
    } else {
        ROWS_PER_FUNCTION
    };
    let function_size = rows_per_function * 4;
    let start = function_address(unit, 0);
    let end = function_address(unit, FUNCTIONS_PER_UNIT);
    program.begin_sequence(Some(DwarfAddress::Constant(start)));
    for function in 0..FUNCTIONS_PER_UNIT {
        for row in 0..rows_per_function {
            let address = function_address(unit, function) + row * 4;
            let line = program.row();
            line.address_offset = address - start;
            line.file = file;
            line.line = line_of_with_rows(function, row, rows_per_function);
            line.is_statement = true;
            program.generate_row();
        }
    }
    program.end_sequence(end - start);

    let mut dwarf = DwarfUnit::new(ENCODING);
    dwarf.unit.line_program = program;
    let unit_entry = &mut dwarf.unit;
    let root = unit_entry.root();
    let entry = unit_entry.get_mut(root);
    entry.set(gimli::DW_AT_name, Attr::String(file_name.into_bytes()));
    entry.set(gimli::DW_AT_comp_dir, Attr::String(b"/bench".to_vec()));
    entry.set(gimli::DW_AT_language, Attr::Language(gimli::DW_LANG_Rust));
    entry.set(
        gimli::DW_AT_producer,
        Attr::String(b"clang LLVM (rustc version 1.100.0 (0123456789 2026-01-01))".to_vec()),
    );
    entry.set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(start)));
    entry.set(gimli::DW_AT_high_pc, Attr::Udata(end - start));

    let bench = unit_entry.add(root, gimli::DW_TAG_namespace);
    unit_entry
        .get_mut(bench)
        .set(gimli::DW_AT_name, Attr::String(b"bench".to_vec()));
    let module = unit_entry.add(bench, gimli::DW_TAG_namespace);
    unit_entry
        .get_mut(module)
        .set(gimli::DW_AT_name, Attr::String(format!("m{unit}").into_bytes()));
    for function in 0..FUNCTIONS_PER_UNIT {
        let id = unit_entry.add(module, gimli::DW_TAG_subprogram);
        let entry = unit_entry.get_mut(id);
        entry.set(gimli::DW_AT_name, Attr::String(format!("f{function}").into_bytes()));
        entry.set(
            gimli::DW_AT_linkage_name,
            Attr::String(format!("bench::m{unit}::f{function}").into_bytes()),
        );
        entry.set(
            gimli::DW_AT_low_pc,
            Attr::Address(DwarfAddress::Constant(function_address(unit, function))),
        );
        entry.set(gimli::DW_AT_high_pc, Attr::Udata(function_size));
        entry.set(
            gimli::DW_AT_decl_line,
            Attr::Udata(line_of_with_rows(function, 0, rows_per_function)),
        );
    }
    if unit == 0 {
        value_types(&mut dwarf.unit, bench);
    }
    dwarf.unit
}

fn named(unit: &mut Unit, parent: UnitEntryId, tag: gimli::DwTag, name: &str, size: u64) -> UnitEntryId
{
    let id = unit.add(parent, tag);
    let entry = unit.get_mut(id);
    entry.set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
    entry.set(gimli::DW_AT_byte_size, Attr::Udata(size));
    id
}

fn base(unit: &mut Unit, name: &str, size: u64, encoding: gimli::DwAte) -> UnitEntryId
{
    let root = unit.root();
    let id = named(unit, root, gimli::DW_TAG_base_type, name, size);
    unit.get_mut(id).set(gimli::DW_AT_encoding, Attr::Encoding(encoding));
    id
}

fn member(unit: &mut Unit, parent: UnitEntryId, name: &str, ty: UnitEntryId, offset: u64)
{
    let id = unit.add(parent, gimli::DW_TAG_member);
    let entry = unit.get_mut(id);
    entry.set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
    entry.set(gimli::DW_AT_type, Attr::UnitRef(ty));
    entry.set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
}

/// `Point`, `Color`, `Segment`, `[Point; 16]`, `Vec<Point>`, and `static POINTS_VEC`.
fn value_types(unit: &mut Unit, bench: UnitEntryId)
{
    let i64_ty = base(unit, "i64", 8, gimli::DW_ATE_signed);
    let u32_ty = base(unit, "u32", 4, gimli::DW_ATE_unsigned);
    let u8_ty = base(unit, "u8", 1, gimli::DW_ATE_unsigned);
    let usize_ty = base(unit, "usize", 8, gimli::DW_ATE_unsigned);

    let point = named(unit, bench, gimli::DW_TAG_structure_type, "Point", 16);
    member(unit, point, "x", i64_ty, 0);
    member(unit, point, "y", i64_ty, 8);

    let color = named(unit, bench, gimli::DW_TAG_enumeration_type, "Color", 1);
    unit.get_mut(color).set(gimli::DW_AT_type, Attr::UnitRef(u8_ty));
    for (value, name) in [(0_u64, "Red"), (1, "Green"), (2, "Blue")] {
        let id = unit.add(color, gimli::DW_TAG_enumerator);
        let entry = unit.get_mut(id);
        entry.set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        entry.set(gimli::DW_AT_const_value, Attr::Udata(value));
    }

    let segment = named(unit, bench, gimli::DW_TAG_structure_type, "Segment", 40);
    member(unit, segment, "a", point, 0);
    member(unit, segment, "b", point, 16);
    member(unit, segment, "tag", u32_ty, 32);
    member(unit, segment, "color", color, 36);

    let root = unit.root();
    let array = unit.add(root, gimli::DW_TAG_array_type);
    unit.get_mut(array).set(gimli::DW_AT_type, Attr::UnitRef(point));
    let range = unit.add(array, gimli::DW_TAG_subrange_type);
    unit.get_mut(range).set(gimli::DW_AT_count, Attr::Udata(16));

    let point_ptr = unit.add(root, gimli::DW_TAG_pointer_type);
    unit.get_mut(point_ptr).set(gimli::DW_AT_type, Attr::UnitRef(point));
    unit.get_mut(point_ptr).set(gimli::DW_AT_byte_size, Attr::Udata(8));

    let alloc_ns = unit.add(root, gimli::DW_TAG_namespace);
    unit.get_mut(alloc_ns).set(gimli::DW_AT_name, Attr::String(b"alloc".to_vec()));
    let raw_vec_ns = unit.add(alloc_ns, gimli::DW_TAG_namespace);
    unit.get_mut(raw_vec_ns)
        .set(gimli::DW_AT_name, Attr::String(b"raw_vec".to_vec()));
    let raw_vec = named(unit, raw_vec_ns, gimli::DW_TAG_structure_type, "RawVec<bench::Point>", 16);
    member(unit, raw_vec, "ptr", point_ptr, 0);
    member(unit, raw_vec, "cap", usize_ty, 8);

    let vec_ns = unit.add(alloc_ns, gimli::DW_TAG_namespace);
    unit.get_mut(vec_ns).set(gimli::DW_AT_name, Attr::String(b"vec".to_vec()));
    let vec_ty = named(unit, vec_ns, gimli::DW_TAG_structure_type, "Vec<bench::Point>", 24);
    let t_param = unit.add(vec_ty, gimli::DW_TAG_template_type_parameter);
    unit.get_mut(t_param).set(gimli::DW_AT_name, Attr::String(b"T".to_vec()));
    unit.get_mut(t_param).set(gimli::DW_AT_type, Attr::UnitRef(point));
    member(unit, vec_ty, "buf", raw_vec, 0);
    member(unit, vec_ty, "len", usize_ty, 16);

    let var = unit.add(bench, gimli::DW_TAG_variable);
    let mut loc = gimli::write::Expression::new();
    loc.op_addr(DwarfAddress::Constant(STATIC_POINTS_VEC));
    let entry = unit.get_mut(var);
    entry.set(gimli::DW_AT_name, Attr::String(b"POINTS_VEC".to_vec()));
    entry.set(gimli::DW_AT_type, Attr::UnitRef(vec_ty));
    entry.set(gimli::DW_AT_location, Attr::Exprloc(loc));
}

fn push_u32(bytes: &mut Vec<u8>, value: u32)
{
    bytes.extend_from_slice(&value.to_le_bytes());
}

/// A CIE (`zR`, FDE pointers `DW_EH_PE_pcrel | sdata4`) and one FDE at offset 24 for
/// [`RECURSIVE`]: `CFA = sp + 16`, return address (`x30`) at `CFA - 8`.
fn eh_frame() -> Vec<u8>
{
    let mut bytes = Vec::new();
    push_u32(&mut bytes, 20); // length
    push_u32(&mut bytes, 0); // CIE id
    bytes.push(1); // version
    bytes.extend_from_slice(b"zR\0");
    bytes.push(4); // code alignment
    bytes.push(0x78); // data alignment -8
    bytes.push(30); // return address register
    bytes.push(1); // augmentation data length
    bytes.push(0x1b); // FDE pointer encoding
    bytes.extend_from_slice(&[0x0c, 31, 0]); // DW_CFA_def_cfa sp, 0
    bytes.extend_from_slice(&[0; 4]); // DW_CFA_nop padding

    let offset = bytes.len() as u64;
    let pc_begin_field = EH_FRAME_AT + offset + 8;
    let pc_begin = i32::try_from(i128::from(RECURSIVE) - i128::from(pc_begin_field)).expect("pc-relative");
    push_u32(&mut bytes, 20); // length
    push_u32(&mut bytes, u32::try_from(offset + 4).expect("CIE pointer"));
    bytes.extend_from_slice(&pc_begin.to_le_bytes());
    push_u32(&mut bytes, u32::try_from(FUNCTION_SIZE).expect("size"));
    bytes.push(0); // augmentation data length
    bytes.extend_from_slice(&[0x0c, 31, 16]); // DW_CFA_def_cfa sp, 16
    bytes.extend_from_slice(&[0x9e, 1]); // DW_CFA_offset x30, cfa - 8
    bytes.extend_from_slice(&[0; 2]);
    push_u32(&mut bytes, 0); // terminator
    bytes
}
