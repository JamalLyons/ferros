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
//! - `fork-handler`: the forked child sets an exception port of its own for bad accesses, calls
//!   `hit_me("child")` and prints `own handler kept: <bool>`.
//! - `own-handler`: no child; sets that exception port in this process and prints the same
//!   line 200 ms later.
//! - `pre-exec`: `std::process::Command` with a `pre_exec` closure that calls
//!   `hit_me("pre_exec")`, starting this program again with `exec-child`.
//! - `outlive <shape> <directory>`: children that go on after the parent. Each writes its pid
//!   to `started-<name>`, waits for the file `go`, calls `hit_me` and writes `ended-<name>`.
//!   The shape `family` starts `child-0`, `child-1` and `grandchild`, a child of `child-1`;
//!   `visited` starts `child-0`, which calls `hit_me` once before it waits too;
//!   `daemon` forks twice with `setsid`, as daemons do, which leaves `daemon`; `storm` forks a
//!   child every 2 ms, which append a byte to the files `started` and `ended` instead. The
//!   parent writes `forked`, waits for the file `exit` and exits with 0. With `outlive-exec` it
//!   starts this program again with `exec-child` instead of exiting. With `outlive-gated` it
//!   first waits for the file `fork`, so that a debugger can attach.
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
        "fork-handler" => fork_and_wait(|| {
            let port = own_exception_port::install();
            hit_me("child");
            println!("own handler kept: {}", own_exception_port::current() == port);
        }),
        "own-handler" => {
            let port = own_exception_port::install();
            std::thread::sleep(std::time::Duration::from_millis(200));
            println!("own handler kept: {}", own_exception_port::current() == port);
        }
        "outlive" | "outlive-gated" => {
            outlive::run();
            std::process::exit(0);
        }
        "outlive-exec" => {
            use std::os::unix::process::CommandExt;
            outlive::run();
            let program = std::env::current_exe().expect("this program");
            panic!("exec: {}", std::process::Command::new(program).arg("exec-child").exec());
        }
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
    use std::io::Write;
    // Nobody may be left to read the output of a child that outlives the parent.
    let _ = writeln!(std::io::stdout(), "hit_me: {who}"); // BREAK: in_hit_me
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

/// Children that go on after the parent.
#[cfg(target_os = "macos")]
mod outlive
{
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// Start the children of the shape in the second argument and wait for `exit`.
    pub fn run()
    {
        let shape = std::env::args().nth(2).expect("a shape");
        let directory = PathBuf::from(std::env::args().nth(3).expect("a directory"));
        if std::env::args().nth(1).as_deref() == Some("outlive-gated") {
            wait_for(&directory, "fork");
        }
        let started = match shape.as_str() {
            "family" => {
                fork(|| child(&directory, "child-0"));
                fork(|| {
                    fork(|| child(&directory, "grandchild"));
                    child(&directory, "child-1");
                });
                &["child-0", "child-1", "grandchild"][..]
            }
            "visited" => {
                fork(|| {
                    super::hit_me("first");
                    child(&directory, "child-0");
                });
                &["child-0"]
            }
            "daemon" => {
                fork(|| {
                    // SAFETY: takes no pointers.
                    assert_ne!(unsafe { libc::setsid() }, -1, "setsid");
                    fork(|| child(&directory, "daemon"));
                });
                &["daemon"]
            }
            "storm" => {
                write(&directory, "forked");
                while !directory.join("exit").exists() {
                    fork(|| {
                        append(&directory, "started");
                        wait_for(&directory, "go");
                        super::hit_me("storm");
                        append(&directory, "ended");
                    });
                    std::thread::sleep(Duration::from_millis(2));
                }
                return;
            }
            other => panic!("unknown shape {other:?}"),
        };
        for name in started {
            wait_for(&directory, &format!("started-{name}"));
        }
        write(&directory, "forked");
        wait_for(&directory, "exit");
    }

    /// Run `body` in a child, which then ends.
    fn fork(body: impl FnOnce())
    {
        // SAFETY: this program has one thread.
        let pid = unsafe { libc::fork() };
        assert_ne!(pid, -1, "fork: {}", std::io::Error::last_os_error());
        if pid == 0 {
            body();
            // SAFETY: ends the child without running the parent's exit handlers.
            unsafe { libc::_exit(0) }
        }
    }

    fn child(directory: &Path, name: &str)
    {
        write(directory, &format!("started-{name}"));
        wait_for(directory, "go");
        super::hit_me(name);
        write(directory, &format!("ended-{name}"));
    }

    /// Write this process's pid to `name`, which appears with its content.
    fn write(directory: &Path, name: &str)
    {
        let pid = std::process::id().to_string();
        let partial = directory.join(format!("{name}.partial"));
        std::fs::write(&partial, pid).expect("write a file");
        std::fs::rename(partial, directory.join(name)).expect("name the file");
    }

    fn append(directory: &Path, name: &str)
    {
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.create(true).append(true).open(directory.join(name)).expect("open");
        file.write_all(b".").expect("append");
    }

    /// The limit ends a child that nobody will let go any more.
    fn wait_for(directory: &Path, name: &str)
    {
        let start = Instant::now();
        while !directory.join(name).exists() {
            assert!(start.elapsed() < Duration::from_secs(60), "no file {name}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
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

/// An exception port this process sets on itself, as an in-process crash reporter does.
#[cfg(target_os = "macos")]
mod own_exception_port
{
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_port_allocate(task: u32, right: u32, name: *mut u32) -> i32;
        fn mach_port_insert_right(task: u32, name: u32, port: u32, kind: u32) -> i32;
        fn task_set_exception_ports(task: u32, mask: u32, port: u32, behavior: i32, flavor: i32) -> i32;
        fn task_get_exception_ports(
            task: u32,
            mask: u32,
            masks: *mut u32,
            count: *mut u32,
            ports: *mut u32,
            behaviors: *mut i32,
            flavors: *mut i32,
        ) -> i32;
    }

    const EXC_MASK_BAD_ACCESS: u32 = 1 << 1;
    const EXCEPTION_DEFAULT: i32 = 1;
    const MACH_PORT_RIGHT_RECEIVE: u32 = 1;
    const MACH_MSG_TYPE_MAKE_SEND: u32 = 20;

    /// Set a new port for bad accesses and return its name.
    pub fn install() -> u32
    {
        let mut port = 0;
        // SAFETY: `port` is writable, and every call names this process's own task.
        unsafe {
            let task = mach_task_self_;
            assert_eq!(mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &raw mut port), 0);
            assert_eq!(mach_port_insert_right(task, port, port, MACH_MSG_TYPE_MAKE_SEND), 0);
            assert_eq!(
                task_set_exception_ports(task, EXC_MASK_BAD_ACCESS, port, EXCEPTION_DEFAULT, 0),
                0
            );
        }
        port
    }

    /// The port now set for bad accesses.
    pub fn current() -> u32
    {
        // One exception type has one entry.
        let (mut mask, mut port, mut behavior, mut flavor) = (0, 0, 0, 0);
        let mut count = 1;
        // SAFETY: every out-pointer has room for the `count` of one entry.
        let kr = unsafe {
            task_get_exception_ports(
                mach_task_self_,
                EXC_MASK_BAD_ACCESS,
                &raw mut mask,
                &raw mut count,
                &raw mut port,
                &raw mut behavior,
                &raw mut flavor,
            )
        };
        assert_eq!((kr, count), (0, 1));
        port
    }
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
