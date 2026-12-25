//! Replaces its program with another one (macOS).
//!
//! `exec_program <how> <program> [args...]`; `how` is:
//!
//! - `exec`: `CommandExt::exec`, on marker `call_exec`.
//! - `setexec`: `posix_spawn` with `POSIX_SPAWN_SETEXEC`, as Homebrew's `python3` does.
//! - `blocked`: as `exec`, with every signal blocked, which the new program inherits.
//! - `thread`: a second thread calls `exec` while two more call `tick` (marker `in_tick`) in a
//!   loop and `main` waits.
//! - `gated <gate file>`: waits until the file exists, then as `exec`: the full form is
//!   `exec_program gated <gate file> <program> [args...]`.
//!
//! When the program cannot be started, it prints `exec failed` and calls `old_program`
//! (marker `old_program`), then exits with status 3.
#[cfg(target_os = "macos")]
fn main()
{
    let mut args = std::env::args().skip(1);
    let how = args.next().expect("how to replace the program");
    if how == "gated" {
        let gate = std::path::PathBuf::from(args.next().expect("a gate file"));
        while !gate.exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let program = args.next().expect("a program");
    let args: Vec<String> = args.collect();
    println!("before exec");
    match how.as_str() {
        "exec" | "gated" => exec(&program, &args),
        "blocked" => {
            // SAFETY: both sets are initialized before use; only this thread's mask changes.
            unsafe {
                let mut signals = std::mem::zeroed();
                libc::sigfillset(&raw mut signals);
                libc::pthread_sigmask(libc::SIG_BLOCK, &raw const signals, std::ptr::null_mut());
            }
            exec(&program, &args);
        }
        "setexec" => set_exec(&program, &args),
        "thread" => {
            for _ in 0..2 {
                std::thread::spawn(|| {
                    let mut ticks = 0_u64;
                    loop {
                        ticks = tick(ticks);
                    }
                });
            }
            std::thread::spawn(move || exec(&program, &args))
                .join()
                .expect("the exec thread");
        }
        other => panic!("unknown way to exec {other:?}"),
    }
    println!("exec failed");
    old_program();
    std::process::exit(3);
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn exec(program: &str, args: &[String])
{
    use std::os::unix::process::CommandExt;

    let error = std::process::Command::new(program).args(args).exec(); // BREAK: call_exec
    println!("{error}");
}

#[cfg(target_os = "macos")]
fn set_exec(program: &str, args: &[String])
{
    use std::ffi::CString;

    unsafe extern "C" {
        static environ: *const *mut libc::c_char;
    }

    let strings: Vec<CString> = std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .map(|arg| CString::new(arg).expect("no NUL"))
        .collect();
    let mut pointers: Vec<*mut libc::c_char> = strings.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    pointers.push(std::ptr::null_mut());
    let mut pid = 0;
    let mut attributes = std::ptr::null_mut();
    // SAFETY: the attributes are initialized before use, and every pointer lives past the
    // call, which returns only when it fails.
    let error = unsafe {
        libc::posix_spawnattr_init(&raw mut attributes);
        #[allow(clippy::cast_possible_truncation, reason = "a flag below 16 bits")]
        libc::posix_spawnattr_setflags(&raw mut attributes, libc::POSIX_SPAWN_SETEXEC as libc::c_short);
        libc::posix_spawn(
            &raw mut pid,
            strings[0].as_ptr(),
            std::ptr::null(),
            &raw const attributes,
            pointers.as_ptr(),
            environ,
        )
    };
    println!("{}", std::io::Error::from_raw_os_error(error));
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn tick(ticks: u64) -> u64
{
    std::hint::black_box(ticks).wrapping_add(1) // BREAK: in_tick
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn old_program()
{
    println!("still the old program"); // BREAK: old_program
}
