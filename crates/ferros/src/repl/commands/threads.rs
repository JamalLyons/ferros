//! Threads: `threads`, `thread [index | --id <tid>]`.

use ferros_controller::ThreadId;
use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{ThreadSelected, ThreadsList};

use super::{CommandError, CommandResult, ReplCommand, no_args, parse_number};
use crate::platform;
use crate::repl::Ctx;

/// `threads`: list the threads.
pub struct Threads;

impl ReplCommand for Threads
{
    fn names(&self) -> &'static [&'static str]
    {
        &["threads"]
    }

    fn summary(&self) -> &'static str
    {
        "list the threads; '*' marks the selected one"
    }

    fn help(&self) -> &'static str
    {
        "threads\n\nList the threads as '<marker> <index> thread <tid> [\"<name>\"]', where the marker is \
         '*' for the selected thread and the name is the one the program gave the thread. 'thread <index>' or 'thread --id <tid>' selects one."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("threads", args)?;
        let (threads, selected) = ctx.controller().thread_infos()?;
        let threads = ThreadsList::with_infos(&threads, selected).with_signal_names(platform::signal_name);
        Ok(ResponseData::ThreadsList(threads))
    }
}

/// `thread [index | --id <tid>]`: select a thread by index or thread id.
pub struct Thread;

impl ReplCommand for Thread
{
    fn names(&self) -> &'static [&'static str]
    {
        &["thread"]
    }

    fn summary(&self) -> &'static str
    {
        "select a thread: thread <index | --id <tid>> (as listed by 'threads')"
    }

    fn help(&self) -> &'static str
    {
        "thread [index | --id <tid>]\n\nSelect the thread at this index of the 'threads' list, or with this \
         thread id (as 'threads' and stops report it); 'registers' and 'stepi' use the selected thread. \
         Without an argument, print the selected thread."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let (threads, selected) = ctx.controller().threads()?;
        if args.is_empty() {
            let index = selected.and_then(|thread| threads.iter().position(|t| *t == thread));
            return Ok(ResponseData::ThreadSelected(ThreadSelected {
                index,
                thread_id: selected.filter(|_| index.is_some()).map(ThreadId::raw),
            }));
        }
        if let Some(tid_text) = parse_thread_id_arg(args)? {
            let tid = parse_number(tid_text)?;
            let thread = ThreadId::new(tid);
            ctx.controller().select_thread(thread)?;
            ctx.debugger.clear_selected_task();
            let index = threads.iter().position(|t| *t == thread);
            return Ok(ResponseData::ThreadSelected(ThreadSelected {
                index,
                thread_id: Some(thread.raw()),
            }));
        }
        let number = parse_number(args)?;
        let (index, thread) = usize::try_from(number)
            .ok()
            .and_then(|index| threads.get(index).map(|thread| (index, *thread)))
            .ok_or_else(|| CommandError::invalid(format!("no thread with index {number} (the process has {})", threads.len())))?;
        ctx.controller().select_thread(thread)?;
        ctx.debugger.clear_selected_task();
        Ok(ResponseData::ThreadSelected(ThreadSelected {
            index: Some(index),
            thread_id: Some(thread.raw()),
        }))
    }
}

/// Parse `--id <tid>` or `--id=<tid>`, returning `Ok(None)` when `args` is not `--id`.
fn parse_thread_id_arg(args: &str) -> Result<Option<&str>, CommandError>
{
    let Some(rest) = args.strip_prefix("--id") else {
        if args.starts_with('-') {
            return Err(CommandError::invalid("usage: thread [index | --id <tid>]"));
        }
        return Ok(None);
    };
    let tid = if rest.is_empty() {
        return Err(CommandError::invalid("usage: thread [index | --id <tid>]"));
    } else if let Some(after_eq) = rest.strip_prefix('=') {
        after_eq
    } else if rest.starts_with(char::is_whitespace) {
        rest.trim()
    } else {
        return Err(CommandError::invalid("usage: thread [index | --id <tid>]"));
    };
    if tid.is_empty() || tid.contains(char::is_whitespace) {
        return Err(CommandError::invalid("usage: thread [index | --id <tid>]"));
    }
    Ok(Some(tid))
}
