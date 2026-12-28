//! The engine's notices in the Console: warnings about the process, a stop and the selected
//! frame's variables, which the panes read without a command line that could print them. Each
//! is one `note:` line, the first time it holds ([`Shown`](crate::notices::Shown)).

use std::path::Path;

use ferros_controller::{Notice, NoticeCode, Status, StopDetails};

use super::Serve;
use crate::tui::msg::{ConsoleText, Update};
use crate::tui::panes::source::program_roots;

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
        let mut stop = details.notices.clone();
        if stop.iter().any(|notice| notice.code == NoticeCode::SourceNotFound) && self.finds_source(details, status) {
            stop.retain(|notice| notice.code != NoticeCode::SourceNotFound);
        }
        self.note(&stop);
        let notices = self.debugger.frame_notices(status);
        self.note(&notices);
    }

    /// Whether the Source pane shows the file of a stop that the engine found no file for: the
    /// pane looks for a relative path in the program's own directories too ([`program_roots`]).
    fn finds_source(&self, details: &StopDetails, status: &Status) -> bool
    {
        let images = self.debugger.controller.images().unwrap_or_default();
        let roots = program_roots(status.target.as_ref(), &images);
        let file = details.position.file.as_deref().map(Path::new);
        file.zip(roots.first()).is_some_and(|(file, root)| root.join(file).is_file())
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
