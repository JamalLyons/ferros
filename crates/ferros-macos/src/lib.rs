//! # ferros-macos
//!
//! macOS-specific debugger backend using Mach APIs. [`MacOSBackend`] implements the
//! portable [`ferros_core::spi::Backend`] trait: process control, register and memory access,
//! and stop reporting (mechanism only). The portable engine, [`ferros_core::Session`],
//! drives it and holds the policy (state machine, software breakpoint table, stack
//! traces, symbolication):
//!
//! ```rust,no_run
//! # // The crate is `#![cfg(target_os = "macos")]`, so this doctest is extracted on every
//! # // host while `MacOSBackend` only exists on macOS. The other `main` keeps the test
//! # // building where the crate is empty; on macOS this body is the one that compiles.
//! # #[cfg(target_os = "macos")]
//! # fn main() -> Result<(), ferros_core::error::DebuggerError> {
//! use ferros_core::LaunchSpec;
//!
//! let mut session = ferros_macos::new_session()?;
//! session.launch(&LaunchSpec::new("/bin/echo").arg("hello"))?;
//! let regs = session.read_registers()?;
//! println!("stopped at entry, pc = {}", regs.pc);
//! // The process keeps running after detach.
//! session.detach()?;
//! # Ok(())
//! # }
//! # #[cfg(not(target_os = "macos"))]
//! # fn main() {}
//! ```
//!
//! ## Backend behaviour
//!
//! - **Launch** uses `posix_spawn` with `POSIX_SPAWN_START_SUSPENDED`; `LaunchSpec::program`
//!   is argv\[0\], and its environment, working directory and stdio specs are honoured.
//! - **Stops**: the exception handler thread suspends the whole task (`task_suspend`)
//!   before it reports a Mach exception, so every thread is stopped when `wait` returns an
//!   event. Threads that raised exceptions at the same moment are reported together: one
//!   event each, queued for `wait` before the target runs again. `EXC_BREAKPOINT` is
//!   reported as `StopEvent::Breakpoint` with the raw pc, or as `StopEvent::SingleStep`
//!   when its codes are those of a completed hardware step. Bad access, bad instruction
//!   and arithmetic exceptions become `StopEvent::Fault`, and a held soft signal becomes
//!   `StopEvent::Signal`. A failed exception reply is returned by the next `wait` as
//!   `BackendError::Os`, and stops keep being reported.
//! - **Resume** honours every `ThreadAction`. `Step` sets the arm64 hardware single-step
//!   bit (`MDSCR_EL1.SS`) of the thread, which then executes one instruction and stops
//!   with `StopEvent::SingleStep`. `Suspend` keeps the thread `thread_suspend`ed while the
//!   others run. When that is the default and some thread runs, a thread created during
//!   the resume is held at `_thread_start` or `_start_wqthread` in `libsystem_pthread`
//!   until a later resume lets it execute that first instruction. Continuing every
//!   thread removes those traps. Before dyld publishes the library the resume
//!   breakpoints the executable entry and arms the pthread entries there, before
//!   that instruction runs. Failing to install a required trap fails the resume.
//!   While a held thread executes the restored entry, every other thread stays
//!   suspended. A software breakpoint on a pthread entry is reported, and the
//!   newborn stays suspended. `read_memory` shows the instructions under those
//!   traps, and an engine breakpoint written there survives their removal. A thread
//!   told to `Continue` is not held when it re-enters `_start_wqthread` as a reused
//!   workqueue thread: that entry instruction is emulated. On an x86-64 target, a
//!   default-`Suspend` resume that lets a thread run is `BackendError::Unsupported`.
//!   A suspended thread's stop record and any held Unix signal reply remain until a later
//!   resume lets it run; hardware exception replies are sent while the task is stopped. The next stop `wait` delivers ends that resume: the per-thread
//!   suspends are balanced and every single-step bit is cleared, so a step that did not
//!   complete is cancelled; `detach`, `kill` and drop balance them too. `Step` is not
//!   implemented on x86-64 (`BackendError::Unsupported`). `ThreadAction::Step` as the
//!   default, and threads whose start address is neither pthread entry, are outside the
//!   new-thread guarantee.
//! - **Exception ports**: attaching saves the target's exception ports and detaching
//!   restores them. The port rights each exception message carries are released.
//!   [`diagnostics`] lets tests check both.
//! - **Lifecycle**: PT_ATTACHEXC routes Unix signals through the exception port. The
//!   attach SIGSTOP is private; resume suppresses held signals unless explicitly passed.
//!   A kqueue watcher reaps exits with waitpid and reports Exited/Killed, including
//!   death while stopped. Kill terminates and reaps; detach uses PT_DETACH and restores
//!   the saved exception ports. Launched targets are killed on drop, attached ones released.
//! - **Thread ids** are Mach thread port names.
//! - **Breakpoints**: the backend keeps no breakpoint table; the engine writes trap
//!   bytes with `write_memory`, which makes code pages writable for the write.
//! - **Images**: the main executable and dyld-loaded libraries are reported (see [`images`]).
//!
//! ## Object files
//!
//! [`macho::MachOFormat`] implements the portable [`ferros_core::objfile::ObjectFormat`]
//! for Mach-O: symbol tables of code without DWARF, and the `MH_MAGIC_64` search for
//! images the loader does not list. [`new_session`] and [`session_with`] pair it with a
//! [`MacOSBackend`].
//!
//! ## Runtime
//!
//! [`runtime::MacOSRuntime`] implements [`ferros_core::runtime::TargetRuntime`]: the
//! non-local exit entries (`libunwind`'s resume, `__longjmp` in `libsystem_platform`) and
//! the xnu `_sigtramp` signal frame, and whether a `pthread_mutex_t` is held (for a
//! Rust `Mutex`'s lock state). [`new_session`] and [`session_with`] give it to the
//! session.
//!
//! ## Known gaps
//!
//! - New-thread suspension covers arm64 `libsystem_pthread` entries only. Before
//!   that image is published, the executable entry arms them once dyld has mapped it.
//!
//! This is the only crate in the workspace that talks to an operating-system API
//! and the only one allowed to use `unsafe` (for raw Mach FFI); `ferros-core` holds
//! no OS-specific code. The whole crate is macOS-only: on any other OS it compiles
//! as an empty crate.
//!
//! macOS uses the Mach microkernel, which provides debugging capabilities
//! through Mach ports and messages. Unlike Linux's `ptrace`, macOS debugging
//! is based on:
//!
//! - **Mach tasks**: Represent a process
//! - **Mach threads**: Represent threads within a task
//! - **Mach ports**: Communication channels to tasks/threads
//!
//! ## Platform Requirements
//!
//! ### Minimum macOS Version
//!
//! - **macOS 10.15 (Catalina) or later**: `launch()` uses `POSIX_SPAWN_START_SUSPENDED`
//!   (macOS 10.5+) and `posix_spawn_file_actions_addchdir_np` (macOS 10.15+) for the
//!   working directory.
//!
//! ### Architecture Support
//!
//! - **ARM64 (Apple Silicon)**: Supported (M1, M2, M3, M4, etc.)
//!   - Uses `ARM_THREAD_STATE64` flavor for register access
//! - **x86_64 (Intel Mac)**: Rejected on attach/launch (`BackendError::Unsupported`)
//!
//! Only arm64 is supported and verified: the tests run on Apple Silicon.
//!
//! ## Permissions and Entitlements
//!
//! `task_for_pid` needs the `com.apple.security.cs.debugger` entitlement, or root.
//! The documented workflow is the entitlement. Do not use `sudo` for tests or for
//! day-to-day debugging.
//!
//! ### Launch or attach
//!
//! `launch()` spawns a process suspended, so breakpoints can be set before it runs.
//! `attach()` takes a process that is already running. Both call `task_for_pid()`,
//! so both need the same permission.
//!
//! ### Sign the debugger
//!
//! Ad-hoc sign from the repository root:
//!
//! ```bash
//! just sign-debugger target/debug/ferros
//! ```
//!
//! `just install` builds a release binary, signs that copy, and installs it
//! (default `~/.cargo/bin/ferros`). A later debug rebuild does not replace it.
//!
//! The same codesign invocation is:
//!
//! ```bash
//! codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
//! ```
//!
//! `.cargo/config.toml` runs `scripts/cargo-test-runner.sh`, which signs every
//! executable Cargo invokes (`cargo test`, `cargo run`, doctests). Integration
//! tests do not need `sudo`.
//!
//! Root also satisfies `task_for_pid` for a one-off attach. It is not the
//! documented workflow, and tests must not use it.
//!
//! ## Key Mach APIs Used
//!
//! - `task_for_pid()`: Get a Mach port to a process (declared ourselves - not in mach2)
//! - `task_threads()`: Enumerate threads in a task (from `mach2` crate)
//! - `thread_get_state()`: Read thread registers (declared ourselves - not in mach2)
//! - `thread_set_state()`: Write thread registers
//! - `task_suspend()` / `task_resume()`: Stop and continue the whole task
//! - `thread_suspend()` / `thread_resume()`: Keep single threads suspended during a resume
//! - `task_swap_exception_ports()` / `mach_msg()`: Receive exceptions (`task_set_exception_ports()`
//!   restores the saved ports on detach)
//! - `posix_spawn()`: Launch processes with `POSIX_SPAWN_START_SUSPENDED` flag
//!
//! ## Dependencies
//!
//! We use a hybrid approach:
//! - **mach2 crate**: For well-maintained Mach APIs (`mach_task_self`, `task_threads`, `KERN_SUCCESS`)
//! - **libc crate**: For type definitions (`mach_port_t`, `thread_act_t`, `posix_spawnattr_t`, etc.)
//! - **ffi module**: Centralized FFI declarations for restricted functions not in mach2
//!   (`task_for_pid`, `thread_get_state`, `vm_write`, `vm_deallocate`, `posix_spawn`,
//!   `mach_port_names`, `mach_port_get_refs`)
//!
//! This gives us the best of both worlds: well-maintained APIs where available,
//! and direct control over restricted functions.
//!
//! ## References
//!
//! - [Apple Mach Kernel Programming](https://developer.apple.com/library/archive/documentation/Darwin/Conceptual/KernelProgramming/Mach/Mach.html)
//! - [XNU Kernel Source](https://github.com/apple-oss-distributions/xnu) (for `task_for_pid` implementation)
//! - [thread_get_state documentation](https://developer.apple.com/documentation/kernel/1418576-thread_get_state/)
//! - [posix_spawn documentation](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/posix_spawn.3.html)
//! - [macOS Debugging Entitlements](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.debugger)

#![cfg(target_os = "macos")]
#![allow(unsafe_code, reason = "required for raw Mach FFI")]
#![warn(missing_docs)]
// A debugger must not take its target down with it: return errors instead. Tests may
// still unwrap and panic, since a failed test is the point.
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::panic))]
// Target data is untrusted: no silent narrowing casts, and no byte-index string
// slicing that panics off a char boundary (production code only).
#![warn(clippy::cast_possible_truncation, missing_debug_implementations)]
#![cfg_attr(not(test), warn(clippy::string_slice))]

mod birth;
pub(crate) mod constants;
mod conv;
#[cfg(any(test, feature = "test-util"))]
pub mod diagnostics;
pub mod entitlement;
pub(crate) mod error;
#[cfg(feature = "test-util")]
pub mod exception;
#[cfg(not(feature = "test-util"))]
pub(crate) mod exception;
pub(crate) mod ffi;
mod file_identity;
mod fork_family;
#[cfg(feature = "test-util")]
pub mod guards;
#[cfg(not(feature = "test-util"))]
pub(crate) mod guards;
mod hash;
#[cfg(feature = "test-util")]
pub mod images;
#[cfg(not(feature = "test-util"))]
pub(crate) mod images;
#[cfg(feature = "test-util")]
pub mod launch;
#[cfg(not(feature = "test-util"))]
pub(crate) mod launch;
pub(crate) mod launch_terminal;
mod lifecycle;
#[cfg(feature = "test-util")]
pub mod macho;
#[cfg(not(feature = "test-util"))]
pub(crate) mod macho;
#[cfg(feature = "test-util")]
pub mod memory;
#[cfg(not(feature = "test-util"))]
pub(crate) mod memory;
pub mod processes;
pub mod programs;
pub mod pty;
#[cfg(feature = "test-util")]
pub mod registers;
#[cfg(not(feature = "test-util"))]
pub(crate) mod registers;
pub mod report;
pub mod resign;
pub(crate) mod runtime;
pub mod setup;
#[cfg(feature = "test-util")]
pub mod task;
#[cfg(not(feature = "test-util"))]
pub(crate) mod task;
pub mod terminal;
pub(crate) mod threads;
pub(crate) mod types;

/// The `README.md` code blocks of this crate and of `ferros-core` (whose snippet needs this
/// crate), compiled as doctests so they keep matching the API.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
#[doc = include_str!("../../ferros-core/README.md")]
mod readme_doctests
{}

pub use launch::PipeCapture;
pub use macho::{DebugInfoOptions, MachOFormat};
pub use pty::PtyCapture;
pub use runtime::MacOSRuntime;
pub use task::MacOSBackend;

/// A [`ferros_core::Session`] with no process on a new [`MacOSBackend`], reading images
/// as Mach-O ([`MachOFormat`]) with the macOS runtime ([`MacOSRuntime`]).
///
/// # Errors
/// The error from [`MacOSBackend::new`].
pub fn new_session() -> ferros_core::Result<ferros_core::Session>
{
    Ok(session_with(MacOSBackend::new()?))
}

/// A [`ferros_core::Session`] driving `backend`, which the caller may have prepared first
/// (for example to keep a test hook handle of it), reading images as Mach-O with the
/// macOS runtime.
#[must_use]
pub fn session_with(backend: MacOSBackend) -> ferros_core::Session
{
    ferros_core::Session::new(Box::new(backend), MachOFormat::shared()).with_runtime(MacOSRuntime::shared())
}
