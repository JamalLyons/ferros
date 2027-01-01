//! Portable `catch err` tests: where its traps are, over `MockBackend` and a synthetic image
//! whose debug information has copies of `Result::from_residual`.

use std::path::PathBuf;
use std::time::Duration;

use ferros_core::backend::mock::{MockBackend, MockCallKind, MockStop, arm64_registers};
use ferros_core::backend::{BackendError, ImageLoadNotifier, ImageRole, LaunchSpec, LoadedImage};
use ferros_core::objfile::DwarfSection;
use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat, MockObjectImage};
use ferros_core::{
    Address, BreakpointLocation, BuildId, BuildIdentity, DebuggerError, ErrorCatchMode, MAX_ERROR_SITES, Session,
    SessionState, StopEvent, arch,
};

use crate::backend_mock::helpers::THREAD;

pub(super) const BASE: u64 = 0x1_0000_0000;
pub(super) const LIBRARY: u64 = 0x2_0000_0000;
pub(super) const CODE: u64 = 0x1000;
pub(super) const NOP: [u8; 4] = [0x1f, 0x20, 0x03, 0xd5];
/// `<Result<u64, u32> as FromResidual<Result<!, u32>>>::from_residual` in `core`.
pub(super) const RESULT: &str =
    "_RNvXsp_NtCsjSAAZcmtVt9_4core6resultINtB5_6ResultymEINtNtNtB7_3ops9try_trait12FromResidualIBy_zmEE13from_residualB7_";
/// The same of an `Option`.
const OPTION: &str =
    "_RNvXsK_NtCsjSAAZcmtVt9_4core6optionINtB5_6OptionmEINtNtNtB7_3ops9try_trait12FromResidualIBy_zEE13from_residualB7_";

/// A file of `places` functions of four bytes each, called `name`, and how it is mapped.
pub(super) struct Image
{
    path: PathBuf,
    base: u64,
    size: u64,
}

impl Image
{
    pub(super) fn new(base: u64, name: &str, places: usize) -> Self
    {
        let (mut file, path) = ferros_tests::scratch::create_file("ferros-mock-errors", "");
        // DWARF 4: a compile unit with children, then subprograms with an inline linkage name,
        // low_pc (address) and high_pc (data4 offset).
        let abbrev = [1, 0x11, 1, 0, 0, 2, 0x2e, 0, 0x6e, 8, 0x11, 1, 0x12, 6, 0, 0, 0];
        let mut info = vec![0; 4];
        info.extend_from_slice(&[4, 0, 0, 0, 0, 0, 8, 1]);
        for place in 0..places as u64 {
            info.push(2);
            info.extend_from_slice(name.as_bytes());
            info.push(0);
            info.extend_from_slice(&(base + CODE + place * 4).to_le_bytes());
            info.extend_from_slice(&4_u32.to_le_bytes());
        }
        info.push(0);
        let length = u32::try_from(info.len() - 4).unwrap();
        info[..4].copy_from_slice(&length.to_le_bytes());
        let size = (CODE + places as u64 * 4).next_multiple_of(0x1000) + 0x1000;
        let object = MockObjectFile::new(base, size)
            .with_dwarf(DwarfSection::DebugInfo, &info)
            .with_dwarf(DwarfSection::DebugAbbrev, &abbrev)
            .with_dwarf(DwarfSection::DebugLine, &[0]);
        std::io::Write::write_all(&mut file, &object.to_bytes()).expect("write a synthetic image");
        Self { path, base, size }
    }

    pub(super) fn loaded(&self) -> LoadedImage
    {
        LoadedImage {
            path: self.path.clone(),
            load_address: Address::new(self.base),
            build_id: BuildIdentity::Unknown,
            role: if self.base == BASE {
                ImageRole::MainExecutable
            } else {
                ImageRole::Library
            },
        }
    }

    pub(super) fn map(&self, mock: MockBackend) -> MockBackend
    {
        let mut bytes = MockObjectImage::new(0..1, 0, 0)
            .with_mapping(self.base, self.size)
            .header_bytes();
        let size = usize::try_from(self.size).expect("a small image");
        bytes.resize(usize::try_from(CODE).expect("a small offset"), 0);
        bytes.extend(NOP.iter().cycle().take(size - bytes.len()));
        mock.with_region(Address::new(self.base), "r-x", bytes)
    }
}

impl Drop for Image
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) fn place(base: u64, index: u64) -> Address
{
    Address::new(base + CODE + index * 4)
}

/// A process of `program`, stopped after its last place.
pub(super) fn process(program: &Image) -> (MockBackend, Session)
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(program.base + program.size - 0x100);
    let mock = program
        .map(MockBackend::new().with_thread(THREAD, registers))
        .with_image(program.loaded());
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    (mock, session)
}

fn launch(session: &mut Session)
{
    session.launch(&LaunchSpec::new("/mock/prog")).expect("launch");
}

pub(super) fn is_trapped(mock: &MockBackend, address: Address) -> bool
{
    let bytes = mock.peek_memory(address, 4).expect("code");
    assert!(bytes == NOP || bytes == arch::Arm64::TRAP_INSTRUCTION, "{bytes:x?}");
    bytes != NOP
}

pub(super) fn hit(address: Address) -> MockStop
{
    MockStop::new(StopEvent::Breakpoint {
        thread: THREAD,
        pc: address,
    })
    .set_pc(THREAD, address)
}

#[test]
fn every_copy_is_trapped_at_launch_and_given_back()
{
    let program = Image::new(BASE, RESULT, 3);
    let (mock, mut session) = process(&program);
    session.set_error_catch(ErrorCatchMode::Stop).expect("before the launch");
    assert_eq!(session.error_catch_status().sites, 0);
    launch(&mut session);
    assert_eq!(session.error_catch_status().sites, 3);
    assert!((0..3).all(|index| is_trapped(&mock, place(BASE, index))));
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    assert_eq!(session.error_catch_status().sites, 0);
    assert!((0..3).all(|index| !is_trapped(&mock, place(BASE, index))));
    assert!(session.address_traps().is_empty());
}

#[test]
fn the_function_of_an_option_is_not_trapped()
{
    let program = Image::new(BASE, OPTION, 2);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    assert_eq!(session.error_catch_status().sites, 0);
    assert!(!is_trapped(&mock, place(BASE, 0)));
}

/// A program with more places than are trapped says so. A library that fits is still covered.
#[test]
fn an_image_with_too_many_places_has_none_trapped_and_says_so()
{
    let program = Image::new(BASE, RESULT, MAX_ERROR_SITES + 1);
    let library = Image::new(LIBRARY, RESULT, 2);
    let (mock, mut session) = process(&program);
    let mock = library.map(mock).with_image(library.loaded());
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Record).expect("record");
    let status = session.error_catch_status();
    assert_eq!((status.sites, status.untrapped), (2, MAX_ERROR_SITES + 1));
    assert!(!is_trapped(&mock, place(BASE, 0)) && is_trapped(&mock, place(LIBRARY, 0)));
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    let status = session.error_catch_status();
    assert_eq!(
        (status.sites, status.untrapped),
        (0, MAX_ERROR_SITES + 1),
        "kept with the recording"
    );
}

#[test]
fn as_many_places_as_allowed_are_all_trapped()
{
    let program = Image::new(BASE, RESULT, MAX_ERROR_SITES);
    let (_, mut session) = process(&program);
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    let status = session.error_catch_status();
    assert_eq!((status.sites, status.untrapped), (MAX_ERROR_SITES, 0));
}

/// The only frame is `from_residual` itself: no code of the program passed the error up.
#[test]
fn a_hit_without_a_frame_of_the_programs_is_passed_over()
{
    for mode in [ErrorCatchMode::Stop, ErrorCatchMode::Record] {
        let program = Image::new(BASE, RESULT, 2);
        let (mock, mut session) = process(&program);
        launch(&mut session);
        session.set_error_catch(mode).expect("catch errors");
        mock.script(hit(place(BASE, 1)));
        // The step over the trap, then the end.
        mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, place(BASE, 2)));
        mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
        session.resume().expect("resume");
        let stop = session.wait(Some(Duration::from_secs(1))).expect("wait");
        assert_eq!(stop, Some(StopEvent::Exited { code: 0 }), "{mode:?}");
        assert_eq!(session.error_chains(), []);
        assert_eq!(session.error_catch_status().recorded, 0);
    }
}

/// Errors inside libraries are not recorded, but each one stops the program for a moment.
#[test]
fn a_record_gives_up_on_a_program_with_too_many_errors_of_others()
{
    const ALLOWED: usize = 1024;
    let program = Image::new(BASE, RESULT, 2);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Record).expect("record");
    session.resume().expect("resume");
    for _ in 0..ALLOWED {
        mock.script(hit(place(BASE, 1)));
        mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }).set_pc(THREAD, place(BASE, 2)));
    }
    while mock.script_len() > 0 {
        assert_eq!(session.wait(Some(Duration::from_millis(1))).expect("wait"), None);
    }
    assert!(!session.error_catch_status().truncated);
    assert!(is_trapped(&mock, place(BASE, 1)));
    // One more, and the program runs on without a trap to step over.
    mock.script(hit(place(BASE, 1)));
    assert_eq!(session.wait(Some(Duration::from_millis(1))).expect("wait"), None);
    assert_eq!(session.state(), SessionState::Running);
    let status = session.error_catch_status();
    assert_eq!((status.truncated, status.recorded, status.sites), (true, 0, 0));
    assert!(!is_trapped(&mock, place(BASE, 1)));
}

#[test]
fn a_trap_that_cannot_be_set_leaves_none_and_turns_it_off()
{
    let program = Image::new(BASE, RESULT, 3);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    mock.fail_on_nth(MockCallKind::WriteMemory, 2, BackendError::NotFound("gone".to_owned()));
    session
        .set_error_catch(ErrorCatchMode::Stop)
        .expect_err("the second trap fails");
    assert_eq!(session.error_catch(), ErrorCatchMode::Off);
    assert!((0..3).all(|index| !is_trapped(&mock, place(BASE, index))));
    assert!(session.address_traps().is_empty());
}

#[test]
fn a_running_program_keeps_the_setting_and_the_next_one_has_it_too()
{
    let program = Image::new(BASE, RESULT, 1);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    session.resume().expect("resume");
    let refused = session.set_error_catch(ErrorCatchMode::Off);
    assert!(matches!(refused, Err(DebuggerError::NotStopped)), "{refused:?}");
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    assert_eq!(session.wait(None).expect("wait"), Some(StopEvent::Exited { code: 0 }));
    assert_eq!(session.error_catch(), ErrorCatchMode::Stop);
    assert_eq!(session.error_catch_status().sites, 0);
    mock.overwrite_memory(place(BASE, 0), &NOP);
    launch(&mut session);
    assert!(is_trapped(&mock, place(BASE, 0)));
}

/// A detach that fails has taken the traps out already. The next stop puts them back.
#[test]
fn a_detach_takes_the_traps_out_and_a_failed_one_puts_them_back()
{
    let program = Image::new(BASE, RESULT, 2);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    mock.fail_next(MockCallKind::Detach, BackendError::NotFound("busy".to_owned()));
    session.detach().expect_err("the detach fails");
    assert_eq!(session.state(), SessionState::Stopped);
    assert!(!is_trapped(&mock, place(BASE, 0)));
    session.resume().expect("resume");
    session.interrupt().expect("interrupt");
    session.wait(Some(Duration::from_secs(1))).expect("wait").expect("a stop");
    assert!(is_trapped(&mock, place(BASE, 0)) && is_trapped(&mock, place(BASE, 1)));
    session.detach().expect("detach");
    assert!(!is_trapped(&mock, place(BASE, 0)) && !is_trapped(&mock, place(BASE, 1)));
}

/// Whichever of the two comes first and goes first, the other keeps the trap.
#[test]
fn a_users_breakpoint_and_the_trap_outlive_each_other()
{
    let program = Image::new(BASE, RESULT, 1);
    let (mock, mut session) = process(&program);
    launch(&mut session);
    let at = place(BASE, 0);

    let id = session.set_breakpoint(BreakpointLocation::Address(at)).expect("break");
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    session.delete_breakpoint(id).expect("delete");
    assert!(is_trapped(&mock, at));
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    assert!(!is_trapped(&mock, at) && session.address_traps().is_empty());

    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    let id = session.set_breakpoint(BreakpointLocation::Address(at)).expect("break");
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    assert!(is_trapped(&mock, at));
    assert!(session.breakpoint(id).is_some_and(|breakpoint| breakpoint.enabled));

    // A disabled breakpoint has no trap of its own, and is not enabled by the other's.
    session.disable_breakpoint(id).expect("disable");
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    assert!(is_trapped(&mock, at));
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    assert!(!is_trapped(&mock, at));
    assert!(session.breakpoint(id).is_some_and(|breakpoint| !breakpoint.enabled));
    session.enable_breakpoint(id).expect("enable");
    assert!(is_trapped(&mock, at));
}

#[test]
fn a_library_is_trapped_when_it_loads_and_forgotten_when_it_goes()
{
    let program = Image::new(BASE, RESULT, 1);
    let library = Image::new(LIBRARY, RESULT, 1);
    let (mock, mut session) = process(&program);
    let loader = Address::new(BASE + 0x800);
    let mock = mock.with_image_load_notifier(ImageLoadNotifier::Notifier(loader));
    mock.overwrite_memory(loader, &NOP);
    launch(&mut session);
    assert!(!is_trapped(&mock, loader), "nothing waits for a library");
    session.set_error_catch(ErrorCatchMode::Record).expect("record");
    assert!(is_trapped(&mock, loader));
    let mock = library.map(mock);
    mock.script(hit(loader).add_image(library.loaded()));
    mock.script(MockStop::new(StopEvent::SingleStep { thread: THREAD }));
    session.resume().expect("resume");
    assert_eq!(session.wait(Some(Duration::from_millis(50))).expect("wait"), None);
    assert_eq!(session.error_catch_status().sites, 2);
    assert!(is_trapped(&mock, place(LIBRARY, 0)));

    // Unmapped: nothing is written there.
    mock.set_images(vec![program.loaded()]);
    mock.unmap_region(Address::new(LIBRARY));
    session.interrupt().expect("interrupt");
    session.wait(Some(Duration::from_secs(1))).expect("wait").expect("a stop");
    assert_eq!(session.error_catch_status().sites, 1);
    session.set_error_catch(ErrorCatchMode::Off).expect("off");
    assert!(!is_trapped(&mock, loader) && session.address_traps().is_empty());
}

/// The traps of the library that was there are not taken for the new one's.
#[test]
fn a_library_that_takes_the_place_of_another_is_trapped_anew()
{
    let program = Image::new(BASE, RESULT, 1);
    let (first, second) = (Image::new(LIBRARY, RESULT, 3), Image::new(LIBRARY, RESULT, 2));
    let build = |image: &Image, id: u8| LoadedImage {
        build_id: BuildIdentity::Known(BuildId::new(&[id; 16]).expect("a build id")),
        ..image.loaded()
    };
    let (mock, mut session) = process(&program);
    let mock = first.map(mock).with_image(build(&first, 1));
    launch(&mut session);
    session.set_error_catch(ErrorCatchMode::Stop).expect("catch errors");
    assert_eq!(session.error_catch_status().sites, 4);

    mock.set_images(vec![program.loaded(), build(&second, 2)]);
    (0..3).for_each(|index| mock.overwrite_memory(place(LIBRARY, index), &NOP));
    session.resume().expect("resume");
    session.interrupt().expect("interrupt");
    session.wait(Some(Duration::from_secs(1))).expect("wait").expect("a stop");
    assert_eq!(session.error_catch_status().sites, 3);
    assert!(is_trapped(&mock, place(LIBRARY, 0)) && is_trapped(&mock, place(LIBRARY, 1)));
    assert!(!is_trapped(&mock, place(LIBRARY, 2)));
}
