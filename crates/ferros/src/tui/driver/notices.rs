//! The engine's notices in the Console: warnings about the process, a stop and the selected
//! frame's variables, which the panes read without a command line that could print them. Each
//! is one `note:` line, the first time it holds ([`Shown`](crate::notices::Shown)).

use ferros_controller::{Notice, Status, StopDetails};

use super::Serve;
use crate::tui::msg::{ConsoleText, Update};

impl Serve
{
    /// Log the notices about the process: at the start and after a relaunch.
    pub(super) fn note_process(&mut self)
    {
        let notices = self.debugger.process_notices();
        self.note(&notices);
    }

    /// Log the notices about a stop, then those about the variables of the frame it selected.
    pub(super) fn note_stop(&mut self, details: &StopDetails, status: &Status)
    {
        self.note(&details.notices);
        let notices = self.debugger.frame_notices(status);
        self.note(&notices);
    }

    /// Log the `notices` the Console does not show yet.
    pub(super) fn note(&mut self, notices: &[Notice])
    {
        let output = self.shown.new_lines(notices);
        if !output.is_empty() {
            self.send(Update::Console(ConsoleText {
                output,
                ..ConsoleText::default()
            }));
        }
    }
}
