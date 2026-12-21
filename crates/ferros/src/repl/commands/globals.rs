//! Statics of the main executable: `globals`.

use ferros_controller::ValueOrigin;
use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{Globals as GlobalsData, StaticEntry};

use super::{CommandResult, ReplCommand};
use crate::repl::Ctx;

/// `globals [filter]`: list the main executable's statics with their values.
pub struct Globals;

impl ReplCommand for Globals
{
    fn names(&self) -> &'static [&'static str]
    {
        &["globals"]
    }

    fn summary(&self) -> &'static str
    {
        "list the main executable's statics and their values"
    }

    fn help(&self) -> &'static str
    {
        "globals [filter]\n\nList the statics of the main executable, sorted by qualified name, as \
         '<name>: <type> = <value> @ <address>', where the address is the static's runtime address in the \
         loaded image. With a filter, list only the statics whose qualified name contains it, such as the \
         crate or module name. Statics that share a name (such as two in separate blocks of one function) are \
         listed once each, in address order. Thread-locals are not listed. 'print <name>' shows one static. A \
         value with children ends in #<handle>, which expand_value takes."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let filter = (!args.is_empty()).then(|| args.to_owned());
        let values = ctx.controller().globals(filter.clone())?;
        let status = ctx.status()?;
        ctx.debugger.sync_value_handles(status.stop_generation);
        let statics = values
            .iter()
            .map(|found| {
                let file_address = match found.origin {
                    ValueOrigin::Static { file_address, .. } => file_address,
                    ValueOrigin::Argument { .. } | ValueOrigin::Local { .. } | ValueOrigin::Projected { .. } => 0,
                };
                let handle = ctx.debugger.register_value_children(found.children);
                let mut entry = StaticEntry::new(file_address, found);
                entry.variable = entry.variable.with_children_handle(handle);
                entry
            })
            .collect();
        Ok(ResponseData::Globals(GlobalsData { filter, statics }))
    }
}
