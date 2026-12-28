//! T1 and T2 tests of the Source pane, on the dx-demo program's `main.rs`
//! (`dx_demo_main.rs.txt`, a copy of `tools/dx-walkthrough/demo/src/main.rs`) as the mockups
//! draw it.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crossterm::event::KeyCode;
use ferros_controller::{ImageRole, LaunchSpec, LoadedImage, Target};
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::Style;

use super::*;
use crate::tui::glyphs::{ASCII, UNICODE};
use crate::tui::msg::{Msg, Update};
use crate::tui::pane;
use crate::tui::state::AppState;
use crate::tui::syntax::{self, Carry};
use crate::tui::test_util::{
    MAIN_THREAD, assert_named_colors, assert_no_color, assert_style, breakpoint, breakpoint_stop, cells_with, find, key,
    text,
};
use crate::tui::theme::{Role, Theme};

/// The dx-demo `main.rs` the mockups show.
const DX_DEMO: &str = include_str!("dx_demo_main.rs.txt");

/// The stop line of the mockups (`BP-VALUES`).
fn stop_line() -> u32
{
    let index = DX_DEMO
        .lines()
        .position(|line| line.contains("// BP-VALUES"))
        .expect("BP-VALUES marker");
    u32::try_from(index + 1).expect("small")
}

/// A scratch directory removed on drop.
pub struct TempDir(PathBuf);

impl TempDir
{
    /// A new empty directory under the system temp directory.
    pub fn new() -> Self
    {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "ferros-tui-source-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    /// The directory.
    pub fn path(&self) -> &Path
    {
        &self.0
    }

    /// Write `text` to `name` under the directory (parents created) and return its path.
    pub fn write(&self, name: &str, text: &str) -> PathBuf
    {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        fs::write(&path, text).expect("write");
        path
    }
}

impl Drop for TempDir
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn set_mtime(path: &Path, time: SystemTime)
{
    File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(time))
        .expect("set mtime");
}

/// A dx-demo workspace: `src/main.rs` and the program path `target/debug/dx-demo` (not
/// created: there is no binary to compare with unless a test makes one).
struct Workspace
{
    dir: TempDir,
}

impl Workspace
{
    fn new() -> Self
    {
        let dir = TempDir::new();
        dir.write("src/main.rs", DX_DEMO);
        Self { dir }
    }

    fn program(&self) -> PathBuf
    {
        self.dir.path().join("target/debug/dx-demo")
    }

    fn source(&self) -> PathBuf
    {
        self.dir.path().join("src/main.rs")
    }

    /// The fake breakpoint stop, in this workspace: frame 0 at `file:line`, breakpoint 1 on
    /// the stop line, and the given generation.
    fn stop_at(&self, generation: u64, file: &str, line: u32) -> Update
    {
        let Update::Stopped(mut snapshot) = breakpoint_stop(generation, MAIN_THREAD) else {
            unreachable!()
        };
        snapshot.status.target = Some(Target::Launch(LaunchSpec::new(self.program())));
        let location = snapshot.frames[0].location.as_mut().expect("location");
        location.file = file.to_owned();
        location.line = Some(line);
        snapshot.breakpoints = vec![breakpoint(1, "src/main.rs", stop_line(), "dx_demo::main")];
        Update::Stopped(snapshot)
    }

    fn stop(&self, generation: u64) -> Update
    {
        self.stop_at(generation, &self.source().display().to_string(), stop_line())
    }

    /// An app stopped in this workspace with Source as its only real pane.
    fn app(&self) -> AppState
    {
        let mut app = AppState::new("launched process 4242");
        app.update(Msg::Engine(self.stop(1)));
        app.take_flow();
        app
    }
}

/// Draw the Source pane of `app` in its frame over `width`×`height`, as the body draws it.
fn draw(app: &AppState, theme: Theme, glyphs: &'static Glyphs, width: u16, height: u16) -> Buffer
{
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let view = View {
        model: &app.model,
        theme,
        glyphs,
        focused: app.focus == PaneId::Source,
        signals: crate::tui::statusbar::no_signal_names,
    };
    let source = app.panes.get(PaneId::Source);
    let detail = source.detail(&view);
    let block = pane::frame(PaneId::Source, detail.as_deref(), view.focused, theme, glyphs);
    pane::draw(source, &view, block, area, &mut buf);
    buf
}

/// The mockup's Source region: 80 columns, ten source rows.
fn region(app: &AppState) -> Buffer
{
    draw(app, Theme::color(), &UNICODE, 80, 12)
}

/// The monochrome pass of a Source snapshot: `buf` drawn again without color reads the same.
#[track_caller]
fn assert_monochrome_reads_the_same(app: &AppState, buf: &Buffer)
{
    let area = buf.area;
    let mono = draw(app, Theme::monochrome(), &UNICODE, area.width, area.height);
    assert_no_color(&mono);
    assert_eq!(text(&mono), text(buf), "monochrome changed the Source region");
}

/// The row of the screen that shows line `line`'s number in the gutter.
fn row_of(buf: &Buffer, line: u32) -> Option<String>
{
    text(buf)
        .lines()
        .find(|row| row.contains(&format!(" {line}  ")))
        .map(str::to_owned)
}

// ---- T1: cursor and `.` ----

#[test]
fn cursor_keys_move_the_cursor_and_never_the_current_line()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let line = stop_line();
    let buf = region(&app);
    let current = row_of(&buf, line).expect("stop line shown");
    assert!(
        current.contains("●▶"),
        "breakpoint and current marks: {current:?}\n{}",
        text(&buf)
    );

    for code in [KeyCode::Char('j'), KeyCode::Down, KeyCode::Char('j')] {
        app.update(key(code));
    }
    let buf = region(&app);
    let current = row_of(&buf, line).expect("stop line still shown");
    assert!(current.contains("●▶"), "▶ stays on the stop line: {current:?}");
    let cursor = row_of(&buf, line + 3).expect("cursor line shown");
    assert!(cursor.contains(&format!("› {}", line + 3)), "{cursor:?}");
    assert_eq!(cells_with(&buf, "▶").len(), 1, "one current line");
    assert!(text(&buf).contains(&format!("{}/", line + 3)), "footer follows the cursor");

    app.update(key(KeyCode::Char('k')));
    app.update(key(KeyCode::Up));
    assert!(row_of(&region(&app), line + 1).expect("shown").contains('›'));

    // `G` goes to the last line, far from the stop: the stop line scrolls out of view.
    app.update(key(KeyCode::Char('G')));
    let buf = region(&app);
    let last = u32::try_from(DX_DEMO.lines().count()).expect("small");
    assert!(row_of(&buf, last).expect("last line shown").contains('›'));
    assert!(cells_with(&buf, "▶").is_empty(), "the stop line is off screen");

    // `.` brings the view back, centered on the stop line, and the cursor with it.
    app.update(key(KeyCode::Char('.')));
    let back = region(&app);
    assert_eq!(text(&back), text(&region(&workspace.app())), "`.` restores the stop view");
    assert!(cells_with(&back, "›").is_empty(), "the cursor is on the stop line again");

    // `g` and `PgDn`/`PgUp` stay inside the file.
    app.update(key(KeyCode::Char('g')));
    assert!(row_of(&region(&app), 1).expect("first line").contains('›'));
    app.update(key(KeyCode::PageUp));
    assert!(row_of(&region(&app), 1).expect("first line").contains('›'));
    app.update(key(KeyCode::PageDown));
    assert!(row_of(&region(&app), 10).expect("one page down").contains('›'));
}

#[test]
fn a_new_stop_recenters_on_its_line_but_a_redraw_of_the_same_stop_keeps_the_cursor()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    app.update(key(KeyCode::Char('g')));
    region(&app);
    // Another draw, a resize, a focus change: the cursor stays where the user put it.
    app.update(key(KeyCode::Tab));
    app.update(key(KeyCode::Char('1')));
    assert!(row_of(&region(&app), 1).expect("first line").contains('›'));

    let next = stop_line() + 6;
    app.update(Msg::Engine(workspace.stop_at(
        2,
        &workspace.source().display().to_string(),
        next,
    )));
    let buf = region(&app);
    assert!(row_of(&buf, next).expect("new stop shown").contains(&format!("▶ {next}")));
    assert!(cells_with(&buf, "›").is_empty(), "the cursor moved to the new stop");
}

#[test]
fn the_source_pane_handles_only_its_keys()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let pane = app.panes.get_mut(PaneId::Source);
    let model = Model::default();
    assert_eq!(
        pane.handle_key(KeyEvent::from(KeyCode::Char('x')), &model),
        KeyOutcome::Ignored
    );
    assert_eq!(
        pane.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL), &app.model),
        KeyOutcome::Ignored
    );
    assert_eq!(
        pane.handle_key(KeyEvent::from(KeyCode::Char('j')), &app.model),
        KeyOutcome::Handled(Vec::new())
    );
    assert_eq!(pane.help(), HELP);
}

// ---- T1: gutter breakpoints ----

#[test]
fn b_toggles_on_the_cursor_line_from_any_pane_and_f9_does_the_same()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let file = workspace.source();
    let line = stop_line();
    let toggle = |line| Cmd::ToggleBreakpoint {
        file: file.clone(),
        line,
    };
    // Before any draw or key: the frame's line.
    assert_eq!(app.update(key(KeyCode::Char('b'))), [toggle(line)]);

    app.update(key(KeyCode::Char('j')));
    assert_eq!(app.update(key(KeyCode::F(9))), [toggle(line + 1)]);
    // From another pane, still Source's cursor line.
    app.update(key(KeyCode::Char('3')));
    assert_eq!(app.update(key(KeyCode::Char('b'))), [toggle(line + 1)]);

    // The confirmation reaches the message line.
    app.update(Msg::Engine(Update::Message("breakpoint 2 at line 9".to_owned())));
    assert_eq!(app.message.as_ref().map(|m| m.text.as_str()), Some("breakpoint 2 at line 9"));

    // A frame without source has no line to toggle: say so instead.
    let mut nowhere = AppState::new("launched process 4242");
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.frames[0].location = None;
    nowhere.update(Msg::Engine(Update::Stopped(snapshot)));
    assert_eq!(nowhere.update(key(KeyCode::Char('b'))), []);
    assert_eq!(
        nowhere.message.as_ref().map(|m| m.text.as_str()),
        Some(crate::tui::state::NO_LINE_TO_TOGGLE)
    );

    // Before the first stop there is nothing to edit.
    let mut starting = AppState::new("launched process 4242");
    assert_eq!(starting.update(key(KeyCode::Char('b'))), []);
}

#[test]
fn lines_with_code_get_a_dim_dot_asked_for_once_per_stop()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let file = workspace.source().display().to_string();
    let line = stop_line();
    // A draw learns the window; then the pane asks which of its lines have code.
    region(&app);
    let wants = app.wants();
    let [Cmd::CodeLines { file: asked, start, end }] = wants.as_slice() else {
        panic!("one read for the window: {wants:?}")
    };
    assert_eq!(asked, &file);
    assert!(*start <= line && line <= *end, "{start}..={end} holds the stop line");
    assert_eq!(app.wants(), [], "asked once");

    let code = line + 1;
    app.update(Msg::Engine(Update::CodeLines {
        file,
        start: *start,
        end: *end,
        lines: (*start..=*end).map(|at| (at, at == code || at == line)).collect(),
    }));
    let buf = region(&app);
    let dotted = row_of(&buf, code).expect("code line shown");
    assert!(dotted.starts_with("┃· "), "a dot in the mark column: {dotted:?}");
    let at = find(&buf, &format!("·  {code}  ")).expect("dot");
    assert_style(&buf, at, 1, Theme::color().style(Role::Dim));
    // A breakpoint's mark wins over the dot; a line without code has neither.
    assert!(row_of(&buf, line).expect("stop line").contains("●▶"));
    assert!(row_of(&buf, line + 2).expect("shown").starts_with("┃  "));

    // A pending breakpoint resolving (a library loaded) forgets what is known.
    let mut resolved = breakpoint(9, "lib.rs", 3, "lib");
    resolved.pending = None;
    let again = app.update(Msg::Engine(Update::BreakpointChanged(Box::new(resolved))));
    assert!(matches!(again.as_slice(), [Cmd::CodeLines { .. }]), "asked again: {again:?}");
    assert!(!row_of(&region(&app), code).expect("shown").contains('·'));
}

// ---- T2: the mockups' Source region ----

#[test]
fn stopped_at_a_breakpoint_renders_as_the_mockup_draws_it()
{
    let workspace = Workspace::new();
    let app = workspace.app();
    let buf = region(&app);
    insta::assert_snapshot!("stopped", text(&buf));
    assert_monochrome_reads_the_same(&app, &buf);

    let line = stop_line();
    let at = find(&buf, &format!("▶ {line}")).expect("current line");
    assert_style(&buf, at, 5, Theme::color().style(Role::CurrentLine));
    let mark = find(&buf, "●").expect("breakpoint mark");
    assert_style(&buf, mark, 1, Theme::color().style(Role::Breakpoint));
    assert_named_colors(&buf);

    // A context line is colored; the stop line stays one role so `▶` is not the only cue.
    let keyword = find(&buf, "let mut stock").expect("context line");
    assert_style(&buf, keyword, 3, Theme::color().style(Role::Keyword));
    let stop = find(&buf, "let maybe_len").expect("stop line");
    assert_style(&buf, stop, 3, Theme::color().style(Role::CurrentLine));
}

#[test]
fn running_keeps_the_last_stop_dimmed_without_the_current_line()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    app.update(Msg::Engine(Update::Running { thread: None }));
    let buf = region(&app);
    insta::assert_snapshot!("running", text(&buf));
    assert_monochrome_reads_the_same(&app, &buf);
    assert!(text(&buf).contains("program running"));
    assert!(cells_with(&buf, "▶").is_empty(), "no current line while running");
    let row = find(&buf, &format!(" {}  ", stop_line())).expect("stop line still shown");
    assert_style(&buf, row, 20, Theme::color().style(Role::Dim));
}

#[test]
fn a_frame_without_readable_source_shows_its_function_address_and_a_hint()
{
    let workspace = Workspace::new();
    let mut app = AppState::new("");
    app.update(Msg::Engine(workspace.stop_at(1, "/nowhere/src/gone.rs", 12)));
    let buf = region(&app);
    insta::assert_snapshot!("no_source", text(&buf));
    assert_monochrome_reads_the_same(&app, &buf);
    let screen = text(&buf);
    assert!(screen.contains("dx_demo::main"), "{screen}");
    assert!(screen.contains("at 0x0000000000001000"), "{screen}");
    assert!(screen.contains(":frame / u to a frame with source"), "{screen}");

    // No line information at all: the same view.
    let Update::Stopped(mut snapshot) = workspace.stop(2) else {
        unreachable!()
    };
    snapshot.frames[0].location = None;
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    let screen = text(&region(&app));
    assert!(screen.contains("no source for this frame"), "{screen}");
    assert!(screen.contains("dx_demo::main"), "{screen}");

    // A file without a line (DWARF line 0): the function and address, no cursor in a file.
    let Update::Stopped(mut snapshot) = workspace.stop(3) else {
        unreachable!()
    };
    if let Some(location) = snapshot.frames[0].location.as_mut() {
        location.line = None;
    }
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    let buf = region(&app);
    let screen = text(&buf);
    assert!(screen.contains("no line information for this frame"), "{screen}");
    assert!(cells_with(&buf, "›").is_empty(), "no stray cursor:\n{screen}");
}

#[test]
fn a_source_file_newer_than_the_binary_says_so_on_the_border()
{
    let workspace = Workspace::new();
    let program = workspace.program();
    fs::create_dir_all(program.parent().expect("parent")).expect("mkdir");
    fs::write(&program, b"binary").expect("write binary");
    let built = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&program, built);
    set_mtime(&workspace.source(), built - Duration::from_secs(60));
    let app = workspace.app();
    assert!(!text(&region(&app)).contains("newer"), "an older source is fine");

    set_mtime(&workspace.source(), built + Duration::from_secs(60));
    let buf = region(&app);
    insta::assert_snapshot!("newer_than_binary", text(&buf));
    assert_monochrome_reads_the_same(&app, &buf);
    assert!(text(&buf).contains("source is newer than the binary · 206/244"));
}

/// `image` at `path`, loaded at `load_address`.
fn image(path: &Path, load_address: u64, role: ImageRole) -> LoadedImage
{
    LoadedImage {
        path: path.to_owned(),
        load_address: ferros_controller::Address::from(load_address),
        build_id: ferros_controller::BuildIdentity::Unknown,
        role,
    }
}

/// A file at `name` under `dir`, last modified at `time`.
fn file_at(dir: &TempDir, name: &str, time: SystemTime) -> PathBuf
{
    let path = dir.write(name, "image");
    set_mtime(&path, time);
    path
}

#[test]
fn a_frame_in_a_library_compares_with_the_library_not_the_executable()
{
    let workspace = Workspace::new();
    let built = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&workspace.source(), built);
    // The main executable is older than the source; the library holding the frame (pc
    // 0x1000) is newer.
    let main = file_at(&workspace.dir, "target/debug/dx-demo", built - Duration::from_secs(60));
    let library = file_at(&workspace.dir, "lib/libplugin.dylib", built + Duration::from_secs(60));
    let mut app = workspace.app();
    let Update::Stopped(mut snapshot) = workspace.stop(2) else {
        unreachable!()
    };
    snapshot.images = vec![
        image(&main, 0x100, ImageRole::MainExecutable),
        image(&library, 0x800, ImageRole::Library),
        image(&main, 0x2000, ImageRole::Library),
    ];
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    assert!(!text(&region(&app)).contains("newer"), "the library was built after the edit");

    // The library is older than the source: stale, though the executable is older still.
    set_mtime(&library, built - Duration::from_secs(30));
    set_mtime(&main, built + Duration::from_secs(60));
    assert!(text(&region(&app)).contains("source is newer than the binary"));
}

#[test]
fn an_attached_program_warns_from_its_image_list()
{
    let workspace = Workspace::new();
    let built = SystemTime::now() - Duration::from_secs(3600);
    let main = file_at(&workspace.dir, "target/debug/dx-demo", built);
    set_mtime(&workspace.source(), built + Duration::from_secs(60));
    let mut app = workspace.app();
    let Update::Stopped(mut snapshot) = workspace.stop(2) else {
        unreachable!()
    };
    snapshot.status.target = Some(Target::Attach(ferros_controller::ProcessId::from(4242)));
    snapshot.images = vec![image(&main, 0x100, ImageRole::MainExecutable)];
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    let screen = text(&region(&app));
    assert!(screen.contains("source is newer than the binary"), "{screen}");
    // Paths are relative to the workspace above the attached executable.
    assert!(screen.contains("[1 Source] src/main.rs "), "{screen}");
}

#[test]
fn the_stale_warning_stays_visible_in_a_tab_strip()
{
    let workspace = Workspace::new();
    file_at(
        &workspace.dir,
        "target/debug/dx-demo",
        SystemTime::now() - Duration::from_secs(3600),
    );
    set_mtime(&workspace.source(), SystemTime::now());
    let app = workspace.app();
    // 60×16 is the narrow layout: every pane is a tab of one strip, which has no room for a
    // title detail.
    let screen = text(&crate::tui::test_util::render(&app, 60, 16));
    assert!(screen.contains("source is newer than the binary"), "{screen}");
}

#[test]
fn a_relative_breakpoint_marks_only_the_file_at_that_path_under_a_root()
{
    let roots = [PathBuf::from("/work/app"), PathBuf::from("/work")];
    let mut pending = breakpoint(1, "src/lib.rs", 10, "lib");
    pending.sites.clear();
    pending.pending = Some("no code".to_owned());
    let mut bare = breakpoint(2, "mod.rs", 11, "m");
    bare.sites.clear();
    bare.pending = Some("no code".to_owned());
    let all = [pending, bare];
    let lines = |file: &str| -> Vec<u32> {
        gutter_marks(&all, file, &roots, &UNICODE)
            .into_iter()
            .map(|(line, ..)| line)
            .collect()
    };
    assert_eq!(lines("/work/app/src/lib.rs"), [10]);
    assert_eq!(lines("/work/src/lib.rs"), [10], "the second root too");
    assert_eq!(lines("/work/app/vendor/dep/src/lib.rs"), Vec::<u32>::new(), "not a suffix");
    assert_eq!(lines("/work/app/src/net/mod.rs"), Vec::<u32>::new());
    assert_eq!(lines("src/lib.rs"), [10], "the same name");
    assert!(same_file("/work/app/src/lib.rs", "/work/app/src/lib.rs", &[]));
    assert!(!same_file("/a/src/lib.rs", "/b/src/lib.rs", &roots));
    assert!(!same_file("src/lib.rs", "lib.rs", &roots));
}

#[test]
fn ascii_and_monochrome_keep_every_mark()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    app.update(key(KeyCode::Char('j')));
    let buf = draw(&app, Theme::monochrome(), &ASCII, 80, 12);
    assert_no_color(&buf);
    let screen = text(&buf);
    assert!(screen.is_ascii(), "{screen}");
    let line = stop_line();
    assert!(
        row_of(&buf, line).expect("stop line").contains(&format!("*> {line}")),
        "{screen}"
    );
    assert!(
        row_of(&buf, line + 1)
            .expect("cursor line")
            .contains(&format!(" > {}", line + 1)),
        "{screen}"
    );
}

#[test]
fn every_breakpoint_kind_has_its_own_gutter_mark()
{
    let file = "src/main.rs";
    let plain = breakpoint(1, file, 10, "main");
    let mut conditional = breakpoint(2, file, 11, "main");
    conditional.hit_condition = Some(ferros_controller::HitCondition::Equal(3));
    let mut logpoint = breakpoint(3, file, 12, "main");
    logpoint.log_message = Some(ferros_controller::LogMessage::parse("x={x}").expect("log message"));
    let mut pending = breakpoint(4, file, 13, "main");
    pending.sites.clear();
    pending.pending = Some("no code".to_owned());
    let mut disabled = breakpoint(5, file, 14, "main");
    disabled.enabled = false;
    let other = breakpoint(6, "src/other.rs", 15, "other");

    let marks = gutter_marks(
        &[plain, conditional, logpoint, pending, disabled, other],
        "/work/dx-demo/src/main.rs",
        &[PathBuf::from("/work/dx-demo")],
        &UNICODE,
    );
    let glyphs: Vec<_> = marks.iter().map(|(line, glyph, _)| (*line, *glyph)).collect();
    assert_eq!(glyphs, [(10, "●"), (11, "◐"), (12, "◆"), (13, "◌"), (14, "○")]);
}

#[test]
fn of_several_breakpoints_on_one_line_the_one_that_stops_wins()
{
    let file = "src/main.rs";
    let mut disabled = breakpoint(1, file, 10, "main");
    disabled.enabled = false;
    let live = breakpoint(2, file, 10, "main");
    let mut pending = breakpoint(3, file, 11, "main");
    pending.sites.clear();
    pending.pending = Some("no code".to_owned());
    let mut conditional = breakpoint(4, file, 11, "main");
    conditional.hit_condition = Some(ferros_controller::HitCondition::Equal(3));
    let marks = gutter_marks(
        &[disabled, live, pending, conditional],
        "/work/dx-demo/src/main.rs",
        &[PathBuf::from("/work/dx-demo")],
        &UNICODE,
    );
    let glyphs: Vec<_> = marks.iter().map(|(line, glyph, _)| (*line, *glyph)).collect();
    assert_eq!(glyphs, [(10, "●"), (11, "◐")]);
}

#[test]
fn paths_are_shown_relative_to_the_workspace_or_as_std()
{
    let roots = [PathBuf::from("/work/app"), PathBuf::from("/work")];
    assert_eq!(display_path("/work/app/src/main.rs", &roots), "src/main.rs");
    assert_eq!(display_path("/work/lib/src/lib.rs", &roots), "lib/src/lib.rs");
    assert_eq!(display_path("/elsewhere/x.rs", &roots), "/elsewhere/x.rs");
    assert_eq!(display_path("/rustc/abc123/library/std/src/rt.rs", &roots), "std/rt.rs");
    assert_eq!(display_path("/hömé/日本/library/alloc/src/é.rs", &[]), "alloc/é.rs");
    assert_eq!(display_path("/hömé/library/core/ü.rs", &[]), "core/ü.rs");
    assert_eq!(
        display_path("/wörk/日本/src/é.rs", &[PathBuf::from("/wörk")]),
        "日本/src/é.rs"
    );
    assert_eq!(display_path("/日本/é.rs", &roots), "/日本/é.rs");

    assert_eq!(
        display_path(
            "/Users/me/.rustup/toolchains/x/lib/rustlib/src/rust/library/core/src/fmt/mod.rs",
            &[]
        ),
        "core/fmt/mod.rs"
    );
}

#[test]
fn tabs_expand_and_long_lines_are_cut_with_an_ellipsis()
{
    assert_eq!(fit("\tx", 10, "…"), "    x");
    assert_eq!(fit("ab\tx", 10, "…"), "ab  x");
    assert_eq!(fit("abcdef", 4, "…"), "abc…");
    assert_eq!(fit("abcd", 4, "…"), "abcd");
    assert_eq!(fit("abc", 0, "…"), "");
    assert_eq!(
        fit("a\u{1b}[2Jb", 10, "…"),
        "a?[2Jb",
        "control characters never reach the terminal"
    );
    // Wide characters count two columns; the ellipsis still fits inside the width.
    assert_eq!(fit("日本語の文字", 7, "…"), "日本語…");
    assert_eq!(fit("日本語", 6, "…"), "日本語");
    assert_eq!(fit("日\tx", 10, "…"), "日  x", "a tab stops at the next column of four");
    let text = "let value = 1;\t/* note */";
    let (tokens, _) = syntax::tokenize_line(text, Carry::Code);
    for width in [0, 1, 4, 8, 20, 80] {
        for ellipsis in ["…", "..."] {
            let painted = paint(text, &tokens, width, ellipsis, |_| Style::new());
            let joined: String = painted.iter().map(|span| span.content.clone()).collect();
            assert_eq!(joined, fit(text, width, ellipsis), "width {width} ellipsis {ellipsis}");
        }
    }
    assert_eq!(digits(9), 1);
    assert_eq!(digits(10), 2);
    assert_eq!(digits(245), 3);
}

#[test]
fn newer_needs_both_times()
{
    let now = SystemTime::now();
    assert!(newer_than(Some(now), Some(now - Duration::from_secs(1))));
    assert!(!newer_than(Some(now), Some(now)));
    assert!(!newer_than(None, Some(now)));
    assert!(!newer_than(Some(now), None));
}

// ---- T1: mouse ----

#[test]
fn a_click_in_the_gutter_toggles_a_breakpoint_on_that_line_and_on_the_text_moves_the_cursor()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let file = workspace.source();
    let line = stop_line();
    // Draw the pane so it knows the window it shows (frame included: content starts at 1,1).
    let buf = region(&app);
    let row = |line: u32| {
        (0..buf.area.height)
            .find(|&y| {
                let text: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                text.contains(&format!(" {line}  "))
            })
            .expect("line shown")
    };
    let below = row(line + 1) - 1;
    let pane = app.panes.get_mut(PaneId::Source);

    // The mark column, and the last column of the line number.
    for x in [0, 2 + 3] {
        assert_eq!(
            pane.click(Position::new(x, below), &app.model),
            KeyOutcome::Handled(vec![Cmd::ToggleBreakpoint {
                file: file.clone(),
                line: line + 1,
            }]),
            "column {x}"
        );
    }
    // The text moves the cursor only; `b` then toggles there.
    let above = row(line - 2) - 1;
    assert_eq!(
        pane.click(Position::new(20, above), &app.model),
        KeyOutcome::Handled(Vec::new())
    );
    assert_eq!(pane.breakpoint_line(&app.model), Some((file.display().to_string(), line - 2)));
    // Past the last line of a short file nothing happens.
    assert_eq!(pane.click(Position::new(0, 200), &app.model), KeyOutcome::Handled(Vec::new()));

    // Through the app: a click on another pane's gutter focuses Source too.
    app.update(key(KeyCode::Char('3')));
    let _ = region(&app);
    let cmds = app.panes.get_mut(PaneId::Source).click(Position::new(0, below), &app.model);
    assert_eq!(
        cmds,
        KeyOutcome::Handled(vec![Cmd::ToggleBreakpoint { file, line: line + 1 }])
    );
}

#[test]
fn a_gutter_click_before_the_first_stop_toggles_nothing()
{
    let mut app = AppState::new("launched process 4242");
    let _ = region(&app);
    assert_eq!(
        app.panes.get_mut(PaneId::Source).click(Position::new(0, 0), &app.model),
        KeyOutcome::Handled(Vec::new())
    );
}

/// `count` `nop`s at `start`, decoded by a session on the mock backend.
fn nops(start: u64, count: usize) -> Vec<ferros_controller::DisassembledInstruction>
{
    use ferros_core::backend::mock::{MockBackend, arm64_registers};
    use ferros_core::objfile::mock::MockObjectFormat;

    let nop = 0xd503_201f_u32.to_le_bytes();
    let mut registers = arm64_registers();
    registers.pc = ferros_core::Address::new(start);
    let mock = MockBackend::new()
        .with_pid(ferros_core::ProcessId::new(42))
        .with_thread(MAIN_THREAD, registers)
        .with_region(ferros_core::Address::new(start), "r-x", nop.repeat(count + 16));
    let mut session = ferros_core::Session::new(Box::new(mock), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    session
        .disassemble(ferros_core::Address::new(start), count)
        .expect("disassemble")
}

/// The listing the driver answers a [`Cmd::Disassemble`] at `pc` with: eight `nop`s from
/// `pc - 8`.
fn listing(stop_generation: u64, pc: u64) -> Update
{
    Update::Disassembly {
        stop_generation,
        pc,
        instructions: Ok(nops(pc - 8, 8)),
    }
}

#[test]
fn a_frame_without_source_shows_its_disassembly_once_it_arrives()
{
    let workspace = Workspace::new();
    let mut app = AppState::new("");
    let cmds = app.update(Msg::Engine(workspace.stop_at(1, "/nowhere/src/gone.rs", 12)));
    // Asked once a draw shows the frame has no source, as the code lines are.
    assert!(!cmds.contains(&Cmd::Disassemble { pc: 0x1000 }), "{cmds:?}");
    // Until the listing arrives: the no-source view.
    assert!(text(&region(&app)).contains("no source for this frame"));
    let cmds = app.wants();
    assert!(cmds.contains(&Cmd::Disassemble { pc: 0x1000 }), "{cmds:?}");

    app.update(Msg::Engine(listing(1, 0x1000)));
    let buf = region(&app);
    let screen = text(&buf);
    assert!(!screen.contains("no source for this frame"), "{screen}");
    assert!(screen.contains("0x1000 (disassembly)"), "{screen}");
    // The breakpoint's site is the pc: both marks.
    assert!(screen.contains("●▶ 0x1000  "), "{screen}");
    assert!(screen.contains("  0xff8  "), "{screen}");
    assert!(screen.contains("nop"), "{screen}");
    assert_monochrome_reads_the_same(&app, &buf);

    // A listing for another stop or pc is not this frame's.
    let mut stale = AppState::new("");
    stale.update(Msg::Engine(workspace.stop_at(1, "/nowhere/src/gone.rs", 12)));
    let _ = region(&stale);
    assert!(stale.wants().contains(&Cmd::Disassemble { pc: 0x1000 }));
    stale.update(Msg::Engine(listing(1, 0x2000)));
    assert!(text(&region(&stale)).contains("no source for this frame"));

    // A listing that failed says why under the no-source view.
    let mut failed = AppState::new("");
    failed.update(Msg::Engine(workspace.stop_at(1, "/nowhere/src/gone.rs", 12)));
    let _ = region(&failed);
    assert!(failed.wants().contains(&Cmd::Disassemble { pc: 0x1000 }));
    failed.update(Msg::Engine(Update::Disassembly {
        stop_generation: 1,
        pc: 0x1000,
        instructions: Err("cannot read".to_owned()),
    }));
    let screen = text(&region(&failed));
    assert!(screen.contains("no source for this frame"), "{screen}");
    assert!(screen.contains("no disassembly: cannot read"), "{screen}");
}

#[test]
fn d_switches_to_the_disassembly_where_b_and_a_gutter_click_toggle_an_address()
{
    let workspace = Workspace::new();
    let mut app = workspace.app();
    let cmds = app.update(key(KeyCode::Char('D')));
    assert!(cmds.contains(&Cmd::Disassemble { pc: 0x1000 }), "{cmds:?}");
    app.update(Msg::Engine(listing(1, 0x1000)));
    let screen = text(&region(&app));
    assert!(screen.contains("▶ 0x1000  "), "{screen}");
    assert!(screen.contains("(disassembly)"), "{screen}");

    // `b` toggles at the cursor's instruction, which starts on the pc.
    assert_eq!(
        app.update(key(KeyCode::Char('b'))),
        [Cmd::ToggleAddressBreakpoint { address: 0x1000 }]
    );
    app.update(key(KeyCode::Char('k')));
    assert!(text(&region(&app)).contains("› 0xffc  "));
    assert_eq!(
        app.update(key(KeyCode::F(9))),
        [Cmd::ToggleAddressBreakpoint { address: 0xffc }]
    );
    // `.` goes back to the pc.
    app.update(key(KeyCode::Char('.')));
    assert_eq!(
        app.update(key(KeyCode::Char('b'))),
        [Cmd::ToggleAddressBreakpoint { address: 0x1000 }]
    );
    // A click in the gutter toggles at its row; the rows are 0xff8, 0xffc, 0x1000.
    let pane = app.panes.get_mut(PaneId::Source);
    assert_eq!(
        pane.click(Position::new(0, 1), &app.model),
        KeyOutcome::Handled(vec![Cmd::ToggleAddressBreakpoint { address: 0xffc }])
    );
    assert_eq!(pane.click(Position::new(20, 0), &app.model), KeyOutcome::Handled(Vec::new()));

    // `D` again: the source, with its line toggle.
    app.update(key(KeyCode::Char('D')));
    let screen = text(&region(&app));
    assert!(!screen.contains("(disassembly)"), "{screen}");
    let cmds = app.update(key(KeyCode::Char('b')));
    assert!(matches!(cmds.first(), Some(Cmd::ToggleBreakpoint { .. })), "{cmds:?}");
}

#[test]
fn a_new_stop_asks_again_and_moves_the_pc_marker()
{
    let workspace = Workspace::new();
    let mut app = AppState::new("");
    app.update(Msg::Engine(workspace.stop_at(1, "/nowhere/src/gone.rs", 12)));
    let _ = region(&app);
    assert!(app.wants().contains(&Cmd::Disassemble { pc: 0x1000 }));
    app.update(Msg::Engine(listing(1, 0x1000)));
    // Asked once per stop and pc.
    let _ = region(&app);
    assert!(!app.update(key(KeyCode::Char('j'))).contains(&Cmd::Disassemble { pc: 0x1000 }));

    let Update::Stopped(mut snapshot) = workspace.stop_at(2, "/nowhere/src/gone.rs", 12) else {
        unreachable!()
    };
    snapshot.frames[0].pc = ferros_controller::Address::from(0x1004);
    let cmds = app.update(Msg::Engine(Update::Stopped(snapshot)));
    assert!(cmds.contains(&Cmd::Disassemble { pc: 0x1004 }), "{cmds:?}");
    app.update(Msg::Engine(listing(2, 0x1004)));
    let screen = text(&region(&app));
    assert!(screen.contains("▶ 0x1004  "), "{screen}");
    assert!(!screen.contains("▶ 0x1000"), "{screen}");
}

// ---- Entry banner ----

/// The stop a launch starts in: no event, no stop details, frame 0 in the loader's entry
/// code without source.
fn entry_stop(workspace: &Workspace, generation: u64) -> Update
{
    let Update::Stopped(mut snapshot) = workspace.stop(generation) else {
        unreachable!()
    };
    snapshot.event = None;
    snapshot.details = ferros_controller::StopDetails::default();
    snapshot.breakpoints = Vec::new();
    snapshot.frames.truncate(1);
    snapshot.frames[0].location = None;
    Update::Stopped(snapshot)
}

const BANNER: &str = "stopped at program entry, before main · :break main then c, or o to open a source file";

#[test]
fn the_entry_stop_shows_an_onboarding_banner_above_the_disassembly()
{
    let workspace = Workspace::new();
    let mut app = AppState::new("");
    app.update(Msg::Engine(entry_stop(&workspace, 1)));
    // Until the listing arrives: the banner over the no-source view.
    let buf = draw(&app, Theme::color(), &UNICODE, 100, 12);
    let screen = text(&buf);
    let first = screen.lines().nth(1).expect("first inner row");
    assert!(first.contains(BANNER), "{screen}");
    assert!(screen.contains("no source for this frame"), "{screen}");
    let row = find(&buf, "stopped at program entry").expect("banner row");
    assert_style(&buf, row, 2, Theme::color().style(Role::CurrentLine));
    assert_monochrome_reads_the_same(&app, &buf);

    // The disassembly arrives: it scrolls below the banner.
    assert!(app.wants().contains(&Cmd::Disassemble { pc: 0x1000 }));
    app.update(Msg::Engine(listing(1, 0x1000)));
    let screen = text(&draw(&app, Theme::color(), &UNICODE, 100, 12));
    let rows: Vec<&str> = screen.lines().collect();
    assert!(rows[1].contains(BANNER), "{screen}");
    assert!(rows[2].contains("0xff8"), "{screen}");
    assert!(screen.contains("▶ 0x1000  "), "{screen}");
    // A click on the banner does nothing; the row under it is the first instruction.
    let pane = app.panes.get_mut(PaneId::Source);
    assert_eq!(pane.click(Position::new(0, 0), &app.model), KeyOutcome::Handled(Vec::new()));
    assert_eq!(
        pane.click(Position::new(0, 1), &app.model),
        KeyOutcome::Handled(vec![Cmd::ToggleAddressBreakpoint { address: 0xff8 }])
    );

    // A narrow pane cuts the banner with an ellipsis.
    let screen = text(&draw(&app, Theme::color(), &ASCII, 40, 12));
    assert!(screen.contains("stopped at program entry"), "{screen}");
    assert!(screen.contains(&format!("before mai{}", ASCII.ellipsis)), "{screen}");
}

#[test]
fn the_entry_banner_clears_once_the_program_runs_or_stops_in_source()
{
    let workspace = Workspace::new();
    let mut app = AppState::new("");
    app.update(Msg::Engine(entry_stop(&workspace, 1)));
    assert!(text(&draw(&app, Theme::color(), &UNICODE, 100, 12)).contains(BANNER));

    app.update(Msg::Engine(Update::Running { thread: None }));
    let screen = text(&draw(&app, Theme::color(), &UNICODE, 100, 12));
    assert!(!screen.contains("program entry"), "{screen}");

    app.update(Msg::Engine(workspace.stop(2)));
    let screen = text(&draw(&app, Theme::color(), &UNICODE, 100, 12));
    assert!(!screen.contains("program entry"), "{screen}");
    assert!(screen.contains(&format!("▶ {}  ", stop_line())), "{screen}");
}

#[test]
fn an_entry_frame_with_source_or_an_attach_shows_no_banner()
{
    let workspace = Workspace::new();
    // A launch's first stop whose frame has source: the source, no banner.
    let Update::Stopped(mut snapshot) = workspace.stop(1) else {
        unreachable!()
    };
    snapshot.event = None;
    let mut app = AppState::new("");
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    let screen = text(&draw(&app, Theme::color(), &UNICODE, 100, 12));
    assert!(!screen.contains("program entry"), "{screen}");

    // An attach stops wherever the program was: not at its entry.
    let Update::Stopped(mut snapshot) = entry_stop(&workspace, 2) else {
        unreachable!()
    };
    snapshot.status.ownership = Some(ferros_controller::ProcessOwnership::Attached);
    app.update(Msg::Engine(Update::Stopped(snapshot)));
    let screen = text(&draw(&app, Theme::color(), &UNICODE, 100, 12));
    assert!(!screen.contains("program entry"), "{screen}");
    assert!(screen.contains("no source for this frame"), "{screen}");
}
