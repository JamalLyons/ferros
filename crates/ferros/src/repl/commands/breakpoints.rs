//! Breakpoints: `break`, `condition`, `delete`, `enable`, `disable`, `breakpoints`.

use ferros_controller::BreakpointSpec;
use ferros_core::values::{LogMessage, ValueCondition};
use ferros_core::{BreakpointLocation, HitCondition, LogCollect, LogicalBreakpointId};
use ferros_protocol::params::{BreakParams, BreakpointIdParams};
use ferros_protocol::payloads::{BreakpointDeleted, BreakpointToggled, BreakpointsList};
use ferros_protocol::{Breakpoint, ResponseData};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, no_args, parse_address, parse_number};
use crate::repl::Ctx;

/// Parse the argument of `break`: `*<address>` (or a bare number), `<file>:<line>`,
/// `<file>:<line>:<column>` (the column is ignored: breakpoints are per line), or a
/// function path.
///
/// A `file:line` form is recognised before a bare number, so a relative path that starts
/// with a digit (`2024/x.rs:3`) is a file, not an address.
pub fn parse_location(text: &str) -> Result<BreakpointLocation, CommandError>
{
    let text = text.trim();
    if text.is_empty() {
        return Err(CommandError::invalid("usage: break <file:line | function | *address>"));
    }
    if text.starts_with('*') {
        return parse_address(text).map(BreakpointLocation::Address);
    }
    if let Some((file, line)) = split_line(text) {
        // `file:line:column`: drop the column.
        let (file, line) = split_line(file).unwrap_or((file, line));
        let line = line
            .parse::<u32>()
            .map_err(|_| CommandError::invalid(format!("invalid line '{line}'")))?;
        return Ok(BreakpointLocation::Line {
            file: file.to_owned(),
            line,
        });
    }
    if text.starts_with(|c: char| c.is_ascii_digit()) {
        return parse_address(text).map(BreakpointLocation::Address);
    }
    Ok(BreakpointLocation::Function(text.to_owned()))
}

/// `text` split at its last lone `:` followed only by digits, as `(before, digits)`.
/// `a::b` splits into `a:` and `b`, which is a path, not a line.
fn split_line(text: &str) -> Option<(&str, &str)>
{
    let (file, line) = text.rsplit_once(':')?;
    (!file.is_empty() && !file.ends_with(':') && !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some((file, line))
}

/// The clauses after a `break` location: `hits <op> <n>`, `if <condition>`,
/// `log <message>`, and `collect [where <cond>]`, each at most once and in any order.
#[derive(Debug, Default)]
struct Clauses<'a>
{
    hits: Option<&'a str>,
    condition: Option<&'a str>,
    log: Option<&'a str>,
    collect: Option<&'a str>,
}

static CLAUSE_WORDS: [&str; 4] = ["hits", "if", "log", "collect"];

/// The first whitespace-separated word of `text` and the trimmed rest (empty when there is
/// none).
fn first_word(text: &str) -> (&str, &str)
{
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(word, rest)| (word, rest.trim()))
}

/// Split `text` at its clause keywords: a whole word `hits`, `if` or `log` outside quotes,
/// preceded by whitespace. Returns the text before the first keyword and the clauses.
fn split_clauses(text: &str) -> Result<(&str, Clauses<'_>), CommandError>
{
    let bytes = text.as_bytes();
    let mut marks: Vec<(usize, &str)> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == open {
                quote = None;
            }
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
            continue;
        }
        if index == 0 || !bytes[index - 1].is_ascii_whitespace() {
            continue;
        }
        for word in CLAUSE_WORDS {
            let end = index + word.len();
            if bytes[index..].starts_with(word.as_bytes()) && (end == bytes.len() || bytes[end].is_ascii_whitespace()) {
                marks.push((index, word));
            }
        }
    }
    // Every mark follows an ASCII whitespace byte and starts an ASCII word, so each index
    // and each index past its word is a char boundary; `get` keeps that from panicking.
    let head = marks.first().map_or(text, |&(index, _)| text.get(..index).unwrap_or(text)).trim();
    let mut clauses = Clauses::default();
    for (position, &(index, word)) in marks.iter().enumerate() {
        let end = marks.get(position + 1).map_or(text.len(), |&(next, _)| next);
        let body = text.get(index + word.len()..end).unwrap_or_default().trim();
        let slot = match word {
            "hits" => &mut clauses.hits,
            "if" => &mut clauses.condition,
            "log" => &mut clauses.log,
            _ => &mut clauses.collect,
        };
        if slot.replace(body).is_some() {
            return Err(CommandError::invalid(format!("'{word}' appears twice")));
        }
    }
    Ok((head, clauses))
}

/// A `log` clause's message: a double-quoted string (with `\"`, `\\` and `\n` escapes), or
/// the rest of the line as written.
fn parse_log_text(text: &str) -> Result<String, CommandError>
{
    let text = text.trim();
    if text.is_empty() {
        return Err(CommandError::invalid("usage: log \"<message with {path} values>\""));
    }
    let Some(inner) = text.strip_prefix('"') else {
        return Ok(text.to_owned());
    };
    let inner = inner
        .strip_suffix('"')
        .ok_or_else(|| CommandError::invalid("unterminated log message: missing closing '\"'"))?;
    let mut message = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('n') => message.push('\n'),
                Some('t') => message.push('\t'),
                Some(ch @ ('"' | '\\')) => message.push(ch),
                _ => return Err(CommandError::invalid("invalid escape in log message (use \\\", \\\\, \\n or \\t)")),
            },
            '"' => return Err(CommandError::invalid("a '\"' inside the log message must be written \\\"")),
            ch => message.push(ch),
        }
    }
    Ok(message)
}

/// Parse a value condition (`<path> <op> <literal>`).
fn parse_value_condition(text: &str) -> Result<ValueCondition, CommandError>
{
    ValueCondition::parse(text).map_err(CommandError::invalid)
}

/// Parse a logpoint message (`text {path} text`).
fn parse_log_message(text: &str) -> Result<LogMessage, CommandError>
{
    parse_log_template(&parse_log_text(text)?)
}

/// Parse a logpoint template as written, without the CLI's quoting.
fn parse_log_template(text: &str) -> Result<LogMessage, CommandError>
{
    LogMessage::parse(text).map_err(|error| CommandError::invalid(format!("log message: {error}")))
}

/// Parse a `collect` clause body: empty, or `where <path> <op> <literal>`.
fn parse_collect_body(text: &str) -> Result<LogCollect, CommandError>
{
    let text = text.trim();
    if text.is_empty() {
        return Ok(LogCollect { where_condition: None });
    }
    let (word, rest) = first_word(text);
    if word == "where" && !rest.is_empty() {
        return Ok(LogCollect {
            where_condition: Some(parse_value_condition(rest)?),
        });
    }
    Err(CommandError::invalid(
        "usage: collect [where <path> <op> <literal>]",
    ))
}

/// Parse a hit condition expression: `== <n>`, `>= <n>`, or `% <n>`.
pub fn parse_hit_condition(text: &str) -> Result<HitCondition, CommandError>
{
    let text = text.trim();
    let (op, rest) = if let Some(rest) = text.strip_prefix("==") {
        ("==", rest)
    } else if let Some(rest) = text.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = text.strip_prefix('%') {
        ("%", rest)
    } else {
        return Err(CommandError::invalid("usage: hit <== | >= | %> <n>"));
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return Err(CommandError::invalid("usage: hit <== | >= | %> <n>"));
    }
    let count = parse_number(rest)?;
    match op {
        "==" => Ok(HitCondition::Equal(count)),
        ">=" => Ok(HitCondition::GreaterOrEqual(count)),
        "%" => {
            if count == 0 {
                return Err(CommandError::invalid("hit condition modulo must be at least 1"));
            }
            Ok(HitCondition::Multiple(count))
        }
        _ => unreachable!(),
    }
}

/// What `break` asks for: where, and its conditions.
#[derive(PartialEq, Eq)]
struct BreakArgs
{
    location: BreakpointLocation,
    hit_condition: Option<HitCondition>,
    condition: Option<ValueCondition>,
    log_message: Option<LogMessage>,
    log_collect: Option<LogCollect>,
    /// `--hw`: a hardware execution breakpoint.
    hardware: bool,
}

#[cfg(test)]
impl std::fmt::Debug for BreakArgs
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("BreakArgs")
            .field("location", &self.location)
            .field("hit_condition", &self.hit_condition)
            .field("condition", &self.condition)
            .field("log_message", &self.log_message)
            .field("log_collect", &self.log_collect)
            .field("hardware", &self.hardware)
            .finish()
    }
}

/// The flag of `break` that asks for a hardware execution breakpoint.
const HARDWARE_FLAG: &str = "--hw";

/// Parse `break` arguments: `[--hw] <location> [hits <op> <n>] [if <condition>] [log
/// <message>] [collect [where <cond>]]`.
fn parse_break_args(args: &str) -> Result<BreakArgs, CommandError>
{
    let args = args.trim();
    let (hardware, args) = match first_word(args) {
        (HARDWARE_FLAG, rest) => (true, rest),
        _ => (false, args),
    };
    // A keyword starts a clause only after whitespace, so `break hits` names a function.
    let (location_text, clauses) = split_clauses(args)?;
    let log_message = clauses.log.map(parse_log_message).transpose()?;
    let log_collect = clauses.collect.map(parse_collect_body).transpose()?;
    if log_collect.is_some() && log_message.is_none() {
        return Err(CommandError::invalid("'collect' requires a 'log' clause"));
    }
    Ok(BreakArgs {
        hardware,
        location: parse_location(location_text)?,
        hit_condition: clauses.hits.map(parse_hit_condition).transpose()?,
        condition: clauses.condition.map(parse_value_condition).transpose()?,
        log_message,
        log_collect,
    })
}

impl BreakArgs
{
    /// The typed request of a structured `break` object.
    fn from_params(params: &BreakParams) -> Result<Self, CommandError>
    {
        let location = params.location().map_err(CommandError::invalid)?;
        let hit_condition = params.hit_condition.as_ref().map(HitCondition::try_from).transpose()?;
        if hit_condition == Some(HitCondition::Multiple(0)) {
            return Err(CommandError::invalid("hit condition modulo must be at least 1"));
        }
        let log_message = params.log_message.as_deref().map(parse_log_template).transpose()?;
        let log_collect = if params.collect || params.collect_where.is_some() {
            let where_condition = params.collect_where.as_deref().map(parse_value_condition).transpose()?;
            Some(LogCollect { where_condition })
        } else {
            None
        };
        if log_collect.is_some() && log_message.is_none() {
            return Err(CommandError::invalid("'collect' requires 'log_message'"));
        }
        Ok(Self {
            location: BreakpointLocation::try_from(&location)?,
            hit_condition,
            condition: params.condition.as_deref().map(parse_value_condition).transpose()?,
            log_message,
            log_collect,
            hardware: params.hardware,
        })
    }

    /// Set the breakpoint.
    fn set(self, ctx: &mut Ctx<'_>) -> CommandResult
    {
        let Self {
            location,
            hit_condition,
            condition,
            log_message,
            log_collect,
            hardware,
        } = self;
        let breakpoint = if hardware || log_collect.is_some() {
            ctx.controller().set_breakpoint_from_spec(BreakpointSpec {
                location,
                hit_condition,
                condition,
                log_message,
                log_collect,
                hardware,
            })?
        } else if condition.is_some() || log_message.is_some() {
            ctx.controller()
                .set_conditional_breakpoint(location, hit_condition, condition, log_message)?
        } else if hit_condition.is_some() {
            ctx.controller().set_breakpoint_with_condition(location, hit_condition)?
        } else {
            ctx.controller().set_breakpoint(location)?
        };
        Ok(ResponseData::Breakpoint(Breakpoint::from(&breakpoint)))
    }
}

/// The breakpoint id of a structured `delete`, `enable` or `disable` object.
fn structured_id(command: &str, args: &Map<String, Value>) -> Result<LogicalBreakpointId, CommandError>
{
    decode::<BreakpointIdParams>(command, args).map(|params| LogicalBreakpointId::new(params.id))
}

fn delete(ctx: &mut Ctx<'_>, id: LogicalBreakpointId) -> CommandResult
{
    ctx.controller().delete_breakpoint(id)?;
    Ok(ResponseData::BreakpointDeleted(BreakpointDeleted::from(id)))
}

fn toggle(ctx: &mut Ctx<'_>, id: LogicalBreakpointId, enabled: bool) -> CommandResult
{
    if enabled {
        ctx.controller().enable_breakpoint(id)?;
    } else {
        ctx.controller().disable_breakpoint(id)?;
    }
    Ok(ResponseData::BreakpointToggled(BreakpointToggled { id: id.raw(), enabled }))
}

fn parse_id(command: &str, args: &str) -> Result<LogicalBreakpointId, CommandError>
{
    if args.is_empty() {
        return Err(CommandError::invalid(format!("usage: {command} <id>")));
    }
    Ok(LogicalBreakpointId::new(parse_number(args)?))
}

/// `break <file:line | function | *address>`: add a breakpoint.
pub struct Break;

impl ReplCommand for Break
{
    fn names(&self) -> &'static [&'static str]
    {
        &["break", "b"]
    }

    fn summary(&self) -> &'static str
    {
        "add a breakpoint: break [--hw] <file:line | function | *address> [hits <op> <n>] [if <cond>] [log <msg> [collect [where <cond>]]]"
    }

    fn help(&self) -> &'static str
    {
        "break [--hw] <file:line | function | *address> [hits <== | >= | %> <n>] [if <condition>] [log <message>] \
         [collect [where <condition>]] (alias: b)\n\nAdd a breakpoint at:\n  <file>:<line>  a source line; <file> is a full path or its last components \
         (main.rs, src/main.rs); your project's files win over dependency and standard library files that \
         also match. A line with no code uses the next line that has code in the same function, and says so; a line outside \
         every function is an error. A trailing :<column> is accepted and ignored.\n  <function>     a Rust function path (parse, my_crate::parse, \
         Counter::bump); the breakpoint is after the function's prologue.\n  *<address>     a runtime address, as \
         0x-prefixed hex or decimal.\n\n--hw makes it a hardware execution breakpoint: the CPU's breakpoint registers \
         stop the program instead of a trap written into its code, so it works where code cannot be patched \
         (read-only or shared pages, self-checksumming code). Each location takes one of the few hardware slots \
         (6 on Apple silicon); asking for more is an error. Conditions, hit counts and logpoints work the same.\n\nClauses, in any order (or set them later with 'condition'):\n  hits <op> <n>  \
         stop only when the hit count satisfies == <n>, >= <n> or % <n>.\n  if <condition>  stop only when \
         <path> <op> <literal> holds at the hit.\n  log <message>   print <message> at each hit instead of \
         stopping; it is a \"quoted string\" or the rest of the line, and each {path} in it is replaced by the \
         value print <path> shows ({{ and }} are literal braces).\n  collect [where <condition>]  aggregate a \
         logpoint's hits instead of streaming one event per hit: each {path} keeps a run-length series with first \
         and last values (distinct values capped at 32), plus an optional 'where <condition>' sample list. One \
         summary report arrives at the next stop or exit.\n\nCondition grammar: <path> is a print path \
         (a local, argument or static, then .field, [index] and *deref). <op> is one of == != < <= > >=. <literal> \
         is an integer (decimal, 0x, 0o, 0b, with _ separators, optionally negative), true or false, a 'c' char, \
         or a \"string\". Integers compare by value with any integer type, true/false with bool, a char with \
         char, and a string with String or &str. Function calls, arithmetic, floats and other types are not \
         supported. Examples: 'break main.rs:12 if i == 7', 'break parse if input.len != 0', 'break main.rs:20 if \
         name == \"bob\"', 'break main.rs:12 log \"i={i}\"', 'break main.rs:12 log {i} {it.qty} collect where it.qty == 0'.\n\nEach hit counts. The hit condition is \
         checked first, then the value condition, in the frame the breakpoint's line belongs to. A condition that \
         cannot be evaluated (an optimized-out variable, an unsupported type) stops the program and the stop says \
         why. A logpoint never stops; its messages print as 'log <id>: <message>' (a 'log' event in JSON mode, \
         or a 'log_report' event with 'collect'). \
         One breakpoint can have several locations (generic instantiations, inlined copies); it stops at each, and \
         is listed, disabled and deleted as one. Prints 'breakpoint <id> at <address>: <function> at \
         <file>:<line>', or 'breakpoint <id>: <n> locations' followed by one line per location; a location in a \
         shared library ends with ' in <library>'. Function and source breakpoints search the main executable \
         first, then loaded shared libraries with debug info. Source breakpoints are resolved again when the \
         program is relaunched."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        parse_break_args(args)?.set(ctx)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        BreakArgs::from_params(&decode("break", args)?)?.set(ctx)
    }
}

const CONDITION_USAGE: &str =
    "usage: condition <id> hit <op> <n> | condition <id> if <condition> | condition <id> log <message> | condition <id> \
     clear [hit | if | log]";

/// `condition <id> ...`: set or clear a breakpoint's hit condition, value condition or
/// log message.
pub struct Condition;

impl ReplCommand for Condition
{
    fn names(&self) -> &'static [&'static str]
    {
        &["condition", "cond"]
    }

    fn summary(&self) -> &'static str
    {
        "set or clear a breakpoint's conditions: condition <id> <hit <op> <n> | if <cond> | log <msg> | clear>"
    }

    fn help(&self) -> &'static str
    {
        "condition <id> hit <== | >= | %> <n> (alias: cond)\ncondition <id> if <path> <op> <literal>\ncondition <id> log \
         <message>\ncondition <id> clear [hit | if | log]\n\nSet a hit-count condition on breakpoint <id>:\n  == <n>  \
         stop only on the n-th hit\n  >= <n>  stop on the n-th hit and every hit after\n  % <n>   stop on every n-th \
         hit (n >= 1)\n'if' sets a value condition and 'log' makes the breakpoint a logpoint, as the clauses of \
         'break' do (see 'help break' for the grammar). 'clear' alone (or 'none', or nothing) removes the hit \
         condition; 'clear if' the value condition; 'clear log' the message, so the breakpoint stops again. \
         Changing a condition keeps the current hit count."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let args = args.trim();
        if args.is_empty() {
            return Err(CommandError::invalid(CONDITION_USAGE));
        }
        let (id_text, rest) = first_word(args);
        let id = LogicalBreakpointId::new(parse_number(id_text)?);
        let (word, body) = first_word(rest);

        let controller = ctx.controller();
        let breakpoint = match (word, body) {
            ("" | "none", "") | ("clear", "" | "hit" | "hits") => controller.set_breakpoint_hit_condition(id, None)?,
            ("clear", "if") => controller.set_breakpoint_condition(id, None)?,
            ("clear", "log") => controller.set_breakpoint_log_message(id, None)?,
            ("clear", "collect") => controller.set_breakpoint_log_collect(id, None)?,
            ("hit" | "hits", expr) => controller.set_breakpoint_hit_condition(id, Some(parse_hit_condition(expr)?))?,
            ("if", expr) => controller.set_breakpoint_condition(id, Some(parse_value_condition(expr)?))?,
            ("collect", expr) => controller.set_breakpoint_log_collect(id, Some(parse_collect_body(expr)?))?,
            ("log", message) => {
                let text = format!("_ log {message}");
                let (_, clauses) = split_clauses(&text)?;
                let log_message = parse_log_message(clauses.log.unwrap_or_default())?;
                let collect = clauses.collect.map(parse_collect_body).transpose()?;
                let bp = controller.set_breakpoint_log_message(id, Some(log_message))?;
                match collect {
                    Some(collect) => controller.set_breakpoint_log_collect(id, Some(collect))?,
                    None => bp,
                }
            }
            _ => return Err(CommandError::invalid(CONDITION_USAGE)),
        };
        Ok(ResponseData::Breakpoint(Breakpoint::from(&breakpoint)))
    }
}

/// `delete <id>`: remove a breakpoint.
pub struct Delete;

impl ReplCommand for Delete
{
    fn names(&self) -> &'static [&'static str]
    {
        &["delete", "d"]
    }

    fn summary(&self) -> &'static str
    {
        "remove a breakpoint: delete <id>"
    }

    fn help(&self) -> &'static str
    {
        "delete <id> (alias: d)\n\nRemove the breakpoint with this id (see 'breakpoints') and every one of its \
         locations, restoring the original instructions."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        delete(ctx, parse_id("delete", args)?)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        delete(ctx, structured_id("delete", args)?)
    }
}

/// `enable <id>`: re-arm a disabled breakpoint.
pub struct Enable;

impl ReplCommand for Enable
{
    fn names(&self) -> &'static [&'static str]
    {
        &["enable"]
    }

    fn summary(&self) -> &'static str
    {
        "re-arm a disabled breakpoint: enable <id>"
    }

    fn help(&self) -> &'static str
    {
        "enable <id>\n\nRe-arm every location of the breakpoint with this id. Enabling an enabled breakpoint does \
         nothing."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        toggle(ctx, parse_id("enable", args)?, true)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        toggle(ctx, structured_id("enable", args)?, true)
    }
}

/// `disable <id>`: keep a breakpoint but stop trapping at it.
pub struct Disable;

impl ReplCommand for Disable
{
    fn names(&self) -> &'static [&'static str]
    {
        &["disable"]
    }

    fn summary(&self) -> &'static str
    {
        "keep a breakpoint without stopping at it: disable <id>"
    }

    fn help(&self) -> &'static str
    {
        "disable <id>\n\nStop trapping at every location of the breakpoint with this id, keeping it in the list \
         ('enable' re-arms it). Disabling a disabled breakpoint does nothing."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        toggle(ctx, parse_id("disable", args)?, false)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        toggle(ctx, structured_id("disable", args)?, false)
    }
}

/// `breakpoints`: list the breakpoints.
pub struct Breakpoints;

impl ReplCommand for Breakpoints
{
    fn names(&self) -> &'static [&'static str]
    {
        &["breakpoints", "info-breakpoints"]
    }

    fn summary(&self) -> &'static str
    {
        "list the breakpoints with their locations and hit counts"
    }

    fn help(&self) -> &'static str
    {
        "breakpoints\n\nList every breakpoint as '<id> <requested location> <enabled|disabled> hits=<count>', then, \
         for a breakpoint with several locations, one '  <address>: <function> at <file>:<line>' line each, or \
         '  pending: <reason>' for one that is not resolved. Prints 'no breakpoints' when there are none."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("breakpoints", args)?;
        let breakpoints = ctx.controller().breakpoints()?;
        Ok(ResponseData::BreakpointsList(BreakpointsList::from(breakpoints.as_slice())))
    }
}

#[cfg(test)]
mod tests
{
    use ferros_core::Address;

    use super::*;

    #[test]
    fn clauses_split_around_non_ascii_text()
    {
        let (head, clauses) = split_clauses("café.rs:3 if name == \"naïve ü\" log é {x} hits 2").unwrap();
        assert_eq!(head, "café.rs:3");
        assert_eq!(clauses.condition, Some("name == \"naïve ü\""));
        assert_eq!(clauses.log, Some("é {x}"));
        assert_eq!(clauses.hits, Some("2"));
        // A keyword-like word after a multi-byte char without whitespace is not a clause.
        let (head, clauses) = split_clauses("éif\u{3000}if x").unwrap();
        assert_eq!(head, "éif\u{3000}if x");
        assert_eq!(clauses.condition, None);
    }

    #[test]
    fn break_args_parse_with_non_ascii_locations_and_conditions()
    {
        let args = parse_break_args("café.rs:3 if s == \"日本\" hits >= 2 log é {s}").unwrap();
        assert!(args.condition.is_some());
        assert!(args.hit_condition.is_some());
        assert!(args.log_message.is_some());
        assert!(parse_break_args("日本::é").is_ok());
        assert!(parse_break_args("é if").is_err());
    }

    #[test]
    fn first_word_splits_non_ascii()

    {
        assert_eq!(first_word("1\u{3000}if  é == 1"), ("1", "if  é == 1"));
        assert_eq!(first_word("é"), ("é", ""));
        assert_eq!(first_word("if\té"), ("if", "é"));
    }

    #[test]
    fn locations_parse()

    {
        assert_eq!(
            parse_location("*0x10"),
            Ok(BreakpointLocation::Address(Address::new(16)))
        );
        assert_eq!(parse_location("0x10"), Ok(BreakpointLocation::Address(Address::new(16))));
        assert_eq!(
            parse_location("src/main.rs:12"),
            Ok(BreakpointLocation::Line {
                file: "src/main.rs".into(),
                line: 12
            })
        );
        assert_eq!(
            parse_location("my_crate::parse"),
            Ok(BreakpointLocation::Function("my_crate::parse".into()))
        );
        assert_eq!(parse_location("c"), Ok(BreakpointLocation::Function("c".into())));
        assert_eq!(
            parse_location("<my_crate::Counter>::bump"),
            Ok(BreakpointLocation::Function("<my_crate::Counter>::bump".into()))
        );
        assert!(parse_location("").is_err());
        assert!(parse_location("*").is_err());
    }

    /// Issue #109: `file:line:column` sets the same breakpoint as `file:line`.
    #[test]
    fn a_column_suffix_is_ignored()
    {
        assert_eq!(parse_location("main.rs:12:5"), parse_location("main.rs:12"));
        assert_eq!(
            parse_location("src/main.rs:12:5"),
            Ok(BreakpointLocation::Line {
                file: "src/main.rs".into(),
                line: 12
            })
        );
        assert_eq!(
            parse_location("my_crate::parse:7:1"),
            Ok(BreakpointLocation::Line {
                file: "my_crate::parse".into(),
                line: 7
            })
        );
    }

    /// Issue #109: a relative path that starts with a digit is a file, not an address;
    /// a bare number is still an address.
    #[test]
    fn a_path_starting_with_a_digit_is_a_file()
    {
        assert_eq!(
            parse_location("2024/x.rs:3"),
            Ok(BreakpointLocation::Line {
                file: "2024/x.rs".into(),
                line: 3
            })
        );
        assert_eq!(
            parse_location("2024/x.rs:3:9"),
            Ok(BreakpointLocation::Line {
                file: "2024/x.rs".into(),
                line: 3
            })
        );
        assert_eq!(parse_location("4096"), Ok(BreakpointLocation::Address(Address::new(4096))));
        assert!(parse_location("2024/x.rs").is_err(), "no line: not a function, not an address");
    }

    #[test]
    fn hit_conditions_parse()
    {
        assert_eq!(parse_hit_condition("== 5"), Ok(HitCondition::Equal(5)));
        assert_eq!(parse_hit_condition("==5"), Ok(HitCondition::Equal(5)));
        assert_eq!(parse_hit_condition(">= 3"), Ok(HitCondition::GreaterOrEqual(3)));
        assert_eq!(parse_hit_condition("% 4"), Ok(HitCondition::Multiple(4)));
        assert!(parse_hit_condition("% 0").is_err());
        assert!(parse_hit_condition("!= 5").is_err());
        assert!(parse_hit_condition("==").is_err());
        assert!(parse_hit_condition("").is_err());
    }

    fn plain(location: BreakpointLocation, hit_condition: Option<HitCondition>) -> BreakArgs
    {
        BreakArgs {
            location,
            hit_condition,
            condition: None,
            log_message: None,
            log_collect: None,
            hardware: false,
        }
    }

    fn line(line: u32) -> BreakpointLocation
    {
        BreakpointLocation::Line {
            file: "loop_counter.rs".into(),
            line,
        }
    }

    #[test]
    fn break_args_parse_optional_hits_clause()
    {
        assert_eq!(
            parse_break_args("loop_counter.rs:40 hits == 5"),
            Ok(plain(line(40), Some(HitCondition::Equal(5))))
        );
        assert_eq!(
            parse_break_args("tick hits >= 3"),
            Ok(plain(
                BreakpointLocation::Function("tick".into()),
                Some(HitCondition::GreaterOrEqual(3))
            ))
        );
        assert_eq!(
            parse_break_args("hits"),
            Ok(plain(BreakpointLocation::Function("hits".into()), None))
        );
        assert!(parse_break_args("loop_counter.rs:40 hits").is_err());
        assert!(parse_break_args("loop_counter.rs:40 hits % 0").is_err());
    }

    #[test]
    fn break_args_parse_the_hardware_flag()
    {
        let args = parse_break_args("--hw loop_counter.rs:40 hits == 2").expect("--hw");
        assert!(args.hardware);
        assert_eq!(args.location, line(40));
        assert_eq!(args.hit_condition, Some(HitCondition::Equal(2)));
        let args = parse_break_args("  --hw   *0x1000").expect("--hw address");
        assert!(args.hardware);
        assert_eq!(args.location, BreakpointLocation::Address(Address::new(0x1000)));
        assert!(!parse_break_args("loop_counter.rs:40").expect("software").hardware);
        assert!(parse_break_args("--hw").is_err(), "no location");
    }

    #[test]
    fn break_args_parse_value_conditions_and_logpoints()
    {
        let args = parse_break_args("loop_counter.rs:40 if counter == 7").expect("if");
        assert_eq!(args.location, line(40));
        assert_eq!(args.condition.expect("condition").to_string(), "counter == 7");
        assert!(args.log_message.is_none());

        let args = parse_break_args(r#"loop_counter.rs:40 log "i={counter} if \"x\" log""#).expect("log");
        assert_eq!(args.log_message.expect("message").to_string(), r#"i={counter} if "x" log"#);
        assert!(args.condition.is_none());

        let args = parse_break_args("loop_counter.rs:40 log c={counter} hits % 2 if counter >= 3").expect("all");
        assert_eq!(args.hit_condition, Some(HitCondition::Multiple(2)));
        assert_eq!(args.condition.expect("condition").to_string(), "counter >= 3");
        assert_eq!(args.log_message.expect("message").to_string(), "c={counter}");

        let args = parse_break_args("main if name == \"if log\"").expect("quoted keywords");
        assert_eq!(args.condition.expect("condition").to_string(), "name == \"if log\"");

        assert!(parse_break_args("loop_counter.rs:40 if counter").is_err());
        assert!(parse_break_args("loop_counter.rs:40 if counter == 1 if counter == 2").is_err());
        assert!(parse_break_args("loop_counter.rs:40 log").is_err());
        assert!(parse_break_args("loop_counter.rs:40 log \"{counter\"").is_err());
        assert!(parse_break_args("loop_counter.rs:40 log \"open").is_err());
    }

    #[test]
    fn break_args_parse_log_collect_and_where()
    {
        let args = parse_break_args("loop_counter.rs:40 log {i} {it.qty} collect").expect("collect");
        assert_eq!(args.log_message.expect("log").to_string(), "{i} {it.qty}");
        assert_eq!(args.log_collect, Some(LogCollect { where_condition: None }));

        let args =
            parse_break_args("loop_counter.rs:40 log {i} {it.qty} collect where it.qty == 0").expect("collect where");
        assert_eq!(args.log_message.expect("log").to_string(), "{i} {it.qty}");
        assert_eq!(
            args.log_collect
                .expect("collect")
                .where_condition
                .expect("where")
                .to_string(),
            "it.qty == 0"
        );

        // Quoted `collect` inside a log message is literal text, not a clause.
        let args = parse_break_args(r#"loop_counter.rs:40 log "collect={i}""#).expect("quoted collect");
        assert_eq!(args.log_message.expect("log").to_string(), "collect={i}");
        assert!(args.log_collect.is_none());

        // `break collect` names a function, not the clause.
        let args = parse_break_args("collect").expect("function named collect");
        assert_eq!(args.location, BreakpointLocation::Function("collect".into()));
        assert!(args.log_collect.is_none());

        // `collect` without `log` is rejected.
        assert!(parse_break_args("loop_counter.rs:40 collect").is_err());
        assert!(parse_break_args("loop_counter.rs:40 log {i} collect bogus").is_err());
        assert!(parse_break_args("loop_counter.rs:40 log {i} collect where").is_err());
    }
}
