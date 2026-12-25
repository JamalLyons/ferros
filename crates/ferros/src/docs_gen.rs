//! Generates and verifies the code-derived reference tables in `docs/guide/`.
//!
//! Run `just gen-docs` (which sets `FERROS_BLESS_DOCS=1`) to update the generated
//! sections in place. Without that environment variable, the unit test fails when
//! any crate in `Cargo.toml`, `clap` CLI definition in `main.rs`, or REPL command
//! in `repl::commands::COMMANDS` drifts from `docs/guide/architecture.md` or
//! `docs/guide/cli.md`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Arg, Command, CommandFactory as _};

use crate::Cli;
use crate::repl::commands::COMMANDS;

const REPO_TREE_URL: &str = "https://github.com/JamalLyons/ferros/tree/trunk";

fn repo_root() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repository root")
}

/// Replace the content between `<!-- BEGIN GENERATED: <name> -->` and
/// `<!-- END GENERATED: <name> -->` in `document`.
fn replace_generated_block(document: &str, name: &str, generated: &str) -> String
{
    let begin = format!("<!-- BEGIN GENERATED: {name} -->");
    let end = format!("<!-- END GENERATED: {name} -->");
    let start = document.find(&begin).unwrap_or_else(|| panic!("missing marker `{begin}`"));
    let body_start = start + begin.len();
    let end_offset = document[body_start..]
        .find(&end)
        .unwrap_or_else(|| panic!("missing marker `{end}`"));
    let body_end = body_start + end_offset;

    let mut out = String::with_capacity(document.len() + generated.len());
    out.push_str(&document[..body_start]);
    out.push('\n');
    out.push_str(generated.trim_end());
    out.push('\n');
    out.push_str(&document[body_end..]);
    out
}

/// Collapse whitespace (including doc-comment newlines), escape Markdown pipe
/// characters, and escape `<`/`>` outside backtick code spans so placeholders
/// like `<id>` are not swallowed as raw HTML tags.
fn md_cell(text: &str) -> String
{
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    let mut in_code = false;
    for ch in collapsed.chars() {
        match ch {
            '`' => {
                in_code = !in_code;
                out.push(ch);
            }
            '|' => out.push_str("\\|"),
            '<' if !in_code => out.push_str("&lt;"),
            '>' if !in_code => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Extract a string-array value like `members = [ "a", "b" ]` from a `Cargo.toml` section.
fn parse_toml_string_array(text: &str, key: &str) -> Vec<String>
{
    let mut in_array = false;
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if in_array {
            extract_quoted(line, &mut out);
            if line.contains(']') {
                break;
            }
        } else if let Some(rest) = line.strip_prefix(key)
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
            && let Some(after_bracket) = after_eq.trim_start().strip_prefix('[')
        {
            in_array = true;
            extract_quoted(after_bracket, &mut out);
            if after_bracket.contains(']') {
                break;
            }
        }
    }
    out
}

fn extract_quoted(line: &str, out: &mut Vec<String>)
{
    let mut rest = line;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('"') else {
            break;
        };
        out.push(rest[..end].to_owned());
        rest = &rest[end + 1..];
    }
}

fn parse_package_description(cargo_toml: &str) -> String
{
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = trimmed.strip_prefix("description")
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            let mut values = Vec::new();
            extract_quoted(after_eq, &mut values);
            if let Some(desc) = values.into_iter().next() {
                return desc;
            }
        }
    }
    panic!("missing [package].description in Cargo.toml");
}

fn render_workspace_crates(root: &Path) -> String
{
    let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    let members = parse_toml_string_array(&manifest, "members");
    let excluded: Vec<String> = parse_toml_string_array(&manifest, "exclude")
        .into_iter()
        .filter(|path| path.starts_with("crates/"))
        .collect();

    let mut out = String::from("| Crate | Workspace | Description |\n| --- | --- | --- |\n");
    for (status, paths) in [("member", &members), ("excluded", &excluded)] {
        for rel in paths {
            let name = rel.strip_prefix("crates/").unwrap_or(rel);
            let crate_toml = fs::read_to_string(root.join(rel).join("Cargo.toml"))
                .unwrap_or_else(|err| panic!("read {rel}/Cargo.toml: {err}"));
            let description = md_cell(&parse_package_description(&crate_toml));
            let _ = write!(out, "| [`{name}`]({REPO_TREE_URL}/{rel}) | ");
            let _ = writeln!(out, "{status} | {description} |");
        }
    }
    out
}

struct LeafCommand
{
    path: String,
    usage: String,
    about: String,
    flags: Vec<(String, String)>,
}

fn format_flag_spec(arg: &Arg) -> String
{
    let mut parts = Vec::new();
    let value_suffix = if arg.get_action().takes_values() {
        let name = arg
            .get_value_names()
            .and_then(|names| names.first())
            .map_or_else(|| arg.get_id().as_str().to_uppercase(), |name| name.as_str().to_owned());
        format!(" <{name}>")
    } else {
        String::new()
    };
    if let Some(long) = arg.get_long() {
        parts.push(format!("`--{long}{value_suffix}`"));
    }
    if let Some(short) = arg.get_short() {
        parts.push(format!("`-{short}{value_suffix}`"));
    }
    parts.join(", ")
}

fn format_command_usage(prefix: &str, cmd: &Command) -> String
{
    let mut out = prefix.to_owned();
    let has_flags = cmd
        .get_arguments()
        .any(|arg| !arg.is_positional() && !arg.is_global_set() && !arg.is_hide_set() && arg.get_id() != "help");
    if has_flags {
        out.push_str(" [options]");
    }
    for arg in cmd.get_positionals() {
        if arg.is_hide_set() {
            continue;
        }
        let name = arg
            .get_value_names()
            .and_then(|names| names.first())
            .map_or_else(|| arg.get_id().as_str().to_owned(), |name| name.as_str().to_owned());
        if arg.is_trailing_var_arg_set() {
            // `launch_options::ProgramLine`: one clap argument for the program and its arguments.
            let _ = write!(out, " <{name}> [<ARGS>...]");
        } else if arg.is_last_set() {
            let _ = write!(out, " [-- <{name}>...]");
        } else if arg.is_required_set() {
            let _ = write!(out, " <{name}>");
        } else {
            let _ = write!(out, " [<{name}>]");
        }
    }
    out
}

fn collect_leaf_commands(prefix: &str, cmd: &Command, out: &mut Vec<LeafCommand>)
{
    let subcommands: Vec<&Command> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .collect();
    if !subcommands.is_empty() {
        for sub in subcommands {
            let next_prefix = format!("{prefix} {}", sub.get_name());
            collect_leaf_commands(&next_prefix, sub, out);
        }
        return;
    }

    let flags = cmd
        .get_arguments()
        .filter(|arg| !arg.is_positional() && !arg.is_global_set() && !arg.is_hide_set() && arg.get_id() != "help")
        .map(|arg| {
            let spec = format_flag_spec(arg);
            let help = arg.get_help().map_or_else(String::new, ToString::to_string);
            (spec, md_cell(&help))
        })
        .collect();

    let about = cmd.get_about().map_or_else(String::new, ToString::to_string);
    out.push(LeafCommand {
        path: prefix.strip_prefix("ferros ").unwrap_or(prefix).to_owned(),
        usage: format_command_usage(prefix, cmd),
        about: md_cell(&about),
        flags,
    });
}

fn render_cli_subcommands(cli: &Command) -> String
{
    let mut leaves = Vec::new();
    collect_leaf_commands("ferros", cli, &mut leaves);

    let mut out = String::from("| Subcommand | What it does |\n| --- | --- |\n");
    for leaf in &leaves {
        let _ = writeln!(out, "| `{}` | {} |", leaf.usage, leaf.about);
    }
    out
}

fn render_cli_global_options(cli: &Command) -> String
{
    let mut out = String::from("| Flag | Meaning |\n| --- | --- |\n");
    for arg in cli.get_arguments() {
        if arg.is_positional() || !arg.is_global_set() || arg.is_hide_set() {
            continue;
        }
        let spec = format_flag_spec(arg);
        let help = md_cell(&arg.get_help().map_or_else(String::new, ToString::to_string));
        let _ = writeln!(out, "| {spec} | {help} |");
    }
    out
}

fn render_cli_subcommand_options(cli: &Command) -> String
{
    let mut leaves = Vec::new();
    collect_leaf_commands("ferros", cli, &mut leaves);

    // Preserve first-seen order while grouping subcommands that share a flag.
    let mut order: Vec<String> = Vec::new();
    let mut by_flag: BTreeMap<String, (Vec<String>, String)> = BTreeMap::new();
    for leaf in &leaves {
        for (spec, help) in &leaf.flags {
            let entry = by_flag.entry(spec.clone()).or_insert_with(|| {
                order.push(spec.clone());
                (Vec::new(), help.clone())
            });
            if !entry.0.contains(&leaf.path) {
                entry.0.push(leaf.path.clone());
            }
        }
    }

    let mut out = String::from("| Flag | Subcommands | Meaning |\n| --- | --- | --- |\n");
    for spec in order {
        let (subcommands, help) = &by_flag[&spec];
        let subs = subcommands
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "| {spec} | {subs} | {help} |");
    }
    out
}

fn render_repl_commands() -> String
{
    let mut out = String::from("| Command | Aliases | What it does |\n| --- | --- | --- |\n");
    for command in COMMANDS {
        let names = command.names();
        let primary = names[0];
        let aliases = names[1..]
            .iter()
            .map(|alias| format!("`{alias}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let summary = md_cell(command.summary());
        let _ = writeln!(out, "| `{primary}` | {aliases} | {summary} |");
    }
    out
}

fn check_or_bless(path: &Path, expected: &str, bless: bool)
{
    let current = fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    if current == expected {
        return;
    }
    if bless {
        fs::write(path, expected).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
    } else {
        panic!(
            "{} is out of date with the codebase.\nRun `just gen-docs` to regenerate its generated sections.",
            path.display()
        );
    }
}

#[test]
fn generated_docs_are_up_to_date()
{
    let root = repo_root();
    let bless = std::env::var_os("FERROS_BLESS_DOCS").is_some();

    let arch_path = root.join("docs/guide/architecture.md");
    let arch_src = fs::read_to_string(&arch_path).expect("read docs/guide/architecture.md");
    let arch_expected = replace_generated_block(&arch_src, "workspace-crates", &render_workspace_crates(&root));
    check_or_bless(&arch_path, &arch_expected, bless);

    let cli = Cli::command();
    let cli_path = root.join("docs/guide/cli.md");
    let cli_src = fs::read_to_string(&cli_path).expect("read docs/guide/cli.md");
    let cli_expected = replace_generated_block(&cli_src, "cli-subcommands", &render_cli_subcommands(&cli));
    let cli_expected = replace_generated_block(&cli_expected, "cli-global-options", &render_cli_global_options(&cli));
    let cli_expected =
        replace_generated_block(&cli_expected, "cli-subcommand-options", &render_cli_subcommand_options(&cli));
    let cli_expected = replace_generated_block(&cli_expected, "repl-commands", &render_repl_commands());
    check_or_bless(&cli_path, &cli_expected, bless);
}
