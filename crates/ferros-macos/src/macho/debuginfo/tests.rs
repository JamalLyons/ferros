//! Unit tests of debug-info discovery.

use object::macho;

use super::*;

// A minimal little-endian arm64 Mach-O, sufficient to exercise portable discovery
// without executing a tool or requiring a native compiler.
fn image(uuid: [u8; 16], debug: bool) -> Vec<u8>
{
    let names = ["__debug_info", "__debug_abbrev", "__debug_line"];
    let commands_size = 24 + if debug { 72 + 80 * names.len() } else { 0 };
    let mut bytes = vec![0; 32 + commands_size + usize::from(debug) * 3];
    let word = |bytes: &mut [u8], offset, value: u32| bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    word(&mut bytes, 0, 0xfeed_facf);
    word(&mut bytes, 4, 0x0100_000c);
    word(&mut bytes, 12, 2);
    word(&mut bytes, 16, if debug { 2 } else { 1 });
    word(&mut bytes, 20, u32::try_from(commands_size).unwrap());
    word(&mut bytes, 32, 0x1b);
    word(&mut bytes, 36, 24);
    bytes[40..56].copy_from_slice(&uuid);
    if debug {
        let segment = 56;
        word(&mut bytes, segment, 0x19);
        word(&mut bytes, segment + 4, 72 + 80 * 3);
        bytes[segment + 8..segment + 15].copy_from_slice(b"__DWARF");
        word(&mut bytes, segment + 64, 3);
        for (index, name) in names.iter().enumerate() {
            let section = segment + 72 + 80 * index;
            bytes[section..section + name.len()].copy_from_slice(name.as_bytes());
            bytes[section + 16..section + 23].copy_from_slice(b"__DWARF");
            bytes[section + 40..section + 48].copy_from_slice(&1_u64.to_le_bytes());
            word(&mut bytes, section + 48, u32::try_from(32 + commands_size + index).unwrap());
        }
    }
    bytes
}

fn image_with_symbol(n_type: u8) -> Vec<u8>
{
    image_with_named_symbol(n_type, "fixture.o", 0)
}

fn image_with_named_symbol(n_type: u8, name: &str, value: u64) -> Vec<u8>
{
    let mut bytes = image([1; 16], false);
    let command_size = 24;
    let symbols_offset = u32::try_from(bytes.len()).unwrap() + command_size;
    let strings_offset = symbols_offset + 16;
    let strings = format!("\0{name}\0");
    bytes[16..20].copy_from_slice(&2_u32.to_le_bytes()); // Command count.
    bytes[20..24].copy_from_slice(&(2 * command_size).to_le_bytes());
    for field in [
        macho::LC_SYMTAB.0,
        command_size,
        symbols_offset,
        1,
        strings_offset,
        u32::try_from(strings.len()).unwrap(),
    ] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(&1_u32.to_le_bytes()); // Symbol name offset.
    bytes.extend_from_slice(&[n_type, 0, 0, 0]); // Type, section, description.
    bytes.extend_from_slice(&value.to_le_bytes()); // Symbol value.
    bytes.extend_from_slice(strings.as_bytes());
    bytes
}

fn options(root: &Path) -> DebugInfoOptions
{
    DebugInfoOptions {
        cache_directory: root.join("cache"),
        dsymutil: None,
        tool_timeout: Duration::from_secs(1),
        ..DebugInfoOptions::default()
    }
}

fn discover(path: &Path, executable: &[u8], options: &DebugInfoOptions) -> Result<Vec<u8>>
{
    let file = object::File::parse(executable).unwrap();
    match CompanionSearch::for_executable(path, &file, options)? {
        None => Ok(executable.to_vec()),
        Some(search) => discover_companion(path, &search, options, || has_debug_map(&file)).map(|found| found.bytes),
    }
}

/// Set in the child process of [`an_empty_cache_variable_counts_as_unset`].
const PRINT_CACHE: &str = "FERROS_TEST_PRINT_CACHE_DIRECTORY";

/// Prints the default cache directory for the test below, which sets the environment.
#[test]
fn print_default_cache_directory()
{
    if std::env::var_os(PRINT_CACHE).is_none() {
        return;
    }
    println!("cache={}", DebugInfoOptions::default().cache_directory.display());
}

#[test]
fn an_empty_cache_variable_counts_as_unset()
{
    let cache = |xdg: &str, home: &str| {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "macho::debuginfo::tests::print_default_cache_directory"])
            .arg("--nocapture")
            .env(PRINT_CACHE, "1")
            .env("XDG_CACHE_HOME", xdg)
            .env("HOME", home)
            .env("TMPDIR", "/temporary")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let (_, after) = stdout.split_once("cache=").expect("the child printed the directory");
        PathBuf::from(after.lines().next().unwrap())
    };
    assert_eq!(cache("/xdg", "/home"), Path::new("/xdg/ferros/debuginfo"));
    assert_eq!(cache("", "/home"), Path::new("/home/.cache/ferros/debuginfo"));
    assert_eq!(cache("", ""), Path::new("/temporary/ferros/debuginfo"));
}

#[test]
fn embedded_dwarf_needs_neither_uuid_lookup_nor_tool()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let bytes = image([1; 16], true);
    assert_eq!(
        discover(&workspace.path.join("program"), &bytes, &options(&workspace.path)).unwrap(),
        bytes
    );
}

#[test]
fn adjacent_companion_must_match_uuid_and_architecture()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let executable = workspace.path.join("program");
    let dwarf = workspace.path.join("program.dSYM/Contents/Resources/DWARF");
    fs::create_dir_all(&dwarf).unwrap();
    let member = dwarf.join("arbitrary-member-name");
    fs::write(&member, image([2; 16], true)).unwrap();
    assert!(matches!(
        discover(&executable, &image([1; 16], false), &options(&workspace.path)),
        Err(DebuggerError::NoDebugInfo { .. })
    ));
    let matching = image([1; 16], true);
    fs::write(&member, &matching).unwrap();
    assert_eq!(
        discover(&executable, &image([1; 16], false), &options(&workspace.path)).unwrap(),
        matching
    );
    let mut wrong_architecture = matching;
    wrong_architecture[4..8].copy_from_slice(&0x0100_0007_u32.to_le_bytes());
    fs::write(member, wrong_architecture).unwrap();
    assert!(matches!(
        discover(&executable, &image([1; 16], false), &options(&workspace.path)),
        Err(DebuggerError::NoDebugInfo { .. })
    ));
}

#[test]
fn universal_companion_searches_later_same_architecture_slices()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let wrong = image([2; 16], true);
    let mut matching = image([1; 16], true);
    matching[8..12].copy_from_slice(&2_u32.to_le_bytes()); // arm64e subtype
    let offsets = [256, (256 + wrong.len()).next_multiple_of(8)];
    let mut fat = vec![0; offsets[1] + matching.len()];
    fat[..4].copy_from_slice(&0xcafe_babe_u32.to_be_bytes());
    fat[4..8].copy_from_slice(&2_u32.to_be_bytes());
    for (index, data) in [wrong, matching.clone()].iter().enumerate() {
        let header = 8 + index * 20;
        for (offset, value) in [
            (0, 0x0100_000c),
            (4, if index == 0 { 0 } else { 2 }),
            (8, u32::try_from(offsets[index]).expect("small offset")),
            (12, u32::try_from(data.len()).expect("small image")),
            (16, 3),
        ] {
            fat[header + offset..header + offset + 4].copy_from_slice(&value.to_be_bytes());
        }
        fat[offsets[index]..offsets[index] + data.len()].copy_from_slice(data);
    }
    let path = workspace.path.join("universal.dwarf");
    fs::write(&path, fat).unwrap();
    assert_eq!(companion(&path, [1; 16], object::Architecture::Aarch64), Some(matching));
}

#[test]
fn single_arch_companion_reuses_input_buffer_without_copying()
{
    let bytes = image([1; 16], true);
    let original_ptr = bytes.as_ptr();
    let original_len = bytes.len();
    let loaded = companion_from_bytes(bytes, [1; 16], object::Architecture::Aarch64).unwrap();
    assert_eq!(loaded.as_ptr(), original_ptr);
    assert_eq!(loaded.len(), original_len);
}

/// A universal companion whose x86_64 member's range lies outside the file still
/// yields its intact arm64 member (#169).
#[test]
fn universal_companion_skips_a_damaged_member_of_another_architecture()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let matching = image([1; 16], true);
    let offset = 256;
    let mut fat = vec![0; offset + matching.len()];
    fat[..4].copy_from_slice(&0xcafe_babe_u32.to_be_bytes());
    fat[4..8].copy_from_slice(&2_u32.to_be_bytes());
    let entries = [
        (0x0100_0007, 3, 0x7fff_0000, 0x1000),
        (
            0x0100_000c,
            0,
            u32::try_from(offset).expect("small offset"),
            u32::try_from(matching.len()).expect("small image"),
        ),
    ];
    for (index, (cpu_type, cpu_subtype, start, size)) in entries.into_iter().enumerate() {
        let header = 8 + index * 20;
        for (field, value) in [(0, cpu_type), (4, cpu_subtype), (8, start), (12, size), (16, 3)] {
            fat[header + field..header + field + 4].copy_from_slice(&value.to_be_bytes());
        }
    }
    fat[offset..].copy_from_slice(&matching);
    let path = workspace.path.join("damaged.dwarf");
    fs::write(&path, fat).unwrap();
    assert_eq!(companion(&path, [1; 16], object::Architecture::Aarch64), Some(matching));
}

#[test]
fn cache_is_validated_and_can_be_used_without_a_tool()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let options = options(&workspace.path);
    fs::create_dir_all(&options.cache_directory).unwrap();
    let cache = options.cache_directory.join(format!("{}-Aarch64.dwarf", "01".repeat(16)));
    fs::write(&cache, image([2; 16], true)).unwrap();
    assert!(discover(&workspace.path.join("program"), &image([1; 16], false), &options).is_err());
    let matching = image([1; 16], true);
    fs::write(cache, &matching).unwrap();
    assert_eq!(
        discover(&workspace.path.join("program"), &image([1; 16], false), &options).unwrap(),
        matching
    );
}

/// Images with one UUID share a cache entry only when their debug maps name the same
/// object files with the same recorded times (#1369).
#[test]
fn cache_entry_belongs_to_one_debug_map()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let options = options(&workspace.path);
    fs::create_dir_all(&options.cache_directory).unwrap();
    let program = workspace.path.join("program");
    let built = |name, modified| image_with_named_symbol(macho::N_OSO.0, name, modified);
    let first = built("/one/main.o", 1);
    let search = CompanionSearch::for_executable(&program, &object::File::parse(&*first).unwrap(), &options)
        .unwrap()
        .unwrap();
    let matching = image([1; 16], true);
    fs::write(search.cache_path, &matching).unwrap();

    assert_eq!(discover(&program, &first, &options).unwrap(), matching);
    for other in [built("/two/main.o", 1), built("/one/main.o", 2), image([1; 16], false)] {
        assert!(matches!(
            discover(&program, &other, &options),
            Err(DebuggerError::NoDebugInfo { .. })
        ));
    }
}

/// An archive member is looked up as its archive; parentheses elsewhere are the path's.
#[test]
fn debug_map_objects_are_files_on_disk()
{
    for (name, expected, loose) in [
        ("/out/main.o", "/out/main.o", true),
        ("/out/lib(1).rlib(core.o)", "/out/lib(1).rlib", false),
        ("/out(1)/main.o", "/out(1)/main.o", true),
        ("/out/odd)", "/out/odd)", true),
    ] {
        let bytes = image_with_named_symbol(macho::N_OSO.0, name, 0);
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(debug_map_objects(&file), [(PathBuf::from(expected), loose)]);
    }
    let bytes = image_with_named_symbol(macho::N_SO.0, "/src/main.rs", 0);
    assert!(debug_map_objects(&object::File::parse(bytes.as_slice()).unwrap()).is_empty());
}

/// Issue #1402: only rustc's own object files show that the program's Rust code was built with
/// debug information. When a C object or an archive is gone, `split-debuginfo` is not why the
/// Rust code has none.
#[test]
fn only_rustc_objects_stand_for_the_programs_own_code()
{
    let options = options(Path::new("/nowhere"));
    for (name, own) in [
        ("/gone/app.main.9709fde2-cgu.0.rcgu.o", true),
        ("/gone/shim.o", false),
        ("/gone/libdep.rlib(dep.0123-cgu.0.rcgu.o)", false),
    ] {
        let bytes = image_with_named_symbol(macho::N_OSO.0, name, 0);
        let search =
            CompanionSearch::for_executable(Path::new("/gone/app"), &object::File::parse(&*bytes).unwrap(), &options)
                .unwrap()
                .unwrap();
        assert_eq!(search.has_own_objects(), own, "{name}");
        assert_eq!(search.objects_gone(&ObjectRecord::default()).is_some(), own, "{name}");
    }
}

/// Only object-file and library stabs establish a debug map (#174).
#[test]
fn debug_map_requires_object_file_or_library_stabs()
{
    for (bytes, expected) in [
        (image([1; 16], false), false),
        (image_with_symbol(macho::N_SECT.0), false),
        (image_with_symbol(macho::N_SO.0), false),
        (image_with_symbol(macho::N_OSO.0), true),
        (image_with_symbol(N_LIB.0), true),
    ] {
        assert_eq!(has_debug_map(&object::File::parse(bytes.as_slice()).unwrap()), expected);
    }
}

#[test]
fn unavailable_tool_yields_typed_actionable_error_and_cleans_workspace()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let mut options = options(&workspace.path);
    options.dsymutil = Some(workspace.path.join("missing-dsymutil"));
    let error = discover(&workspace.path.join("program"), &image_with_symbol(macho::N_OSO.0), &options).unwrap_err();
    assert!(matches!(error, DebuggerError::NoDebugInfo { .. }));
    assert!(error.to_string().contains("split-debuginfo"));
    assert!(error.to_string().contains("dsymutil"));
    assert_eq!(fs::read_dir(options.cache_directory).unwrap().count(), 0);
}

#[test]
fn prune_cache_evicts_least_recently_used_and_keeps_held_and_fresh_entries()
{
    let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
    let cache = workspace.path.join("cache");
    fs::create_dir_all(&cache).unwrap();

    let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let write_entry = |name: &str, size: usize, offset_secs: u64| {
        let path = cache.join(name);
        let mut file = File::create(&path).unwrap();
        file.write_all(&vec![0xAB; size]).unwrap();
        file.set_modified(base + Duration::from_secs(offset_secs)).unwrap();
        path
    };

    let touched_oldest = write_entry("aaa.dwarf", 100, 10);
    let held_entry = write_entry("bbb.dwarf", 100, 20);
    let lru_entry = write_entry("ccc.dwarf", 100, 30);
    let kept_entry = write_entry("ddd.dwarf", 100, 40);

    // Touch `aaa.dwarf` so it becomes the most recently used, leaving `ccc.dwarf` as the LRU unused entry.
    touch_modified(&touched_oldest);
    let _held = hold(&held_entry, || File::open(&held_entry)).unwrap().unwrap();

    // Cap at 300 bytes: 400 bytes present -> must evict `ccc.dwarf` (100 bytes), keeping `aaa`, `bbb` (held), `ddd` (kept).
    prune_cache(&cache, 300, Some(&kept_entry));
    assert!(touched_oldest.exists(), "recently touched entry must stay");
    assert!(held_entry.exists(), "held entry must never be evicted");
    assert!(!lru_entry.exists(), "least-recently-used entry should be evicted");
    assert!(kept_entry.exists(), "just-published entry must stay");

    // Cap at 50 bytes: `aaa` goes, while `bbb` (held) and `ddd` (explicitly kept) stay.
    prune_cache(&cache, 50, Some(&kept_entry));
    assert!(!touched_oldest.exists());
    assert!(held_entry.exists(), "held entry must stay even past byte cap");
    assert!(kept_entry.exists(), "kept entry must stay even past byte cap");
}

#[test]
fn sweep_stale_workspaces_removes_dead_builds_and_keeps_live_ones()
{
    let root = Workspace::create(&std::env::temp_dir()).unwrap();
    let cache = root.path.join("cache");
    fs::create_dir_all(&cache).unwrap();

    let dead = cache.join(".build-999999-0");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join("symbols.dwarf"), b"partial").unwrap();

    let live = Workspace::create(&cache).unwrap();
    fs::write(live.path.join("symbols.dwarf"), b"in progress").unwrap();

    sweep_stale_workspaces(&cache);
    assert!(!dead.exists(), "dead .build-* workspace should be swept");
    assert!(live.path.exists(), "live .build-* workspace must never be swept");
}

#[test]
fn prune_cache_ignores_removal_errors()
{
    use std::os::unix::fs::PermissionsExt as _;

    let root = Workspace::create(&std::env::temp_dir()).unwrap();
    let cache = root.path.join("cache");
    fs::create_dir_all(&cache).unwrap();
    let entry = cache.join("readonly.dwarf");
    fs::write(&entry, vec![0u8; 128]).unwrap();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();

    // Must not panic or fail when unlinking is denied.
    prune_cache(&cache, 0, None);

    fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(entry.exists());
}
