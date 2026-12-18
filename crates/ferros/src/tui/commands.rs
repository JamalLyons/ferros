//! The commands the TUI adds to the REPL's (`docs/design/tui.md`, "Command line and
//! Console"): `:mouse on|off`, `:output colors on|off`, `:layout wide|medium|compact|narrow|auto`, `:expand <path>`,
//! `:display <path>`, `:undisplay <n>`, `:memory <address or path>`, `:config path|reload`, and `:help` with no argument, which opens the help overlay with the command list.
//!
//! A `:` line is looked up here first ([`parse`]); only a line this table does not own goes
//! to the driver and the REPL's registry. `:help <name>` of a command here shows its
//! [`TuiCommand::help`] in the Console; `:help` of a REPL command still goes to the REPL.
//! The REPL's `help` list in the Console gets these commands too ([`help_entries`]), and
//! `:` completes their names ([`super::cmdline::command_names`]).

use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{Help as HelpData, HelpEntry};

use super::layout::LayoutChoice;
use super::pane::Help;
use crate::repl;
use crate::repl::output::Text;

/// One command the TUI adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiCommand
{
    /// The name typed after `:`.
    pub name: &'static str,
    /// One line, for the command list.
    pub summary: &'static str,
    /// The page `:help <name>` shows.
    pub help: &'static str,
}

/// Every command the TUI adds, in the order `:help` lists them.
pub const COMMANDS: &[TuiCommand] = &[
    TuiCommand {
        name: "mouse",
        summary: "turn mouse capture on or off",
        help: "mouse [on|off]\n\nTurn mouse capture on or off. While it is on, a click focuses a pane and selects a row, \
               and the wheel scrolls the pane under the pointer; Shift-drag selects text in most terminals. With it off \
               the terminal selects text as usual. Without an argument, say whether it is on. --no-mouse starts with it \
               off.",
    },
    TuiCommand {
        name: "output",
        summary: "show or hide program output's colors in the Output pane",
        help: "output colors [on|off]\n\nShow program output's ANSI colors and styles (bold, dim, italic, underline) in \
               the Output pane, or show it plain. Only color and style sequences are used; every other escape (cursor \
               movement, clearing, titles, links) is dropped. Colors outside the 16 named ones are dropped too. On by \
               default; output_colors = false in the config file starts with it off. Without on or off, say which it is.",
    },
    TuiCommand {
        name: "layout",
        summary: "fix the layout class, or follow the terminal size (auto)",
        help: "layout [auto|wide|medium|compact|narrow]\n\nArrange the panes as that size class whatever the terminal \
               size, while the terminal is at least 60x16; auto (the default) picks the class from the size again. Without \
               an argument, say which is in use.",
    },
    TuiCommand {
        name: "expand",
        summary: "open a value in Variables by path and select it",
        help: "expand <path>\n\nOpen every value on the way to <path> in the Variables pane, open the value itself, select \
               it and focus Variables. A path is what print takes: inventory.owner, numbers[3], (*boxed).0. The program \
               must be stopped.",
    },
    TuiCommand {
        name: "display",
        summary: "show a value at every stop, in the Watch section of Variables",
        help: "display [<path>]\n\nAdd <path> to the Watch section at the top of the Variables pane. Every watch \
               expression is evaluated in the selected frame at each stop and kept across stops and relaunches; it opens \
               like a local. A path is what print takes: counter, order.items[0], (*boxed).0. One that cannot be evaluated \
               shows why. w on a Variables row adds it. Without an argument, list them with their numbers. This does not \
               stop the program: watch <path> sets a hardware watchpoint, as in the REPL.",
    },
    TuiCommand {
        name: "undisplay",
        summary: "remove a watch expression by its number",
        help: "undisplay <n>\n\nRemove the nth watch expression, as display with no argument numbers them (the first is \
               1). unwatch <id> deletes a hardware watchpoint, as in the REPL.",
    },
    TuiCommand {
        name: "memory",
        summary: "show memory at an address, or where a value points, in the Memory pane",
        help: "memory <address or path>\n\nShow memory in the Memory pane (9) and focus it: at <address> (decimal or 0x \
               hex), or at what the value at <path> points to (a pointer's, a reference's or a Box's target, a slice's or \
               a Vec's elements, a String's or a &str's bytes). m on a Variables row does the same. In the pane, j/k \
               scroll, g goes to another address and Home goes back. Rows that cannot be read show ??. memory <address> \
               <len> prints a hexdump in the Console, as in the REPL.",
    },
    TuiCommand {
        name: "config",
        summary: "show where the config file is, or read it again",
        help: "config [path|reload]\n\npath (the default) shows where the config file is: \
               $XDG_CONFIG_HOME/ferros/config.toml, or ~/.config/ferros/config.toml. reload reads it again and uses its \
               [tui] tables: keys, theme colors, layout, mouse and output colors; what they leave out goes back to the \
               default. color and ascii are read at start only, and the other tables apply to the next session. A [tui] \
               table with an error changes nothing, and the error says what is wrong.",
    },
];

/// The help overlay's line for each command, in [`COMMANDS`] order: shorter than the
/// summaries, so the section fits beside the keys.
pub const OVERLAY: &[Help] = &[
    Help {
        keys: ":mouse on|off",
        action: "mouse capture",
    },
    Help {
        keys: ":output colors on|off",
        action: "program output colors",
    },
    Help {
        keys: ":layout wide|medium|compact|narrow|auto",
        action: "arrange the panes",
    },
    Help {
        keys: ":expand <path>",
        action: "open a value in Variables",
    },
    Help {
        keys: ":display <path>",
        action: "show a value at every stop",
    },
    Help {
        keys: ":undisplay <n>",
        action: "remove a watch expression",
    },
    Help {
        keys: ":memory <address>",
        action: "show memory in pane 9",
    },
    Help {
        keys: ":config path|reload",
        action: "the config file",
    },
];

/// The overlay's note under the command list.
pub const REPL_NOTE: &str = "Every REPL command works after ':' (:help <command>)";

/// A `:` line the TUI runs itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiLine
{
    /// `:mouse on|off`; `None` asks which it is.
    Mouse(Option<bool>),
    /// `:output colors on|off`; `None` asks which it is.
    OutputColors(Option<bool>),
    /// `:layout <class>`; `None` asks which is in use.
    Layout(Option<LayoutChoice>),
    /// `:expand <path>`.
    Expand(String),
    /// `:display <path>`; `None` lists the watch expressions.
    Display(Option<String>),
    /// `:undisplay <n>`, 1-based.
    Undisplay(usize),
    /// `:memory <address or path>`.
    Memory(MemoryTarget),
    /// `:config` or `:config path`: where the config file is.
    ConfigPath,
    /// `:config reload`: read the config file again.
    ConfigReload,
    /// `:help` with no argument: the overlay with the command list.
    HelpOverlay,
    /// `:help <name>` of a command in [`COMMANDS`].
    Help(&'static TuiCommand),
}

/// Where `:memory` shows memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryTarget
{
    /// An address typed in.
    Address(u64),
    /// What the value at this path points to.
    Path(String),
}

/// The command named `name`, if the TUI owns it. `x`, the REPL's alias of `memory`, names
/// the TUI's `memory` too.
#[must_use]
pub fn find(name: &str) -> Option<&'static TuiCommand>
{
    let name = if name == "x" { "memory" } else { name };
    COMMANDS.iter().find(|command| command.name == name)
}

/// The TUI's reading of `name` with `args`: `None` when the line belongs to the REPL,
/// otherwise what to do or the usage error.
///
/// # Errors
///
/// The message for a command of [`COMMANDS`] given an argument it does not take.
pub fn parse(name: &str, args: &str) -> Option<Result<TuiLine, String>>
{
    let args = args.trim();
    if matches!(name, "help" | "h" | "?") {
        return if args.is_empty() {
            Some(Ok(TuiLine::HelpOverlay))
        } else {
            find(args).map(|command| Ok(TuiLine::Help(command)))
        };
    }
    let command = find(name)?;
    if command.name == "memory" && is_hexdump(args) {
        // `memory <address> <len>`: the REPL's hexdump, in the Console.
        return None;
    }
    Some(match (command.name, args) {
        ("mouse", "") => Ok(TuiLine::Mouse(None)),
        ("mouse", "on") => Ok(TuiLine::Mouse(Some(true))),
        ("mouse", "off") => Ok(TuiLine::Mouse(Some(false))),
        ("mouse", _) => Err("usage: mouse on|off".to_owned()),
        ("output", args) => match args.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["colors"] => Ok(TuiLine::OutputColors(None)),
            ["colors", "on"] => Ok(TuiLine::OutputColors(Some(true))),
            ["colors", "off"] => Ok(TuiLine::OutputColors(Some(false))),
            _ => Err("usage: output colors on|off".to_owned()),
        },
        ("layout", "") => Ok(TuiLine::Layout(None)),
        ("layout", word) => LayoutChoice::parse(word)
            .map(|choice| TuiLine::Layout(Some(choice)))
            .ok_or_else(|| format!("unknown layout '{word}': use {}", LayoutChoice::WORDS)),
        ("expand", "") => Err("usage: expand <path>".to_owned()),
        ("expand", path) => Ok(TuiLine::Expand(path.to_owned())),
        ("display", "") => Ok(TuiLine::Display(None)),
        ("display", path) => Ok(TuiLine::Display(Some(path.to_owned()))),
        ("undisplay", n) => n
            .parse()
            .ok()
            .filter(|&n| n > 0)
            .map(TuiLine::Undisplay)
            .ok_or_else(|| "usage: undisplay <n> (display lists the numbers)".to_owned()),
        ("memory", "") => Err("usage: memory <address or path>".to_owned()),
        ("memory", target) => Ok(TuiLine::Memory(match repl::commands::parse_address(target) {
            Ok(address) => MemoryTarget::Address(address.raw()),
            Err(_) => MemoryTarget::Path(target.to_owned()),
        })),
        ("config", "" | "path") => Ok(TuiLine::ConfigPath),
        ("config", "reload") => Ok(TuiLine::ConfigReload),
        ("config", _) => Err("usage: config path|reload".to_owned()),
        _ => unreachable!("every command in COMMANDS is parsed"),
    })
}

/// Whether `args` are the REPL `memory`'s `<address> <len>`: two numbers.
fn is_hexdump(args: &str) -> bool
{
    let words: Vec<&str> = args.split_whitespace().collect();
    matches!(words.as_slice(), [address, len]
        if repl::commands::parse_address(address).is_ok() && repl::commands::parse_number(len).is_ok())
}

/// The commands of [`COMMANDS`] that take a REPL command's name: `memory` opens the Memory
/// pane, and only `memory <address> <len>` still reaches the REPL's hexdump. The REPL's
/// `watch`, `unwatch` and `watchpoints` (hardware watchpoints) are not shadowed: the Watch
/// section's expressions are `display` and `undisplay`.
pub const SHADOWED: &[&str] = &["memory"];

/// [`COMMANDS`] the REPL does not have, as entries of the REPL's `help` list.
#[must_use]
pub fn help_entries() -> Vec<HelpEntry>
{
    COMMANDS
        .iter()
        .filter(|command| !SHADOWED.contains(&command.name))
        .map(|command| HelpEntry {
            name: command.name.to_owned(),
            aliases: Vec::new(),
            summary: command.summary.to_owned(),
            help: None,
        })
        .collect()
}

/// The Console text of `:help` with no argument: the REPL's command list with these
/// commands after it, as the REPL prints it. A [`SHADOWED`] command keeps the REPL's place and
/// aliases with the TUI's summary.
#[must_use]
pub fn command_list() -> String
{
    let mut commands: Vec<HelpEntry> = repl::commands::COMMANDS
        .iter()
        .map(|command| {
            let names = command.names();
            HelpEntry {
                name: names[0].to_owned(),
                aliases: names[1..].iter().map(|&alias| alias.to_owned()).collect(),
                summary: find(names[0]).map_or_else(|| command.summary(), |tui| tui.summary).to_owned(),
                help: None,
            }
        })
        .collect();
    commands.extend(help_entries());
    Text { background_io: &[] }.render("help", "", &ResponseData::Help(HelpData { commands }))
}

/// The page `:help <name>` shows, every line ending with a newline as the REPL prints it.
#[must_use]
pub fn help_text(command: &TuiCommand) -> String
{
    let mut text = command.help.to_owned();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests;
