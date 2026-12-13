//! The driver's half of the open-file picker ([`super::super::picker`]): reading every source
//! file and function with line information ([`Cmd::Listing`]).
//!
//! [`Cmd::Listing`]: crate::tui::msg::Cmd::Listing

use ferros_controller::{Controller, DebuggerError};

use super::super::msg::{Listing, Update};
use super::super::picker::{LIMIT, NOT_STOPPED};

/// Read at most [`LIMIT`] files and [`LIMIT`] functions, stamped with the stop they were
/// read at. A program that is not stopped answers with a message.
pub fn read(controller: &Controller) -> Update
{
    let stop_generation = match controller.status() {
        Ok(status) => status.stop_generation,
        Err(error) => return Update::Message(format!("cannot list files and functions: {error}")),
    };
    let listing = controller.source_files(None, 0, LIMIT).and_then(|(files_total, files)| {
        let (functions_total, functions) = controller.functions(None, 0, LIMIT)?;
        Ok(Listing {
            files,
            functions,
            total: files_total + functions_total,
        })
    });
    match listing {
        Ok(listing) => Update::Listing {
            stop_generation,
            listing: Ok(listing),
        },
        Err(DebuggerError::NotStopped) => Update::Message(NOT_STOPPED.to_owned()),
        Err(error) => Update::Listing {
            stop_generation,
            listing: Err(error.to_string()),
        },
    }
}
