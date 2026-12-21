//! T1 and T2 tests of the commands the TUI adds: parsing, and what each does to the
//! [`AppState`] when typed on the `:` line.

use crossterm::event::KeyCode;
use ferros_controller::ValueNode;

use super::*;
use crate::tui::layout::SizeClass;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::pane::PaneId;
use crate::tui::state::{AppState, Message};
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, find, key, leaf, render, snapshot_sizes, text, value_nodes};
use crate::tui::theme::Role;
use crate::tui::tree::PAGE;

// ---- parsing ----

#[test]
fn each_command_parses_its_arguments_and_rejects_others()
{
    assert_eq!(parse("mouse", "off"), Some(Ok(TuiLine::Mouse(Some(false)))));
    assert_eq!(parse("mouse", " on "), Some(Ok(TuiLine::Mouse(Some(true)))));
    assert_eq!(parse("mouse", ""), Some(Ok(TuiLine::Mouse(None))));
    assert_eq!(parse("mouse", "maybe"), Some(Err("usage: mouse on|off".to_owned())));
    assert_eq!(
        parse("layout", "narrow"),
        Some(Ok(TuiLine::Layout(Some(LayoutChoice::Fixed(SizeClass::Narrow)))))
    );
    assert_eq!(parse("layout", "auto"), Some(Ok(TuiLine::Layout(Some(LayoutChoice::Auto)))));
    assert!(matches!(parse("layout", "tiny"), Some(Err(error)) if error.contains("narrow")));
    assert_eq!(
        parse("expand", "inventory.owner"),
        Some(Ok(TuiLine::Expand("inventory.owner".to_owned())))
    );
    assert_eq!(parse("expand", ""), Some(Err("usage: expand <path>".to_owned())));
    assert_eq!(parse("output", "colors off"), Some(Ok(TuiLine::OutputColors(Some(false)))));
    assert_eq!(parse("output", " colors  on "), Some(Ok(TuiLine::OutputColors(Some(true)))));
    assert_eq!(parse("output", "colors"), Some(Ok(TuiLine::OutputColors(None))));
    for bad in ["", "colors maybe", "on"] {
        assert_eq!(
            parse("output", bad),
            Some(Err("usage: output colors on|off".to_owned())),
            "{bad}"
        );
    }
}

#[test]
fn display_owns_the_watch_expressions_and_watch_reaches_the_repls_watchpoints()
{
    assert_eq!(parse("display", ""), Some(Ok(TuiLine::Display(None))));
    assert_eq!(
        parse("display", " order.items[0] "),
        Some(Ok(TuiLine::Display(Some("order.items[0]".to_owned()))))
    );
    assert_eq!(parse("undisplay", "2"), Some(Ok(TuiLine::Undisplay(2))));
    for bad in ["", "0", "x"] {
        assert_eq!(
            parse("undisplay", bad),
            Some(Err("usage: undisplay <n> (display lists the numbers)".to_owned())),
            "{bad}"
        );
    }
    // Hardware watchpoints are the REPL's, as `:watchpoints` always was.
    for (name, args) in [
        ("watch", "counter"),
        ("watch", "counter read"),
        ("watch", ""),
        ("unwatch", "1"),
        ("watchpoints", ""),
    ] {
        assert_eq!(parse(name, args), None, "{name} {args}");
    }
    assert_eq!(parse("help", "watch"), None, "`:help watch` is the REPL's page");
    let display = super::find("display").expect("display");
    assert!(
        display.help.contains("watch <path> sets a hardware watchpoint"),
        "{}",
        display.help
    );
    let list = command_list();
    for name in ["watch ", "unwatch ", "display ", "undisplay "] {
        assert!(list.lines().any(|line| line.starts_with(name)), "{name}\n{list}");
    }
    assert!(
        list.lines()
            .any(|line| line.starts_with("watch ") && line.contains("watch <path> [read")),
        "`watch` keeps the REPL's summary\n{list}"
    );
    assert_eq!(crate::tui::cmdline::command_names("undis"), ["undisplay"]);
    assert_eq!(crate::tui::cmdline::command_names("unw"), ["unwatch"]);
}

#[test]
fn help_without_an_argument_or_of_a_tui_command_is_the_tuis_and_the_rest_the_repls()
{
    assert_eq!(parse("help", ""), Some(Ok(TuiLine::HelpOverlay)));
    assert_eq!(parse("?", ""), Some(Ok(TuiLine::HelpOverlay)));
    assert_eq!(parse("h", "mouse"), Some(Ok(TuiLine::Help(&COMMANDS[0]))));
    assert_eq!(parse("help", "break"), None);
    assert_eq!(parse("print", "x"), None);
    assert_eq!(parse("break", ""), None);
}

#[test]
fn no_tui_command_shadows_a_repl_command_and_each_is_listed()
{
    for command in COMMANDS {
        assert_eq!(
            crate::repl::commands::find(command.name).is_some(),
            SHADOWED.contains(&command.name),
            "{} is a REPL command not in SHADOWED, or SHADOWED names a command the REPL lacks",
            command.name
        );
    }
    // The REPL's `memory <address> <len>` still reaches it.
    assert_eq!(parse("memory", "0x1000 32"), None);
    assert_eq!(
        parse("memory", "0x1000"),
        Some(Ok(TuiLine::Memory(MemoryTarget::Address(0x1000))))
    );
    assert_eq!(
        parse("memory", "text"),
        Some(Ok(TuiLine::Memory(MemoryTarget::Path("text".to_owned()))))
    );
    // `x`, the REPL's alias, opens the pane too, as `:help` says.
    assert_eq!(parse("x", "0x1000 32"), None);
    assert_eq!(parse("x", "0x1000"), Some(Ok(TuiLine::Memory(MemoryTarget::Address(0x1000)))));
    assert_eq!(OVERLAY.len(), COMMANDS.len());
    for (help, command) in OVERLAY.iter().zip(COMMANDS) {
        assert!(help.keys.starts_with(&format!(":{} ", command.name)), "{help:?}");
    }
    assert_eq!(help_entries().len(), COMMANDS.len() - SHADOWED.len());
    let list = command_list();
    assert!(list.lines().any(|line| line.starts_with("break ")), "{list}");
    for command in COMMANDS {
        assert_eq!(
            list.lines()
                .filter(|line| line.starts_with(&format!("{} ", command.name)))
                .count(),
            1,
            "{list}"
        );
    }
    assert_eq!(crate::tui::cmdline::command_names("memo"), ["memory"]);
    assert_eq!(
        crate::tui::cmdline::command_names("exp"),
        ["expand_value", "expand"],
        "completion knows the TUI's commands"
    );
}

// ---- on the `:` line ----

/// Type `line` on the `:` line and press Enter; return the driver commands.
fn type_line(state: &mut AppState, line: &str) -> Vec<Cmd>
{
    state.update(key(KeyCode::Char(':')));
    for c in line.chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter))
}

fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Input(crossterm::event::Event::Resize(200, 50)));
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

/// The Console transcript's text at 200×50 after focusing it.
fn console(state: &mut AppState) -> String
{
    state.update(key(KeyCode::Char('7')));
    text(&render(state, 200, 50))
}

#[test]
fn mouse_off_and_on_run_in_the_tui_and_show_in_console()
{
    let mut state = stopped();
    assert_eq!(type_line(&mut state, "mouse off"), []);
    assert!(!state.mouse);
    assert_eq!(state.message, Some(Message::info("mouse: off")));
    assert_eq!(type_line(&mut state, "mouse"), []);
    assert_eq!(type_line(&mut state, "mouse on"), []);
    assert!(state.mouse);
    let shown = console(&mut state);
    assert!(shown.contains("(ferros) mouse off"), "{shown}");
    assert!(shown.contains("mouse: off"), "{shown}");
    assert!(shown.contains("(ferros) mouse on"), "{shown}");

    assert_eq!(type_line(&mut state, "mouse sideways"), []);
    assert_eq!(state.message, Some(Message::error("usage: mouse on|off")));
    assert!(state.mouse);
}

#[test]
fn output_colors_off_and_on_set_the_output_pane_and_show_in_console()
{
    let mut state = stopped();
    assert!(!state.model.plain_output, "on by default");
    assert_eq!(type_line(&mut state, "output colors off"), []);
    assert!(state.model.plain_output);
    assert_eq!(type_line(&mut state, "output colors"), []);
    assert_eq!(type_line(&mut state, "output colors on"), []);
    assert!(!state.model.plain_output);
    let shown = console(&mut state);
    assert!(shown.contains("(ferros) output colors off"), "{shown}");
    assert!(shown.contains("output colors: off"), "{shown}");
    assert!(shown.contains("output colors: on"), "{shown}");
}

/// T2: `:layout narrow` at 200×50 draws the narrow arrangement, `:layout auto` the wide one.
#[test]
fn layout_narrow_at_200x50_shows_the_narrow_arrangement()
{
    let mut state = stopped();
    assert_eq!(state.layout.class(), SizeClass::Wide);
    assert_eq!(type_line(&mut state, "layout narrow"), []);
    assert_eq!(state.layout.class(), SizeClass::Narrow);
    let narrow = text(&render(&state, 200, 50));
    insta::assert_snapshot!("layout_narrow@200x50", narrow);
    // One pane at a time: Source fills the body, the rest are tabs in its title.
    assert!(
        narrow.lines().nth(1).is_some_and(|line| line.contains("2 Variables")),
        "{narrow}"
    );

    type_line(&mut state, "layout");
    assert_eq!(type_line(&mut state, "layout auto"), []);
    assert_eq!(state.layout.class(), SizeClass::Wide);
    let shown = console(&mut state);
    assert!(shown.contains("layout: narrow"), "{shown}");
    assert!(shown.contains("layout: auto (wide)"), "{shown}");

    type_line(&mut state, "layout tiny");
    assert_eq!(state.layout.class(), SizeClass::Wide);
    assert_eq!(
        state.message.as_ref().map(|message| message.role),
        Some(Role::Error),
        "{:?}",
        state.message
    );
}

#[test]
fn help_mouse_shows_its_text_and_help_break_goes_to_the_repl()
{
    let mut state = stopped();
    assert_eq!(type_line(&mut state, "help mouse"), []);
    let shown = console(&mut state);
    assert!(shown.contains("(ferros) help mouse"), "{shown}");
    assert!(shown.contains("mouse [on|off]"), "{shown}");
    assert!(shown.contains("Turn mouse capture on or off."), "{shown}");
    assert!(state.help.is_none(), "help <name> prints, it opens no overlay");

    assert_eq!(
        type_line(&mut state, "help break"),
        [Cmd::RunCommand("help break".to_owned())]
    );
}

#[test]
fn help_alone_opens_the_overlay_with_the_commands_and_lists_them_in_console()
{
    let mut state = stopped();
    assert_eq!(type_line(&mut state, "help"), []);
    assert!(state.help.as_ref().is_some_and(|help| help.commands));
    let shown = text(&render(&state, 200, 50));
    assert!(shown.contains("Commands"), "{shown}");
    assert!(shown.contains(":expand <path>"), "{shown}");
    assert!(shown.contains(REPL_NOTE), "{shown}");
    snapshot_sizes!("help_commands", &mut state);

    // `?` opens the keys alone.
    state.update(key(KeyCode::Esc));
    state.update(key(KeyCode::Char('?')));
    assert!(state.help.as_ref().is_some_and(|help| !help.commands));
    assert!(!text(&render(&state, 200, 50)).contains(REPL_NOTE));
    state.update(key(KeyCode::Esc));

    let shown = console(&mut state);
    // The Console follows the list's tail: the TUI's commands come after the REPL's.
    assert!(shown.contains("globals       list the main"), "the REPL's commands: {shown}");
    assert!(shown.contains("layout        fix the layout"), "the TUI's commands: {shown}");
}

// ---- `:expand` ----

fn struct_node(name: &str, type_name: &str, summary: &str, count: u64) -> ValueNode
{
    // A real handle comes only from a session: borrow `point`'s and change the rest.
    let mut node = value_nodes().into_iter().find(|node| node.name == "point").expect("point");
    node.name = name.to_owned();
    node.type_name = Some(type_name.to_owned());
    node.summary = summary.to_owned();
    if let Some(children) = node.children.as_mut() {
        children.count = count;
    }
    node
}

fn stop_with(generation: u64, nodes: Vec<ValueNode>) -> Msg
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(generation, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.nodes = nodes;
    Msg::Engine(Update::Stopped(snapshot))
}

fn children(generation: u64, path: &str, nodes: Vec<ValueNode>) -> Msg
{
    Msg::Engine(Update::Children {
        stop_generation: generation,
        path: path.to_owned(),
        start: 0,
        nodes,
    })
}

fn page(path: &str) -> Cmd
{
    Cmd::Expand {
        path: path.to_owned(),
        start: 0,
        count: PAGE,
    }
}

/// Stopped over `inventory: Inventory { owner: Owner { name, id }, count }`.
fn at_inventory() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Input(crossterm::event::Event::Resize(80, 24)));
    state.update(stop_with(
        1,
        vec![
            leaf("total", "u32", "7"),
            struct_node("inventory", "shop::Inventory", "Inventory { .. }", 2),
        ],
    ));
    state.take_flow();
    state
}

fn inventory_fields() -> Vec<ValueNode>
{
    vec![
        struct_node("owner", "shop::Owner", "Owner { .. }", 2),
        leaf("count", "u32", "3"),
    ]
}

fn owner_fields() -> Vec<ValueNode>
{
    vec![leaf("name", "&str", "\"ada\""), leaf("id", "u64", "9")]
}

/// The selected row's text in Variables at 80×24: the row drawn in reverse video.
fn selected_row(state: &AppState) -> String
{
    let buffer = render(state, 80, 24);
    let title = find(&buffer, "2 Variables").expect("Variables is shown");
    let reversed = |x: u16, y: u16| buffer[(x, y)].modifier.contains(ratatui::style::Modifier::REVERSED);
    (title.y + 1..buffer.area.bottom())
        .find(|&y| reversed(title.x + 2, y))
        .map_or_else(String::new, |y| {
            (title.x..buffer.area.right())
                .take_while(|&x| reversed(x, y) || x < title.x + 2)
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        })
}

/// T1: `:expand inventory.owner` opens `inventory`, asks for its page, then opens `owner`
/// and selects it once the page arrives; Variables gets focus.
#[test]
fn expand_inventory_owner_expands_inventory_and_selects_owner()
{
    let mut state = at_inventory();
    assert_eq!(type_line(&mut state, "expand inventory.owner"), [page("inventory")]);
    assert_eq!(state.focus, PaneId::Variables);

    // `owner`'s page is asked for as soon as `inventory`'s shows it.
    assert_eq!(
        state.update(children(1, "inventory", inventory_fields())),
        [page("inventory.owner")]
    );
    assert_eq!(state.update(children(1, "inventory.owner", owner_fields())), []);
    let shown = text(&render(&state, 80, 24));
    assert!(shown.contains("▾ inventory"), "{shown}");
    assert!(shown.contains("▾ owner"), "{shown}");
    assert!(shown.contains("name"), "{shown}");
    let row = selected_row(&state);
    assert!(row.contains("owner"), "owner is selected, not {row:?}\n{shown}");
}

#[test]
fn expand_of_an_open_path_selects_at_once_and_a_missing_one_is_an_error()
{
    let mut state = at_inventory();
    type_line(&mut state, "expand inventory.owner");
    state.update(children(1, "inventory", inventory_fields()));
    state.update(children(1, "inventory.owner", owner_fields()));

    // Everything on the way is loaded: no read, the selection moves now.
    assert_eq!(type_line(&mut state, "expand inventory.count"), []);
    assert!(selected_row(&state).contains("count"), "{}", selected_row(&state));
    assert_eq!(type_line(&mut state, "expand total"), []);
    assert!(selected_row(&state).contains("total"), "{}", selected_row(&state));

    assert_eq!(type_line(&mut state, "expand inventory.missing"), []);
    assert_eq!(
        state.message,
        Some(Message::error("no 'inventory.missing' under 'inventory'"))
    );
    assert_eq!(type_line(&mut state, "expand nothing"), []);
    assert_eq!(state.message, Some(Message::error("no variable 'nothing' in this frame")));
    assert_eq!(type_line(&mut state, "expand total.x"), []);
    assert_eq!(
        state.message,
        Some(Message::error("'total' has nothing under it: no 'total.x'"))
    );
}

/// `:expand order.owner` with `order: &Order` walks through the pointee, as `print` does:
/// `order`, then `(*order)`, then `(*order).owner` is selected.
#[test]
fn expand_walks_through_a_reference_like_print()
{
    let mut order = struct_node("order", "&shop::Order", "0x1000", 1);
    if let Some(children) = order.children.as_mut() {
        children.kind = ferros_controller::ChildKind::Pointee;
    }
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Input(crossterm::event::Event::Resize(80, 24)));
    state.update(stop_with(1, vec![order]));
    state.take_flow();

    assert_eq!(type_line(&mut state, "expand order.owner"), [page("order")]);
    assert_eq!(
        state.update(children(1, "order", vec![struct_node("*", "shop::Order", "Order { .. }", 2)])),
        [page("(*order)")]
    );
    assert_eq!(
        state.update(children(1, "(*order)", inventory_fields())),
        [page("(*order).owner")]
    );
    assert_eq!(state.message, None);
    let row = selected_row(&state);
    assert!(row.contains("owner"), "owner is selected, not {row:?}");
}

#[test]
fn expand_while_running_is_an_error_and_a_resume_drops_a_waiting_walk()
{
    let mut state = at_inventory();
    state.update(Msg::Engine(Update::Running { thread: None }));
    assert_eq!(type_line(&mut state, "expand inventory"), []);
    assert_eq!(
        state.message,
        Some(Message::error("the program is not stopped: values are read at a stop"))
    );

    let mut state = at_inventory();
    assert_eq!(type_line(&mut state, "expand inventory.owner"), [page("inventory")]);
    state.update(Msg::Engine(Update::Running { thread: None }));
    // The next stop re-reads what is open, but the walk is over: `owner` stays closed.
    assert_eq!(
        state.update(stop_with(
            2,
            vec![struct_node("inventory", "shop::Inventory", "Inventory { .. }", 2)]
        )),
        [page("inventory")]
    );
    assert_eq!(state.update(children(2, "inventory", inventory_fields())), []);
    assert!(text(&render(&state, 80, 24)).contains("▸ owner"));
}
