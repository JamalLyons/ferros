//! Breakpoints from the Source gutter: `b`/`F9` toggles one on the cursor line, previewing
//! where it lands, and lines that can take one get a faint dot (`docs/design/tui.md`, keymap
//! and gap E3).
//!
//! - [`toggle`] runs on the driver thread. A line that has a breakpoint (asked for there, or
//!   with a site there) loses it. Otherwise the controller's `ResolveLocation` says where a
//!   breakpoint would land first: a line without code slides to the next line with code in
//!   the same function, and when that line already has a breakpoint the toggle removes it
//!   instead of adding a second one. A lookup the engine refuses (a line between functions,
//!   past the last line with code, no symbols) is reported without an edit. While the program runs there
//!   is no preview; the edit itself resolves the line. Every toggle confirms on the message
//!   line: `breakpoint 2 at line 30`, `line 29 has no code: breakpoint 2 will be at line 30`,
//!   `breakpoint 2 deleted`.
//! - [`code_lines`] answers which lines of a window can take a breakpoint, one preview per
//!   line, at a stop only.
//! - [`CodeLines`] is the Source pane's cache of those answers, per file. It asks for the
//!   lines on screen that it does not know yet, each at most once per stop, and forgets
//!   everything when a pending breakpoint resolves (a library loaded and may add code).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use ferros_controller::{
    Address, BreakpointLocation, BreakpointSite, Controller, DebuggerError, LogicalBreakpoint, LogicalBreakpointId,
    ResolvedLocation,
};

use super::driver::edit_refused;
use super::msg::{Cmd, Update};

/// Toggle a breakpoint at `file:line` and answer with every breakpoint, then the message
/// that confirms the edit (or a single message saying why nothing changed).
pub fn toggle(controller: &Controller, file: &Path, line: u32) -> Vec<Update>
{
    let breakpoints = match controller.breakpoints() {
        Ok(breakpoints) => breakpoints,
        Err(error) => return vec![Update::Message(format!("cannot read breakpoints: {error}"))],
    };
    let mut target = line;
    let mut here = at(&breakpoints, file, line);
    if here.is_empty() {
        match controller.resolve_location(line_location(file, line)) {
            Ok(ResolvedLocation::Sites(sites)) => {
                if let Some(landed) = landed(&sites)
                    && landed != line
                {
                    target = landed;
                    here = at(&breakpoints, file, landed);
                }
            }
            // Pending (no image has the file yet): the edit keeps it pending. Running: there
            // is no preview; the edit resolves the line under an interrupt.
            Ok(ResolvedLocation::Pending(_)) | Err(DebuggerError::NotStopped) => {}
            Err(error) => return vec![Update::Message(format!("no breakpoint at line {line}: {error}"))],
        }
    }
    let deleting = !here.is_empty();
    // Set at the line the preview landed on, so the Breakpoints pane names the line it stops on.
    let add = if deleting {
        Vec::new()
    } else {
        vec![line_location(file, target)]
    };
    let edits = match controller.edit_breakpoints(here.clone(), add) {
        Ok(edits) => edits,
        Err(error) => return vec![Update::Message(edit_refused(error, "cannot change breakpoints"))],
    };
    let failure = edits
        .deleted
        .iter()
        .flatten()
        .chain(edits.added.iter().filter_map(|added| added.as_ref().err()))
        .next();
    if let Some(error) = failure {
        return vec![Update::Message(format!(
            "cannot change the breakpoint at line {target}: {error}"
        ))];
    }
    let message = if deleting {
        deleted_message(&here, line, target)
    } else {
        match edits.added.first() {
            Some(Ok(added)) => added_message(added, line),
            _ => format!("breakpoint at line {line}"),
        }
    };
    match controller.breakpoints() {
        Ok(breakpoints) => vec![Update::Breakpoints(breakpoints), Update::Message(message)],
        Err(error) => vec![Update::Message(format!("cannot read breakpoints: {error}"))],
    }
}

/// Toggle a breakpoint at the instruction at `address` (the disassembly's `b`/`F9`): remove
/// every breakpoint with a site there, or add an address breakpoint. Answers as [`toggle`].
pub fn toggle_address(controller: &Controller, address: u64) -> Vec<Update>
{
    let breakpoints = match controller.breakpoints() {
        Ok(breakpoints) => breakpoints,
        Err(error) => return vec![Update::Message(format!("cannot read breakpoints: {error}"))],
    };
    let here: Vec<LogicalBreakpointId> = breakpoints
        .iter()
        .filter(|breakpoint| {
            breakpoint.sites.iter().any(|site| site.address.value() == address)
                || matches!(breakpoint.location, BreakpointLocation::Address(at) if at.value() == address)
        })
        .map(|breakpoint| breakpoint.id)
        .collect();
    let deleting = !here.is_empty();
    let add = if deleting {
        Vec::new()
    } else {
        vec![BreakpointLocation::Address(Address::new(address))]
    };
    let edits = match controller.edit_breakpoints(here.clone(), add) {
        Ok(edits) => edits,
        Err(error) => return vec![Update::Message(edit_refused(error, "cannot change breakpoints"))],
    };
    let failure = edits
        .deleted
        .iter()
        .flatten()
        .chain(edits.added.iter().filter_map(|added| added.as_ref().err()))
        .next();
    if let Some(error) = failure {
        return vec![Update::Message(format!(
            "cannot change the breakpoint at {address:#x}: {error}"
        ))];
    }
    let message = match (deleting, edits.added.first()) {
        (true, _) => deleted_message(&here, 0, 0),
        (false, Some(Ok(added))) => format!("breakpoint {} at {address:#x}", added.id),
        (false, _) => format!("breakpoint at {address:#x}"),
    };
    match controller.breakpoints() {
        Ok(breakpoints) => vec![Update::Breakpoints(breakpoints), Update::Message(message)],
        Err(error) => vec![Update::Message(format!("cannot read breakpoints: {error}"))],
    }
}

/// Which of `start..=end` in `file` can take a breakpoint, as `(line, has code)`. A line that
/// slides also tells the line it lands on. Stops early (leaving the rest unanswered) when the
/// program is not stopped or the controller fails.
pub fn code_lines(controller: &Controller, file: &str, start: u32, end: u32) -> Update
{
    let mut known: BTreeMap<u32, bool> = BTreeMap::new();
    for line in start..=end {
        if known.contains_key(&line) {
            continue;
        }
        match controller.resolve_location(line_location(Path::new(file), line)) {
            Ok(ResolvedLocation::Sites(sites)) => {
                let landed = landed(&sites);
                known.insert(line, landed == Some(line));
                if let Some(landed) = landed.filter(|landed| *landed > line && *landed <= end) {
                    known.insert(landed, true);
                }
            }
            // Resumed meanwhile, or the controller is gone: the rest is asked again later.
            Err(DebuggerError::NotStopped | DebuggerError::ControllerStopped) => break,
            Ok(ResolvedLocation::Pending(_)) | Err(_) => {
                known.insert(line, false);
            }
        }
    }
    Update::CodeLines {
        file: file.to_owned(),
        start,
        end,
        lines: known.into_iter().collect(),
    }
}

/// The lines of one file that can take a breakpoint, and the lines asked about at this stop.
#[derive(Debug, Default)]
struct FileLines
{
    known: BTreeMap<u32, bool>,
    asked: BTreeSet<u32>,
}

/// The Source pane's cache of [`code_lines`] answers, per file (as the debug info names it).
#[derive(Debug, Default)]
pub struct CodeLines
{
    files: HashMap<String, FileLines>,
    /// The stop the `asked` sets belong to: a new stop may answer what the last refused.
    stop_generation: u64,
}

impl CodeLines
{
    /// The read for the lines of `start..=end` in `file` not known and not asked at stop
    /// `stop_generation`, if any.
    pub fn want(&mut self, file: &str, start: u32, end: u32, stop_generation: u64) -> Option<Cmd>
    {
        if start == 0 || end < start {
            return None;
        }
        if stop_generation != self.stop_generation {
            self.stop_generation = stop_generation;
            for lines in self.files.values_mut() {
                lines.asked.clear();
            }
        }
        let lines = self.files.entry(file.to_owned()).or_default();
        let missing: Vec<u32> = (start..=end)
            .filter(|line| !lines.known.contains_key(line) && !lines.asked.contains(line))
            .collect();
        let (&first, &last) = (missing.first()?, missing.last()?);
        lines.asked.extend(first..=last);
        Some(Cmd::CodeLines {
            file: file.to_owned(),
            start: first,
            end: last,
        })
    }

    /// Take an answer. Returns whether a line became known.
    pub fn answered(&mut self, file: &str, lines: &[(u32, bool)]) -> bool
    {
        let entry = self.files.entry(file.to_owned()).or_default();
        let before = entry.known.len();
        entry.known.extend(lines.iter().copied());
        entry.known.len() != before
    }

    /// Whether `line` of `file` is known to have code.
    #[must_use]
    pub fn is_code(&self, file: &str, line: u32) -> bool
    {
        self.files
            .get(file)
            .and_then(|lines| lines.known.get(&line))
            .copied()
            .unwrap_or(false)
    }

    /// Forget every answer: a library loaded, so a file may have more code now.
    pub fn clear(&mut self)
    {
        self.files.clear();
    }

    /// Every file and line kept, known or asked.
    #[cfg(test)]
    pub fn footprint(&self) -> usize
    {
        self.files
            .values()
            .map(|lines| 1 + lines.known.len() + lines.asked.len())
            .sum()
    }
}

fn line_location(file: &Path, line: u32) -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: file.display().to_string(),
        line,
    }
}

/// The line a breakpoint with `sites` stops on: the first site's line.
fn landed(sites: &[BreakpointSite]) -> Option<u32>
{
    sites.iter().filter_map(|site| site.position.line).min()
}

/// The breakpoints asked for at `file:line` or with a site there.
fn at(breakpoints: &[LogicalBreakpoint], file: &Path, line: u32) -> Vec<LogicalBreakpointId>
{
    breakpoints
        .iter()
        .filter(|breakpoint| at_line(breakpoint, file, line))
        .map(|breakpoint| breakpoint.id)
        .collect()
}

/// Whether `breakpoint` was asked for at `file:line` or has a site there. File names match
/// when one ends with the other on a component boundary (`main.rs`, `/work/src/main.rs`).
pub fn at_line(breakpoint: &LogicalBreakpoint, file: &Path, line: u32) -> bool
{
    let asked = matches!(
        &breakpoint.location,
        BreakpointLocation::Line { file: asked, line: at } if *at == line && same_file(Path::new(asked), file)
    );
    asked
        || breakpoint.sites.iter().any(|site| {
            site.position.line == Some(line)
                && site.position.file.as_deref().is_some_and(|at| same_file(Path::new(at), file))
        })
}

fn same_file(a: &Path, b: &Path) -> bool
{
    a == b || a.ends_with(b) || b.ends_with(a)
}

/// `breakpoint 2 at line 30`, `line 29 has no code: breakpoint 2 will be at line 30`, or
/// `breakpoint 2 pending: <reason>`.
fn added_message(added: &LogicalBreakpoint, asked: u32) -> String
{
    let id = added.id;
    if let Some(reason) = &added.pending {
        return format!("breakpoint {id} pending: {reason}");
    }
    match landed(&added.sites) {
        Some(landed) if landed != asked => format!("line {asked} has no code: breakpoint {id} will be at line {landed}"),
        Some(landed) => format!("breakpoint {id} at line {landed}"),
        None => format!("breakpoint {id} at line {asked}"),
    }
}

/// `breakpoint 2 deleted`, `breakpoints 2, 3 deleted`, naming the line when the toggle
/// slid to it.
fn deleted_message(ids: &[LogicalBreakpointId], asked: u32, target: u32) -> String
{
    let names: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let noun = if ids.len() == 1 { "breakpoint" } else { "breakpoints" };
    let mut message = format!("{noun} {} deleted", names.join(", "));
    if target != asked {
        let _ = write!(message, " at line {target}");
    }
    message
}

#[cfg(test)]
mod tests
{
    use ferros_controller::SourcePosition;

    use super::*;

    fn site(file: &str, line: u32) -> BreakpointSite
    {
        BreakpointSite {
            address: ferros_controller::Address::new(0x1000),
            position: SourcePosition {
                function: None,
                file: Some(file.to_owned()),
                line: Some(line),
            },
            image: None,
        }
    }

    fn breakpoint(id: u64, asked: u32, sites: Vec<BreakpointSite>) -> LogicalBreakpoint
    {
        let mut breakpoint = crate::tui::test_util::breakpoint(id, "src/main.rs", asked, "main");
        breakpoint.sites = sites;
        breakpoint
    }

    #[test]
    fn a_breakpoint_is_at_the_line_it_was_asked_for_or_has_a_site_on()
    {
        let slid = breakpoint(1, 29, vec![site("/work/src/main.rs", 30)]);
        let file = Path::new("/work/src/main.rs");
        assert!(at_line(&slid, file, 29), "asked there, by a shorter name");
        assert!(at_line(&slid, file, 30), "its site is there");
        assert!(!at_line(&slid, file, 31));
        assert!(!at_line(&slid, Path::new("/work/src/lib.rs"), 30), "another file");
    }

    #[test]
    fn the_messages_say_where_the_breakpoint_landed()
    {
        let same = breakpoint(2, 30, vec![site("/w/main.rs", 30)]);
        assert_eq!(added_message(&same, 30), "breakpoint 2 at line 30");
        let slid = breakpoint(2, 29, vec![site("/w/main.rs", 30)]);
        assert_eq!(
            added_message(&slid, 29),
            "line 29 has no code: breakpoint 2 will be at line 30"
        );
        let mut pending = breakpoint(3, 5, Vec::new());
        pending.pending = Some("no image".to_owned());
        assert_eq!(added_message(&pending, 5), "breakpoint 3 pending: no image");

        assert_eq!(deleted_message(&[2.into()], 30, 30), "breakpoint 2 deleted");
        assert_eq!(
            deleted_message(&[2.into(), 3.into()], 29, 30),
            "breakpoints 2, 3 deleted at line 30"
        );
    }

    #[test]
    fn the_cache_asks_for_unknown_lines_once_per_stop()
    {
        let mut cache = CodeLines::default();
        let ask = Cmd::CodeLines {
            file: "main.rs".to_owned(),
            start: 1,
            end: 10,
        };
        assert_eq!(cache.want("main.rs", 1, 10, 1), Some(ask.clone()));
        assert_eq!(cache.want("main.rs", 1, 10, 1), None, "asked already at this stop");

        // A partial answer (the program resumed): the rest is asked at the next stop.
        assert!(cache.answered("main.rs", &[(1, false), (2, true), (3, true)]));
        assert!(cache.is_code("main.rs", 2));
        assert!(!cache.is_code("main.rs", 1));
        assert!(!cache.is_code("main.rs", 4), "unknown is not code");
        assert_eq!(cache.want("main.rs", 1, 10, 1), None);
        assert_eq!(
            cache.want("main.rs", 1, 10, 2),
            Some(Cmd::CodeLines {
                file: "main.rs".to_owned(),
                start: 4,
                end: 10,
            })
        );
        assert_eq!(cache.want("main.rs", 0, 10, 3), None, "no line 0");

        cache.clear();
        assert!(!cache.is_code("main.rs", 2), "a loaded library may add code");
        assert_eq!(cache.want("main.rs", 1, 10, 3), Some(ask));
    }
}
