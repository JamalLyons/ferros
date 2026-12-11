//! Unions, function pointers, raw slice pointers and vector iterators from a stopped Rust
//! program (issue #412), and function pointers into code without DWARF (#419).
#![cfg(target_os = "macos")]

use std::fs;
use std::process::Command;
use std::time::Duration;

use ferros_core::objfile::{ObjectFormat, TargetMemory};
use ferros_core::values::FormatOptions;
use ferros_core::{Address, BreakpointLocation, Session, StopEvent};
use ferros_macos::MachOFormat;
use ferros_tests::symbols::raw_symbol_address;
use ferros_tests::{Fixture, fixture, harness, scratch, transcript};
use object::macho::{LC_FUNCTION_STARTS, MachHeader64};
use object::read::macho::MachHeader as _;
use object::{LittleEndian, Object, ObjectSection};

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
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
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

// #437: `__unwind_info` rejects a named interior instruction in a function without an FDE.
#[test]
fn function_pointer_skips_a_named_instruction_inside_a_compact_unwind_function()
{
    const EXPECTED: &[(&str, u64, bool)] = &[
        ("ferros_compact_callback_entry", 0, true),
        ("ferros_compact_callback_marker", 4, false),
    ];
    harness::run(|t| assert_function_pointer_names(t, &fixture!("values_misc"), EXPECTED));
}

/// Older ld64 (the `macos-15` runner's) gives an `.alt_entry` label inside a compact
/// unwind function its own `__unwind_info` entry with encoding 0 (#437). The fixture spells
/// that layout as explicit compact unwind entries, so every linker produces it.
#[test]
fn function_pointer_skips_a_named_instruction_with_its_own_empty_compact_unwind_entry()
{
    const EXPECTED: &[(&str, u64, bool)] = &[
        ("ferros_bare_callback_entry", 0, true),
        ("ferros_bare_callback_marker", 4, false),
    ];
    harness::run(|t| assert_function_pointer_names(t, &fixture!("values_misc"), EXPECTED));
}

/// A real function with encoding 0 in `__unwind_info` preceded by `ret` and `nop`
/// alignment padding keeps its name (#437).
#[test]
fn function_pointer_names_an_aligned_empty_compact_unwind_entry_after_nop_padding()
{
    const EXPECTED: &[(&str, u64, bool)] = &[("ferros_bare_padded_prev", 0, true), ("ferros_bare_padded_entry", 8, true)];
    harness::run(|t| assert_function_pointer_names(t, &fixture!("values_misc"), EXPECTED));
}

/// Adjacent functions with identical compact unwind encodings are merged into one
/// `__unwind_info` entry; the second keeps its name when the first ends in `ret` (#437).
#[test]
fn function_pointer_names_a_second_function_in_a_merged_compact_unwind_entry()
{
    const EXPECTED: &[(&str, u64, bool)] = &[("ferros_merged_first", 0, true), ("ferros_merged_second", 4, true)];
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
        assert_eq!(
            d.format_variable(&callback, FormatOptions::default()).text,
            expected,
            "{name}"
        );
    }
}

#[test]
fn mapped_symbols_read_function_ranges_only_on_the_first_entry_lookup()
{
    struct CountReads<'a>
    {
        session: &'a mut Session,
        section: (Address, usize),
        reads: usize,
    }

    impl TargetMemory for CountReads<'_>
    {
        fn read(&mut self, at: Address, len: usize) -> Result<Vec<u8>, String>
        {
            self.reads += usize::from((at, len) == self.section);
            self.session
                .backend_mut()
                .read_memory(at, len)
                .map_err(|error| error.to_string())
        }
    }

    harness::run(|t| {
        let fixture = fixture!("values_misc");
        let mut d = t.launch(&fixture);
        let entry = raw_symbol_address(&mut d, &fixture, "_ferros_callback_entry");
        let marker = raw_symbol_address(&mut d, &fixture, "_ferros_callback_marker");
        let image = d
            .images()
            .expect("images")
            .into_iter()
            .find(|image| image.path == fixture.path())
            .expect("fixture image");
        let data = fs::read(fixture.path()).expect("read fixture");
        let file = object::File::parse(data.as_slice()).expect("parse fixture");
        let eh_frame = file.section_by_name("__eh_frame").expect("mapped unwind section");
        let at = d
            .runtime_address(&image, eh_frame.address())
            .expect("image mapping")
            .expect("section address");
        let size = usize::try_from(eh_frame.size()).expect("section size");
        let mut memory = CountReads {
            session: &mut d,
            section: (at, size),
            reads: 0,
        };
        let symbols = MachOFormat::default()
            .mapped_symbols(&mut memory, image.load_address)
            .expect("symbol layout");
        let index = symbols.load(&mut memory).expect("symbol table");
        let key = index.lookup(entry).expect("containing lookup");
        assert_eq!(memory.reads, 0, "containing lookups should leave function ranges unread");
        assert_eq!(index.lookup_entry(&mut memory, entry), Some(key));
        assert_eq!(memory.reads, 1, "the first entry lookup reads function ranges");
        assert_eq!(
            index.lookup_entry(&mut memory, marker),
            None,
            "the FDE covers the interior label"
        );
        assert_eq!(memory.reads, 1, "subsequent entry lookups reuse function ranges");
    });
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
