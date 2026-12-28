//! Process lifecycle through `ferros_core::Session` on the macOS backend.
#![cfg(target_os = "macos")]

mod attached_drop;
mod detach;
mod exec;
mod faults;
mod holder;
mod launch_exit;
mod passed_signals;
mod signals;
pub(crate) mod termination;

use std::process::Command;
use std::time::Duration;

use ferros_tests::harness;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(5);
// Darwin signal numbers; the test harness deliberately uses no raw FFI.
pub(crate) const SIGUSR1: i32 = 30;
pub(crate) const SIGKILL: i32 = 9;

pub(crate) fn signal(pid: u32, name: &str)
{
    assert!(
        Command::new("/bin/kill")
            .args([name, &pid.to_string()])
            .status()
            .expect("kill command")
            .success()
    );
}

/// A program that calls `exec` ends as the new program does (issue #1394).
#[test]
fn exec_keeps_the_program_alive()
{
    exec::with_every_kind_of_old_site();
}

/// A crash names the address the program could not access apart from the code that tried
/// (issue #1401).
#[test]
fn fault_reports_the_accessed_address()
{
    faults::each_bad_access_names_its_address();
}

pub(crate) fn assert_reaped(pid: u32)
{
    assert!(
        harness::wait_until_gone(pid, TIMEOUT),
        "pid {pid} still exists (possibly a zombie)"
    );
}

pub(crate) use ferros_tests::harness::process_state;
