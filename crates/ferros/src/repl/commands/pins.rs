//! Pinned expressions: `pin`, `unpin`, `pins`.

use ferros_controller::PinId;
use ferros_core::values::Path;
use ferros_protocol::ResponseData;
use ferros_protocol::params::{PinParams, UnpinParams};
use ferros_protocol::payloads::{Pin as PinData, PinDeleted, PinsList};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, no_args, parse_number};
use crate::repl::Ctx;

/// `pin <path>`: report a path expression on every stop.
pub struct Pin;

impl ReplCommand for Pin
{
    fn names(&self) -> &'static [&'static str]
    {
        &["pin"]
    }

    fn summary(&self) -> &'static str
    {
        "report an expression on every stop: pin <path>"
    }

    fn help(&self) -> &'static str
    {
        "pin <path>\n\nPin a value path (any 'print' path: a local, argument or static, with .field, [index], \
         [key] and *deref) so every stop reports its current value — even when unchanged in '--delta' mode. \
         Pinning the same canonical path twice returns the existing pin. Remove with 'unpin <id|path>'; list \
         with 'pins'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        pin_path(ctx, args)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        pin_path(ctx, decode::<PinParams>("pin", args)?.path.trim())
    }
}

fn pin_path(ctx: &mut Ctx<'_>, raw: &str) -> CommandResult
{
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(CommandError::invalid("usage: pin <path>"));
    }
    let path = Path::parse(raw).map_err(|error| CommandError::invalid(format!("invalid path '{raw}': {error}")))?;
    let pin = ctx.controller().add_pin(path)?;
    ctx.debugger.has_pins = true;
    Ok(ResponseData::Pin(PinData::from(&pin)))
}

/// `unpin <id | path>`: remove a pinned expression.
pub struct Unpin;

impl ReplCommand for Unpin
{
    fn names(&self) -> &'static [&'static str]
    {
        &["unpin"]
    }

    fn summary(&self) -> &'static str
    {
        "remove a pinned expression: unpin <id | path>"
    }

    fn help(&self) -> &'static str
    {
        "unpin <id | path>\n\nRemove the pinned expression with this id or canonical path (see 'pins')."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let args = args.trim();
        if args.is_empty() {
            return Err(CommandError::invalid("usage: unpin <id | path>"));
        }
        let removed = if let Ok(id) = parse_number(args) {
            ctx.controller().remove_pin(PinId::new(id))?
        } else {
            ctx.controller().remove_pin_by_path(args)?
        };
        let remaining = ctx.controller().pins()?;
        ctx.debugger.has_pins = !remaining.is_empty();
        Ok(ResponseData::PinDeleted(PinDeleted::from(&removed)))
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: UnpinParams = decode("unpin", args)?;
        let removed = match (params.id, params.path.as_deref()) {
            (Some(id), None) => ctx.controller().remove_pin(PinId::new(id))?,
            (None, Some(path)) => ctx.controller().remove_pin_by_path(path)?,
            (Some(_), Some(_)) => return Err(CommandError::invalid("unpin takes either `id` or `path`, not both")),
            (None, None) => return Err(CommandError::invalid("unpin needs `id` or `path`")),
        };
        let remaining = ctx.controller().pins()?;
        ctx.debugger.has_pins = !remaining.is_empty();
        Ok(ResponseData::PinDeleted(PinDeleted::from(&removed)))
    }
}

/// `pins`: list every pinned expression.
pub struct Pins;

impl ReplCommand for Pins
{
    fn names(&self) -> &'static [&'static str]
    {
        &["pins"]
    }

    fn summary(&self) -> &'static str
    {
        "list the pinned expressions"
    }

    fn help(&self) -> &'static str
    {
        "pins\n\nList every pinned expression as '<id> <path>'. Prints 'no pins' when there are none."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("pins", args)?;
        let pins = ctx.controller().pins()?;
        ctx.debugger.has_pins = !pins.is_empty();
        Ok(ResponseData::PinsList(PinsList {
            pins: pins.iter().map(PinData::from).collect(),
        }))
    }
}
