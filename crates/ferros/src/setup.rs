//! `ferros setup`: sign this binary with the debugger entitlement (issue #1108).
//!
//! The signing itself is platform code ([`crate::platform::sign_self`]); this module only
//! words the result.

use std::io::Write;
use std::process::ExitCode;

use crate::platform::{self, SetupOutcome};

/// Run `ferros setup`, writing the outcome to `out` or the error to `err`.
pub fn run(out: &mut impl Write, err: &mut impl Write) -> ExitCode
{
    match platform::sign_self() {
        Ok(outcome) => {
            let _ = writeln!(out, "{}", message(&outcome));
            ExitCode::SUCCESS
        }
        Err(error) => {
            let _ = writeln!(err, "error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The line `ferros setup` prints for `outcome`.
fn message(outcome: &SetupOutcome) -> String
{
    match outcome {
        SetupOutcome::AlreadySigned(path) => format!(
            "{} already has the debugger entitlement (com.apple.security.cs.debugger); nothing to do",
            path.display()
        ),
        SetupOutcome::Signed(path) => format!(
            "signed {} with the debugger entitlement (com.apple.security.cs.debugger); run `ferros report` to check the \
             setup",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests
{
    use std::path::PathBuf;

    use super::{SetupOutcome, message};

    #[test]
    fn messages_name_the_binary_and_whether_anything_changed()
    {
        let path = PathBuf::from("/Users/alice/.cargo/bin/ferros");
        let signed = message(&SetupOutcome::Signed(path.clone()));
        assert!(signed.starts_with("signed /Users/alice/.cargo/bin/ferros "), "{signed}");
        let again = message(&SetupOutcome::AlreadySigned(path));
        assert!(again.contains("nothing to do"), "{again}");
    }
}
