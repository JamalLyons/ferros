//! # ferros-sdk
//!
//! Host-native entry point for embedding Ferros (ADR 0002).
//!
//! `ferros-sdk` re-exports [`ferros_controller`] (`pub use ferros_controller::*`) and adds
//! one-call constructors that wire the current operating system's debugger backend, object
//! format, target runtime, and stdio capture. Callers depend only on `ferros-sdk`, write no
//! `#[cfg(target_os = ...)]` of their own, and compile on every operating system: on
//! platforms without a Ferros backend yet, the constructors return an unsupported error
//! naming [`std::env::consts::OS`].
//!
//! ## Example
//!
//! Launch a binary, stop at a breakpoint, step over one line, and print its locals:
//!
//! ```no_run
//! use ferros_sdk::{BreakpointLocation, LaunchSpec, Target};
//!
//! fn main() -> ferros_sdk::Result<()>
//! {
//!     let controller = ferros_sdk::native()?;
//!     controller.start(Target::Launch(LaunchSpec::new("/path/to/binary")))?;
//!     controller.set_breakpoint(BreakpointLocation::Function("callee".into()))?;
//!     controller.continue_and_wait(None)?;
//!     controller.step_over_and_wait(None)?;
//!     for local in controller.locals()? {
//!         println!("{} = {}", local.name, local.text);
//!     }
//!     Ok(())
//! }
//! ```
//!
//! ## Platform support
//!
//! - **macOS (Apple Silicon / arm64)**: backed by `ferros-macos` (Mach backend, native
//!   object format, macOS runtime, and pipe stdio capture). Debugging another process
//!   requires the `com.apple.security.cs.debugger` entitlement (see
//!   [Signing and permissions](https://ferros.jamallyons.com/docs/signing/)).
//! - **Other operating systems**: compiles cleanly; [`native`], [`native_with`],
//!   [`native_capturing`], and [`native_session`] return
//!   [`DebuggerError::Backend`]`(`[`BackendError::Unsupported`]`(_))`, and
//!   [`native_stdio_capture`] returns [`io::ErrorKind::Unsupported`].
//!
//! ## Recording a trace
//!
//! The constructors here do not read `FERROS_RECORD_TRACE`; only the `ferros` CLI does.
//! To record a JSONL backend trace for a bug report, wrap the platform backend in
//! `ferros_core::backend::record::RecordingBackend` (`ferros-core`'s `record` feature),
//! build the [`Session`] yourself, and pass it to [`Controller::spawn`]. The crate README
//! shows how.

#![warn(missing_docs)]
// A debugger must not take its target down with it: return errors instead. Tests may
// still unwrap and panic, since a failed test is the point.
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::panic))]
#![forbid(unsafe_code)]

use std::io;

pub use ferros_controller::*;

/// Spawn a host-native [`Controller`] with default [`ControllerOptions`] and
/// inherited stdio (no output capture).
///
/// # Errors
///
/// Returns [`DebuggerError::Backend`] with [`BackendError::Unsupported`] on operating
/// systems without a Ferros backend, any backend initialization error, or
/// [`DebuggerError::Io`] if the controller worker thread cannot be spawned.
pub fn native() -> ferros_controller::Result<Controller>
{
    native_with(ControllerOptions::default())
}

/// Spawn a host-native [`Controller`] with custom [`ControllerOptions`] and
/// inherited stdio (no output capture).
///
/// # Errors
///
/// Returns [`DebuggerError::Backend`] with [`BackendError::Unsupported`] on operating
/// systems without a Ferros backend, any backend initialization error, or
/// [`DebuggerError::Io`] if the controller worker thread cannot be spawned.
pub fn native_with(options: ControllerOptions) -> ferros_controller::Result<Controller>
{
    Controller::spawn(native_session()?, options)
}

/// Spawn a host-native [`Controller`] with custom [`ControllerOptions`] and
/// host stdio capture ([`ControllerEvent::Output`]).
///
/// # Errors
///
/// Returns [`DebuggerError::Backend`] with [`BackendError::Unsupported`] on operating
/// systems without a Ferros backend, any backend initialization or stdio-capture setup
/// error, or [`DebuggerError::Io`] if the controller worker thread cannot be spawned.
pub fn native_capturing(options: ControllerOptions) -> ferros_controller::Result<Controller>
{
    let session = native_session()?;
    let capture = native_stdio_capture().map_err(DebuggerError::Io)?;
    Controller::spawn_capturing(session, options, capture)
}

/// Construct a host-native [`Session`] (backend, object format, and target runtime).
///
/// # Errors
///
/// On macOS, returns any error from initializing the Mach backend. On any other
/// operating system, returns [`DebuggerError::Backend`] with
/// [`BackendError::Unsupported`] naming [`std::env::consts::OS`].
pub fn native_session() -> ferros_controller::Result<Session>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::new_session()
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(DebuggerError::Backend(BackendError::Unsupported(format!(
            "no debugger backend for platform: {}",
            std::env::consts::OS
        ))))
    }
}

/// Construct a host-native [`StdioCapture`] implementation.
///
/// # Errors
///
/// On any operating system without stdio capture support, returns an
/// [`io::ErrorKind::Unsupported`] error naming [`std::env::consts::OS`].
pub fn native_stdio_capture() -> io::Result<Box<dyn StdioCapture>>
{
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(ferros_macos::PipeCapture::new()))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("capturing program output is not supported on {}", std::env::consts::OS),
        ))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn native_constructors_succeed_on_macos()
    {
        let controller = native().expect("native()");
        assert_eq!(controller.status().expect("status").state, SessionState::NotStarted);
        drop(controller);

        let controller = native_with(ControllerOptions::default()).expect("native_with()");
        assert_eq!(controller.status().expect("status").state, SessionState::NotStarted);
        drop(controller);

        let controller = native_capturing(ControllerOptions::default()).expect("native_capturing()");
        assert_eq!(controller.status().expect("status").state, SessionState::NotStarted);
        drop(controller);

        let session = native_session().expect("native_session()");
        assert_eq!(session.state(), SessionState::NotStarted);

        let _capture = native_stdio_capture().expect("native_stdio_capture()");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn native_constructors_return_unsupported_off_macos()
    {
        let os = std::env::consts::OS;
        let errors: Vec<Box<dyn Fn() -> DebuggerError>> = vec![
            Box::new(|| native().unwrap_err()),
            Box::new(|| native_with(ControllerOptions::default()).unwrap_err()),
            Box::new(|| native_capturing(ControllerOptions::default()).unwrap_err()),
            Box::new(|| native_session().unwrap_err()),
        ];
        for err in errors {
            match err() {
                DebuggerError::Backend(BackendError::Unsupported(msg)) => {
                    assert!(msg.contains(os), "expected OS `{os}` in message: {msg}");
                }
                other => panic!("expected BackendError::Unsupported, got {other:?}"),
            }
        }

        let err = native_stdio_capture().err().expect("expected unsupported io error");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(err.to_string().contains(os), "expected OS `{os}` in error: {err}");
    }
}
