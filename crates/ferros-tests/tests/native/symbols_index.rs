//! Source file and function listing before the program runs (#848): at the launch stop,
//! [`Requester::source_files`](ferros_controller::Requester::source_files) and
//! [`Requester::functions`](ferros_controller::Requester::functions) list the files and
//! functions with line information, marked by origin, filtered and paged consistently.
#![cfg(target_os = "macos")]

use ferros_controller::{Controller, ControllerOptions, Target};
use ferros_core::{FrameOrigin, FunctionSymbol, LaunchSpec, SourceFile};
use ferros_tests::{Fixture, fixture, harness};

const FIXTURE_FILE: &str = "nested_calls.rs";
/// The fixture's functions checked by name.
const FUNCTIONS: &[&str] = &["level_a", "level_b", "level_c", "leaf_mix", "main"];

/// A controller stopped at the launch of `nested_calls`, before any of its code ran.
fn launched() -> (Controller, Fixture)
{
    let fixture = fixture!("nested_calls");
    let controller =
        Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
    controller
        .start(Target::Launch(LaunchSpec::new(fixture.path())))
        .expect("launch");
    (controller, fixture)
}

/// The 1-based line of `needle` in the fixture's source.
fn source_line(fixture: &Fixture, needle: &str) -> u32
{
    let source = std::fs::read_to_string(fixture.source_path()).expect("fixture source");
    let index = source
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("{needle} not in the fixture"));
    u32::try_from(index + 1).expect("line fits u32")
}

fn all_files(controller: &Controller, filter: Option<&str>) -> (usize, Vec<SourceFile>)
{
    controller
        .requester()
        .source_files(filter.map(str::to_owned), 0, usize::MAX)
        .expect("source files")
}

fn all_functions(controller: &Controller, filter: Option<&str>) -> (usize, Vec<FunctionSymbol>)
{
    controller
        .requester()
        .functions(filter.map(str::to_owned), 0, usize::MAX)
        .expect("functions")
}

/// The fixture's own source file is listed once, as the program's own; standard-library
/// files are listed too and marked `Std`; the list is sorted and distinct.
#[test]
fn source_files_list_the_fixture_file_and_mark_std()
{
    harness::run(|_| {
        let (controller, _fixture) = launched();
        let (total, files) = all_files(&controller, None);
        assert_eq!(total, files.len());
        let own: Vec<&SourceFile> = files
            .iter()
            .filter(|file| file.path.ends_with(&format!("/{FIXTURE_FILE}")))
            .collect();
        assert_eq!(own.len(), 1, "the fixture file once: {own:?}");
        assert_eq!(own[0].origin, FrameOrigin::User);
        assert!(
            files.iter().any(|file| file.origin == FrameOrigin::Std),
            "a standard-library file is listed and marked: {files:?}"
        );
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(paths, sorted, "sorted by path, no duplicates");
    });
}

/// Each of the fixture's functions is listed at the line of its entry in the fixture file
/// (its `fn` line; for the frameless `leaf_mix`, which has no prologue, its body) as the
/// program's own, and standard-library functions are marked `Std`.
#[test]
fn functions_list_the_fixture_functions_with_their_lines()
{
    harness::run(|_| {
        let (controller, fixture) = launched();
        let (total, functions) = all_functions(&controller, None);
        assert_eq!(total, functions.len());
        for &name in FUNCTIONS {
            let found: Vec<&FunctionSymbol> = functions
                .iter()
                .filter(|function| function.file.ends_with(&format!("/{FIXTURE_FILE}")))
                .filter(|function| function.name.ends_with(&format!("::{name}")))
                .collect();
            assert_eq!(found.len(), 1, "{name} once: {found:?}");
            let function = found[0];
            let line = if name == "leaf_mix" {
                fixture.marker_line("in_leaf")
            } else {
                source_line(&fixture, &format!("fn {name}("))
            };
            assert_eq!(function.line, line, "{name}'s line");
            assert_eq!(function.origin, FrameOrigin::User, "{name}");
            assert!(function.path.ends_with(&format!("::{name}")), "{function:?}");
            assert!(function.image.is_none(), "in the main executable: {function:?}");
        }
        assert!(
            functions
                .iter()
                .any(|function| function.origin == FrameOrigin::Std && function.name.starts_with("std::")),
            "a standard-library function is listed and marked"
        );
        let keys: Vec<_> = functions
            .iter()
            .map(|function| (&function.name, &function.file, function.line))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(keys, sorted, "sorted by name, no duplicates");
    });
}

/// A filter narrows both lists (ignoring case), and pages of either list put together are
/// the whole list, with the same total on every page.
#[test]
fn a_filter_narrows_and_pages_are_consistent()
{
    harness::run(|_| {
        let (controller, _fixture) = launched();
        let requester = controller.requester();

        let (all_total, _) = all_files(&controller, None);
        let (total, files) = all_files(&controller, Some("NESTED_CALLS.RS"));
        assert_eq!(total, 1, "{files:?}");
        assert!(files[0].path.ends_with(FIXTURE_FILE));
        assert!(total < all_total);

        let (total, functions) = all_functions(&controller, Some("::level_"));
        let names: Vec<&str> = functions
            .iter()
            .map(|function| function.name.rsplit("::").next().expect("a name"))
            .collect();
        assert_eq!(names, ["level_a", "level_b", "level_c"], "{functions:?}");
        assert_eq!(total, 3);

        let (total, everything) = all_functions(&controller, None);
        assert!(total > 3);
        let (counted, none) = requester.functions(None, 0, 0).expect("total only");
        assert_eq!((counted, none.len()), (total, 0));
        let mut paged = Vec::new();
        let mut start = 0;
        while start < total {
            let (page_total, page) = requester.functions(None, start, 97).expect("page");
            assert_eq!(page_total, total, "the total is the same on every page");
            assert!(!page.is_empty() && page.len() <= 97);
            start += page.len();
            paged.extend(page);
        }
        assert_eq!(paged, everything, "pages put together are the whole list");
        let (past_total, past) = requester.functions(None, total, 10).expect("past the end");
        assert_eq!((past_total, past.len()), (total, 0));

        let (files_total, all) = all_files(&controller, None);
        let first = requester.source_files(None, 0, 5).expect("first files").1;
        let second = requester.source_files(None, 5, 5).expect("next files").1;
        assert_eq!(files_total, all.len());
        assert_eq!([first, second].concat(), all[..all.len().min(10)]);
    });
}
