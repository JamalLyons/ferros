use std::collections::BTreeMap;

use crate::backend::{BackendError, BackendResult};
use crate::types::Address;

#[derive(Debug, Clone)]
pub(super) struct Region
{
    pub(super) permissions: String,
    pub(super) bytes: Vec<u8>,
}

fn unmapped(address: u64) -> BackendError
{
    BackendError::NotFound(format!("address {address:#x} is not mapped"))
}

/// Split `[address, address + len)` into `(region start, offset, length)` pieces, or fail
/// with `NotFound` if any byte is unmapped.
fn segments(memory: &BTreeMap<u64, Region>, address: Address, len: usize) -> BackendResult<Vec<(u64, usize, usize)>>
{
    let mut pieces = Vec::new();
    let mut cursor = address.value();
    let mut remaining = len;
    while remaining > 0 {
        let (&start, region) = memory.range(..=cursor).next_back().ok_or_else(|| unmapped(cursor))?;
        let offset = usize::try_from(cursor - start).map_err(|_| unmapped(cursor))?;
        if offset >= region.bytes.len() {
            return Err(unmapped(cursor));
        }
        let take = remaining.min(region.bytes.len() - offset);
        pieces.push((start, offset, take));
        remaining -= take;
        if remaining > 0 {
            cursor = cursor.checked_add(take as u64).ok_or_else(|| unmapped(u64::MAX))?;
        }
    }
    Ok(pieces)
}

pub(super) fn read_bytes(memory: &BTreeMap<u64, Region>, address: Address, len: usize) -> BackendResult<Vec<u8>>
{
    // Validate the range before allocating: a bogus `len` must be an error, not a panic.
    let pieces = segments(memory, address, len)?;
    let mut out = Vec::with_capacity(len);
    for (start, offset, take) in pieces {
        out.extend_from_slice(&memory[&start].bytes[offset..offset + take]);
    }
    Ok(out)
}

pub(super) fn write_bytes(memory: &mut BTreeMap<u64, Region>, address: Address, data: &[u8]) -> BackendResult<()>
{
    let mut written = 0;
    for (start, offset, take) in segments(memory, address, data.len())? {
        if let Some(region) = memory.get_mut(&start) {
            region.bytes[offset..offset + take].copy_from_slice(&data[written..written + take]);
        }
        written += take;
    }
    Ok(())
}

pub(super) fn insert_region(memory: &mut BTreeMap<u64, Region>, start: Address, permissions: &str, bytes: Vec<u8>)
{
    let start = start.value();
    assert!(!bytes.is_empty(), "mock region at {start:#x} is empty");
    let end = start
        .checked_add(bytes.len() as u64)
        .unwrap_or_else(|| panic!("mock region at {start:#x} overflows the address space"));
    let overlaps = memory
        .iter()
        .any(|(&s, region)| s < end && start < s + region.bytes.len() as u64);
    assert!(!overlaps, "mock region {start:#x}..{end:#x} overlaps an existing region");
    memory.insert(
        start,
        Region {
            permissions: permissions.to_owned(),
            bytes,
        },
    );
}

pub(super) fn unmap_region(memory: &mut BTreeMap<u64, Region>, start: Address)
{
    assert!(memory.remove(&start.value()).is_some(), "no mock region at {start}");
}

pub(super) fn overwrite_memory(memory: &mut BTreeMap<u64, Region>, address: Address, data: &[u8])
{
    write_bytes(memory, address, data).unwrap_or_else(|error| panic!("overwrite at {address}: {error}"));
}
