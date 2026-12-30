//! Public variable inspection over synthetic DWARF and a stopped mock process.

use std::io::Write as _;

use ferros_core::backend::mock::{MockBackend, MockCall, MockStop, arm64_registers};
use ferros_core::backend::{ImageRole, LaunchSpec, LoadedImage, StopEvent};
use ferros_core::error::DebuggerError;
use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat, MockObjectImage};
use ferros_core::objfile::{ByteOrder, DwarfSection};
use ferros_core::symbols::ImageDescriptor;
use ferros_core::test_util::{PrettyPrinter, Type, TypeKind, TypeTable, ValueFormatter, ValueView};
use ferros_core::types::{Address, BuildIdentity, FrameKind, SymbolName};
use ferros_core::values::{DwarfError, FormatOptions, Path, Unavailable, ValueLocation};
use ferros_core::{Session, SymbolCache};
use gimli::write::{
    Address as DwarfAddress, AttributeValue as Attr, Dwarf, DwarfUnit, EndianVec, Expression, LineProgram, LineString,
    Range, RangeList, Reference, Sections, Unit, UnitEntryId, Writer as _,
};
use gimli::{DwTag, Encoding, Format, LineEncoding, LittleEndian};

use crate::backend_mock::helpers::{RemoveOnDrop, THREAD};

pub(crate) const BASE: u64 = 0x1_0000_0000;
pub(crate) const PC: u64 = BASE + 0x108;
const IMAGE_SIZE: u64 = 0x1000;

/// The written section the engine names `section`.
fn written(sections: &Sections<EndianVec<LittleEndian>>, section: DwarfSection) -> Option<&[u8]>
{
    let mut found = None;
    sections
        .for_each(|id, data| {
            if id.name() == section.name() && !data.slice().is_empty() {
                found = Some(data.slice());
            }
            Ok::<_, ()>(())
        })
        .expect("visit sections");
    found
}

fn session(dwarf: &mut DwarfUnit, omit: Option<DwarfSection>) -> (Session, RemoveOnDrop)
{
    let (session, _, cleanup) = session_with(dwarf, omit, |backend| backend);
    (session, cleanup)
}

/// [`session`], with `extra` adding regions and images to the backend, which is returned too.
pub(crate) fn session_with(
    dwarf: &mut DwarfUnit,
    omit: Option<DwarfSection>,
    extra: impl FnOnce(MockBackend) -> MockBackend,
) -> (Session, MockBackend, RemoveOnDrop)
{
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");
    session_with_sections(&sections, omit, extra)
}

pub(crate) fn session_with_sections(
    sections: &Sections<EndianVec<LittleEndian>>,
    omit: Option<DwarfSection>,
    extra: impl FnOnce(MockBackend) -> MockBackend,
) -> (Session, MockBackend, RemoveOnDrop)
{
    let mut image = MockObjectFile::new(BASE, IMAGE_SIZE);
    for &id in ferros_core::objfile::DWARF_SECTIONS {
        if Some(id) != omit
            && let Some(data) = written(sections, id)
        {
            image = image.with_dwarf(id, data);
        }
    }
    session_with_object(&image, extra)
}

fn session_with_object(
    image: &MockObjectFile,
    extra: impl FnOnce(MockBackend) -> MockBackend,
) -> (Session, MockBackend, RemoveOnDrop)
{
    let (mut file, path) = ferros_tests::scratch::create_file("ferros-mock-values", ".mock");
    file.write_all(&image.to_bytes()).expect("write mock image");
    drop(file);
    let cleanup = RemoveOnDrop(vec![path.clone()]);

    let base = Address::new(BASE);
    let mut bytes = MockObjectImage::new(0..1, 0, 0).with_mapping(BASE, IMAGE_SIZE).header_bytes();
    bytes.resize(usize::try_from(IMAGE_SIZE).unwrap(), 0);
    let mut registers = arm64_registers();
    registers.pc = Address::new(PC);
    registers.general[0] = 7;
    let backend = MockBackend::new()
        .with_thread(THREAD, registers)
        .with_region(base, "r-x", bytes)
        .with_image(LoadedImage {
            path,
            load_address: base,
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        });
    let backend = extra(backend);
    let mut session = Session::new(Box::new(backend.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("mock launch");
    (session, backend, cleanup)
}

pub(crate) fn dwarf_function(name: Option<&str>) -> (DwarfUnit, UnitEntryId, UnitEntryId)
{
    dwarf_function_for_version(4, name)
}

fn dwarf_function_for_version(version: u16, name: Option<&str>) -> (DwarfUnit, UnitEntryId, UnitEntryId)
{
    let mut dwarf = DwarfUnit::new(Encoding {
        format: Format::Dwarf32,
        version,
        address_size: 8,
    });
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(root)
        .set(gimli::DW_AT_language, Attr::Language(gimli::DW_LANG_Rust));
    unit.get_mut(root)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x100)));
    unit.get_mut(root).set(gimli::DW_AT_high_pc, Attr::Udata(0x30));
    let function = unit.add(root, gimli::DW_TAG_subprogram);
    if let Some(name) = name {
        unit.get_mut(function)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
    }
    unit.get_mut(function)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x100)));
    unit.get_mut(function).set(gimli::DW_AT_high_pc, Attr::Udata(0x20));
    let byte = unit.add(root, gimli::DW_TAG_base_type);
    unit.get_mut(byte).set(gimli::DW_AT_name, Attr::String(b"u8".to_vec()));
    unit.get_mut(byte).set(gimli::DW_AT_byte_size, Attr::Udata(1));
    (dwarf, function, byte)
}

pub(crate) fn variable(unit: &mut Unit, parent: UnitEntryId, tag: DwTag, name: Attr, ty: UnitEntryId) -> UnitEntryId
{
    let id = unit.add(parent, tag);
    unit.get_mut(id).set(gimli::DW_AT_name, name);
    unit.get_mut(id).set(gimli::DW_AT_type, Attr::UnitRef(ty));
    id
}

pub(crate) fn local(unit: &mut Unit, parent: UnitEntryId, name: &str, ty: UnitEntryId, expression: Expression)
{
    let id = variable(
        unit,
        parent,
        gimli::DW_TAG_variable,
        Attr::String(name.as_bytes().to_vec()),
        ty,
    );
    unit.get_mut(id).set(gimli::DW_AT_location, Attr::Exprloc(expression));
}

pub(crate) fn register_location() -> Expression
{
    let mut expression = Expression::new();
    expression.op_reg(gimli::Register(0));
    expression
}

fn index_type(unit: &mut Unit, encoding: gimli::DwAte, byte_size: u64) -> UnitEntryId
{
    let ty = unit.add(unit.root(), gimli::DW_TAG_base_type);
    unit.get_mut(ty).set(gimli::DW_AT_encoding, Attr::Encoding(encoding));
    unit.get_mut(ty).set(gimli::DW_AT_byte_size, Attr::Udata(byte_size));
    ty
}

fn array_with_bounds(
    unit: &mut Unit,
    element: UnitEntryId,
    index: Option<UnitEntryId>,
    lower: Attr,
    upper: Attr,
) -> UnitEntryId
{
    let array = unit.add(unit.root(), gimli::DW_TAG_array_type);
    unit.get_mut(array).set(gimli::DW_AT_type, Attr::UnitRef(element));
    let range = unit.add(array, gimli::DW_TAG_subrange_type);
    let entry = unit.get_mut(range);
    if let Some(index) = index {
        entry.set(gimli::DW_AT_type, Attr::UnitRef(index));
    }
    entry.set(gimli::DW_AT_lower_bound, lower);
    entry.set(gimli::DW_AT_upper_bound, upper);
    array
}

#[test]
fn overlapping_unit_bounds_without_aranges_use_the_subprogram_range()
{
    let (mut decoy, wrong, wrong_byte) = dwarf_function(Some("decoy"));
    decoy
        .unit
        .get_mut(decoy.unit.root())
        .set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    decoy
        .unit
        .get_mut(wrong)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x200)));
    local(&mut decoy.unit, wrong, "wrong", wrong_byte, register_location());

    let (mut actual, right, right_byte) = dwarf_function(Some("owner"));
    let ranges = actual.unit.ranges.add(RangeList(vec![
        Range::OffsetPair { begin: 0, end: 0x10 },
        Range::OffsetPair { begin: 0x20, end: 0x30 },
    ]));
    let function = actual.unit.get_mut(right);
    function.delete(gimli::DW_AT_high_pc);
    function.set(gimli::DW_AT_ranges, Attr::RangeListRef(ranges));
    local(&mut actual.unit, right, "right", right_byte, register_location());
    // Both subprograms have the same unit-relative DIE offset. The decoy's
    // bounding range ends first and contains the PC, but its subprogram does not.
    let mut dwarf = Dwarf::new();
    dwarf.units.add(decoy.unit);
    dwarf.units.add(actual.unit);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let vars = session.selected_frame_variables().expect("read locals");
    assert_eq!(vars.len(), 1);
    assert_eq!(vars[0].name, "right");
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(&[7][..]));
}

#[test]
fn partial_aranges_preserve_locals_in_the_rest_of_the_unit()
{
    let (mut dwarf, second, byte) = dwarf_function(Some("second"));
    local(&mut dwarf.unit, second, "second_local", byte, register_location());
    let first = dwarf.unit.add(dwarf.unit.root(), gimli::DW_TAG_subprogram);
    let entry = dwarf.unit.get_mut(first);
    entry.set(gimli::DW_AT_name, Attr::String(b"first".to_vec()));
    entry.set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x120)));
    entry.set(gimli::DW_AT_high_pc, Attr::Udata(0x10));

    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).unwrap();
    // A DWARF32 aranges set for CU 0. It lists first's range but omits second's.
    let mut aranges = EndianVec::new(LittleEndian);
    aranges.write_u32(44).unwrap();
    aranges.write_u16(2).unwrap();
    aranges.write_u32(0).unwrap();
    aranges.write_u8(8).unwrap();
    aranges.write_u8(0).unwrap();
    aranges.write_u32(0).unwrap();
    for word in [BASE + 0x120, 0x10, 0, 0] {
        aranges.write_u64(word).unwrap();
    }

    let mut image = MockObjectFile::new(BASE, IMAGE_SIZE).with_dwarf(DwarfSection::DebugAranges, aranges.slice());
    for id in [DwarfSection::DebugInfo, DwarfSection::DebugAbbrev] {
        image = image.with_dwarf(id, written(&sections, id).unwrap());
    }
    let (mut session, _, _image) = session_with_object(&image, |backend| backend);
    let frame = session.selected_stack_frame().expect("stack frame");
    let vars = session.selected_frame_variables().expect("locals outside aranges");
    assert_eq!(vars.first().map(|var| var.name.as_str()), Some("second_local"));
    assert!(frame.symbol.is_some_and(|name| name.raw() == "second"));
}

#[test]
fn mock_object_preserves_the_debug_info_section_kind()
{
    // The kind is persisted immediately after the 32-byte mock file header.
    let file = MockObjectFile::new(BASE, IMAGE_SIZE).with_dwarf(DwarfSection::DebugInfo, &[1]);
    assert_eq!(file.to_bytes()[32..40], 2_u64.to_le_bytes());
}

#[test]
fn engine_names_every_dwarf_section_it_reads()
{
    for &section in ferros_core::objfile::DWARF_SECTIONS {
        assert_eq!(DwarfSection::from_name(section.name()), Some(section), "{section:?}");
    }
    assert_eq!(DwarfSection::from_name(".debug_info"), Some(DwarfSection::DebugInfo));
    assert_eq!(DwarfSection::from_name(".eh_frame"), None);
}

#[test]
fn variable_offsets_are_the_written_debug_info_offsets()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    local(&mut dwarf.unit, function, "first", byte, register_location());
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");
    let (variable_die, type_die) = {
        let read = gimli::Dwarf::load(|id| {
            let bytes = sections.get(id).map_or(&[][..], EndianVec::slice);
            Ok::<_, gimli::Error>(gimli::EndianSlice::new(bytes, LittleEndian))
        })
        .expect("read synthetic DWARF");
        let header = read.units().next().expect("read unit").expect("one unit");
        let unit = read.unit(header).expect("load unit");
        let mut entries = unit.entries();
        let (mut variable_die, mut type_die) = (None, None);
        while let Some((_, entry)) = entries.next_dfs().expect("read DIE") {
            let at = entry.offset().to_debug_info_offset(&unit.header).expect("in .debug_info").0 as u64;
            match entry.tag() {
                gimli::DW_TAG_variable => variable_die = Some(at),
                gimli::DW_TAG_base_type => type_die = Some(at),
                _ => {}
            }
        }
        (variable_die.expect("variable DIE"), type_die.expect("type DIE"))
    };
    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let vars = session.selected_frame_variables().expect("locals");
    let first = vars.iter().find(|var| var.name == "first").expect("first");
    assert_eq!(first.die_offset(), variable_die);
    assert_eq!(first.type_offset(), Some(type_die));
}

fn corrupt_variable_abbreviation(sections: &mut Sections<EndianVec<LittleEndian>>, unit_offset: usize) -> usize
{
    let die_offset = {
        let dwarf = gimli::Dwarf::load(|id| {
            let bytes = sections.get(id).map_or(&[][..], EndianVec::slice);
            Ok::<_, gimli::Error>(gimli::EndianSlice::new(bytes, LittleEndian))
        })
        .expect("read synthetic DWARF");
        let header = dwarf
            .debug_info
            .header_from_offset(gimli::DebugInfoOffset(unit_offset))
            .expect("unit header");
        let unit = dwarf.unit(header).expect("load unit");
        let mut entries = unit.entries();
        loop {
            let (_, entry) = entries.next_dfs().expect("read DIE").expect("variable");
            if entry.tag() == gimli::DW_TAG_variable {
                break entry.offset().0;
            }
        }
    };
    sections
        .debug_info
        .0
        .write_at(unit_offset + die_offset, &[0x7f])
        .expect("write unknown abbreviation");
    die_offset
}

#[test]
fn corrupt_overlapping_unit_does_not_hide_the_healthy_owner()
{
    let (mut decoy, wrong, wrong_byte) = dwarf_function(Some("decoy"));
    let root = decoy.unit.root();
    decoy.unit.get_mut(root).set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    local(&mut decoy.unit, wrong, "wrong", wrong_byte, register_location());

    let (mut actual, right, right_byte) = dwarf_function(Some("owner"));
    local(&mut actual.unit, right, "right", right_byte, register_location());

    let mut dwarf = Dwarf::new();
    dwarf.units.add(decoy.unit);
    dwarf.units.add(actual.unit);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");
    corrupt_variable_abbreviation(&mut sections, 0);

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let frame = session.selected_stack_frame().expect("selected frame");
    assert_eq!(frame.symbol.as_ref().map(SymbolName::raw), Some("owner"));
    let vars = session.selected_frame_variables().expect("locals from the healthy unit");
    assert_eq!(vars.first().map(|var| var.name.as_str()), Some("right"));
}

#[test]
fn corrupt_inline_frames_do_not_hide_the_healthy_owner()
{
    let (mut decoy, wrong, wrong_byte) = dwarf_function(Some("decoy"));
    let root = decoy.unit.root();
    decoy.unit.get_mut(root).set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    let (_, inline) = add_inline(&mut decoy.unit, wrong, wrong_byte);
    let ranges = decoy
        .unit
        .ranges
        .add(RangeList(vec![Range::OffsetPair { begin: 4, end: 0x14 }]));
    decoy
        .unit
        .get_mut(inline)
        .set(gimli::DW_AT_ranges, Attr::RangeListRef(ranges));

    let (actual, ..) = dwarf_function(Some("owner"));
    let mut dwarf = Dwarf::new();
    dwarf.units.add(decoy.unit);
    dwarf.units.add(actual.unit);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let ranges = sections.debug_ranges.0.take();
    sections
        .debug_ranges
        .0
        .write(&ranges[..1])
        .expect("truncate inline range list");

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let frame = session.selected_stack_frame().expect("selected frame");
    assert_eq!(frame.symbol.as_ref().map(SymbolName::raw), Some("owner"));
}

#[test]
fn corrupt_variable_abbreviation_reports_its_unit_and_die_offsets()
{
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    let mut damaged = [(0, 0); 2];
    for (index, (unit_offset, die_offset)) in damaged.iter_mut().enumerate() {
        let (mut dwarf, owner, byte) = dwarf_function(Some("owner"));
        if index == 0 {
            dwarf
                .unit
                .get_mut(dwarf.unit.root())
                .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x200)));
        }
        local(&mut dwarf.unit, owner, "damaged", byte, register_location());

        *unit_offset = sections.debug_info.0.slice().len();
        dwarf.write(&mut sections).expect("write unit");
        *die_offset = corrupt_variable_abbreviation(&mut sections, *unit_offset);
    }
    let [(unrelated_unit, _), (unit_offset, die_offset)] = damaged;

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let error = session.selected_frame_variables().expect_err("unknown abbreviation");
    let DebuggerError::NoDebugInfo { detail, .. } = error else {
        panic!("{error}")
    };
    assert!(detail.contains("unknown abbreviation code"), "{detail}");
    assert!(
        detail.contains(&format!(
            "unit at .debug_info+{unit_offset:#x}, DIE at unit offset {die_offset:#x}"
        )),
        "{detail}"
    );
    assert!(
        !detail.contains(&format!("unit at .debug_info+{unrelated_unit:#x},")),
        "{detail}"
    );
}

#[test]
fn oversized_piece_is_unavailable_through_session()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let mut ops = EndianVec::new(LittleEndian);
    ops.write_u8(gimli::DW_OP_reg0.0).unwrap();
    ops.write_u8(gimli::DW_OP_piece.0).unwrap();
    ops.write_uleb128(u64::MAX / 8 + 1).unwrap();
    local(&mut dwarf.unit, function, "bad_piece", byte, Expression::raw(ops.into_vec()));

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("locations fail per variable");
    assert_eq!(vars[0].name, "bad_piece");
    assert_eq!(
        vars[0].value.bytes,
        Err(Unavailable::InvalidDwarf(DwarfError::invalid_piece()))
    );
    let formatted = session.format_variable(&vars[0], FormatOptions::default());
    let reason = vars[0].value.bytes.as_ref().unwrap_err().to_string();
    assert_eq!(formatted.text, format!("<unavailable: {reason}>"));
    assert_eq!(formatted.unavailable, Some(reason));
}

#[test]
fn trait_objects_distinguish_exact_inferred_and_unknown_vtable_types()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let concrete = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(concrete)
        .set(gimli::DW_AT_name, Attr::String(b"Reading".to_vec()));
    unit.get_mut(concrete).set(gimli::DW_AT_byte_size, Attr::Udata(1));
    let count = variable(unit, concrete, gimli::DW_TAG_member, Attr::String(b"count".to_vec()), byte);
    unit.get_mut(count).set(gimli::DW_AT_data_member_location, Attr::Udata(0));

    let storage = Address::new(BASE + 0x400);
    let data = Address::new(BASE + 0x450);
    let table = Address::new(BASE + 0x500);
    let vtable_type = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(vtable_type)
        .set(gimli::DW_AT_containing_type, Attr::UnitRef(concrete));
    let vtable = variable(
        unit,
        root,
        gimli::DW_TAG_variable,
        Attr::String(b"<Reading as Shape>::{vtable}".to_vec()),
        vtable_type,
    );
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(table.value()));
    unit.get_mut(vtable).set(gimli::DW_AT_location, Attr::Exprloc(location));

    // Two methods named alike. Only the first says what its `self` is.
    let method = Address::new(BASE + 0x200);
    let unproven = Address::new(BASE + 0x210);
    let receiver = unit.add(root, gimli::DW_TAG_pointer_type);
    unit.get_mut(receiver).set(gimli::DW_AT_type, Attr::UnitRef(concrete));
    for entry in [method, unproven] {
        let function = unit.add(root, gimli::DW_TAG_subprogram);
        let implementation = unit.get_mut(function);
        implementation.set(gimli::DW_AT_name, Attr::String(b"<Reading as Shape>::area".to_vec()));
        implementation.set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(entry.value())));
        implementation.set(gimli::DW_AT_high_pc, Attr::Udata(8));
        if entry == method {
            let name = Attr::String(b"self".to_vec());
            variable(unit, function, gimli::DW_TAG_formal_parameter, name, receiver);
        }
    }

    let erased = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(erased)
        .set(gimli::DW_AT_name, Attr::String(b"dyn Shape".to_vec()));
    unit.get_mut(erased).set(gimli::DW_AT_byte_size, Attr::Udata(0));
    let word = index_type(unit, gimli::DW_ATE_unsigned, 8);
    let entries = array_with_bounds(unit, word, None, Attr::Udata(0), Attr::Udata(3));
    let trait_object = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(trait_object)
        .set(gimli::DW_AT_name, Attr::String(b"&dyn Shape".to_vec()));
    unit.get_mut(trait_object).set(gimli::DW_AT_byte_size, Attr::Udata(16));
    let mut add_member = |name: &[u8], offset, pointee| {
        let pointer = unit.add(root, gimli::DW_TAG_pointer_type);
        unit.get_mut(pointer).set(gimli::DW_AT_type, Attr::UnitRef(pointee));
        let field = variable(unit, trait_object, gimli::DW_TAG_member, Attr::String(name.to_vec()), pointer);
        unit.get_mut(field)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    };
    add_member(b"pointer", 0, erased);
    add_member(b"vtable", 8, entries);
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(storage.value()));
    local(unit, function, "object", trait_object, location);

    let (mut session, _image) = session(&mut dwarf, None);
    session.write_memory(data, &[42]).expect("store object data");
    let inferred = table + 0x20;
    let unknown = table + 0x40;
    let named_only = table + 0x60;
    for (vtable, entry) in [(inferred, method), (unknown, method + 4), (named_only, unproven)] {
        let bytes = [0, 1, 1, entry.value()]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect::<Vec<_>>();
        session.write_memory(vtable, &bytes).expect("store mock vtable");
    }
    let addresses = |vtable| format!("dyn {{ data: {data}, vtable: {vtable} }}");
    let mut assert_rendered = |vtable: Address, expected: &str| {
        let bytes = [data.value().to_le_bytes(), vtable.value().to_le_bytes()].concat();
        session.write_memory(storage, &bytes).expect("store fat pointer");
        let vars = session.selected_frame_variables().expect("read locals");
        assert_eq!(session.format_variable(&vars[0], FormatOptions::default()).text, expected);
    };
    assert_rendered(table, "Reading { count: 42 }");
    assert_rendered(inferred, "Reading { count: 42 } (type inferred from vtable methods)");
    assert_rendered(unknown, &addresses(unknown));
    assert_rendered(named_only, &addresses(named_only));
}

fn symbol_table_image(base: u64) -> Vec<u8>
{
    let library = MockObjectImage::new(base + 0x1000..base + 0x1100, base + 0x2000, base + 0x3000)
        .with_symbol(base + 0x1000, "c_entry")
        .with_symbol(base + 0x1040, "c_other");
    let mut bytes = library.header_bytes();
    bytes.resize(0x2000, 0x1F);
    bytes.extend(library.table_bytes());
    bytes.resize(0x3000, 0);
    bytes.extend(library.name_bytes());
    bytes
}

#[test]
fn function_pointers_without_dwarf_name_only_an_exact_symbol_table_entry()
{
    // Issue #419: a function pointer into code with only a symbol table is named from it,
    // but only at the function's first instruction. The library image has no DWARF and a
    // table naming `c_entry` and `c_other`; a second listed image has no readable header.
    const LIBRARY: u64 = 0x2_0000_0000;
    const UNREADABLE: u64 = 0x5_0000_0000;
    const OUTSIDE: u64 = 0x9_0000_0000;
    const SIGNATURE: u64 = 0xa532_0000_0000_0000;
    const POINTERS: &[(&str, u64)] = &[
        ("entry", LIBRARY + 0x1000),
        ("inside", LIBRARY + 0x1004),
        ("signed_entry", SIGNATURE | (LIBRARY + 0x1000)),
        ("signed_inside", SIGNATURE | (LIBRARY + 0x1004)),
        ("signed_with_dwarf", SIGNATURE | (BASE + 0x100)),
        ("signed_inside_dwarf", SIGNATURE | (BASE + 0x104)),
        ("other", LIBRARY + 0x1040),
        ("outside", OUTSIDE),
        ("outside_too", OUTSIDE + 0x40),
        ("with_dwarf", BASE + 0x100),
    ];
    let (mut dwarf, function, _) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let signature = unit.add(unit.root(), gimli::DW_TAG_subroutine_type);
    let pointer = pointer_to(unit, "fn()", signature);
    for (index, &(name, _)) in (0_u64..).zip(POINTERS) {
        static_local(unit, function, name, pointer, Address::new(BASE + 0x300 + 8 * index));
    }
    let pair = named_struct(unit, unit.root(), "Pair", 16);
    add_member(unit, pair, "first", pointer, 0);
    add_member(unit, pair, "second", pointer, 8);
    static_local(unit, function, "pair", pair, Address::new(BASE + 0x300));

    let listed = |path: &str, address| LoadedImage {
        path: format!("/nonexistent/{path}").into(),
        load_address: Address::new(address),
        build_id: BuildIdentity::Unknown,
        role: ImageRole::Library,
    };
    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| {
        backend
            .with_region(Address::new(LIBRARY), "r-x", symbol_table_image(LIBRARY))
            .with_image(listed("ferros-mock-c-library", LIBRARY))
            .with_image(listed("ferros-mock-unreadable", UNREADABLE))
    });
    let values = words(&POINTERS.iter().map(|&(_, address)| address).collect::<Vec<_>>());
    session
        .write_memory(Address::new(BASE + 0x300), &values)
        .expect("store pointers");
    let vars = session.selected_frame_variables().expect("read locals");
    let listed_images = session.images().expect("listed images");
    let mut images = listed_images.clone();
    images.retain(|image| image.load_address != Address::new(LIBRARY));
    let mut print = |name: &str| {
        let var = vars.iter().find(|var| var.name == name).expect(name);
        session.format_variable(var, FormatOptions::default()).text
    };
    assert_eq!(print("entry"), format!("{:#x} <c_entry>", LIBRARY + 0x1000));
    assert_eq!(print("inside"), format!("{:#x}", LIBRARY + 0x1004), "not an entry");
    assert_eq!(print("other"), format!("{:#x} <c_other>", LIBRARY + 0x1040));
    assert_eq!(print("with_dwarf"), format!("{:#x} <function>", BASE + 0x100));
    assert_eq!(print("outside"), format!("{OUTSIDE:#x}"));
    assert_eq!(
        print("signed_entry"),
        format!("{:#x} <c_entry>", SIGNATURE | (LIBRARY + 0x1000))
    );
    assert_eq!(print("signed_inside"), format!("{:#x}", SIGNATURE | (LIBRARY + 0x1004)));
    assert_eq!(
        print("signed_with_dwarf"),
        format!("{:#x} <function>", SIGNATURE | (BASE + 0x100))
    );
    assert_eq!(print("signed_inside_dwarf"), format!("{:#x}", SIGNATURE | (BASE + 0x104)));

    // Printing again reuses the same symbol data, including misses for unreadable
    // headers and addresses outside every image.
    let _ = mock.take_calls();
    assert_eq!(print("outside"), format!("{OUTSIDE:#x}"));
    assert_eq!(print("outside_too"), format!("{:#x}", OUTSIDE + 0x40));
    assert_eq!(print("inside"), format!("{:#x}", LIBRARY + 0x1004));
    assert_eq!(print("entry"), format!("{:#x} <c_entry>", LIBRARY + 0x1000));
    let repeated_calls = mock.take_calls();

    assert_eq!(
        repeated_calls,
        vec![MockCall::Images; 4],
        "each render refreshes once and reuses symbol data"
    );

    // While the library stays mapped, dropping it from the loader list still names its
    // entry through the unlisted-image search (#433).
    check_function_pointer_batches(
        &mut session,
        &mock,
        &vars,
        vec![images.clone(), listed_images],
        LIBRARY + 0x1000,
    );

    // Unmap the entire image and refresh the loader snapshot within the same stop.
    mock.unmap_region(Address::new(LIBRARY));
    mock.set_images(images);
    let pair = vars.iter().find(|var| var.name == "pair").expect("pair");
    assert_eq!(
        session.format_variable(pair, FormatOptions::default()).text,
        format!("Pair {{ first: {:#x}, second: {:#x} }}", LIBRARY + 0x1000, LIBRARY + 0x1004),
        "the library was unloaded"
    );
    assert_eq!(
        mock.take_calls(),
        vec![MockCall::Images, MockCall::MemoryRegions],
        "the whole pair shares one image refresh and region listing"
    );
}

fn check_function_pointer_batches(
    session: &mut Session,
    mock: &MockBackend,
    vars: &[ferros_core::values::Variable],
    lists: Vec<Vec<LoadedImage>>,
    entry: u64,
)
{
    let batch = ["entry", "with_dwarf"].map(|name| vars.iter().find(|var| var.name == name).unwrap().clone());
    for images in lists {
        mock.set_images(images);
        let rendered = session.format_variables(&batch, FormatOptions::default());
        assert_eq!(rendered[0].text, format!("{entry:#x} <c_entry>"));
        assert_eq!(rendered[1].text, format!("{:#x} <function>", BASE + 0x100));
        let refreshes = mock.take_calls().into_iter().filter(|call| *call == MockCall::Images).count();
        assert_eq!(refreshes, 1, "each batch shares one refresh");
    }
}

#[test]
fn function_pointers_find_exact_entries_in_unlisted_images()
{
    const LIBRARY: u64 = 0x2_0000_0000;
    const INCOMPLETE: u64 = 0x3_0000_0000;
    const NO_HEADER: u64 = 0x4_0000_0000;
    const POINTERS: &[(&str, u64)] = &[
        ("entry", LIBRARY + 0x1000),
        ("inside", LIBRARY + 0x1004),
        ("unmapped_entry", LIBRARY + 0x1040),
        ("without_table", INCOMPLETE + 0x1000),
        ("without_header", NO_HEADER),
        ("without_header_too", NO_HEADER + 4),
    ];
    let (mut dwarf, function, _) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let signature = unit.add(unit.root(), gimli::DW_TAG_subroutine_type);
    let pointer = pointer_to(unit, "fn()", signature);
    for (index, &(name, _)) in (0_u64..).zip(POINTERS) {
        static_local(unit, function, name, pointer, Address::new(BASE + 0x300 + 8 * index));
    }

    let library = symbol_table_image(LIBRARY);
    let code = &library[..0x1020];
    let symbols = &library[0x2000..];
    let incomplete = MockObjectImage::new(INCOMPLETE + 0x1000..INCOMPLETE + 0x1100, INCOMPLETE + 0x2000, 0)
        .with_symbol(INCOMPLETE + 0x1000, "unreadable");
    let mut incomplete_code = incomplete.header_bytes();
    incomplete_code.resize(0x1100, 0);
    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| {
        backend
            .with_region(Address::new(LIBRARY), "r-x", code)
            .with_region(Address::new(LIBRARY + 0x2000), "r--", symbols)
            .with_region(Address::new(INCOMPLETE), "r-x", incomplete_code)
            .with_region(Address::new(NO_HEADER), "r-x", vec![0; 16])
    });
    let values = words(&POINTERS.iter().map(|&(_, address)| address).collect::<Vec<_>>());
    session
        .write_memory(Address::new(BASE + 0x300), &values)
        .expect("store pointers");
    let vars = session.selected_frame_variables().expect("read locals");
    let print = |session: &mut Session, name: &str| {
        let var = vars.iter().find(|var| var.name == name).expect(name);
        session.format_variable(var, FormatOptions::default()).text
    };

    // Issue #433: only the exact entry in the unlisted library gets a name.
    let entry = LIBRARY + 0x1000;
    assert_eq!(print(&mut session, "entry"), format!("{entry:#x} <c_entry>"));
    assert_eq!(print(&mut session, "without_table"), format!("{:#x}", INCOMPLETE + 0x1000));
    assert_eq!(print(&mut session, "without_header"), format!("{NO_HEADER:#x}"));
    let _ = mock.take_calls();
    assert_eq!(print(&mut session, "entry"), format!("{entry:#x} <c_entry>"));
    assert_eq!(print(&mut session, "inside"), format!("{:#x}", LIBRARY + 0x1004));
    // The mapped header and table describe an entry beyond the executable region.
    assert_eq!(print(&mut session, "unmapped_entry"), format!("{:#x}", LIBRARY + 0x1040));
    assert_eq!(print(&mut session, "without_header_too"), format!("{:#x}", NO_HEADER + 4));
    assert_eq!(
        mock.take_calls(),
        vec![MockCall::Images; 4],
        "new addresses within the same regions reuse both successful and failed probes"
    );

    // The loader list is unchanged when the unlisted image goes away.
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }));
    session.resume().expect("resume before unmapping the library");
    mock.unmap_region(Address::new(LIBRARY));
    mock.unmap_region(Address::new(LIBRARY + 0x2000));
    assert_eq!(
        session.wait(None).expect("wait for the next stop"),
        Some(StopEvent::Interrupted { thread: Some(THREAD) })
    );
    assert_eq!(print(&mut session, "entry"), format!("{entry:#x}"));
}

#[test]
fn cyclic_variable_inheritance_stops_before_rereading_a_die()
{
    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let id = variable(unit, function, gimli::DW_TAG_variable, Attr::String(b"cyclic".to_vec()), byte);
    let origin = unit.add(unit.root(), gimli::DW_TAG_variable);
    unit.get_mut(id)
        .set(gimli::DW_AT_location, Attr::Exprloc(register_location()));
    unit.get_mut(id).set(gimli::DW_AT_abstract_origin, Attr::UnitRef(origin));
    unit.get_mut(origin).set(gimli::DW_AT_specification, Attr::UnitRef(id));
    local(unit, function, "neighbor", byte, register_location());

    let (mut session, _image) = session(&mut dwarf, None);
    let (file, path) = ferros_tests::scratch::create_file("ferros-mock-cycle", ".log");
    let _cleanup = RemoveOnDrop(vec![path.clone()]);
    let _subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(LevelFilter::DEBUG)
        .with_writer(file)
        .finish()
        .set_default();
    let vars = session.selected_frame_variables().expect("read locals");
    assert_eq!(vars[0].name, "cyclic");
    assert_eq!(vars[1].name, "neighbor");
    assert!(vars.iter().all(|var| var.value.bytes.as_deref() == Ok(&[7][..])));
    let log = std::fs::read_to_string(path).expect("cycle diagnostics");
    let cycles: Vec<_> = log
        .lines()
        .filter(|line| line.contains("cycle in DWARF attribute inheritance"))
        .collect();
    assert_eq!(cycles.len(), 2, "{log}");
    assert!(cycles.iter().all(|line| line.contains("visited=2")), "{log}");
}

#[test]
fn bad_variable_name_leaves_its_neighbors_readable()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let bad_name = dwarf.strings.add(b"missing debug string".to_vec());
    local(&mut dwarf.unit, function, "first", byte, register_location());
    variable(
        &mut dwarf.unit,
        function,
        gimli::DW_TAG_variable,
        Attr::StringRef(bad_name),
        byte,
    );
    local(&mut dwarf.unit, function, "last", byte, register_location());

    let (mut session, _image) = session(&mut dwarf, Some(DwarfSection::DebugStr));
    let vars = session.frame_variables(0).expect("read remaining variables");
    assert_eq!(
        vars.iter().map(|var| var.name.as_str()).collect::<Vec<_>>(),
        ["first", "last"]
    );
    assert!(vars.iter().all(|var| var.value.bytes.as_deref() == Ok(&[7][..])));
}

fn add_inline(unit: &mut Unit, owner: UnitEntryId, byte: UnitEntryId) -> (UnitEntryId, UnitEntryId)
{
    local(unit, owner, "outer", byte, register_location());
    let abstract_fn = unit.add(unit.root(), gimli::DW_TAG_subprogram);
    unit.get_mut(abstract_fn)
        .set(gimli::DW_AT_name, Attr::String(b"inlined".to_vec()));
    let inline = unit.add(owner, gimli::DW_TAG_inlined_subroutine);
    let entry = unit.get_mut(inline);
    entry.set(gimli::DW_AT_abstract_origin, Attr::UnitRef(abstract_fn));
    entry.set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x104)));
    entry.set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    local(unit, inline, "inner", byte, register_location());
    (abstract_fn, inline)
}

fn inline_call_file(unit: &mut Unit, inline: UnitEntryId, path: &str)
{
    let mut lines = LineProgram::new(
        unit.encoding(),
        LineEncoding::default(),
        LineString::String(b"/src".to_vec()),
        None,
        LineString::String(path.as_bytes().to_vec()),
        None,
    );
    let file = lines.add_file(LineString::String(path.as_bytes().to_vec()), lines.default_directory(), None);
    unit.line_program = lines;
    let entry = unit.get_mut(inline);
    entry.set(gimli::DW_AT_call_file, Attr::FileIndex(Some(file)));
    entry.set(gimli::DW_AT_call_line, Attr::Udata(42));
}

#[test]
fn inline_call_file_uses_the_unit_that_owns_the_frames()
{
    let (mut decoy, wrong, wrong_byte) = dwarf_function(Some("decoy"));
    decoy
        .unit
        .get_mut(decoy.unit.root())
        .set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    decoy
        .unit
        .get_mut(wrong)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x200)));
    let (_, inline) = add_inline(&mut decoy.unit, wrong, wrong_byte);
    inline_call_file(&mut decoy.unit, inline, "wrong.rs");

    let (mut actual, owner, byte) = dwarf_function(Some("owner"));
    let (_, inline) = add_inline(&mut actual.unit, owner, byte);
    inline_call_file(&mut actual.unit, inline, "right.rs");

    let mut dwarf = Dwarf::new();
    dwarf.units.add(decoy.unit);
    dwarf.units.add(actual.unit);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).unwrap();

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let trace = session.stack_trace(2).expect("inline and physical frames");
    assert_eq!(trace.len(), 2);
    let location = trace[1].location.as_ref().expect("inline call location");
    assert_eq!(location.file, "right.rs");
    assert_eq!(location.line, Some(42));
    assert_eq!(session.frame_variables(0).unwrap()[0].name, "inner");
    assert_eq!(session.frame_variables(1).unwrap()[0].name, "outer");
}

#[test]
fn inherited_linkage_name_beats_the_concrete_source_name()
{
    let (mut concrete, owner, _) = dwarf_function(Some("run"));
    let origin = concrete.unit.add(concrete.unit.root(), gimli::DW_TAG_subprogram);
    let entry = concrete.unit.get_mut(owner);
    entry.set(gimli::DW_AT_abstract_origin, Attr::UnitRef(origin));

    let (mut declarations, placeholder, _) = dwarf_function(None);
    declarations.unit.get_mut(placeholder).delete(gimli::DW_AT_low_pc);
    let declaration = declarations.unit.add(declarations.unit.root(), gimli::DW_TAG_subprogram);
    declarations.unit.get_mut(declaration).set(
        gimli::DW_AT_MIPS_linkage_name,
        Attr::String(b"_ZN3app3run17h0123456789abcdefE".to_vec()),
    );

    let mut dwarf = Dwarf::new();
    let declarations = dwarf.units.add(declarations.unit);
    concrete.unit.get_mut(origin).set(
        gimli::DW_AT_specification,
        Attr::DebugInfoRef(Reference::Entry(declarations, declaration)),
    );
    dwarf.units.add(concrete.unit);
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let frame = session.selected_stack_frame().expect("selected frame");
    let name = frame.symbol.expect("frame name");
    assert_eq!(name.demangled(), Some("app::run"));
}

#[test]
fn rooted_paths_are_preserved_in_inline_call_locations()
{
    const CASES: &[(&str, &str, &str)] = &[
        ("/build", r"C:\src\main.rs", r"C:\src\main.rs"),
        ("/build", "C:/src/main.rs", "C:/src/main.rs"),
        ("/build", r"\src\main.rs", r"\src\main.rs"),
        ("/build", r"\\server\src\main.rs", r"\\server\src\main.rs"),
        (r"C:\src", "main.rs", r"C:\src\main.rs"),
    ];
    for &(comp_dir, path, expected) in CASES {
        let (mut dwarf, owner, byte) = dwarf_function(Some("owner"));
        let root = dwarf.unit.root();
        dwarf
            .unit
            .get_mut(root)
            .set(gimli::DW_AT_comp_dir, Attr::String(comp_dir.as_bytes().to_vec()));
        let (_, inline) = add_inline(&mut dwarf.unit, owner, byte);
        inline_call_file(&mut dwarf.unit, inline, path);
        let (mut session, _image) = session(&mut dwarf, None);
        let trace = session.stack_trace(2).expect("inline and physical frames");
        assert_eq!(trace[1].location.as_ref().expect("inline call location").file, expected);
    }
}

#[test]
fn completed_line_rows_keep_dynamically_defined_paths_after_a_parse_error()
{
    let (mut dwarf, owner, byte) = dwarf_function(Some("owner"));
    let (_, inline) = add_inline(&mut dwarf.unit, owner, byte);
    inline_call_file(&mut dwarf.unit, inline, "static.rs");
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let lines = &mut sections.debug_line.0;
    let file = b"dynamic.rs\0\0\0\0";
    // Define file 2, then write one complete sequence using it. The last
    // instruction is missing its address, so parsing stops after that sequence.
    lines
        .write(&[0, u8::try_from(1 + file.len()).unwrap(), gimli::DW_LNE_define_file.0])
        .unwrap();
    lines.write(file).unwrap();
    lines.write(&[0, 9, gimli::DW_LNE_set_address.0]).unwrap();
    lines.write_u64(PC).unwrap();
    lines.write(&[gimli::DW_LNS_set_file.0, 2, gimli::DW_LNS_copy.0]).unwrap();
    lines
        .write(&[gimli::DW_LNS_advance_pc.0, 4, 0, 1, gimli::DW_LNE_end_sequence.0])
        .unwrap();
    lines.write(&[0, 9, gimli::DW_LNE_set_address.0]).unwrap();
    lines
        .write_u32_at(0, u32::try_from(lines.slice().len() - 4).unwrap())
        .unwrap();

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    for _ in 0..2 {
        let trace = session.stack_trace(2).expect("inline and physical frames");
        assert_eq!(trace[0].location.as_ref().expect("completed row location").file, "dynamic.rs");
        assert_eq!(trace[1].location.as_ref().expect("inline call location").file, "static.rs");
    }
}

#[test]
fn folded_subprograms_keep_the_selected_dwarf5_unit()
{
    let (mut decoy, wrong, _) = dwarf_function(Some("decoy"));
    decoy
        .unit
        .get_mut(decoy.unit.root())
        .set(gimli::DW_AT_high_pc, Attr::Udata(0x10));
    decoy
        .unit
        .get_mut(wrong)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(BASE + 0x200)));

    let make_unit = |bound, name, variable| {
        let (mut dwarf, function, byte) = dwarf_function_for_version(5, Some(name));
        let unit = &mut dwarf.unit;
        let cu_ranges = unit.ranges.add(RangeList(vec![Range::OffsetPair { begin: 0, end: bound }]));
        let root = unit.get_mut(unit.root());
        root.delete(gimli::DW_AT_high_pc);
        root.set(gimli::DW_AT_ranges, Attr::RangeListRef(cu_ranges));
        let ranges = unit.ranges.add(RangeList(vec![Range::OffsetPair { begin: 0, end: 0x18 }]));
        let entry = unit.get_mut(function);
        entry.delete(gimli::DW_AT_high_pc);
        entry.set(gimli::DW_AT_ranges, Attr::RangeListRef(ranges));
        local(unit, function, variable, byte, register_location());
        dwarf.unit
    };
    let mut dwarf = Dwarf::new();
    dwarf.units.add(decoy.unit);
    dwarf.units.add(make_unit(0x20, "owner", "right"));
    dwarf.units.add(make_unit(0x30, "folded", "wrong"));
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).unwrap();
    assert_ne!(sections.debug_rnglists.0.slice(), &[] as &[u8]);

    let (mut session, _, _image) = session_with_sections(&sections, None, |backend| backend);
    let frame = session.selected_stack_frame().expect("selected frame");
    assert!(frame.symbol.is_some_and(|name| name.raw() == "owner"));
    let vars = session.selected_frame_variables().expect("locals of the selected unit");
    assert_eq!(vars[0].name, "right");
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(&[7][..]));
}

#[test]
fn selected_named_inline_under_unnamed_owner_includes_abstract_parameter()
{
    let (mut dwarf, owner, byte) = dwarf_function(None);
    let (abstract_fn, _) = add_inline(&mut dwarf.unit, owner, byte);
    variable(
        &mut dwarf.unit,
        abstract_fn,
        gimli::DW_TAG_formal_parameter,
        Attr::String(b"omitted".to_vec()),
        byte,
    );

    let (mut session, _image) = session(&mut dwarf, None);
    let selected = session.selected_stack_frame().expect("frame selected by backtrace");
    assert_eq!(selected.kind, FrameKind::Physical);
    assert!(selected.symbol.is_some_and(|name| name.raw() == "inlined"));
    let vars = session.selected_frame_variables().expect("locals of the selected frame");
    assert_eq!(
        vars.iter().map(|var| var.name.as_str()).collect::<Vec<_>>(),
        ["omitted", "inner"]
    );
    assert_eq!(vars[0].value.bytes, Err(Unavailable::OptimizedOut));
    assert_eq!(vars[1].value.bytes.as_deref(), Ok(&[7][..]));
}

#[test]
fn abstract_parameter_without_a_concrete_die_retains_its_constant()
{
    let (mut dwarf, owner, byte) = dwarf_function(None);
    let (abstract_fn, _) = add_inline(&mut dwarf.unit, owner, byte);
    let argument = variable(
        &mut dwarf.unit,
        abstract_fn,
        gimli::DW_TAG_formal_parameter,
        Attr::String(b"constant".to_vec()),
        byte,
    );
    dwarf.unit.get_mut(argument).set(gimli::DW_AT_const_value, Attr::Udata(42));

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.frame_variables(0).expect("locals of the selected frame");
    assert_eq!(vars[0].name, "constant");
    assert_eq!(vars[0].value.location, Some(ValueLocation::Implicit));
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(&[42][..]));
}

#[test]
fn malformed_range_on_selected_scope_reports_no_debug_info()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    // Frame lookup can select this DIE by its valid range list. gimli rejects the
    // malformed low_pc encountered before that list when validating the scope.
    let range = dwarf
        .unit
        .ranges
        .add(RangeList(vec![Range::OffsetPair { begin: 0, end: 0x20 }]));
    dwarf
        .unit
        .get_mut(function)
        .set(gimli::DW_AT_low_pc, Attr::String(b"invalid address".to_vec()));
    dwarf
        .unit
        .get_mut(function)
        .set(gimli::DW_AT_ranges, Attr::RangeListRef(range));
    local(&mut dwarf.unit, function, "local", byte, register_location());

    let (mut session, _image) = session(&mut dwarf, None);
    let selected = session.selected_stack_frame().expect("selected the function");
    assert!(selected.symbol.is_some_and(|name| name.raw() == "function"));
    assert!(
        matches!(session.selected_frame_variables(), Err(DebuggerError::NoDebugInfo { detail, .. })
        if detail.contains("failed to walk variable DWARF"))
    );
}

#[test]
fn expression_can_skip_unparseable_bytes()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let ops = vec![gimli::DW_OP_skip.0, 1, 0, 0xff, gimli::DW_OP_reg0.0];
    local(&mut dwarf.unit, function, "skipped", byte, Expression::raw(ops));

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("inspect locals");
    assert_eq!(vars[0].value.location, Some(ValueLocation::Register(0)));
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(&[7][..]));
}

#[test]
fn print_path_indexes_a_register_backed_root()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let array = array_with_bounds(unit, byte, None, Attr::Udata(0), Attr::Udata(0));
    local(unit, function, "array", array, register_location());

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("inspect locals");
    let root = &vars[0];
    assert_eq!(root.value.location, Some(ValueLocation::Register(0)));
    let path = Path::parse("array[0]").expect("parse path");
    let formatted = session
        .format_path(root, &path, FormatOptions::default())
        .expect("format register-backed element");
    assert_eq!(formatted.type_name.as_deref(), Some("u8"));
    assert_eq!(formatted.text, "7");
    assert!(formatted.is_available());
}

#[test]
fn array_bounds_use_signed_sentinels_and_apply_element_stride()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let signed_byte_index = index_type(unit, gimli::DW_ATE_signed, 1);
    let signed_word_index = index_type(unit, gimli::DW_ATE_signed, 2);
    let bounds = vec![
        (
            "byte_stride",
            Some(signed_byte_index),
            Attr::Data1(u8::MAX - 1),
            Attr::Data1(0),
            Some((gimli::DW_AT_byte_stride, 2)),
        ),
        (
            "bit_stride",
            Some(signed_word_index),
            Attr::Data2(u16::MAX),
            Attr::Data2(1),
            Some((gimli::DW_AT_bit_stride, 16)),
        ),
        ("empty", None, Attr::Data4(0), Attr::Data4(u32::MAX), None),
        (
            "packed",
            None,
            Attr::Data1(0),
            Attr::Data1(1),
            Some((gimli::DW_AT_bit_stride, 7)),
        ),
    ];
    for (name, index, lower, upper, stride) in bounds {
        let array = array_with_bounds(unit, byte, index, lower, upper);
        if let Some((attribute, value)) = stride {
            unit.get_mut(array).set(attribute, Attr::Udata(value));
        }
        local(unit, function, name, array, register_location());
    }

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("array locals");
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(&[7, 0, 0, 0, 0, 0][..]));
    assert_eq!(vars[1].value.bytes.as_deref(), Ok(&[7, 0, 0, 0, 0, 0][..]));
    assert_eq!(vars[2].value.bytes.as_deref(), Ok(&[][..]));
    assert_eq!(vars[3].value.bytes, Err(Unavailable::SizeUnknown));
}

#[test]
fn all_ones_byte_upper_bound_uses_index_signedness()
{
    const CASES: &[(&str, Option<gimli::DwAte>)] = &[
        ("unsigned", Some(gimli::DW_ATE_unsigned)),
        ("signed", Some(gimli::DW_ATE_signed)),
        ("untyped", None),
    ];
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let contents = (0..=u8::MAX).collect::<Vec<_>>();
    let unit = &mut dwarf.unit;
    for &(name, encoding) in CASES {
        let index = encoding.map(|encoding| index_type(unit, encoding, 1));
        let array = array_with_bounds(unit, byte, index, Attr::Data1(0), Attr::Data1(u8::MAX));
        let mut location = Expression::new();
        location.op_implicit_value(contents.clone().into_boxed_slice());
        local(unit, function, name, array, location);
    }

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("array locals");
    assert_eq!(vars[0].name, "unsigned");
    assert_eq!(vars[0].value.bytes.as_ref().map(Vec::len), Ok(256));
    assert_eq!(vars[0].value.bytes.as_deref(), Ok(contents.as_slice()));
    assert_eq!(vars[1].name, "signed");
    assert_eq!(vars[1].value.bytes.as_deref(), Ok(&[][..]));
    assert_eq!(vars[2].name, "untyped");
    assert_eq!(vars[2].value.bytes.as_deref(), Ok(contents.as_slice()));
}

#[test]
fn formatting_cuts_cycles_and_lets_a_printer_recurse()
{
    use ferros_core::test_util::{OLDEST_SUPPORTED, RustRelease};

    struct FirstByte;

    impl PrettyPrinter for FirstByte
    {
        fn matches(&self, ty: &Type, _: &TypeTable) -> bool
        {
            matches!(ty.kind, TypeKind::Struct(_)) && ty.name.as_deref() == Some("Recursive")
        }

        fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
        {
            let byte = formatter.types().type_named("u8").expect("byte type");
            let first = formatter.format(value.slice(byte, 0, 1).expect("first byte"));
            format!("first byte is {first}")
        }
    }

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let older = RustRelease::new(OLDEST_SUPPORTED.major, OLDEST_SUPPORTED.minor - 1, 0);
    unit.get_mut(unit.root()).set(
        gimli::DW_AT_producer,
        Attr::String(format!("clang LLVM (rustc version {older} (0123456789 2025-01-01))").into_bytes()),
    );
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let recursive = unit.add(unit.root(), gimli::DW_TAG_structure_type);
    unit.get_mut(recursive)
        .set(gimli::DW_AT_name, Attr::String(b"Recursive".to_vec()));
    unit.get_mut(recursive).set(gimli::DW_AT_byte_size, Attr::Udata(1));
    let child = variable(
        unit,
        recursive,
        gimli::DW_TAG_member,
        Attr::String(b"child".to_vec()),
        recursive,
    );
    unit.get_mut(child).set(gimli::DW_AT_data_member_location, Attr::Udata(0));
    let address = Address::new(BASE + 0x200);
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(address.value()));
    local(unit, function, "recursive", recursive, location);

    let (mut session, image_path) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("locals");
    let options = FormatOptions::default();
    assert_eq!(
        session.format_variable(&vars[0], options).text,
        "Recursive { child: <cycle> }"
    );
    let shallow = FormatOptions { max_depth: 1, ..options };
    assert_eq!(session.format_variable(&vars[0], shallow).text, "Recursive { ... }");

    let image = SymbolCache::new(MockObjectFormat::shared())
        .load_image(ImageDescriptor {
            path: image_path.0[0].clone(),
            load_address: BASE,
        })
        .expect("image with debug info");
    let types = image.types().expect("type table");
    let ty = types.type_named("Recursive").expect("recursive type");
    assert_eq!(types.release(ty), Some(older));
    let mut read = |address, len| session.read_memory(address, len);
    let printers: &[&dyn PrettyPrinter] = &[&FirstByte];
    let mut formatter = ValueFormatter::new(types, ByteOrder::Little, options, &mut read).with_printers(printers);
    assert_eq!(formatter.format_at(ty, address), "first byte is 0");
    assert_eq!(
        formatter.format(ValueView {
            ty,
            bytes: &[37],
            address: None
        }),
        "first byte is 37"
    );
}

#[test]
fn unavailable_pointee_preserves_the_rest_of_the_value()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let reference = variable(
        unit,
        unit.root(),
        gimli::DW_TAG_pointer_type,
        Attr::String(b"&u8".to_vec()),
        byte,
    );
    let record = unit.add(unit.root(), gimli::DW_TAG_structure_type);
    unit.get_mut(record).set(gimli::DW_AT_name, Attr::String(b"Record".to_vec()));
    unit.get_mut(record).set(gimli::DW_AT_byte_size, Attr::Udata(16));
    let mut add_field = |name: &str, ty, offset| {
        let field = variable(unit, record, gimli::DW_TAG_member, Attr::String(name.as_bytes().to_vec()), ty);
        unit.get_mut(field)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    };
    add_field("reference", reference, 0);
    add_field("byte", byte, 8);
    let address = Address::new(BASE + 0x200);
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(address.value()));
    local(unit, function, "record", record, location);

    let (mut session, _image) = session(&mut dwarf, None);
    let unmapped = BASE + IMAGE_SIZE;
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&unmapped.to_le_bytes());
    bytes[8] = 42;
    session.write_memory(address, &bytes).expect("store mock record");
    let vars = session.selected_frame_variables().expect("record bytes");
    let formatted = session.format_variable(&vars[0], FormatOptions::default());
    // An unreadable field does not make the record unavailable as a whole.
    assert_eq!(formatted.unavailable, None, "{formatted:?}");
    let text = formatted.text;
    assert!(
        text.starts_with(&format!("Record {{ reference: {unmapped:#x} -> <unavailable: ")),
        "{text}"
    );
    assert!(text.ends_with(">, byte: 42 }"), "{text}");
}

#[test]
fn unknown_standard_library_layouts_show_raw_fields()
{
    const NAMES: &[&str] = &[
        "&str",
        "alloc::vec::Vec<u8, alloc::alloc::Global>",
        "std::collections::hash::map::HashMap<u8, u8>",
        "std::collections::hash::set::HashSet<u8>",
        "alloc::collections::btree::map::BTreeMap<u8, u8>",
        "alloc::collections::btree::set::BTreeSet<u8>",
        "alloc::collections::vec_deque::VecDeque<u8>",
        "alloc::collections::linked_list::LinkedList<u8>",
        "alloc::collections::binary_heap::BinaryHeap<u8>",
        "std::sync::poison::mutex::Mutex<u8>",
        "std::sync::poison::rwlock::RwLock<u8>",
        "std::sync::poison::mutex::MutexGuard<u8>",
        "std::sync::poison::rwlock::RwLockReadGuard<u8>",
        "std::sync::poison::rwlock::RwLockWriteGuard<u8>",
        "core::sync::atomic::Atomic<u8>",
        "core::sync::atomic::Atomic<bool>",
        "core::cell::once::OnceCell<u8>",
        "std::sync::once_lock::OnceLock<u8>",
        "core::cell::UnsafeCell<u8>",
        "core::pin::Pin<&u8>",
        "alloc::rc::Weak<u8, alloc::alloc::Global>",
        "alloc::sync::Weak<u8, alloc::alloc::Global>",
    ];
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    for name in NAMES {
        let structure = unit.add(unit.root(), gimli::DW_TAG_structure_type);
        unit.get_mut(structure)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        unit.get_mut(structure).set(gimli::DW_AT_byte_size, Attr::Udata(1));
        let field = variable(unit, structure, gimli::DW_TAG_member, Attr::String(b"unknown".to_vec()), byte);
        unit.get_mut(field).set(gimli::DW_AT_data_member_location, Attr::Udata(0));
        local(unit, function, name, structure, register_location());
    }

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("mock values");
    for name in NAMES {
        let var = vars.iter().find(|var| var.name == *name).expect(name);
        assert_eq!(
            session.format_variable(var, FormatOptions::default()).text,
            format!("{name} {{ unknown: 7 }} <unrecognized layout>")
        );
    }
}

#[test]
fn lock_and_guard_reject_incompatible_data_field()
{
    const LOCK: &str = "std::sync::poison::mutex::Mutex<u8>";
    const GUARD: &str = "std::sync::poison::mutex::MutexGuard<u8>";
    const CASES: &[(&str, &str)] = &[("guard", GUARD), ("lock", LOCK)];
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let root = unit.root();
    let pointer = pointer_to(unit, "*mut u8", byte);
    let lock = named_struct(unit, root, LOCK, 16);
    add_member(unit, lock, "inner", byte, 0);
    add_member(unit, lock, "data", pointer, 8);
    let reference = pointer_to(unit, "&Mutex<u8>", lock);
    let guard = named_struct(unit, root, GUARD, 8);
    add_member(unit, guard, "lock", reference, 0);
    let lock_address = Address::new(BASE + 0x200);
    let guard_address = Address::new(BASE + 0x220);
    static_local(unit, function, "lock", lock, lock_address);
    static_local(unit, function, "guard", guard, guard_address);

    let (mut session, _image) = session(&mut dwarf, None);
    session.write_memory(lock_address, &words(&[0, 0])).expect("store mock lock");
    session
        .write_memory(guard_address, &words(&[lock_address.value()]))
        .expect("store mock guard");
    let vars = session.selected_frame_variables().expect("mock values");
    for &(name, ty) in CASES {
        let var = vars.iter().find(|var| var.name == name).expect(name);
        let text = session.format_variable(var, FormatOptions::default()).text;
        assert!(text.starts_with(ty) && text.ends_with(" <unrecognized layout>"), "{text}");
    }
}

#[test]
fn queue_rwlock_reads_the_tail_using_dwarf_and_rejects_bad_links()
{
    const QUEUE: &str = "std::sys::sync::rwlock::queue";
    const HELD_AND_QUEUED: u64 = 0b0011;
    const NODE_SIZE: u64 = 32;
    const HEAD: u64 = BASE + 0x400;
    const MIDDLE: u64 = HEAD + NODE_SIZE;
    const TAIL: u64 = MIDDLE + NODE_SIZE;
    const UNMAPPED: u64 = BASE + IMAGE_SIZE;
    const LOCK: Address = Address::new(BASE + 0x200);

    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));

    let atomic_pointer = |unit: &mut Unit, pointer, pointee_name| {
        let cell = named_struct(unit, root, &format!("core::cell::UnsafeCell<*mut {pointee_name}>"), 8);
        add_member(unit, cell, "value", pointer, 0);
        let atomic = named_struct(unit, root, &format!("core::sync::atomic::AtomicPtr<{pointee_name}>"), 8);
        add_member(unit, atomic, "p", cell, 0);
        atomic
    };
    let node_name = format!("{QUEUE}::Node");
    let node = named_struct(unit, root, &node_name, NODE_SIZE);
    let pointer = pointer_to(unit, "*mut Node", node);
    let node_atomic = atomic_pointer(unit, pointer, node_name.as_str());
    let link = named_struct(unit, root, &format!("{QUEUE}::AtomicLink"), 8);
    add_member(unit, link, "__0", node_atomic, 0);
    // Different offsets from the distributed std layout.
    add_member(unit, node, "tail", link, 8);
    add_member(unit, node, "next", link, 24);

    let unit_type = named_struct(unit, root, "()", 0);
    let state_pointer = pointer_to(unit, "*mut ()", unit_type);
    let state = atomic_pointer(unit, state_pointer, "()");
    let inner = named_struct(unit, root, &format!("{QUEUE}::RwLock"), 8);
    add_member(unit, inner, "state", state, 0);
    let data = named_struct(unit, root, "core::cell::UnsafeCell<u8>", 1);
    add_member(unit, data, "value", byte, 0);
    let lock = named_struct(unit, root, "std::sync::poison::rwlock::RwLock<u8>", 16);
    add_member(unit, lock, "inner", inner, 0);
    add_member(unit, lock, "data", data, 8);
    static_local(unit, function, "lock", lock, LOCK);

    let (mut session, _image) = session(&mut dwarf, None);
    let check = |session: &mut Session, state, expected| {
        session.write_memory(LOCK, &words(&[state, 42])).expect("store lock");
        let vars = session.selected_frame_variables().expect("read lock");
        assert_eq!(
            session.format_variable(&vars[0], FormatOptions::default()).text,
            format!("RwLock({expected}) 42"),
            "state {state:#x}"
        );
    };
    let set_links = |session: &mut Session, at, next, tail| {
        session
            .write_memory(Address::new(at), &words(&[0, tail, 0, next]))
            .expect("store links");
    };

    set_links(&mut session, HEAD, MIDDLE, TAIL);
    set_links(&mut session, MIDDLE, TAIL, 0);
    set_links(&mut session, TAIL, 3 << 4, TAIL);
    let queued = HEAD | HELD_AND_QUEUED;
    check(&mut session, queued, "readers: 3");
    check(&mut session, queued | 0b0100, "locked"); // Queue lock held
    check(&mut session, queued | 0b1000, "locked"); // Downgrade in progress
    check(&mut session, HEAD | 0b0010, "unlocked");
    check(&mut session, HELD_AND_QUEUED, "locked"); // Null head
    check(&mut session, UNMAPPED | HELD_AND_QUEUED, "locked");

    set_links(&mut session, HEAD, MIDDLE, 0);
    check(&mut session, queued, "readers: 3");
    set_links(&mut session, TAIL, 0, TAIL);
    check(&mut session, queued, "write-locked");
    set_links(&mut session, TAIL, 3, TAIL); // Misaligned count
    check(&mut session, queued, "locked");
    set_links(&mut session, TAIL, UNMAPPED, TAIL); // Pointer-shaped tail word
    check(&mut session, queued, "locked");

    set_links(&mut session, MIDDLE, HEAD, 0); // Next-link cycle
    check(&mut session, queued, "locked");
    set_links(&mut session, HEAD, MIDDLE, MIDDLE);
    set_links(&mut session, MIDDLE, TAIL, HEAD); // Cache points to a non-tail
    check(&mut session, queued, "locked");
    set_links(&mut session, HEAD, MIDDLE, UNMAPPED);
    check(&mut session, queued, "locked");

    // A valid tail beyond the read limit must not be visited.
    for index in 0..65 {
        let at = HEAD + index * NODE_SIZE;
        if index == 64 {
            set_links(&mut session, at, 3 << 4, at);
        } else {
            set_links(&mut session, at, at + NODE_SIZE, 0);
        }
    }
    check(&mut session, queued, "locked");
}

fn named_struct(unit: &mut Unit, parent: UnitEntryId, name: &str, size: u64) -> UnitEntryId
{
    let ty = unit.add(parent, gimli::DW_TAG_structure_type);
    unit.get_mut(ty)
        .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
    unit.get_mut(ty).set(gimli::DW_AT_byte_size, Attr::Udata(size));
    ty
}

fn add_member(unit: &mut Unit, parent: UnitEntryId, name: &str, ty: UnitEntryId, offset: u64)
{
    let member = variable(unit, parent, gimli::DW_TAG_member, Attr::String(name.as_bytes().to_vec()), ty);
    unit.get_mut(member)
        .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
}

fn element_param(unit: &mut Unit, parent: UnitEntryId, ty: UnitEntryId)
{
    variable(
        unit,
        parent,
        gimli::DW_TAG_template_type_parameter,
        Attr::String(b"T".to_vec()),
        ty,
    );
}

fn pointer_to(unit: &mut Unit, name: &str, pointee: UnitEntryId) -> UnitEntryId
{
    let ty = variable(
        unit,
        unit.root(),
        gimli::DW_TAG_pointer_type,
        Attr::String(name.as_bytes().to_vec()),
        pointee,
    );
    unit.get_mut(ty).set(gimli::DW_AT_byte_size, Attr::Udata(8));
    ty
}

fn static_local(unit: &mut Unit, function: UnitEntryId, name: &str, ty: UnitEntryId, address: Address)
{
    let mut location = Expression::new();
    location.op_addr(DwarfAddress::Constant(address.value()));
    local(unit, function, name, ty, location);
}

fn words(values: &[u64]) -> Vec<u8>
{
    values.iter().copied().flat_map(u64::to_le_bytes).collect()
}

/// `u8`, `usize` and a `RawVec<u8>` of `{ ptr, cap }` for the collection tests.
fn raw_vec_types(unit: &mut Unit, byte: UnitEntryId) -> (UnitEntryId, UnitEntryId)
{
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let usize = index_type(unit, gimli::DW_ATE_unsigned, 8);
    unit.get_mut(usize).set(gimli::DW_AT_name, Attr::String(b"usize".to_vec()));
    let data = pointer_to(unit, "*const u8", byte);
    let raw_vec = named_struct(unit, unit.root(), "alloc::raw_vec::RawVec<u8>", 16);
    add_member(unit, raw_vec, "ptr", data, 0);
    add_member(unit, raw_vec, "cap", usize, 8);
    (usize, raw_vec)
}

#[test]
fn vec_deque_reads_each_span_once_and_collections_reject_corrupt_headers()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let (usize, raw_vec) = raw_vec_types(unit, byte);
    let deque = named_struct(unit, unit.root(), "alloc::collections::vec_deque::VecDeque<u8>", 32);
    element_param(unit, deque, byte);
    add_member(unit, deque, "head", usize, 0);
    add_member(unit, deque, "len", usize, 8);
    add_member(unit, deque, "buf", raw_vec, 16);
    let vec = named_struct(unit, unit.root(), "alloc::vec::Vec<u8>", 24);
    element_param(unit, vec, byte);
    add_member(unit, vec, "buf", raw_vec, 0);
    add_member(unit, vec, "len", usize, 16);
    let heap = named_struct(unit, unit.root(), "alloc::collections::binary_heap::BinaryHeap<u8>", 24);
    element_param(unit, heap, byte);
    add_member(unit, heap, "data", vec, 0);
    let deque_at = Address::new(BASE + 0x200);
    let heap_at = Address::new(BASE + 0x240);
    let buffer = Address::new(BASE + 0x300);
    static_local(unit, function, "deque", deque, deque_at);
    static_local(unit, function, "heap", heap, heap_at);

    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session.write_memory(buffer, &[1, 2, 3, 4]).expect("store elements");
    let mut render = |name: &str, at: Address, header: &[u64]| {
        session.write_memory(at, &words(header)).expect("store header");
        let vars = session.selected_frame_variables().expect("collection locals");
        let var = vars.iter().find(|var| var.name == name).expect(name);
        let _ = mock.take_calls();
        session.format_variable(var, FormatOptions::default()).text
    };
    let ptr = buffer.value();
    // VecDeque: head, len, ptr, cap.
    assert_eq!(render("deque", deque_at, &[1, 3, ptr, 4]), "[2, 3, 4] (len: 3, capacity: 4)");
    assert_eq!(
        mock.take_calls(),
        vec![MockCall::ReadMemory {
            address: buffer.checked_add(1).unwrap(),
            len: 3
        }]
    );
    assert_eq!(
        render("deque", deque_at, &[2, 4, ptr, 4]),
        "[3, 4, 1, 2] (len: 4, capacity: 4)"
    );
    assert_eq!(
        mock.take_calls(),
        vec![
            MockCall::ReadMemory {
                address: buffer.checked_add(2).unwrap(),
                len: 2
            },
            MockCall::ReadMemory { address: buffer, len: 2 },
        ]
    );
    assert_eq!(
        render("deque", deque_at, &[4, 1, ptr, 4]),
        "<unavailable: VecDeque head 4 is outside capacity 4>"
    );
    assert_eq!(
        render("deque", deque_at, &[0, 5, ptr, 4]),
        "<unavailable: VecDeque length 5 exceeds capacity 4>"
    );
    assert_eq!(
        render("deque", deque_at, &[0, 1, 0, 4]),
        "<unavailable: null VecDeque buffer pointer>"
    );
    // BinaryHeap: ptr, cap, len.
    assert_eq!(render("heap", heap_at, &[ptr, 4, 3]), "[1, 2, 3] (len: 3, capacity: 4)");
    assert_eq!(
        render("heap", heap_at, &[ptr, 4, 5]),
        "<unavailable: heap length 5 exceeds capacity 4>"
    );
    // A printer's own refusal marks the value unavailable, with the reason alone.
    let vars = session.selected_frame_variables().expect("collection locals");
    let heap_var = vars.iter().find(|var| var.name == "heap").expect("heap");
    assert_eq!(
        session
            .format_variable(heap_var, FormatOptions::default())
            .unavailable
            .as_deref(),
        Some("heap length 5 exceeds capacity 4")
    );
}

#[test]
fn linked_list_stops_at_a_repeated_or_missing_node()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let (usize, _) = raw_vec_types(unit, byte);
    let root = unit.root();
    // LinkedList<u8> { head: Option<NonNull<Node<u8>>> @0, len @8 }, Node<u8> { next @0, element @8 }.
    let node = named_struct(unit, root, "alloc::collections::linked_list::Node<u8>", 16);
    let node_pointer = pointer_to(unit, "*const alloc::collections::linked_list::Node<u8>", node);
    let non_null = named_struct(unit, root, "core::ptr::non_null::NonNull<Node<u8>>", 8);
    add_member(unit, non_null, "pointer", node_pointer, 0);
    let option = named_struct(unit, root, "core::option::Option<NonNull<Node<u8>>>", 8);
    let some = named_struct(unit, option, "Some", 8);
    add_member(unit, some, "__0", non_null, 0);
    let variants = unit.add(option, gimli::DW_TAG_variant_part);
    let variant = unit.add(variants, gimli::DW_TAG_variant);
    add_member(unit, variant, "Some", some, 0);
    add_member(unit, node, "next", option, 0);
    add_member(unit, node, "element", byte, 8);
    let list = named_struct(unit, root, "alloc::collections::linked_list::LinkedList<u8>", 16);
    element_param(unit, list, byte);
    add_member(unit, list, "head", option, 0);
    add_member(unit, list, "len", usize, 8);
    let list_at = Address::new(BASE + 0x200);
    static_local(unit, function, "list", list, list_at);

    let (mut session, _image) = session(&mut dwarf, None);
    let (first, second) = (Address::new(BASE + 0x300), Address::new(BASE + 0x310));
    let mut render = |len: u64, after_second: Address| {
        session
            .write_memory(first, &words(&[second.value(), 10]))
            .expect("store first node");
        session
            .write_memory(second, &words(&[after_second.value(), 20]))
            .expect("store second node");
        session
            .write_memory(list_at, &words(&[first.value(), len]))
            .expect("store list header");
        let vars = session.selected_frame_variables().expect("list local");
        session.format_variable(&vars[0], FormatOptions::default()).text
    };
    assert_eq!(render(2, Address::ZERO), "[10, 20]");
    assert_eq!(render(3, first), "[10, 20, <unavailable: repeated LinkedList node>] (len: 3)");
    assert_eq!(
        render(3, Address::ZERO),
        "[10, 20, <unavailable: LinkedList has fewer nodes than its length>] (len: 3)"
    );
}

#[test]
fn vec_into_iter_rejects_a_reversed_range_and_truncates_at_max_elements()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    // Marks `u8` unsigned.
    raw_vec_types(unit, byte);
    let data = pointer_to(unit, "*const u8", byte);
    // IntoIter<u8> { ptr @0, end @8 }; the allocation fields are not read.
    let iter = named_struct(
        unit,
        unit.root(),
        "alloc::vec::into_iter::IntoIter<u8, alloc::alloc::Global>",
        16,
    );
    element_param(unit, iter, byte);
    add_member(unit, iter, "ptr", data, 0);
    add_member(unit, iter, "end", data, 8);
    let iter_at = Address::new(BASE + 0x200);
    static_local(unit, function, "iter", iter, iter_at);

    let (mut session, _image) = session(&mut dwarf, None);
    let buffer = Address::new(BASE + 0x300);
    session.write_memory(buffer, &[1, 2, 3, 4]).expect("store elements");
    let mut render = |ptr: u64, end: u64, options: FormatOptions| {
        session.write_memory(iter_at, &words(&[ptr, end])).expect("store iterator");
        let vars = session.selected_frame_variables().expect("iterator local");
        session.format_variable(&vars[0], options).text
    };
    let start = buffer.value();
    assert_eq!(render(start + 1, start + 4, FormatOptions::default()), "[2, 3, 4]");
    let limited = FormatOptions {
        max_elements: 2,
        ..FormatOptions::default()
    };
    assert_eq!(render(start, start + 4, limited), "[1, 2, ...]");
    // `end` before `ptr` is no valid range, so the raw fields show.
    let reversed = render(start + 2, start, FormatOptions::default());
    assert!(reversed.ends_with(" <unrecognized layout>"), "{reversed}");
}

#[test]
fn print_path_through_an_rc_reports_an_unreadable_payload_instead_of_the_rcs_own_field()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let (usize, _) = raw_vec_types(unit, byte);
    let root = unit.root();
    // Rc<Payload> { ptr: NonNull { pointer } }, RcInner { strong, weak, value: Payload { ptr: u8 } }.
    let unsafe_cell = named_struct(unit, root, "core::cell::UnsafeCell<usize>", 8);
    add_member(unit, unsafe_cell, "value", usize, 0);
    let cell = named_struct(unit, root, "core::cell::Cell<usize>", 8);
    add_member(unit, cell, "value", unsafe_cell, 0);
    let payload = named_struct(unit, root, "Payload", 1);
    add_member(unit, payload, "ptr", byte, 0);
    let inner = named_struct(unit, root, "alloc::rc::RcInner<Payload>", 24);
    add_member(unit, inner, "strong", cell, 0);
    add_member(unit, inner, "weak", cell, 8);
    add_member(unit, inner, "value", payload, 16);
    let inner_pointer = pointer_to(unit, "*const alloc::rc::RcInner<Payload>", inner);
    let non_null = named_struct(unit, root, "core::ptr::non_null::NonNull<alloc::rc::RcInner<Payload>>", 8);
    add_member(unit, non_null, "pointer", inner_pointer, 0);
    let rc = named_struct(unit, root, "alloc::rc::Rc<Payload, alloc::alloc::Global>", 8);
    add_member(unit, rc, "ptr", non_null, 0);
    let rc_at = Address::new(BASE + 0x200);
    static_local(unit, function, "rc", rc, rc_at);

    let (mut session, _image) = session(&mut dwarf, None);
    let allocation = Address::new(BASE + 0x300);
    let mut allocation_bytes = words(&[1, 1]);
    allocation_bytes.push(42);
    session.write_memory(allocation, &allocation_bytes).expect("store allocation");
    let path = ferros_core::values::Path::parse("rc.ptr").expect("parse rc.ptr");
    let mut print = |target: u64| {
        session.write_memory(rc_at, &words(&[target])).expect("store Rc");
        let vars = session.selected_frame_variables().expect("rc local");
        session
            .format_path(&vars[0], &path, FormatOptions::default())
            .map(|formatted| formatted.text)
            .map_err(|error| error.to_string())
    };
    // The payload's `ptr` wins over the Rc's own `ptr`, as Rust's auto-dereference does.
    assert_eq!(print(allocation.value()), Ok("42".to_owned()));
    // An unreadable allocation is the error, not a silent fall back to the Rc's NonNull.
    let unmapped = BASE + IMAGE_SIZE;
    assert_eq!(
        print(unmapped),
        Err(format!("`rc`: not found: address {unmapped:#x} is not mapped"))
    );
}

/// A `Cell<isize>` holding an `UnsafeCell<isize>`, in a unit whose `DW_AT_producer` is
/// `producer`, as local `cell` in the selected frame.
fn cell_from_producer(producer: Option<&str>) -> DwarfUnit
{
    let (mut dwarf, function, _) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let root = unit.root();
    if let Some(producer) = producer {
        unit.get_mut(root)
            .set(gimli::DW_AT_producer, Attr::String(producer.as_bytes().to_vec()));
    }
    let isize = index_type(unit, gimli::DW_ATE_signed, 8);
    unit.get_mut(isize).set(gimli::DW_AT_name, Attr::String(b"isize".to_vec()));
    let unsafe_cell = named_struct(unit, root, "core::cell::UnsafeCell<isize>", 8);
    add_member(unit, unsafe_cell, "value", isize, 0);
    let cell = named_struct(unit, root, "core::cell::Cell<isize>", 8);
    add_member(unit, cell, "value", unsafe_cell, 0);
    local(unit, function, "cell", cell, register_location());
    dwarf
}

#[test]
fn std_values_older_than_the_window_show_raw_fields_and_one_note()
{
    use ferros_core::test_util::{OLDEST_SUPPORTED, RustRelease, older_release_note};

    let older = RustRelease::new(OLDEST_SUPPORTED.major, OLDEST_SUPPORTED.minor - 1, 1);
    let rustc = |release: RustRelease| format!("clang LLVM (rustc version {release} (0123456789 2025-01-01))");
    let format_cell = |producer: Option<&str>| {
        let mut dwarf = cell_from_producer(producer);
        let (mut session, _image) = session(&mut dwarf, None);
        let vars = session.selected_frame_variables().expect("mock values");
        let cell = vars.iter().find(|var| var.name == "cell").expect("cell");
        session.format_variable(cell, FormatOptions::default()).text
    };

    // The nested `UnsafeCell` is raw too, and only the outermost value has the note.
    assert_eq!(
        format_cell(Some(&rustc(older))),
        format!(
            "core::cell::Cell<isize> {{ value: core::cell::UnsafeCell<isize> {{ value: 7 }} }} {}",
            older_release_note(older)
        )
    );
    // The oldest release in the window, a producer with no rustc release (C code) and no
    // producer at all still use the printer.
    assert_eq!(format_cell(Some(&rustc(OLDEST_SUPPORTED))), "7");
    assert_eq!(format_cell(Some("Apple clang version 17.0.0 (clang-1700.0.13.5)")), "7");
    assert_eq!(format_cell(None), "7");
}

#[test]
fn guard_over_a_pre_1_98_slice_of_arrays_reads_whole_elements()
{
    const LOCK: &str = "std::sync::poison::mutex::Mutex<[[u8; 2]]>";
    const GUARD: &str = "std::sync::poison::mutex::MutexGuard<[[u8; 2]]>";
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let usize = index_type(unit, gimli::DW_ATE_unsigned, 8);
    unit.get_mut(usize).set(gimli::DW_AT_name, Attr::String(b"usize".to_vec()));
    // Before Rust 1.98 the unsized slice payload is typed as its element, `[u8; 2]`.
    let array = array_with_bounds(unit, byte, Some(usize), Attr::Udata(0), Attr::Udata(1));
    let cell = named_struct(unit, root, "core::cell::UnsafeCell<[[u8; 2]]>", 0);
    add_member(unit, cell, "value", array, 0);
    let lock = named_struct(unit, root, LOCK, 0);
    add_member(unit, lock, "inner", usize, 0);
    add_member(unit, lock, "data", cell, 8);
    let data = pointer_to(unit, "*const Mutex<[[u8; 2]]>", lock);
    let reference = named_struct(unit, root, "&std::sync::poison::mutex::Mutex<[[u8; 2]]>", 16);
    add_member(unit, reference, "data_ptr", data, 0);
    add_member(unit, reference, "length", usize, 8);
    let guard = named_struct(unit, root, GUARD, 16);
    add_member(unit, guard, "lock", reference, 0);
    let lock_address = Address::new(BASE + 0x200);
    let guard_address = Address::new(BASE + 0x220);
    static_local(unit, function, "guard", guard, guard_address);

    let (mut session, _image) = session(&mut dwarf, None);
    let mut lock_bytes = words(&[0]);
    lock_bytes.extend([1, 2, 3, 4]);
    session.write_memory(lock_address, &lock_bytes).expect("store mock lock");
    session
        .write_memory(guard_address, &words(&[lock_address.value(), 2]))
        .expect("store mock guard");
    let vars = session.selected_frame_variables().expect("mock values");
    let var = vars.iter().find(|var| var.name == "guard").expect("guard");
    assert_eq!(
        session.format_variable(var, FormatOptions::default()).text,
        "MutexGuard [[1, 2], [3, 4]]"
    );
}

#[test]
fn print_path_reports_an_unreadable_root_by_its_own_reason()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let array = array_with_bounds(unit, byte, None, Attr::Udata(0), Attr::Udata(3));
    let mut straddling = Expression::new();
    // Starts inside the mapped image and runs past its end, so the read fails at a known address.
    straddling.op_addr(DwarfAddress::Constant(BASE + IMAGE_SIZE - 2));
    local(unit, function, "array", array, straddling);

    let (mut session, _image) = session(&mut dwarf, None);
    let vars = session.selected_frame_variables().expect("inspect locals");
    let root = &vars[0];
    let reason = root.value.bytes.as_ref().expect_err("unreadable root bytes").to_string();
    let path = Path::parse("array[1]").expect("parse path");
    let error = session
        .format_path(root, &path, FormatOptions::default())
        .expect_err("unreadable root");
    // Only an over-limit root is evaluated from its address; any other failure names the root.
    assert!(error.to_string().contains(&reason), "{error} should carry `{reason}`");
}

/// `Session::statics_page` reads only the statics of the page asked for (issue #460: the
/// DAP Statics scope pages before it builds nodes), answers the total, and a `count` of
/// `0` reads none.
#[test]
fn a_statics_page_reads_only_its_slice()
{
    let (mut dwarf, function, byte) = dwarf_function(Some("function"));
    let unit = &mut dwarf.unit;
    for index in 0..5_u64 {
        static_local(unit, function, &format!("s{index}"), byte, Address::new(BASE + 0x300 + index));
    }
    let (mut session, mock, _image) = session_with(&mut dwarf, None, |backend| backend);
    session
        .write_memory(Address::new(BASE + 0x300), &[10, 11, 12, 13, 14])
        .expect("write statics");
    let static_reads = |mock: &MockBackend| {
        mock.calls()
            .into_iter()
            .filter_map(|call| match call {
                MockCall::ReadMemory { address, .. } if (BASE + 0x300..BASE + 0x305).contains(&address.value()) => {
                    Some(address.value() - BASE - 0x300)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let before = static_reads(&mock).len();
    let (total, page) = session.statics_page(1, 2).expect("a page of statics");
    assert_eq!(total, 5);
    let names: Vec<&str> = page.iter().map(|found| found.variable.name.as_str()).collect();
    assert_eq!(names, ["function::s1", "function::s2"]);
    assert_eq!(&static_reads(&mock)[before..], [1, 2], "only the page's statics are read");
    let (total, empty) = session.statics_page(0, 0).expect("the total only");
    assert_eq!((total, empty.len()), (5, 0));
    assert_eq!(static_reads(&mock).len(), before + 2, "a count of 0 reads nothing");
}

/// Issue #1403: one unit from a newer release is enough, whatever the others are and wherever
/// it is; verified releases, their point releases, C code and compilers that name no rustc
/// version are not. Each image is answered for once.
#[test]
fn a_unit_from_a_newer_release_is_reported_once()
{
    use ferros_core::test_util::{NEWEST_VERIFIED, RustRelease};

    let RustRelease { major, minor, .. } = NEWEST_VERIFIED;
    let rustc =
        |minor: u32, rest: &str| format!("clang LLVM (rustc version {major}.{minor}.{rest} (0123456789 2026-01-01))");
    let session_with = |producers: &[Option<&str>]| {
        let mut dwarf = Dwarf::default();
        for producer in producers {
            let encoding = gimli::Encoding {
                format: gimli::Format::Dwarf32,
                version: 4,
                address_size: 8,
            };
            let id = dwarf.units.add(Unit::new(encoding, LineProgram::none()));
            let text = producer.map(|text| dwarf.strings.add(text));
            let unit = dwarf.units.get_mut(id);
            if let Some(text) = text {
                unit.get_mut(unit.root()).set(gimli::DW_AT_producer, Attr::StringRef(text));
            }
        }
        let mut sections = Sections::new(EndianVec::new(LittleEndian));
        dwarf.write(&mut sections).expect("write synthetic DWARF");
        session_with_sections(&sections, None, |backend| backend)
    };
    let check = |producers: &[Option<&str>], expected: Option<String>| {
        let (mut session, _backend, _cleanup) = session_with(producers);
        assert_eq!(session.take_unverified_compiler(), None, "no debug information is read yet");
        let _ = session.set_breakpoint(ferros_core::BreakpointLocation::Line {
            file: "main.rs".into(),
            line: 1,
        });
        let found = session.take_unverified_compiler();
        assert_eq!(found.map(|found| found.version), expected, "{producers:?}");
        assert_eq!(session.take_unverified_compiler(), None, "{producers:?}: once");
    };

    let clang = Some("Apple clang version 21.0.0");
    let (verified, point) = (rustc(minor, "0"), rustc(minor, "1"));
    let (upcoming, older) = (rustc(minor, "0-nightly"), rustc(minor - 1, "0"));
    check(&[], None);
    check(&[clang, None, Some("my toolchain 7")], None);
    check(&[Some(&verified), Some(&point), clang], None);
    check(&[Some(&upcoming), Some(&older)], None);
    for rest in ["0", "0-beta.3", "0-nightly"] {
        let newer = rustc(minor + 1, rest);
        let version = Some(format!("{major}.{}.{rest}", minor + 1));
        check(&[Some(&newer)], version.clone());
        check(&[clang, None, Some(&newer)], version.clone());
        check(&[Some(&older), Some(&newer), Some(&newer)], version);
    }
}
