//! Execution control: `continue`, `next`, `stepIn`, `stepOut` and `pause`.
//!
//! Each request only starts the change: the response is written once the controller has
//! resumed (or asked the program to stop), and what follows arrives as events. The
//! controller publishes `Continued` for every resume (written as `continued`: every
//! thread for `continue`, only the stepped one for a step) and then the stop, which
//! [`Server::stopped`](super::Server) turns into `stopped` with the reason of
//! `docs/design/interface-layer.md` (`breakpoint`, `step`, `pause`, `exception`).
//!
//! `continue` resumes every thread whatever `threadId` names
//! (`supportsSingleThreadExecutionRequests` is `false`). A step runs the named thread
//! through the controller's explicit-thread step modes, so the selected thread does not
//! have to be that one; its peers stay suspended except while a source step runs over a
//! call or back to the caller (see `Session::step_over`). `pause` interrupts a running
//! program; the stop arrives as `stopped` with reason `pause`. A pause of a program that
//! is already stopped does nothing.
//!
//! A resume forgets the stop's frame ids and variable references ([`super::handles`]).

use ferros_controller::{Controller, ResumeMode};
use ferros_protocol::dap::events::core_thread;
use ferros_protocol::dap::{ContinueResponseBody, Request, ThreadArguments};

use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};

/// The handler of `command`, if it is an execution-control request.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    Some(match command {
        "continue" => continue_,
        "next" => next,
        "stepIn" => step_in,
        "stepOut" => step_out,
        "pause" => pause,
        _ => return None,
    })
}

/// The debuggee's controller.
fn controller(server: &Server) -> Result<&Controller, String>
{
    server
        .debuggee
        .as_ref()
        .map(|debuggee| &debuggee.controller)
        .ok_or_else(|| "there is no process".to_owned())
}

fn continue_(server: &mut Server, request: &Request) -> Reply
{
    let _: ThreadArguments = arguments(request)?;
    controller(server)?
        .resume(ResumeMode::Continue)
        .map_err(|error| error.to_string())?;
    server.stepping = false;
    server.handles.invalidate();
    Ok(Some(to_value(ContinueResponseBody {
        all_threads_continued: true,
    })))
}

/// Step the thread `request` names with `mode`.
fn step(server: &mut Server, request: &Request, mode: fn(ferros_core::ThreadId) -> ResumeMode) -> Reply
{
    let arguments: ThreadArguments = arguments(request)?;
    controller(server)?
        .resume(mode(core_thread(arguments.thread_id)))
        .map_err(|error| error.to_string())?;
    server.stepping = true;
    server.handles.invalidate();
    Ok(None)
}

fn next(server: &mut Server, request: &Request) -> Reply
{
    step(server, request, ResumeMode::StepOverThread)
}

fn step_in(server: &mut Server, request: &Request) -> Reply
{
    step(server, request, ResumeMode::StepIntoThread)
}

fn step_out(server: &mut Server, request: &Request) -> Reply
{
    step(server, request, ResumeMode::StepOutThread)
}

fn pause(server: &mut Server, request: &Request) -> Reply
{
    let _: ThreadArguments = arguments(request)?;
    controller(server)?.interrupt().map_err(|error| error.to_string())?;
    Ok(None)
}
