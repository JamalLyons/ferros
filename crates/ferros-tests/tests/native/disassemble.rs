//! Disassembly of a range of instructions with symbols and source lines (issue #866).
//!
//! `Session::disassemble` is checked against Apple's `objdump` (LLVM) on the fixture
//! file: the same mnemonics, operands, branch targets and bytes for the first 16
//! instructions of `nested_calls::level_b`, while software breakpoints sit on every one
//! of them. The traps are in target memory (the backend reads them) but never in the
//! listing.
#![cfg(target_os = "macos")]

use std::process::Command;
use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, Target};
use ferros_core::arch::Arm64;
use ferros_core::{Address, BreakpointLocation, DisassembledInstruction, LaunchSpec, Session};
use ferros_tests::harness::{self, Debuggee};
use ferros_tests::symbols::function_address;
use ferros_tests::{Fixture, fixture, scratch};

/// Instructions compared with `objdump`.
const COUNT: usize = 16;

/// Bytes in one arm64 instruction.
const WIDTH: u64 = 4;

/// One `objdump -d` line: address, bytes, mnemonic and operands (without the trailing
/// `; comment` and `<symbol>` annotations).
#[derive(Debug)]
struct ObjdumpLine
{
    address: u64,
    bytes: Vec<u8>,
    mnemonic: String,
    operands: String,
}

/// `objdump -d` of `[start, start + COUNT * WIDTH)` in the fixture executable, at file
/// addresses.
///
/// The executable is copied first: `objdump` follows the build's `.dSYM` symlink next to
/// it and fails when the link names another build directory.
fn objdump(fixture: &Fixture, start: u64) -> Vec<ObjdumpLine>
{
    let dir = scratch::create_dir("disassemble");
    let copy = dir.join("fixture");
    std::fs::copy(fixture.path(), &copy).expect("copy the fixture");
    let output = Command::new("xcrun")
        .arg("objdump")
        .arg("-d")
        .arg(format!("--start-address={start:#x}"))
        .arg(format!("--stop-address={:#x}", start + COUNT as u64 * WIDTH))
        .arg(&copy)
        .output()
        .expect("run xcrun objdump");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "objdump: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("objdump output is UTF-8")
        .lines()
        .filter_map(parse_objdump_line)
        .collect()
}

/// `100000be4: a9037bfd    \tstp\tx29, x30, [sp, #0x30]` as an [`ObjdumpLine`].
fn parse_objdump_line(line: &str) -> Option<ObjdumpLine>
{
    let (address, rest) = line.split_once(": ")?;
    let address = u64::from_str_radix(address.trim(), 16).ok()?;
    let mut fields = rest.split('\t');
    let word = u32::from_str_radix(fields.next()?.trim(), 16).ok()?;
    let mnemonic = fields.next()?.trim().to_owned();
    let operands = fields.next().unwrap_or("");
    let operands = operands.split(';').next().unwrap_or("");
    let operands = operands.split(" <").next().unwrap_or("").trim().to_owned();
    Some(ObjdumpLine {
        address,
        bytes: word.to_le_bytes().to_vec(),
        mnemonic,
        operands,
    })
}

/// File address of `runtime` in the fixture executable.
fn file_address(session: &mut Session, fixture: &Fixture, runtime: Address) -> u64
{
    let (path, file) = session
        .file_address(runtime)
        .expect("file address")
        .expect("runtime address in an image");
    assert_eq!(path, fixture.path(), "{runtime} is in the fixture executable");
    file
}

/// Text of a listing, for failure messages.
fn listing(instructions: &[DisassembledInstruction]) -> String
{
    instructions
        .iter()
        .map(|instruction| format!("{}: {}\t{}", instruction.address, instruction.mnemonic, instruction.operands))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `nested_calls` stopped in `level_b`, with `level_b`'s entry address.
fn stopped_in_level_b(t: &harness::TestContext, fixture: &Fixture) -> (Debuggee, Address)
{
    let mut d = t.launch_to_marker(fixture, "in_b");
    let entry = function_address(&mut d, fixture, "level_b");
    (d, entry)
}

#[test]
fn disassembly_matches_objdump_under_breakpoints()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let (mut d, entry) = stopped_in_level_b(t, &fixture);
        let file_entry = file_address(&mut d, &fixture, entry);
        let expected = objdump(&fixture, file_entry);
        assert_eq!(expected.len(), COUNT, "objdump lines: {expected:#?}");

        // A trap on every instruction compared.
        for index in 0..COUNT as u64 {
            d.set_breakpoint(BreakpointLocation::Address(entry + index * WIDTH))
                .expect("address breakpoint");
        }
        let raw = d
            .session_mut()
            .backend_mut()
            .read_memory(entry, COUNT * Arm64::TRAP_INSTRUCTION.len())
            .expect("raw read");
        for word in raw.chunks(Arm64::TRAP_INSTRUCTION.len()) {
            assert_eq!(word, Arm64::TRAP_INSTRUCTION, "a trap is written at every instruction");
        }

        let instructions = d.disassemble(entry, COUNT).expect("disassemble");
        assert_eq!(instructions.len(), COUNT, "{}", listing(&instructions));
        let slide = entry.value() - file_entry;
        let in_b = fixture.marker_line("in_b");
        for (index, (instruction, line)) in instructions.iter().zip(&expected).enumerate() {
            let at = format!("instruction {index}:\n{}", listing(&instructions));
            assert_eq!(instruction.address.value(), line.address + slide, "{at}");
            assert_eq!(instruction.bytes, line.bytes, "original bytes, not the trap: {at}");
            assert_ne!(instruction.mnemonic, "brk", "{at}");
            assert_eq!(instruction.mnemonic, line.mnemonic, "{at}");
            match instruction.branch_target {
                // objdump writes a call's target as a file address.
                Some(target) => assert_eq!(format!("{:#x}", target.value() - slide), line.operands, "branch target: {at}"),
                None => assert_eq!(instruction.operands, line.operands, "{at}"),
            }
            let symbol = instruction.symbol.as_ref().expect("symbol");
            assert!(symbol.display_name().ends_with("level_b"), "{}: {at}", symbol.display_name());
            assert_eq!(instruction.symbol_offset, Some(index as u64 * WIDTH), "{at}");
        }
        let lines: Vec<_> = instructions
            .iter()
            .map(|instruction| instruction.location.as_ref().and_then(|location| location.line))
            .collect();
        assert!(lines.iter().all(Option::is_some), "every instruction has a line: {lines:?}");
        assert!(lines.contains(&Some(in_b)), "the in_b line {in_b} is listed: {lines:?}");
        let file = instructions[0].location.as_ref().map(|location| location.file.clone());
        assert!(
            file.as_deref().is_some_and(|file| file.ends_with("nested_calls.rs")),
            "{file:?}"
        );

        // Removing the traps changes nothing in the listing.
        let ids: Vec<_> = d.breakpoints().iter().map(|breakpoint| breakpoint.id).collect();
        for id in ids {
            d.delete_breakpoint(id).expect("delete breakpoint");
        }
        assert_eq!(d.disassemble(entry, COUNT).expect("disassemble"), instructions);
    });
}

#[test]
fn disassembly_bounds()
{
    harness::run(|t| {
        let fixture = fixture!("nested_calls");
        let (mut d, entry) = stopped_in_level_b(t, &fixture);
        assert_eq!(d.disassemble(entry, 0).expect("disassemble nothing").len(), 0);
        assert!(matches!(
            d.disassemble(entry, ferros_core::MAX_DISASSEMBLY + 1),
            Err(ferros_core::DebuggerError::InvalidArgument(_))
        ));
        // A partial overlap: start inside the range a trap covers.
        let one = d.disassemble(entry + WIDTH, 1).expect("disassemble one");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].symbol_offset, Some(WIDTH));
    });
}

/// `Request::Disassemble` answers what `Session::disassemble` does, from the worker.
#[test]
fn controller_disassembles_at_the_stop()
{
    harness::run(|_| {
        let fixture = fixture!("nested_calls");
        let path = fixture.path().to_path_buf();
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller.start(Target::Launch(LaunchSpec::new(&path))).expect("launch");
        let line = fixture.marker_line("in_b");
        controller
            .set_breakpoint(BreakpointLocation::Line {
                file: "nested_calls.rs".into(),
                line,
            })
            .expect("set breakpoint");
        controller.resume(ferros_controller::ResumeMode::Continue).expect("resume");
        let stopped = loop {
            match controller
                .next_event(Some(Duration::from_secs(10)))
                .expect("alive")
                .expect("event")
            {
                ControllerEvent::Stopped(_) => break true,
                ControllerEvent::Exited(_) => break false,
                _ => {}
            }
        };
        assert!(stopped, "stopped at in_b");
        let pc = controller.selected_frame().expect("frame").pc;
        let instructions = controller.disassemble(pc, 4).expect("disassemble");
        assert_eq!(instructions.len(), 4);
        for (index, instruction) in instructions.iter().enumerate() {
            assert_eq!(instruction.address, pc + index as u64 * WIDTH);
            assert_ne!(instruction.mnemonic, "brk", "{}", listing(&instructions));
        }
        assert_eq!(
            instructions[0].location.as_ref().and_then(|location| location.line),
            Some(line)
        );
        assert!(instructions[0].symbol.is_some() && instructions[0].symbol_offset.is_some());
    });
}
