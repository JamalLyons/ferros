//! Unit tests for the birth traps: site masking, planned writes, and slice parsing.

use std::fs;

use ferros_core::backend::{ImageRole, LoadedImage};
use object::{File, Object};

use super::sites::{ENTRY_SYMBOLS, defined_symbol, file_instruction, macho_slices, main_executable, walk_uuid};
use super::*;

fn image(path: &str, role: ImageRole) -> LoadedImage
{
    LoadedImage {
        path: path.into(),
        load_address: Address::from(0x1000u64),
        build_id: ferros_core::types::BuildIdentity::Unknown,
        role,
    }
}

/// Issue #244: the `LC_MAIN` bridge is read from the image marked as the main
/// executable, not from whichever image is listed first.
#[test]
fn main_entry_image_is_the_one_marked_main_wherever_it_is_listed()
{
    let library = image("/usr/lib/libSystem.B.dylib", ImageRole::Library);
    let main = image("/bin/prog", ImageRole::MainExecutable);
    let images = [library, main.clone()];
    assert_eq!(main_executable(&images).path, main.path);
}

/// On this machine both pthread entries are `stp xzr, xzr, [sp, #-16]!` then `bl`.
/// The debugger must execute that `stp`; this locks the bytes the slice actually contains.
#[test]
fn pthread_entries_are_stp_then_bl()
{
    const STP_XZR_XZR_PREDEC: [u8; 4] = [0xff, 0x7f, 0xbf, 0xa9];
    let bytes = fs::read("/usr/lib/system/libsystem_pthread.dylib").expect("pthread dylib");
    let slices = macho_slices(&bytes).expect("slices");
    assert!(slices.len() > 1, "expected a fat libsystem_pthread");
    for slice in slices {
        let file = File::parse(slice).expect("slice");
        if file.architecture() != object::Architecture::Aarch64 {
            continue;
        }
        for name in ENTRY_SYMBOLS {
            let vm = defined_symbol(&file, name).unwrap_or_else(|err| panic!("{name}: {err}"));
            let first = file_instruction(&file, vm).unwrap_or_else(|| panic!("{name} first instruction"));
            let second = file_instruction(&file, vm + 4).unwrap_or_else(|| panic!("{name} second instruction"));
            assert_eq!(first, STP_XZR_XZR_PREDEC, "{name} first instruction changed");
            assert_eq!(second[3] & 0xfc, 0x94, "{name} second instruction is not bl: {second:02x?}");
        }
    }
}

fn armed_site(address: u64) -> BirthSite
{
    BirthSite {
        address,
        original: STP_XZR_XZR_PREDEC,
        armed: true,
        client_breakpoint: false,
        entry: true,
    }
}

#[test]
fn reads_show_the_original_under_a_trap()
{
    let policy = BirthPolicy {
        sites: vec![armed_site(0x1004)],
        ..BirthPolicy::default()
    };
    let mut data = [0x11; 8];
    data[4..].copy_from_slice(&BRK);
    policy.mask_read(0x1000, &mut data);
    assert_eq!(data[4..], STP_XZR_XZR_PREDEC);
    let mut tail = BRK[2..].to_vec();
    policy.mask_read(0x1006, &mut tail);
    assert_eq!(tail, STP_XZR_XZR_PREDEC[2..]);
}

/// Plan and commit one engine write, as the backend does once the store succeeds.
fn store(policy: &mut BirthPolicy, address: u64, data: &[u8]) -> Option<Vec<u8>>
{
    let write = policy.plan_engine_write(address, data)?;
    let bytes = write.bytes.clone();
    policy.commit_engine_write(write);
    Some(bytes)
}

#[test]
fn writes_over_a_trap_keep_it_and_track_the_engine()
{
    let mut policy = BirthPolicy {
        sites: vec![armed_site(0x1000)],
        ..BirthPolicy::default()
    };
    assert_eq!(store(&mut policy, 0x1000, &BRK).as_deref(), Some(&BRK[..]));
    assert!(policy.sites[0].client_breakpoint);
    let mut cover = vec![0x22; 2];
    cover.extend_from_slice(&STP_XZR_XZR_PREDEC);
    assert_eq!(store(&mut policy, 0x0ffe, &cover).expect("covered")[2..], BRK);
    assert!(!policy.sites[0].client_breakpoint);
    assert_eq!(policy.sites[0].original, STP_XZR_XZR_PREDEC);
    assert!(policy.plan_engine_write(0x1004, &[0; 4]).is_none());
}

/// A plan whose store fails is dropped: no site changes until the commit.
#[test]
fn a_planned_write_changes_no_site_before_its_commit()
{
    const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5];
    let mut policy = BirthPolicy {
        sites: vec![armed_site(0x1000), armed_site(0x1008)],
        ..BirthPolicy::default()
    };
    let mut data = [0x33; 12];
    data[..4].copy_from_slice(&NOP);
    data[8..].copy_from_slice(&BRK);
    let write = policy.plan_engine_write(0x1000, &data).expect("covered");
    assert_eq!(write.bytes[..4], BRK);
    assert_eq!(write.bytes[4..8], [0x33; 4]);
    assert_eq!(write.bytes[8..], BRK);
    for site in &policy.sites {
        assert_eq!(site.original, STP_XZR_XZR_PREDEC);
        assert!(!site.client_breakpoint);
    }
    let mut read = [0; 12];
    read[..4].copy_from_slice(&BRK);
    read[8..].copy_from_slice(&BRK);
    policy.mask_read(0x1000, &mut read);
    assert_eq!(read[..4], STP_XZR_XZR_PREDEC);
    assert_eq!(read[8..], STP_XZR_XZR_PREDEC);
    policy.commit_engine_write(write);
    assert_eq!(policy.sites[0].original, NOP);
    assert!(!policy.sites[0].client_breakpoint);
    assert_eq!(policy.sites[1].original, STP_XZR_XZR_PREDEC);
    assert!(policy.sites[1].client_breakpoint);
}

#[test]
fn uuid_walk_rejects_a_truncated_header()
{
    assert!(walk_uuid(&[0; 32], 1, 16).is_err());
}
