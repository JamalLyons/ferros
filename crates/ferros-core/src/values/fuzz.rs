//! Fuzzing checks for DWARF type resolution, value formatting, static indexing,
//! variable scopes, location lists, and DWARF expression evaluation.
//!
//! Built only under `cfg(test)` (for the corpus replay unit tests) and `cfg(fuzzing)`
//! (for the `cargo-fuzz` targets in `fuzz/`).

use std::sync::Arc;

use gimli::{AttributeValue, Dwarf, EndianArcSlice, Expression, RunTimeEndian, UnitRef};

use super::format::{FormatOptions, ValueFormatter, ValueView};
use super::location::{LocationEvaluator, read_constant};
use super::scope::frame_variables;
use super::types::DieOffset;
use crate::error::{DebuggerError, Result as EngineResult};
use crate::symbols::fuzz::{ByteCursor, FILE_BASE, IMAGE_SIZE, STACK_BASE, load_dwarf_image};
use crate::types::{Address, FrameId, FrameKind, FrameRegisters, PreservedVectors, ThreadId, VectorRegisterValue};

/// Read a slice from a bounded synthetic memory buffer mapped at `base`.
fn read_bounded_memory(base: u64, mem: &[u8], address: Address, len: usize) -> EngineResult<Vec<u8>>
{
    let Some(offset) = address.value().checked_sub(base) else {
        return Err(DebuggerError::InvalidArgument(format!("unmapped read at {address}")));
    };
    let Ok(offset) = usize::try_from(offset) else {
        return Err(DebuggerError::InvalidArgument(format!("unmapped read at {address}")));
    };
    let Some(end) = offset.checked_add(len) else {
        return Err(DebuggerError::InvalidArgument(format!("overflowing read at {address}")));
    };
    mem.get(offset..end)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| DebuggerError::InvalidArgument(format!("out-of-bounds read at {address}")))
}

/// Fuzz check (`just fuzz dwarf_types`, and the corpus replay test): decode arbitrary
/// DWARF sections through an in-memory `ObjectFormat`, build [`TypeTable`](super::types::TypeTable),
/// resolve types by name and DIE offset, format fuzzed bytes against resolved types, and
/// index statics.
pub fn check_dwarf_types(data: &[u8])
{
    let Some((_cache, image, _load_address, mut cursor)) = load_dwarf_image(data) else {
        return;
    };

    let name_query = cursor.take_string(128);
    let die_offsets = [
        u64::from(cursor.take_u16()),
        u64::from(cursor.take_u16()),
        u64::from(cursor.take_u16()),
        u64::from(cursor.take_u16()),
    ];
    let vtable_addr = cursor.take_u64();
    let value_bytes = cursor.take_slice(256);
    let mem_bytes = cursor.take_slice(512);

    // Exercise static variable indexing alongside types.
    let _ = image.statics();

    let Ok(table) = image.types() else {
        return;
    };
    let _ = table.skipped();

    let mut resolved = Vec::new();
    for name in [name_query.as_str(), "u32", "Point", "[u8; 4]", "Option<u32>"] {
        if let Some(id) = table.type_named(name) {
            resolved.push(id);
        }
    }
    for offset in die_offsets {
        if let Some(id) = table.type_at(DieOffset(offset)) {
            resolved.push(id);
        }
        if let Some(id) = table.type_of(DieOffset(offset)) {
            resolved.push(id);
        }
    }
    for offset in table.indexed_offsets(32) {
        if let Some(id) = table.type_at(DieOffset(offset as u64)) {
            resolved.push(id);
        }
    }
    if let Some(id) = table.concrete_type_for_vtable(vtable_addr) {
        resolved.push(id);
    }

    // Format fuzzed bytes against each resolved type (bounded to 32 types).
    let mut read_mem = |addr: Address, len: usize| read_bounded_memory(STACK_BASE, mem_bytes, addr, len);
    for id in resolved.into_iter().take(32) {
        let stripped = table.strip_aliases(id);
        assert!(table.get(id).is_some(), "resolved TypeId missing from arena");
        let _ = table.release(stripped);
        let mut formatter = ValueFormatter::reading(table, image.endian(), FormatOptions::default(), &mut read_mem);
        let _ = formatter.format(ValueView {
            ty: stripped,
            bytes: value_bytes,
            address: Some(Address::new(STACK_BASE)),
        });
    }
}

/// Build a minimal valid DWARF v4 compilation unit for direct expression evaluation.
fn minimal_unit(
    endian: RunTimeEndian,
) -> (
    Dwarf<EndianArcSlice<RunTimeEndian>>,
    gimli::Unit<EndianArcSlice<RunTimeEndian>>,
)
{
    let mut info = Vec::new();
    let push_u32 = |buf: &mut Vec<u8>, v: u32| match endian {
        RunTimeEndian::Little => buf.extend_from_slice(&v.to_le_bytes()),
        RunTimeEndian::Big => buf.extend_from_slice(&v.to_be_bytes()),
    };
    let push_u16 = |buf: &mut Vec<u8>, v: u16| match endian {
        RunTimeEndian::Little => buf.extend_from_slice(&v.to_le_bytes()),
        RunTimeEndian::Big => buf.extend_from_slice(&v.to_be_bytes()),
    };
    // Unit header: length (8 bytes after length field), version 4, abbrev offset 0, addr_size 8,
    // plus one compile_unit DIE (abbrev code 1).
    push_u32(&mut info, 8);
    push_u16(&mut info, 4);
    push_u32(&mut info, 0);
    info.push(8);
    info.push(1);

    // Abbrev 1: DW_TAG_compile_unit (0x11), no children (0), no attributes (0, 0), end (0).
    let abbrev_arc: Arc<[u8]> = vec![1, 0x11, 0, 0, 0, 0].into();
    let info_arc: Arc<[u8]> = info.into();
    let empty: Arc<[u8]> = Vec::new().into();
    let dwarf = Dwarf::load(|id| {
        let bytes = match id {
            gimli::SectionId::DebugInfo => info_arc.clone(),
            gimli::SectionId::DebugAbbrev => abbrev_arc.clone(),
            _ => empty.clone(),
        };
        Ok::<_, gimli::Error>(EndianArcSlice::new(bytes, endian))
    })
    .expect("minimal DWARF loads");
    let header = dwarf.units().next().expect("unit header").expect("one unit");
    let unit = dwarf.unit(header).expect("minimal unit parses");
    (dwarf, unit)
}

fn fuzzed_frame_registers(cursor: &mut ByteCursor<'_>) -> FrameRegisters
{
    let mask = cursor.take_u64();
    let cfa = (cursor.take_u8() & 1 != 0).then(|| Address::new(STACK_BASE + u64::from(cursor.take_u16() & 0x3f8)));
    let mut vals = [0u64; 33];
    // Populate a few key registers from the cursor; derive the rest deterministically.
    vals[0] = cursor.take_u64();
    vals[1] = cursor.take_u64();
    vals[29] = STACK_BASE + u64::from(cursor.take_u16() & 0x3f8);
    vals[30] = FILE_BASE + 0x1000 + u64::from(cursor.take_u16());
    vals[31] = STACK_BASE + u64::from(cursor.take_u16() & 0x3f8);
    vals[32] = FILE_BASE + 0x1000 + u64::from(cursor.take_u16());
    let registers = FrameRegisters::new(cfa, |reg| {
        let idx = usize::from(reg);
        (idx < vals.len() && (mask & (1u64 << idx)) != 0).then(|| vals[idx])
    });
    // V0-V31 of a stopped frame, the low halves of V8-V15 of a caller, or none of them.
    let vectors = vec![VectorRegisterValue::from_u128(u128::from(vals[0]) << 64 | u128::from(vals[1])); 32];
    match mask >> 62 {
        0 => registers,
        1 => registers.with_preserved_vectors(PreservedVectors::of(&vectors)),
        _ => registers.with_vectors(vectors),
    }
}

fn check_direct_expression(data: &[u8])
{
    let mut cursor = ByteCursor::new(data);
    let flags = cursor.take_u8();
    let endian = if flags & 2 == 0 {
        RunTimeEndian::Little
    } else {
        RunTimeEndian::Big
    };
    let expr_bytes: Arc<[u8]> = cursor.take_slice(512).into();
    let frame_base_bytes: Arc<[u8]> = cursor.take_slice(128).into();
    let byte_size = match cursor.take_u8() % 8 {
        0 => None,
        1 => Some(0),
        2 => Some(1),
        3 => Some(4),
        4 => Some(8),
        5 => Some(16),
        6 => Some(u64::from(cursor.take_u16())),
        _ => Some(u64::MAX),
    };
    let regs = fuzzed_frame_registers(&mut cursor);
    let mem_bytes = cursor.take_slice(512);
    let const_bytes: Arc<[u8]> = cursor.take_slice(64).into();

    let (dwarf, unit) = minimal_unit(endian);
    let unit_ref = UnitRef::new(&dwarf, &unit);

    let frame_base = if frame_base_bytes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Expression(EndianArcSlice::new(frame_base_bytes, endian))))
    };
    let mut evaluator = LocationEvaluator::new(
        unit_ref,
        &regs,
        |addr, len| read_bounded_memory(STACK_BASE, mem_bytes, addr, len),
        |file_addr| {
            (FILE_BASE..FILE_BASE + IMAGE_SIZE)
                .contains(&file_addr)
                .then(|| Address::new(file_addr))
        },
        frame_base,
    );
    let value = evaluator.read_value(Expression(EndianArcSlice::new(expr_bytes, endian)), byte_size);
    if let Ok(bytes) = &value.bytes
        && let Some(expected) = byte_size
        && expected <= 1024 * 1024
    {
        assert_eq!(bytes.len() as u64, expected, "returned bytes length mismatch");
    }

    // Exercise constant-value decoding on several DWARF attribute forms.
    let block = AttributeValue::Block(EndianArcSlice::new(const_bytes, endian));
    let _ = read_constant(unit_ref, Ok(Some(block)), byte_size);
    let _ = read_constant(unit_ref, Ok(Some(AttributeValue::Udata(u64::from(flags)))), byte_size);
    let _ = read_constant(
        unit_ref,
        Ok(Some(AttributeValue::Sdata(i64::from(flags.cast_signed())))),
        byte_size,
    );
    let _ = read_constant(unit_ref, Ok(Some(AttributeValue::Flag(flags & 4 != 0))), byte_size);
}

fn check_scope_variables(data: &[u8])
{
    let Some((_cache, image, _load_address, mut cursor)) = load_dwarf_image(data) else {
        return;
    };
    let pc_offset = u64::from(cursor.take_u32()) % IMAGE_SIZE;
    let regs = fuzzed_frame_registers(&mut cursor);
    let mem_bytes = cursor.take_slice(512);

    for file_pc in [FILE_BASE, FILE_BASE + 0x1000, FILE_BASE + pc_offset] {
        let physical = FrameId::from_parts(ThreadId::from(1), 0, 0, Address::new(file_pc), Address::new(STACK_BASE));
        for kind in [FrameKind::Physical, FrameKind::Inlined { physical, depth: 0 }] {
            let Ok(Some(frames)) = image.dwarf_frames(file_pc) else {
                continue;
            };
            let _ = frame_variables(
                frames,
                file_pc,
                kind,
                image.id(),
                &regs,
                |addr, len| read_bounded_memory(STACK_BASE, mem_bytes, addr, len),
                |addr| image.runtime_address(addr),
            );
        }
    }
}

/// Fuzz check (`just fuzz dwarf_locations`, and the corpus replay test): evaluate
/// arbitrary DWARF expressions, constant values, location lists, and variable scopes.
pub fn check_dwarf_locations(data: &[u8])
{
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    if mode & 1 == 0 {
        check_direct_expression(data);
    } else {
        check_scope_variables(rest);
    }
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use super::{check_dwarf_locations, check_dwarf_types};

    fn replay_corpus(target: &str, check: fn(&[u8]))
    {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus").join(target);
        let mut inputs = 0;
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
            let path = entry.unwrap().path();
            if path.is_file() {
                check(&std::fs::read(&path).unwrap());
                inputs += 1;
            }
        }
        assert!(inputs > 0, "{} is empty", dir.display());
    }

    /// Every input in `fuzz/corpus/dwarf_types` passes the fuzz check on stable.
    #[test]
    fn replays_dwarf_types_corpus()
    {
        replay_corpus("dwarf_types", check_dwarf_types);
    }

    /// Every input in `fuzz/corpus/dwarf_locations` passes the fuzz check on stable.
    #[test]
    fn replays_dwarf_locations_corpus()
    {
        replay_corpus("dwarf_locations", check_dwarf_locations);
    }
}
