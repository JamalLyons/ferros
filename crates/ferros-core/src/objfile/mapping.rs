//! Checked translation between an image's file (link-time) addresses and its runtime
//! addresses, from the segments its format describes. No DWARF: a stripped image has
//! one too.

use crate::error::{DebuggerError, Result};
use crate::types::Address;

/// Checked address translation for an image's mapped segments.
///
/// This contains no DWARF and can therefore be used even for stripped images.
/// `load_address` is the runtime address of the image's first byte (its header); the
/// corresponding file virtual address comes from the segment covering file offset zero.
///
/// An [`ObjectFormat`](super::ObjectFormat) builds one with
/// [`from_segments`](Self::from_segments), from the header the loader mapped (which stays
/// valid while the file is replaced or removed) or from the file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageMapping
{
    file_base: u64,
    load_address: u64,
    segments: Vec<(u64, u64, u64)>,
}

/// One segment of an image, as its format describes it, for
/// [`ImageMapping::from_segments`]. Addresses are file (link-time) virtual addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSegment
{
    /// The segment's link-time virtual address.
    pub address: u64,
    /// The segment's size in memory.
    pub size: u64,
    /// Offset of the segment's bytes in the file.
    pub file_offset: u64,
    /// Bytes of the segment backed by the file.
    pub file_size: u64,
}

impl ImageMapping
{
    /// The layout of an image whose header is mapped at `load_address`, from its
    /// `segments`. The segment at file offset zero with file bytes gives the slide;
    /// segments of size zero are left out. A format leaves out segments that reserve
    /// address space without mapping the image (a guard region at address zero).
    ///
    /// # Errors
    /// Returns an error when no segment covers the header or a segment overflows the
    /// address space once relocated.
    pub fn from_segments(segments: &[ImageSegment], load_address: u64) -> Result<Self>
    {
        let file_base = segments
            .iter()
            .find(|segment| segment.file_offset == 0 && segment.file_size != 0)
            .map(|segment| segment.address)
            .ok_or_else(|| DebuggerError::InvalidArgument("image has no segment covering its header".into()))?;
        let mut mapping = Self {
            file_base,
            load_address,
            segments: Vec::new(),
        };
        for segment in segments {
            if segment.size == 0 {
                continue;
            }
            let address = segment.address;
            let runtime = mapping
                .relocate(address)
                .ok_or_else(|| DebuggerError::InvalidArgument("image relocation overflows address space".into()))?;
            address
                .checked_add(segment.size)
                .and_then(|_| runtime.checked_add(segment.size))
                .ok_or_else(|| DebuggerError::InvalidArgument("image segment overflows address space".into()))?;
            mapping.segments.push((address, runtime, segment.size));
        }
        Ok(mapping)
    }

    /// The runtime address of the file virtual address `address`, by the image's slide,
    /// whether or not a segment covers it; `None` on overflow.
    #[must_use]
    pub fn relocate(&self, address: u64) -> Option<u64>
    {
        u64::try_from(i128::from(address) + i128::from(self.load_address) - i128::from(self.file_base)).ok()
    }

    /// The runtime address of the image's header.
    #[must_use]
    pub const fn load_address(&self) -> u64
    {
        self.load_address
    }

    pub(crate) fn runtime_range(&self) -> (u64, u64)
    {
        (
            self.load_address,
            self.segments
                .iter()
                .map(|&(_, start, size)| start + size)
                .max()
                .unwrap_or(self.load_address),
        )
    }

    /// Whether the runtime address lies in an actual mapped segment.
    pub fn contains(&self, address: Address) -> bool
    {
        self.file_address(address).is_some()
    }

    /// Convert a runtime address to a file virtual address, excluding segment gaps.
    pub fn file_address(&self, address: Address) -> Option<u64>
    {
        self.segments.iter().find_map(|&(file, runtime, size)| {
            address
                .value()
                .checked_sub(runtime)
                .filter(|offset| *offset < size)
                .and_then(|offset| file.checked_add(offset))
        })
    }

    /// Convert a file virtual address to a runtime address, excluding segment gaps.
    pub fn runtime_address(&self, address: u64) -> Option<Address>
    {
        self.segments.iter().find_map(|&(file, runtime, size)| {
            address
                .checked_sub(file)
                .filter(|offset| *offset < size)
                .and_then(|offset| runtime.checked_add(offset))
                .map(Address::new)
        })
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn segment(address: u64, size: u64, file_offset: u64, file_size: u64) -> ImageSegment
    {
        ImageSegment {
            address,
            size,
            file_offset,
            file_size,
        }
    }

    #[test]
    fn mapping_uses_the_header_segment_skips_empty_ones_and_rejects_overflow()
    {
        let segments = [
            segment(0, 0, 0, 0),
            segment(0x1_0000_0000, 0x1000, 0, 248),
            segment(0x1_0000_1800, 0, 0x800, 0),
            segment(0x1_0000_2000, 0x1000, 0x1000, 0),
        ];
        let mapping = ImageMapping::from_segments(&segments, 0x1000).unwrap();
        assert_eq!(mapping.file_address(Address::new(0x1020)), Some(0x1_0000_0020));
        assert_eq!(mapping.runtime_address(0x1_0000_2020), Some(Address::new(0x3020)));
        assert_eq!(mapping.runtime_address(0), None);
        assert_eq!(mapping.runtime_address(0x1_0000_1000), None);
        assert_eq!(mapping.load_address(), 0x1000);
        assert!(ImageMapping::from_segments(&segments, u64::MAX - 0x100).is_err());
        assert!(
            ImageMapping::from_segments(&segments[2..], 0x1000).is_err(),
            "no segment covers the header"
        );
    }

    #[test]
    fn translations_respect_each_segment_and_gaps_in_both_directions()
    {
        let mapping = ImageMapping {
            file_base: 0x1_0000_0000,
            load_address: 0x1_1000_0000,
            segments: vec![(0x1_0000_0000, 0x1_1000_0000, 0x1000), (0x1_0000_2000, 0x1_1000_2000, 0x1000)],
        };
        assert_eq!(mapping.runtime_address(0x1_0000_0020), Some(Address::new(0x1_1000_0020)));
        assert_eq!(mapping.file_address(Address::new(0x1_1000_2020)), Some(0x1_0000_2020));
        assert_eq!(mapping.runtime_address(0x1_0000_1000), None);
        assert_eq!(mapping.file_address(Address::new(0x1_1000_1000)), None);
        assert_eq!(mapping.runtime_address(0), None);
        assert_eq!(mapping.file_address(Address::new(0)), None);
        assert_eq!(mapping.file_address(Address::new(0x1_1000_3000)), None);
    }

    #[test]
    fn relocation_checks_overflow_and_supports_negative_slide()
    {
        let mapping = ImageMapping {
            file_base: 0x1_0000_0000,
            load_address: 0x1000,
            segments: vec![],
        };
        assert_eq!(mapping.relocate(0x1_0000_0040), Some(0x1040));
        assert_eq!(mapping.relocate(0), None);
        let mapping = ImageMapping {
            file_base: 0,
            load_address: u64::MAX - 10,
            segments: vec![],
        };
        assert_eq!(mapping.relocate(11), None);
    }
}
