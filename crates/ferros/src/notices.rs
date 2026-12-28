//! The engine's notices ([`Notice`]) as text: one `note: <message>` line each, the same in
//! the REPL, the terminal UI's Console and the DAP client's debug console.

use std::fmt::Write as _;

use ferros_controller::{Notice, NoticeCode, Requester, Status};
use ferros_core::DebuggerError;
use ferros_core::types::ThreadId;
use ferros_utils::warn;

use crate::repl::Debugger;

/// `notices` as lines, each ending with a newline; empty without any.
#[must_use]
pub fn lines(notices: &[Notice]) -> String
{
    let mut text = String::new();
    for notice in notices {
        let _ = writeln!(text, "{notice}");
    }
    text
}

impl Debugger
{
    /// The notices about the process, for the message that says it started.
    pub(crate) fn process_notices(&self) -> Vec<Notice>
    {
        self.controller.process_notices().unwrap_or_default()
    }

    /// The notices about the variables of the frame `status` has selected; none when they
    /// cannot be read.
    pub(crate) fn frame_notices(&self, status: &Status) -> Vec<Notice>
    {
        self.notices_of_frame(status, Requester::frame_notices)
    }

    /// The notices that explain why a name is no variable of the frame `status` has selected;
    /// none when they cannot be read.
    pub(crate) fn lookup_notices(&self, status: &Status) -> Vec<Notice>
    {
        self.notices_of_frame(status, Requester::lookup_notices)
    }

    fn notices_of_frame(
        &self,
        status: &Status,
        read: fn(&Requester, ThreadId, usize) -> Result<Vec<Notice>, DebuggerError>,
    ) -> Vec<Notice>
    {
        let Some(thread) = status.selected_thread else {
            return Vec::new();
        };
        read(&self.controller, thread, status.selected_frame).unwrap_or_else(|error| {
            warn!("cannot read the notices about the frame's variables: {error}");
            Vec::new()
        })
    }
}

/// What to add to the error for a name that is no variable of the frame `notices` are about:
/// that its build has no variable information, so the name may well be a variable. Empty when
/// it has.
pub fn why_not_found(notices: &[Notice]) -> String
{
    notices
        .iter()
        .find(|notice| notice.code == NoticeCode::NoVariableInfo)
        .map_or_else(String::new, |notice| format!(": {}", notice.message))
}

/// The notices a transcript already shows. The terminal UI's Console and a DAP client's debug
/// console read every stop and its variables on their own, so a warning that still holds
/// comes with each of them; the transcript says it once.
#[derive(Debug, Default)]
pub struct Shown(Vec<Notice>);

impl Shown
{
    /// The [`lines`] of the `notices` not shown before, which count as shown from now on.
    pub fn new_lines(&mut self, notices: &[Notice]) -> String
    {
        let mut text = String::new();
        for notice in notices {
            if !self.0.contains(notice) {
                self.0.push(notice.clone());
                let _ = writeln!(text, "{notice}");
            }
        }
        text
    }
}

#[cfg(test)]
pub(crate) mod tests;
