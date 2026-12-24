//! Starts child processes that reach code the parent has breakpoints in (macOS).
//!
//! The first argument picks what the child does; the parent waits for it, prints
//! `child status: <status>` and calls `hit_me("parent")`.
//!
//! - `fork`: a forked child calls `hit_me("child")` and exits with status 7. The fork is on
//!   marker `call_fork`, the next line both processes run on `after_fork`.
//! - `fork-peer`: the same, while a second thread of the parent counts; after the child
//!   has ended the parent waits for that thread to count further and prints `peer ran on`.
//! - `fork-gated <file>`: the same as `fork`, but the parent prints `forked` and the child
//!   waits for the test to write to the file before it calls `hit_me`.
//! - `fork-thread`: the forked child starts a thread, which calls `hit_me("child thread")`.
//! - `pre-exec`: `std::process::Command` with a `pre_exec` closure that calls
//!   `hit_me("pre_exec")`, starting this program again with `exec-child`.
//! - `crash`: `std::process::Command` without a closure, starting this program again with
//!   `crash-child`, which ends itself with a trap instruction.
#[cfg(target_os = "macos")]
fn main()
{
    let mode = std::env::args().nth(1).expect("a mode argument");
    match mode.as_str() {
        "exec-child" => {
            println!("exec child ran");
            std::process::exit(7);
        }
        "crash-child" => crash(),
        "fork" => fork_and_wait(|| hit_me("child")),
        "fork-peer" => with_counting_peer(|| fork_and_wait(|| hit_me("child"))),
        "fork-gated" => fork_and_wait(|| {
            let gate = std::env::args().nth(2).expect("a gate file");
            while std::fs::read(&gate).map_or(true, |bytes| bytes.is_empty()) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            hit_me("child");
        }),
        "fork-thread" => fork_and_wait(|| {
            std::thread::spawn(|| hit_me("child thread"))
                .join()
                .expect("the child's thread");
        }),
        "pre-exec" => run_command("exec-child", true),
        "crash" => run_command("crash-child", false),
        other => panic!("unknown mode {other:?}"),
    }
    hit_me("parent");
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[inline(never)]
fn hit_me(who: &str)
{
    println!("hit_me: {who}"); // BREAK: in_hit_me
}

/// Fork, run `child` in the child, which then exits with status 7, and print its status.
#[cfg(target_os = "macos")]
#[inline(never)]
fn fork_and_wait(child: impl FnOnce())
{
    use std::os::unix::process::ExitStatusExt;

    // SAFETY: at most a counting thread runs beside this one, and it holds no lock the
    // child needs.
    let pid = unsafe { libc::fork() }; // BREAK: call_fork
    let in_child = std::hint::black_box(pid) == 0; // BREAK: after_fork
    if in_child {
        child();
        // SAFETY: ends the child without running the parent's exit handlers.
        unsafe { libc::_exit(7) }
    }
    assert!(pid > 0, "fork: {}", std::io::Error::last_os_error());
    println!("forked");
    let mut status = 0;
    // SAFETY: `status` is writable; a stop signal of the debugger can interrupt the wait.
    while unsafe { libc::waitpid(pid, &raw mut status, 0) } != pid {
        let error = std::io::Error::last_os_error();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "waitpid: {error}");
    }
    println!("child status: {}", std::process::ExitStatus::from_raw(status));
}

/// Run `body` while another thread counts, then wait for it to count further.
#[cfg(target_os = "macos")]
fn with_counting_peer(body: impl FnOnce())
{
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNT: AtomicU64 = AtomicU64::new(0);
    let wait_past = |count: u64| {
        while COUNT.load(Ordering::Relaxed) <= count {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    std::thread::spawn(|| {
        loop {
            COUNT.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    wait_past(0);
    body();
    wait_past(COUNT.load(Ordering::Relaxed));
    println!("peer ran on");
}

/// Start this program again with `mode` and print its status.
#[cfg(target_os = "macos")]
fn run_command(mode: &str, with_closure: bool)
{
    use std::os::unix::process::CommandExt;

    let mut command = std::process::Command::new(std::env::current_exe().expect("this program"));
    command.arg(mode);
    if with_closure {
        // SAFETY: this program has one thread, so the closure may print.
        unsafe {
            command.pre_exec(|| {
                hit_me("pre_exec");
                Ok(())
            });
        }
    }
    println!("child status: {}", command.status().expect("run the child"));
}

/// End this process with SIGTRAP.
#[cfg(target_os = "macos")]
fn crash() -> !
{
    // SAFETY: a trap instruction touches no memory.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        std::arch::asm!("brk #1");
    }
    std::process::abort()
}
