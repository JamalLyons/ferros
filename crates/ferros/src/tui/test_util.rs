//! Test helpers for the TUI: fixed fake engine data, `TestBackend` rendering at the design's
//! five sizes with `insta` snapshots, and cell-style assertions.
//!
//! Snapshots carry text only, never color ([ratatui #1402]), so a style that carries meaning
//! (the focus border, the error role) is checked with [`assert_style`] or [`cells_with`].
//! Fake data never holds a real pid, thread id, address or time, so snapshots are stable.
//!
//! A new or changed snapshot fails `just test` (`INSTA_UPDATE=no`); review it with
//! `cargo insta review` (`brew install cargo-insta`).
//!
//! [ratatui #1402]: https://github.com/ratatui/ratatui/issues/1402

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ferros_controller::{
    Address, BreakpointHit, BreakpointLocation, BreakpointSite, FrameId, FrameKind, LaunchSpec, LogicalBreakpoint,
    LogicalBreakpointId, ProcessId, ProcessOwnership, SessionState, SourcePosition, StackFrame, Status, StopDetails,
    StopEvent, Target, ThreadId, ValueNode,
};
/// The mock backend's scripted stop, for tests outside `tests.rs` files.
pub use ferros_core::backend::mock::MockStop;
use ferros_core::types::{FrameStatus, SourceLocation, SymbolLanguage, SymbolName};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::{Color, Style};

use super::msg::{Cmd, Msg, StopSnapshot, Update};
use super::state::AppState;
use super::theme::{Theme, is_named};

/// The sizes every layout is snapshotted at (`docs/design/tui.md`, "Test levels"): the
/// smallest of the narrow, compact, medium (the demo's 120×34) and wide classes, and 200×50.
pub const SIZES: [(u16, u16); 5] = [(60, 16), (80, 24), (120, 34), (160, 40), (200, 50)];

/// The main thread of the fake program.
pub const MAIN_THREAD: ThreadId = ThreadId::new(0x1001);
/// A worker thread of the fake program.
pub const WORKER_THREAD: ThreadId = ThreadId::new(0x1002);

/// A key press.
#[must_use]
pub fn key(code: KeyCode) -> Msg
{
    key_with(code, KeyModifiers::NONE)
}

/// A key press with modifiers.
#[must_use]
pub fn key_with(code: KeyCode, modifiers: KeyModifiers) -> Msg
{
    Msg::Input(Event::Key(KeyEvent::new(code, modifiers)))
}

/// A left click on the cell at `at`.
#[must_use]
pub fn click(at: Position) -> Msg
{
    mouse(MouseEventKind::Down(MouseButton::Left), at)
}

/// A wheel notch over the cell at `at`: down, or up when `down` is false.
#[must_use]
pub fn wheel(down: bool, at: Position) -> Msg
{
    let kind = if down {
        MouseEventKind::ScrollDown
    } else {
        MouseEventKind::ScrollUp
    };
    mouse(kind, at)
}

fn mouse(kind: MouseEventKind, at: Position) -> Msg
{
    Msg::Input(Event::Mouse(MouseEvent {
        kind,
        column: at.x,
        row: at.y,
        modifiers: KeyModifiers::NONE,
    }))
}

/// A frame at `index` of `thread` in `function`, at `file:line`.
#[must_use]
pub fn frame(thread: ThreadId, index: usize, function: &str, file: &str, line: u32) -> StackFrame
{
    let depth = u32::try_from(index).unwrap_or(u32::MAX);
    let pc = Address::from(0x1000 + 0x10 * u64::from(depth));
    let sp = Address::from(0x8000 - 0x100 * u64::from(depth));
    StackFrame {
        id: FrameId::from_parts(thread, depth, 0, pc, sp),
        thread,
        index,
        kind: FrameKind::Physical,
        pc,
        sp,
        fp: sp,
        return_address: None,
        symbol: Some(SymbolName::from_debug_info(
            function.to_owned(),
            Some(function.to_owned()),
            SymbolLanguage::Rust,
        )),
        location: Some(SourceLocation {
            file: file.to_owned(),
            line: Some(line),
            column: None,
        }),
        parameters: Vec::new(),
        status: FrameStatus::Complete,
    }
}

/// A resolved breakpoint at `file:line` in `function`.
#[must_use]
pub fn breakpoint(id: u64, file: &str, line: u32, function: &str) -> LogicalBreakpoint
{
    LogicalBreakpoint {
        id: LogicalBreakpointId::new(id),
        location: BreakpointLocation::Line {
            file: file.to_owned(),
            line,
        },
        enabled: true,
        hit_count: 1,
        hit_condition: None,
        condition: None,
        log_message: None,
        log_collect: None,
        sites: vec![site(file, line, function)],
        pending: None,
        hardware: false,
    }
}

fn site(file: &str, line: u32, function: &str) -> BreakpointSite
{
    BreakpointSite {
        address: Address::from(0x1000),
        position: SourcePosition {
            function: Some(function.to_owned()),
            file: Some(file.to_owned()),
            line: Some(line),
        },
        image: None,
    }
}

/// A leaf value.
#[must_use]
pub fn leaf(name: &str, type_name: &str, summary: &str) -> ValueNode
{
    ValueNode {
        name: name.to_owned(),
        type_name: Some(type_name.to_owned()),
        summary: summary.to_owned(),
        unavailable: None,
        address: None,
        data_address: None,
        children: None,
    }
}

/// The fake program `dx-demo`, pid 4242, launched.
#[must_use]
pub fn status(stop_generation: u64, event: &StopEvent, thread: ThreadId, frame: usize) -> Status
{
    Status::new(SessionState::Stopped)
        .pid(Some(ProcessId::from(4242)))
        .ownership(Some(ProcessOwnership::Launched))
        .target(Some(Target::Launch(LaunchSpec::new("/work/dx-demo/target/debug/dx-demo"))))
        .last_stop(Some(event.clone()))
        .selected_thread(Some(thread))
        .selected_frame(frame)
        .stop_generation(stop_generation)
}

/// A stop at breakpoint 1 on `thread`, line 206 of `src/main.rs` in `main`, frame 0 selected.
#[must_use]
pub fn breakpoint_stop(stop_generation: u64, thread: ThreadId) -> Update
{
    let event = StopEvent::Breakpoint {
        thread,
        pc: Address::from(0x1000),
    };
    let bp = breakpoint(1, "src/main.rs", 206, "dx_demo::main");
    let details = StopDetails {
        breakpoint: Some(BreakpointHit {
            id: bp.id,
            thread,
            site: site("src/main.rs", 206, "dx_demo::main"),
            condition_error: None,
        }),
        pc: Some(Address::from(0x1000)),
        position: SourcePosition {
            function: Some("dx_demo::main".to_owned()),
            file: Some("src/main.rs".to_owned()),
            line: Some(206),
        },
        watchpoint: None,
        error: None,
        stop_generation: Some(stop_generation),
        notices: Vec::new(),
    };
    Update::Stopped(Box::new(StopSnapshot {
        stop_generation,
        status: status(stop_generation, &event, thread, 0),
        event: Some(event),
        details,
        frames: vec![
            frame(thread, 0, "dx_demo::main", "src/main.rs", 206),
            frame(
                thread,
                1,
                "core::ops::function::FnOnce::call_once",
                "core/src/ops/function.rs",
                250,
            ),
        ],
        selected_frame: 0,
        nodes: vec![leaf("maybe_len", "usize", "2"), leaf("weight", "u32", "40")],
        breakpoints: vec![bp],
        watchpoints: Vec::new(),
        break_on_panic: false,
        threads: vec![MAIN_THREAD, WORKER_THREAD],
        thread_names: Vec::new(),
        thread_stops: Vec::new(),
        selected_thread: Some(thread),
        images: Vec::new(),
        watches: Vec::new(),
    }))
}

/// A `catch panic` stop on `thread`: `dx_demo::explode` panicked at line 166 of
/// `src/main.rs` with `dx-demo panic: --panic`. Frames 0 and 1 are the standard library's
/// panic path; the engine selected frame 2, the user's `explode`.
#[must_use]
pub fn panic_stop(stop_generation: u64, thread: ThreadId) -> Update
{
    let event = StopEvent::Panic {
        thread,
        pc: Address::from(0x2000),
        message: Some("dx-demo panic: --panic".to_owned()),
    };
    let std_file = "/rustc/0000/library/core/src/panicking.rs";
    let main = "/work/dx-demo/src/main.rs";
    let details = StopDetails {
        breakpoint: None,
        pc: Some(Address::from(0x2000)),
        position: SourcePosition {
            function: Some("dx_demo::explode".to_owned()),
            file: Some(main.to_owned()),
            line: Some(166),
        },
        watchpoint: None,
        error: None,
        stop_generation: Some(stop_generation),
        notices: Vec::new(),
    };
    Update::Stopped(Box::new(StopSnapshot {
        stop_generation,
        status: status(stop_generation, &event, thread, 2),
        event: Some(event),
        details,
        frames: vec![
            frame(thread, 0, "core::panicking::panic_fmt", std_file, 75),
            frame(thread, 1, "std::panicking::begin_panic_handler", std_file, 697),
            frame(thread, 2, "dx_demo::explode", main, 166),
            frame(thread, 3, "dx_demo::main", main, 236),
            frame(thread, 4, "core::ops::function::FnOnce::call_once", std_file, 250),
            frame(thread, 5, "std::rt::lang_start::{closure#0}", std_file, 206),
        ],
        selected_frame: 2,
        nodes: vec![leaf("reason", "&str", "\"--panic\"")],
        breakpoints: Vec::new(),
        watchpoints: Vec::new(),
        break_on_panic: true,
        threads: vec![MAIN_THREAD, WORKER_THREAD],
        thread_names: Vec::new(),
        thread_stops: Vec::new(),
        selected_thread: Some(thread),
        images: Vec::new(),
        watches: Vec::new(),
    }))
}

/// Render `state` into a `width`×`height` `TestBackend` and return its buffer.
#[must_use]
pub fn render(state: &AppState, width: u16, height: u16) -> Buffer
{
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test backend never fails");
    terminal.draw(|frame| state.draw(frame)).expect("a test backend never fails");
    terminal.backend().buffer().clone()
}

/// Row `y` of the buffer, one symbol per cell. Every glyph the TUI draws is one cell wide.
fn row(buffer: &Buffer, y: u16) -> String
{
    (buffer.area.left()..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// The buffer's text, one line per row with trailing spaces trimmed.
#[must_use]
pub fn text(buffer: &Buffer) -> String
{
    let area = buffer.area;
    (area.top()..area.bottom())
        .map(|y| row(buffer, y).trim_end().to_owned() + "\n")
        .collect()
}

/// Snapshot an [`AppState`] (a `&mut`) at every size in [`SIZES`], named `<name>@<w>x<h>`,
/// in the calling module's `snapshots/` directory, then run [`assert_monochrome_carries`].
macro_rules! snapshot_sizes {
    ($name:expr, $state:expr) => {
        let state: &mut $crate::tui::state::AppState = $state;
        for (width, height) in $crate::tui::test_util::SIZES {
            let screen = $crate::tui::test_util::text(&$crate::tui::test_util::render(state, width, height));
            insta::assert_snapshot!(format!("{}@{width}x{height}", $name), screen);
        }
        $crate::tui::test_util::assert_monochrome_carries(state);
    };
}
pub(crate) use snapshot_sizes;

/// The positions of the cells whose symbol is `symbol`.
#[must_use]
pub fn cells_with(buffer: &Buffer, symbol: &str) -> Vec<Position>
{
    let area = buffer.area;
    (area.top()..area.bottom())
        .flat_map(|y| (area.left()..area.right()).map(move |x| Position::new(x, y)))
        .filter(|&position| buffer[position].symbol() == symbol)
        .collect()
}

/// The position of the first cell of the first occurrence of `needle` on one row.
#[must_use]
pub fn find(buffer: &Buffer, needle: &str) -> Option<Position>
{
    let area = buffer.area;
    (area.top()..area.bottom()).find_map(|y| {
        let row = row(buffer, y);
        let byte = row.find(needle)?;
        let column = u16::try_from(row[..byte].chars().count()).ok()?;
        Some(Position::new(area.left() + column, y))
    })
}

/// Assert that the `len` cells from `at` along its row all have `style`'s foreground and
/// include its modifiers.
#[track_caller]
pub fn assert_style(buffer: &Buffer, at: Position, len: u16, style: Style)
{
    for x in at.x..at.x + len {
        let cell = &buffer[(x, at.y)];
        if let Some(fg) = style.fg {
            assert_eq!(cell.fg, fg, "foreground of {:?} at ({x}, {})", cell.symbol(), at.y);
        }
        assert!(
            cell.modifier.contains(style.add_modifier),
            "{:?} at ({x}, {}) has {:?}, wants {:?}",
            cell.symbol(),
            at.y,
            cell.modifier,
            style.add_modifier
        );
    }
}

/// The monochrome pass of every T2 snapshot (`docs/design/tui.md`, "Accessibility and
/// themes"): render `state` at each of [`SIZES`] with its colors stripped
/// ([`Theme::monochrome`]) and assert that no cell is colored and the screen reads the same,
/// so every meaning is in a glyph or a word. The theme is put back afterwards.
#[track_caller]
pub fn assert_monochrome_carries(state: &mut AppState)
{
    let theme = state.theme;
    for (width, height) in SIZES {
        state.theme = theme;
        let colored = text(&render(state, width, height));
        state.theme = Theme::monochrome();
        let mono = render(state, width, height);
        assert_no_color(&mono);
        assert_eq!(text(&mono), colored, "monochrome changed the screen at {width}x{height}");
    }
    state.theme = theme;
}

/// Assert that every cell uses only the 16 named colors or the terminal default.
#[track_caller]
pub fn assert_named_colors(buffer: &Buffer)
{
    for cell in &buffer.content {
        for color in [cell.fg, cell.bg] {
            assert!(is_named(color), "{:?} uses {color:?}", cell.symbol());
        }
    }
}

/// Assert that no cell has a color: what a monochrome theme draws.
#[track_caller]
pub fn assert_no_color(buffer: &Buffer)
{
    for cell in &buffer.content {
        assert_eq!(
            (cell.fg, cell.bg),
            (Color::Reset, Color::Reset),
            "{:?} is colored",
            cell.symbol()
        );
    }
}

/// The thread of [`values_session`].
pub const VALUES_THREAD: ThreadId = ThreadId::new(7);

/// The elements of `items` in [`values_session`].
pub const ITEMS: u64 = 1000;

/// A stopped mock session whose frame has a struct local `point` (`Point { x: 3, y: 4 }`)
/// and an array local `items` (`[u8; 1000]`, element `i` is `i % 256`). Its nodes carry real
/// value handles, which have no public constructor. Returns the session, its backend, and
/// the image file, removed on drop.
#[expect(clippy::too_many_lines, reason = "one DWARF unit and the memory it describes, in order")]
pub fn values_session() -> (
    ferros_core::Session,
    ferros_core::backend::mock::MockBackend,
    crate::repl::tests::RemoveOnDrop,
)
{
    use ferros_core::backend::mock::{MockBackend, arm64_registers};
    use ferros_core::backend::{ImageRole, LoadedImage};
    use ferros_core::objfile::DwarfSection;
    use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat, MockObjectImage};
    use ferros_core::types::BuildIdentity;
    use gimli::write::{Address as DwarfAddress, AttributeValue as Attr, DwarfUnit, EndianVec, Expression, Sections};
    use gimli::{Encoding, Format, LittleEndian};

    const IMAGE: u64 = 0x2_0000_0000;
    const IMAGE_SIZE: u64 = 0x1000;
    const PC: u64 = IMAGE + 0x108;
    // In the image: a fixed DWARF address must map into a loaded image.
    const DATA: u64 = IMAGE + 0x400;

    let mut dwarf = DwarfUnit::new(Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    });
    let unit = &mut dwarf.unit;
    let root = unit.root();
    unit.get_mut(root)
        .set(gimli::DW_AT_language, Attr::Language(gimli::DW_LANG_Rust));
    unit.get_mut(root)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(IMAGE + 0x100)));
    unit.get_mut(root).set(gimli::DW_AT_high_pc, Attr::Udata(0x30));
    let function = unit.add(root, gimli::DW_TAG_subprogram);
    unit.get_mut(function)
        .set(gimli::DW_AT_name, Attr::String(b"function".to_vec()));
    unit.get_mut(function)
        .set(gimli::DW_AT_low_pc, Attr::Address(DwarfAddress::Constant(IMAGE + 0x100)));
    unit.get_mut(function).set(gimli::DW_AT_high_pc, Attr::Udata(0x20));
    let byte = unit.add(root, gimli::DW_TAG_base_type);
    unit.get_mut(byte).set(gimli::DW_AT_name, Attr::String(b"u8".to_vec()));
    unit.get_mut(byte).set(gimli::DW_AT_byte_size, Attr::Udata(1));
    unit.get_mut(byte)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));
    let index = unit.add(root, gimli::DW_TAG_base_type);
    unit.get_mut(index)
        .set(gimli::DW_AT_name, Attr::String(b"__ARRAY_SIZE_TYPE__".to_vec()));
    unit.get_mut(index).set(gimli::DW_AT_byte_size, Attr::Udata(8));
    unit.get_mut(index)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_unsigned));

    let point = unit.add(root, gimli::DW_TAG_structure_type);
    unit.get_mut(point).set(gimli::DW_AT_name, Attr::String(b"Point".to_vec()));
    unit.get_mut(point).set(gimli::DW_AT_byte_size, Attr::Udata(2));
    for (name, offset) in [(&b"x"[..], 0), (&b"y"[..], 1)] {
        let member = unit.add(point, gimli::DW_TAG_member);
        unit.get_mut(member).set(gimli::DW_AT_name, Attr::String(name.to_vec()));
        unit.get_mut(member).set(gimli::DW_AT_type, Attr::UnitRef(byte));
        unit.get_mut(member)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    }
    let array = unit.add(root, gimli::DW_TAG_array_type);
    unit.get_mut(array).set(gimli::DW_AT_type, Attr::UnitRef(byte));
    let range = unit.add(array, gimli::DW_TAG_subrange_type);
    unit.get_mut(range).set(gimli::DW_AT_type, Attr::UnitRef(index));
    unit.get_mut(range).set(gimli::DW_AT_count, Attr::Udata(ITEMS));

    for (name, ty, at) in [(&b"point"[..], point, DATA), (&b"items"[..], array, DATA + 0x10)] {
        let variable = unit.add(function, gimli::DW_TAG_variable);
        unit.get_mut(variable).set(gimli::DW_AT_name, Attr::String(name.to_vec()));
        unit.get_mut(variable).set(gimli::DW_AT_type, Attr::UnitRef(ty));
        let mut location = Expression::new();
        location.op_addr(DwarfAddress::Constant(at));
        unit.get_mut(variable).set(gimli::DW_AT_location, Attr::Exprloc(location));
    }
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf.write(&mut sections).expect("write DWARF");

    let mut file = MockObjectFile::new(IMAGE, IMAGE_SIZE);
    sections
        .for_each(|id, data| {
            if let Some(section) = DwarfSection::from_name(id.name())
                && !data.slice().is_empty()
            {
                file = std::mem::replace(&mut file, MockObjectFile::new(0, 0)).with_dwarf(section, data.slice());
            }
            Ok::<_, ()>(())
        })
        .expect("collect DWARF");
    let path = std::env::temp_dir().join(format!(
        "ferros-tui-values-{}-{:?}.mock",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&path, file.to_bytes()).expect("write mock image");
    let cleanup = crate::repl::tests::RemoveOnDrop::new(path.clone());

    let mut image = MockObjectImage::new(0..1, 0, 0)
        .with_mapping(IMAGE, IMAGE_SIZE)
        .header_bytes();
    image.resize(usize::try_from(IMAGE_SIZE).expect("size"), 0);
    let data = usize::try_from(DATA - IMAGE).expect("offset");
    image[data..data + 2].copy_from_slice(&[3, 4]);
    for (i, byte) in image[data + 0x10..][..usize::try_from(ITEMS).expect("count")]
        .iter_mut()
        .enumerate()
    {
        *byte = u8::try_from(i % 256).expect("a byte");
    }
    let mut registers = arm64_registers();
    registers.pc = Address::new(PC);
    registers.fp = Address::new(0x8000);
    registers.sp = Address::new(0x8000);
    let mock = MockBackend::new()
        .with_pid(ProcessId::new(42))
        .with_thread(VALUES_THREAD, registers)
        .with_region(Address::new(IMAGE), "r-x", image)
        .with_region(Address::new(0x8000), "rw-", vec![0u8; 64])
        .with_image(LoadedImage {
            path,
            load_address: Address::new(IMAGE),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        });
    let session = ferros_core::Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    (session, mock, cleanup)
}

/// The top-level nodes of [`values_session`]'s frame, read in a launched session: `point`
/// and `items`, with real handles. The session is dropped; the handles are only compared.
#[must_use]
pub fn value_nodes() -> Vec<ValueNode>
{
    let (session, _mock, _image) = values_session();
    let (debugger, _) = crate::repl::Debugger::start(
        session,
        crate::repl::Target::Launch(LaunchSpec::new("/bin/prog")),
        crate::repl::tests::TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    debugger
        .controller
        .frame_nodes(VALUES_THREAD, 0)
        .expect("read the frame's nodes")
}

/// `cmds` without the Source pane's [`Cmd::Disassemble`]: the test stops name a file that
/// is not on disk, so a drawn Source pane asks for the frame's disassembly.
pub fn without_disassembly(cmds: Vec<Cmd>) -> Vec<Cmd>
{
    cmds.into_iter()
        .filter(|cmd| !matches!(cmd, Cmd::Disassemble { .. }))
        .collect()
}
