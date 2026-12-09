//! Threads: `threads`, `thread <n>`.

use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{ThreadSelected, ThreadsList};

use super::{CommandError, CommandResult, ReplCommand, no_args, parse_number};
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
        "threads\n\nList the threads as '<marker> <index> thread <tid>', where the marker is '*' for the \
         selected thread. 'thread <index>' selects one."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("threads", args)?;
        let (threads, selected) = ctx.controller().threads()?;
        Ok(ResponseData::ThreadsList(ThreadsList::new(&threads, selected)))
    }
}

/// `thread <n>`: select a thread by its index in `threads`.
pub struct Thread;

impl ReplCommand for Thread
{
    fn names(&self) -> &'static [&'static str]
    {
        &["thread"]
    }

    fn summary(&self) -> &'static str
    {
        "select a thread: thread <index> (as listed by 'threads')"
    }

    fn help(&self) -> &'static str
    {
        "thread [index]\n\nSelect the thread at this index of the 'threads' list; 'registers' and 'stepi' use \
         the selected thread. Without an index, print the selected thread."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let (threads, selected) = ctx.controller().threads()?;
        if args.is_empty() {
            let index = selected.and_then(|thread| threads.iter().position(|t| *t == thread));
            return Ok(ResponseData::ThreadSelected(ThreadSelected {
                index,
                thread_id: selected.filter(|_| index.is_some()).map(ferros_controller::ThreadId::raw),
            }));
        }
        let number = parse_number(args)?;
        let (index, thread) = usize::try_from(number)
            .ok()
            .and_then(|index| threads.get(index).map(|thread| (index, *thread)))
            .ok_or_else(|| CommandError::invalid(format!("no thread with index {number} (the process has {})", threads.len())))?;
        ctx.controller().select_thread(thread)?;
        Ok(ResponseData::ThreadSelected(ThreadSelected {
            index: Some(index),
            thread_id: Some(thread.raw()),
        }))
    }
}
