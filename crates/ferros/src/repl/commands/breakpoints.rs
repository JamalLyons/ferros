//! Breakpoints: `break`, `condition`, `delete`, `enable`, `disable`, `breakpoints`.

use ferros_core::{BreakpointLocation, HitCondition, LogicalBreakpointId};
use ferros_protocol::payloads::{BreakpointDeleted, BreakpointToggled, BreakpointsList};
use ferros_protocol::{Breakpoint, ResponseData};

use super::{CommandError, CommandResult, ReplCommand, no_args, parse_address, parse_number};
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

/// Split an optional trailing `hits <op> <n>` clause from `break` arguments.
fn split_hits_clause(text: &str) -> (&str, Option<&str>)
{
    let bytes = text.as_bytes();
    for (idx, _) in text.match_indices("hits") {
        let before_ok = idx > 0 && bytes[idx - 1].is_ascii_whitespace();
        let after_idx = idx + "hits".len();
        let after_ok = after_idx == bytes.len() || bytes[after_idx].is_ascii_whitespace();
        if before_ok && after_ok {
            return (text[..idx].trim(), Some(text[after_idx..].trim()));
        }
    }
    (text.trim(), None)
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

/// Parse `break` arguments: `<location> [hits <== | >= | %> <n>]`.
fn parse_break_args(args: &str) -> Result<(BreakpointLocation, Option<HitCondition>), CommandError>
{
    let (location_text, hits_text) = split_hits_clause(args);
    let location = parse_location(location_text)?;
    let hit_condition = match hits_text {
        Some(expr) => Some(parse_hit_condition(expr)?),
        None => None,
    };
    Ok((location, hit_condition))
}

fn parse_id(command: &str, args: &str) -> Result<LogicalBreakpointId, CommandError>
{
    if args.is_empty() {
        return Err(CommandError::invalid(format!("usage: {command} <id>")));
    }
    Ok(LogicalBreakpointId::from_raw(parse_number(args)?))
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
        "add a breakpoint: break <file:line | function | *address> [hits <op> <n>]"
    }

    fn help(&self) -> &'static str
    {
        "break <file:line | function | *address> [hits <== | >= | %> <n>] (alias: b)\n\nAdd a breakpoint at:\n  <file>:<line>  a source \
         line; <file> is a full path or its last components (main.rs, src/main.rs). A line with no code uses the \
         next line that has code, and says so. A trailing :<column> is accepted and ignored.\n  <function>     a Rust function path (parse, my_crate::parse, \
         Counter::bump); the breakpoint is after the function's prologue.\n  *<address>     a runtime address, as \
         0x-prefixed hex or decimal.\nAppend 'hits == <n>', 'hits >= <n>', or 'hits % <n>' to stop only when the hit \
         count satisfies that condition (or set it later with 'condition'). One breakpoint can have several locations \
         (generic instantiations, inlined copies); it stops at each, and is listed, disabled and deleted as one. \
         Prints 'breakpoint <id> at <address>: <function> at <file>:<line>', or 'breakpoint <id>: <n> locations' \
         followed by one line per location; a location in a shared library ends with ' in <library>'. Function and \
         source breakpoints search the main executable first, then loaded shared libraries with debug info. Source \
         breakpoints are resolved again when the program is relaunched."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let (location, hit_condition) = parse_break_args(args)?;
        let breakpoint = if hit_condition.is_some() {
            ctx.controller().set_breakpoint_with_condition(location, hit_condition)?
        } else {
            ctx.controller().set_breakpoint(location)?
        };
        Ok(ResponseData::Breakpoint(Breakpoint::from(&breakpoint)))
    }
}

/// `condition <id> hit <== | >= | %> <n>` or `condition <id> clear`: set or clear a
/// breakpoint's hit condition.
pub struct Condition;

impl ReplCommand for Condition
{
    fn names(&self) -> &'static [&'static str]
    {
        &["condition", "cond"]
    }

    fn summary(&self) -> &'static str
    {
        "set or clear a breakpoint hit condition: condition <id> hit <== | >= | %> <n>"
    }

    fn help(&self) -> &'static str
    {
        "condition <id> hit <== | >= | %> <n> (alias: cond)\ncondition <id> clear\n\nSet a hit-count condition on \
         breakpoint <id>:\n  == <n>  stop only on the n-th hit\n  >= <n>  stop on the n-th hit and every hit after\n  \
         % <n>   stop on every n-th hit (n >= 1)\nUse 'condition <id> clear' (or 'none', or omit the condition) to \
         stop on every hit again. Changing the condition keeps the current hit count."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let args = args.trim();
        if args.is_empty() {
            return Err(CommandError::invalid(
                "usage: condition <id> hit <== | >= | %> <n> | condition <id> clear",
            ));
        }
        let (id_text, rest) = match args.find(char::is_whitespace) {
            Some(idx) => (&args[..idx], args[idx..].trim()),
            None => (args, ""),
        };
        let id = LogicalBreakpointId::from_raw(parse_number(id_text)?);
        let condition = if rest.is_empty() || rest == "clear" || rest == "none" {
            None
        } else if let Some(expr) = rest
            .strip_prefix("hits")
            .or_else(|| rest.strip_prefix("hit"))
            .filter(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
        {
            Some(parse_hit_condition(expr)?)
        } else {
            return Err(CommandError::invalid(
                "usage: condition <id> hit <== | >= | %> <n> | condition <id> clear",
            ));
        };
        let breakpoint = ctx.controller().set_breakpoint_hit_condition(id, condition)?;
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
        let id = parse_id("delete", args)?;
        ctx.controller().delete_breakpoint(id)?;
        Ok(ResponseData::BreakpointDeleted(BreakpointDeleted::from(id)))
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
        let id = parse_id("enable", args)?;
        ctx.controller().enable_breakpoint(id)?;
        Ok(ResponseData::BreakpointToggled(BreakpointToggled {
            id: id.raw(),
            enabled: true,
        }))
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
        let id = parse_id("disable", args)?;
        ctx.controller().disable_breakpoint(id)?;
        Ok(ResponseData::BreakpointToggled(BreakpointToggled {
            id: id.raw(),
            enabled: false,
        }))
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

    #[test]
    fn break_args_parse_optional_hits_clause()
    {
        assert_eq!(
            parse_break_args("loop_counter.rs:40 hits == 5"),
            Ok((
                BreakpointLocation::Line {
                    file: "loop_counter.rs".into(),
                    line: 40,
                },
                Some(HitCondition::Equal(5)),
            ))
        );
        assert_eq!(
            parse_break_args("tick hits >= 3"),
            Ok((
                BreakpointLocation::Function("tick".into()),
                Some(HitCondition::GreaterOrEqual(3)),
            ))
        );
        assert_eq!(
            parse_break_args("hits"),
            Ok((BreakpointLocation::Function("hits".into()), None))
        );
        assert!(parse_break_args("loop_counter.rs:40 hits").is_err());
        assert!(parse_break_args("loop_counter.rs:40 hits % 0").is_err());
    }
}
