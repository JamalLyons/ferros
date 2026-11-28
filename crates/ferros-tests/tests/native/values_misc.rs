//! Unions, function pointers, raw slice pointers and vector iterators from a stopped Rust
//! program (issue #412), and function pointers into code without DWARF (#419).
#![cfg(target_os = "macos")]

use std::fs;
use std::process::Command;
use std::time::Duration;

use ferros_core::values::format::FormatOptions;
use ferros_core::{Address, BreakpointLocation, StopEvent};
use ferros_tests::symbols::raw_symbol_address;
use ferros_tests::{Fixture, fixture, harness, scratch, transcript};
use object::LittleEndian;
use object::macho::{LC_FUNCTION_STARTS, MachHeader64};
use object::read::macho::MachHeader as _;

/// Values checked against addresses read from the same run.
const OTHERS: &[&str] = &[
    "callback",
    "handler",
    "stray",
    "raw_slice",
    "null_slice",
    "data_ref",
    "raw_str",
    "raw_mut_str",
    "c_function",
    "c_stray",
];

#[test]
fn print_shows_unions_function_symbols_raw_slices_and_iterators()
{
    const SAMPLES: &[(&str, &str)] = &[
        (
            "bits",
            "ferros_fixture_values_misc::Bits = ferros_fixture_values_misc::Bits { int: 1, float: 1e-45 }",
        ),
        (
            "word",
            "ferros_fixture_values_misc::Word = ferros_fixture_values_misc::Word { halves: \
             ferros_fixture_values_misc::Halves { low: 1, high: 2 }, raw: 131073, bytes: [1, 0, 2, 0] }",
        ),
        (
            "remaining",
            "alloc::vec::into_iter::IntoIter<u32, alloc::alloc::Global> = [2, 3]",
        ),
        ("empty", "alloc::vec::into_iter::IntoIter<u64, alloc::alloc::Global> = []"),
        // Only the slots not yet yielded, read as `u8`, not as `MaybeUninit` union members.
        ("array_iter", "core::array::iter::IntoIter<u8, 3> = [2, 3]"),
        (
            "uninit",
            "core::mem::maybe_uninit::MaybeUninit<u32> = MaybeUninit(<maybe uninit> 0x01020304)",
        ),
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_misc");
        let break_at = format!("break values_misc.rs:{}", fixture.marker_line("inspect"));
        let prints: Vec<_> = SAMPLES
            .iter()
            .map(|(name, _)| *name)
            .chain(OTHERS.iter().copied())
            .map(|name| format!("print {name}"))
            .collect();
        let mut commands = vec![break_at.as_str(), "continue"];
        commands.extend(prints.iter().map(String::as_str));
        commands.push("quit");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands);
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let rendered = |name: &str| {
            let prefix = format!("{name}: ");
            run.stdout
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .unwrap_or_else(|| panic!("missing {name} in:\n{}\nstderr:\n{}", run.stdout, run.stderr))
                .to_owned()
        };
        for &(name, expected) in SAMPLES {
            assert_eq!(rendered(name), expected, "{name}");
        }

        // A function pointer names the function at its target.
        let callback = rendered("callback");
        let (address, symbol) = callback
            .strip_prefix("fn(u32, u32) -> u32 = ")
            .and_then(|value| value.split_once(' '))
            .unwrap_or_else(|| panic!("callback: {callback}"));
        assert_eq!(symbol, "<ferros_fixture_values_misc::add>", "callback: {callback}");
        let entry = u64::from_str_radix(address.trim_start_matches("0x"), 16).expect("hex address");
        assert_eq!(
            rendered("handler"),
            format!(
                "ferros_fixture_values_misc::Handler = ferros_fixture_values_misc::Handler {{ on_event: {address} \
                 <ferros_fixture_values_misc::add> }}"
            )
        );

        // No function starts inside `add`, so only the address prints.
        let stray = rendered("stray");
        assert_eq!(
            stray,
            format!(
                "ferros_fixture_values_misc::Callback = ferros_fixture_values_misc::Callback {{ raw: {}, call: {:#x} }}",
                entry + 4,
                entry + 4
            )
        );

        // A raw slice pointer shows its address and length, without reading the elements.
        let raw_slice = rendered("raw_slice");
        let data = rendered("data_ref");
        let data_address = data
            .strip_prefix("&[u8; 2] = ")
            .and_then(|value| value.split_once(" -> "))
            .map_or_else(|| panic!("data_ref: {data}"), |(address, _)| address);
        assert_eq!(raw_slice, format!("*const [u8] = {data_address} (len: 2)"));
        assert_eq!(rendered("null_slice"), "*mut [u8] = 0x0 (len: 0)");

        // A raw `str` pointer is shown the same way; both point at the same literal.
        let raw_str = rendered("raw_str");
        let str_address = raw_str
            .strip_prefix("*const str = 0x")
            .and_then(|value| value.strip_suffix(" (len: 8)"))
            .unwrap_or_else(|| panic!("raw_str: {raw_str}"));
        assert!(
            u64::from_str_radix(str_address, 16).is_ok_and(|address| address != 0),
            "raw_str: {raw_str}"
        );
        assert_eq!(rendered("raw_mut_str"), format!("*mut str = 0x{str_address} (len: 8)"));
        assert_c_function_pointers(&rendered("c_function"), &rendered("c_stray"));
    });
}

/// A C library function has no DWARF: its symbol table names a pointer to its entry,
/// and not one four bytes past it, inside the function (#419).
fn assert_c_function_pointers(c_function: &str, c_stray: &str)
{
    let (address, symbol) = c_function
        .split_once(" = ")
        .and_then(|(_, value)| value.split_once(' '))
        .unwrap_or_else(|| panic!("c_function: {c_function}"));
    assert_eq!(symbol, "<dispatch_get_specific>", "c_function: {c_function}");
    let entry = u64::from_str_radix(address.trim_start_matches("0x"), 16).expect("hex address");
    assert_eq!(
        c_stray,
        format!(
            "ferros_fixture_values_misc::CCallback = ferros_fixture_values_misc::CCallback {{ raw: {}, call: {:#x} }}",
            entry + 4,
            entry + 4
        )
    );
}

#[test]
fn function_pointer_is_named_without_function_starts()
{
    harness::run(|t| {
        let fixture = fixture!("values_misc");
        let directory = fs::canonicalize(scratch::create_dir("ferros-no-function-starts")).expect("scratch path");
        t.remove_on_cleanup(directory.clone());
        let path = directory.join(fixture.path().file_name().expect("fixture file name"));
        fs::copy(fixture.path(), &path).expect("copy fixture");
        let mut bytes = fs::read(&path).expect("read fixture copy");
        remove_function_starts(&mut bytes);
        fs::write(&path, bytes).expect("write fixture without function starts");
        let status = Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&path)
            .status()
            .expect("run codesign");
        assert!(status.success(), "codesign failed: {status}");

        let path: &'static str = path.to_str().expect("UTF-8 scratch path").to_owned().leak();
        let copy = Fixture::from_built("values_misc", path);
        std::os::unix::fs::symlink(fixture.dsym_path(), copy.dsym_path()).expect("use the original DWARF");
        assert_callback_names(t, &copy);
    });
}

#[test]
fn function_pointer_skips_a_named_instruction_inside_a_function()
{
    harness::run(|t| assert_callback_names(t, &fixture!("values_misc")));
}

fn assert_callback_names(t: &harness::TestContext, fixture: &Fixture)
{
    const EXPECTED: &[(&str, u64, bool)] = &[
        ("ferros_callback_entry", 0, true),
        ("ferros_callback_next", 8, true),
        ("ferros_callback_marker", 4, false),
    ];
    assert_function_pointer_names(t, fixture, EXPECTED);
}

// #437 tracks rejecting named interior instructions without an FDE.
#[test]
#[ignore = "interior labels in functions with only compact unwind are still named; #437"]
fn function_pointer_skips_a_named_instruction_inside_a_compact_unwind_function()
{
    const EXPECTED: &[(&str, u64, bool)] = &[
        ("ferros_compact_callback_entry", 0, true),
        ("ferros_compact_callback_marker", 4, false),
    ];
    harness::run(|t| assert_function_pointer_names(t, &fixture!("values_misc"), EXPECTED));
}

fn assert_function_pointer_names(t: &harness::TestContext, fixture: &Fixture, expected: &[(&str, u64, bool)])
{
    let mut d = t.launch(fixture);
    d.set_breakpoint(BreakpointLocation::Line {
        file: "values_misc.rs".to_owned(),
        line: fixture.marker_line("inspect"),
    })
    .expect("set breakpoint");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
    assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");

    let mut callback = d
        .selected_frame_variables()
        .expect("read variables")
        .into_iter()
        .find(|var| var.name == "callback")
        .expect("function pointer variable");
    let entry = raw_symbol_address(&mut d, fixture, &format!("_{}", expected[0].0));
    for &(name, offset, named) in expected {
        let address: Address = raw_symbol_address(&mut d, fixture, &format!("_{name}"));
        assert_eq!(address, entry + offset, "{name}");
        callback.value.bytes = Ok(address.value().to_le_bytes().to_vec());
        let expected = if named {
            format!("{:#x} <{name}>", address.value())
        } else {
            format!("{:#x}", address.value())
        };
        assert_eq!(d.format_variable(&callback, FormatOptions::default()).1, expected, "{name}");
    }
}

/// Remove just the command so the copy keeps the same sections, addresses and UUID.
fn remove_function_starts(bytes: &mut [u8])
{
    let endian = LittleEndian;
    let header = MachHeader64::parse(&*bytes, 0).expect("parse fixture header");
    let command = header
        .load_commands(endian, &*bytes, 0)
        .expect("read fixture load commands")
        .map(|command| command.expect("valid load command"))
        .find(|command| command.cmd() == LC_FUNCTION_STARTS)
        .expect("the original fixture has function starts");
    let at = usize::try_from(command.offset()).expect("load command offset");
    let size = command.cmdsize();
    let end = size_of::<MachHeader64<LittleEndian>>() + header.sizeofcmds(endian) as usize;
    bytes.copy_within(at + size as usize..end, at);
    bytes[end - size as usize..end].fill(0);

    let (header, _) = object::pod::from_bytes_mut::<MachHeader64<LittleEndian>>(bytes).expect("edit fixture header");
    header.ncmds.set(endian, header.ncmds(endian) - 1);
    header.sizeofcmds.set(endian, header.sizeofcmds(endian) - size);
}
