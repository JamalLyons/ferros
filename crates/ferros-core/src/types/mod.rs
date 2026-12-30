//! # Types
//!
//! Platform-agnostic types used throughout the debugger.
//!
//! These types abstract away platform-specific details, allowing the rest of
//! the debugger to work with concepts like "process ID" and "registers" without
//! knowing whether we're on macOS, Linux, or Windows.

mod address;
pub(crate) mod build_id;
pub(crate) mod origin;
mod process;
mod registers;
mod stack;
mod symbols;

// Re-export all public types
pub use address::Address;
pub(crate) use build_id::same_build;
pub use build_id::{BuildId, BuildIdentity};
pub use origin::{FrameOrigin, StepFilter};
pub use process::{Architecture, MemoryPermissions, MemoryRegion, MemoryRegionId, ProcessId, ThreadId};
pub use registers::{Arm64Register, FloatingPointState, RegisterId, Registers, VectorRegisterValue, X86_64Register};
pub(crate) use stack::{CallerProof, PreservedVectors, vector_register};
pub use stack::{FrameId, FrameKind, FrameRegisters, FrameStatus, StackFrame, StackTrace};
pub use symbols::{FunctionParameter, SourceLocation, SymbolLanguage, SymbolName, SymbolSource};

#[cfg(test)]
mod tests
{
    use std::collections::HashSet;
    use std::fmt::Display;
    use std::hash::Hash;

    use super::*;

    fn assert_id_conventions<Id, Raw>(
        low_raw: Raw,
        high_raw: Raw,
        new_fn: fn(Raw) -> Id,
        raw_fn: fn(Id) -> Raw,
        expected_low_display: &str,
    ) where
        Id: Copy + Clone + std::fmt::Debug + Display + Eq + Ord + Hash + From<Raw>,
        Raw: Copy + std::fmt::Debug + Eq + From<Id>,
    {
        let low = new_fn(low_raw);
        let high = new_fn(high_raw);

        assert_eq!(raw_fn(low), low_raw);
        assert_eq!(raw_fn(high), high_raw);
        assert_eq!(Id::from(low_raw), low);
        assert_eq!(Raw::from(low), low_raw);
        assert_eq!(Id::from(high_raw), high);
        assert_eq!(Raw::from(high), high_raw);

        assert_eq!(low.to_string(), expected_low_display);
        assert!(low < high);
        assert_ne!(low, high);

        let mut set = HashSet::new();
        set.insert(low);
        set.insert(high);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&low));
    }

    #[test]
    fn id_newtypes_share_one_convention()
    {
        const ADDR: Address = Address::new(0x1234);
        const ADDR_RAW: u64 = ADDR.raw();
        const PID: ProcessId = ProcessId::new(42);
        const PID_RAW: u32 = PID.raw();
        const TID: ThreadId = ThreadId::new(7);
        const TID_RAW: u64 = TID.raw();
        const REGION: MemoryRegionId = MemoryRegionId::new(3);
        const REGION_RAW: usize = REGION.raw();
        const FRAME: FrameId = FrameId::new(0x1_0000_0000_0000_0002);
        const FRAME_RAW: u128 = FRAME.raw();

        assert_eq!((ADDR_RAW, PID_RAW, TID_RAW, REGION_RAW), (0x1234, 42, 7, 3));
        assert_eq!(FRAME_RAW, 0x1_0000_0000_0000_0002);

        assert_id_conventions(0x1234_u64, u64::MAX, Address::new, Address::raw, "0x0000000000001234");
        assert_id_conventions(42_u32, u32::MAX, ProcessId::new, ProcessId::raw, "42");
        assert_id_conventions(7_u64, u64::MAX, ThreadId::new, ThreadId::raw, "7");
        assert_id_conventions(3_usize, usize::MAX, MemoryRegionId::new, MemoryRegionId::raw, "3");
        assert_id_conventions(0x1234_u128, u128::MAX, FrameId::new, FrameId::raw, "0x1234");
    }

    #[test]
    fn memory_permissions_display_and_round_trip()
    {
        let cases = [
            ((false, false, false), "---"),
            ((true, false, false), "r--"),
            ((false, true, false), "-w-"),
            ((false, false, true), "--x"),
            ((true, true, false), "rw-"),
            ((true, false, true), "r-x"),
            ((false, true, true), "-wx"),
            ((true, true, true), "rwx"),
        ];

        assert_eq!(MemoryPermissions::NONE, MemoryPermissions::new(false, false, false));
        assert_eq!(MemoryPermissions::default(), MemoryPermissions::NONE);

        for ((r, w, x), expected) in cases {
            let perms = MemoryPermissions::new(r, w, x);
            assert_eq!(perms.read(), r);
            assert_eq!(perms.write(), w);
            assert_eq!(perms.execute(), x);
            assert_eq!(perms.to_string(), expected);
            assert_eq!(expected.parse::<MemoryPermissions>(), Ok(perms));

            let region = MemoryRegion::new(
                MemoryRegionId::new(0),
                Address::new(0x1000),
                Address::new(0x2000),
                perms,
                None,
            );
            assert_eq!(region.is_readable(), r);
            assert_eq!(region.is_writable(), w);
            assert_eq!(region.is_executable(), x);
        }

        // Older traces recorded the unpadded form.
        for (legacy, perms) in [
            ("", MemoryPermissions::NONE),
            ("rx", MemoryPermissions::new(true, false, true)),
            ("rw", MemoryPermissions::new(true, true, false)),
            ("x", MemoryPermissions::new(false, false, true)),
        ] {
            assert_eq!(legacy.parse::<MemoryPermissions>(), Ok(perms), "{legacy:?}");
        }

        for invalid in ["xr", "rwxw", "rr", "z--", "-z-", "--z", "r-"] {
            assert!(invalid.parse::<MemoryPermissions>().is_err(), "{invalid:?} should fail");
        }
    }
}
