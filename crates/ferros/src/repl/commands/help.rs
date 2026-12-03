//! `help`.

use ferros_protocol::payloads::{Help as HelpData, HelpEntry};
use ferros_protocol::{ErrorCode, ResponseData};

use super::{COMMANDS, CommandError, CommandResult, ReplCommand, find};
use crate::repl::Ctx;

/// The help entry of `command`, with its details when `detailed`.
fn entry(command: &dyn ReplCommand, detailed: bool) -> HelpEntry
{
    let names = command.names();
    HelpEntry {
        name: names[0].to_owned(),
        aliases: names[1..].iter().map(|&alias| alias.to_owned()).collect(),
        summary: command.summary().to_owned(),
        help: detailed.then(|| command.help().to_owned()),
    }
}

/// `help [command]`: the command list, or one command's details.
pub struct Help;

impl ReplCommand for Help
{
    fn names(&self) -> &'static [&'static str]
    {
        &["help", "h", "?"]
    }

    fn summary(&self) -> &'static str
    {
        "list the commands, or show one: help <command>"
    }

    fn help(&self) -> &'static str
    {
        "help [command] (aliases: h, ?)\n\nWithout an argument, list every command. With one, show its usage."
    }

    fn run(&self, _ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let commands = if args.is_empty() {
            COMMANDS.iter().map(|command| entry(*command, false)).collect()
        } else {
            let command = find(args).ok_or_else(|| {
                CommandError::new(ErrorCode::UnknownCommand, format!("unknown command '{args}' (try 'help')"))
            })?;
            vec![entry(command, true)]
        };
        Ok(ResponseData::Help(HelpData { commands }))
    }
}
