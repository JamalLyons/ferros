//! Support helpers for standalone Ferros debuggee fixtures.
//!
//! Keeping these POSIX signal, thread-identity, and raw-syscall helpers inside
//! `ferros-fixtures` avoids any dependency on `ferros-macos` or `ferros-core`, so
//! editing the debugger engine never relinks a fixture binary.

/// Fixture-side POSIX signal and thread helpers (macOS only).
#[cfg(target_os = "macos")]
pub mod diagnostics
{
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static SIGCONT_OBSERVED: AtomicBool = AtomicBool::new(false);

    extern "C" fn observe_sigcont(_: libc::c_int)
    {
        SIGCONT_OBSERVED.store(true, Ordering::Relaxed);
    }

    /// Install the integration fixture's SIGCONT observer in the calling process.
    ///
    /// # Errors
    /// Returns the OS error if the handler could not be installed.
    #[allow(
        clippy::fn_to_numeric_cast_any,
        reason = "libc::sighandler_t is an integer typedef for a C function pointer"
    )]
    pub fn install_sigcont_observer() -> std::io::Result<()>
    {
        // SAFETY: the static handler has C ABI and performs only a lock-free atomic store.
        if unsafe { libc::signal(libc::SIGCONT, observe_sigcont as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Whether the fixture's SIGCONT handler has run.
    #[must_use]
    pub fn sigcont_observed() -> bool
    {
        SIGCONT_OBSERVED.load(Ordering::Relaxed)
    }

    /// Move the calling process into a new process group of its own (#319).
    ///
    /// # Errors
    /// Returns the OS error of `setpgid`.
    pub fn enter_own_process_group() -> std::io::Result<()>
    {
        // SAFETY: `setpgid` takes plain integers; 0, 0 names the caller and a new group.
        if unsafe { libc::setpgid(0, 0) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    static SIGTSTP_OBSERVED: AtomicBool = AtomicBool::new(false);

    extern "C" fn observe_sigtstp(_: libc::c_int)
    {
        SIGTSTP_OBSERVED.store(true, Ordering::Relaxed);
    }

    /// Install a SIGTSTP handler that only records that it ran (#319).
    ///
    /// # Errors
    /// Returns the OS error if the handler could not be installed.
    #[allow(
        clippy::fn_to_numeric_cast_any,
        reason = "libc::sighandler_t is an integer typedef for a C function pointer"
    )]
    pub fn install_sigtstp_observer() -> std::io::Result<()>
    {
        // SAFETY: the static handler has C ABI and performs only a lock-free atomic store.
        if unsafe { libc::signal(libc::SIGTSTP, observe_sigtstp as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Whether the fixture's SIGTSTP handler has run.
    #[must_use]
    pub fn sigtstp_observed() -> bool
    {
        SIGTSTP_OBSERVED.load(Ordering::Relaxed)
    }

    static SIGUSR1_OBSERVED: AtomicBool = AtomicBool::new(false);
    static SIGNAL_THREADS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
    static SIGNAL_HANDLED: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn observe_sigusr1(_: libc::c_int)
    {
        SIGUSR1_OBSERVED.store(true, Ordering::Relaxed);
        // SAFETY: pthread_self only reads the calling thread identity. The handler
        // otherwise performs lock-free atomic accesses, never allocates or locks.
        let current = unsafe { libc::pthread_self() } as usize;
        for (slot, thread) in SIGNAL_THREADS.iter().enumerate() {
            if thread.load(Ordering::Relaxed) == current {
                SIGNAL_HANDLED.fetch_or(1 << slot, Ordering::Relaxed);
            }
        }
    }

    /// Install the SIGUSR1 observer used by the signal-tracing fixtures.
    ///
    /// # Errors
    /// Returns the OS error if the handler could not be installed.
    #[allow(
        clippy::fn_to_numeric_cast_any,
        reason = "libc::sighandler_t is an integer typedef for a C function pointer"
    )]
    pub fn install_sigusr1_observer() -> std::io::Result<()>
    {
        // SAFETY: the static handler only performs an atomic store.
        if unsafe { libc::signal(libc::SIGUSR1, observe_sigusr1 as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Whether the fixture handled SIGUSR1.
    #[must_use]
    pub fn sigusr1_observed() -> bool
    {
        SIGUSR1_OBSERVED.load(Ordering::Relaxed)
    }

    /// Register a fixture worker's identity for the SIGUSR1 observer.
    pub fn register_signal_worker(slot: usize)
    {
        // SAFETY: pthread_self returns the calling thread's opaque identity.
        SIGNAL_THREADS[slot].store(unsafe { libc::pthread_self() } as usize, Ordering::Relaxed);
    }

    /// Bitset of registered workers whose SIGUSR1 handler ran.
    #[must_use]
    pub fn signal_workers_handled() -> usize
    {
        SIGNAL_HANDLED.load(Ordering::Relaxed)
    }

    /// Install `handler` for SIGUSR1 in the calling process, so a fixture can own the
    /// handler a test stops in. The handler must stay async-signal-safe.
    ///
    /// # Errors
    /// Returns the OS error if the handler could not be installed.
    #[allow(
        clippy::fn_to_numeric_cast_any,
        reason = "libc::sighandler_t is an integer typedef for a C function pointer"
    )]
    pub fn install_sigusr1_handler(handler: extern "C" fn(libc::c_int)) -> std::io::Result<()>
    {
        // SAFETY: `handler` is a plain C-ABI function; installing it changes only this
        // process's disposition for SIGUSR1.
        if unsafe { libc::signal(libc::SIGUSR1, handler as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// SIGCHLD, SIGURG and SIGWINCH handled since [`count_harmless_signals`].
    static HARMLESS: [std::sync::atomic::AtomicU32; 3] = [const { std::sync::atomic::AtomicU32::new(0) }; 3];

    extern "C" fn count_harmless(signal: libc::c_int)
    {
        let slot = match signal {
            libc::SIGCHLD => 0,
            libc::SIGURG => 1,
            _ => 2,
        };
        HARMLESS[slot].fetch_add(1, Ordering::Relaxed);
    }

    /// Count every SIGCHLD, SIGURG and SIGWINCH the calling process gets.
    ///
    /// # Errors
    /// Returns the OS error if a handler could not be installed.
    #[allow(
        clippy::fn_to_numeric_cast_any,
        reason = "libc::sighandler_t is an integer typedef for a C function pointer"
    )]
    pub fn count_harmless_signals() -> std::io::Result<()>
    {
        for signal in [libc::SIGCHLD, libc::SIGURG, libc::SIGWINCH] {
            // SAFETY: the handler only touches atomics; installing it changes only this
            // process's disposition for the signal.
            if unsafe { libc::signal(signal, count_harmless as *const () as libc::sighandler_t) } == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// How many SIGCHLD, SIGURG and SIGWINCH the handlers of [`count_harmless_signals`] got.
    #[must_use]
    pub fn harmless_signals() -> [u32; 3]
    {
        [0, 1, 2].map(|slot| HARMLESS[slot].load(Ordering::Relaxed))
    }

    /// Raise SIGURG, then SIGWINCH, at the calling thread.
    ///
    /// # Errors
    /// Returns the OS error if a signal could not be raised.
    pub fn raise_sigurg_and_sigwinch() -> std::io::Result<()>
    {
        for signal in [libc::SIGURG, libc::SIGWINCH] {
            // SAFETY: raising a signal whose default action is to ignore it.
            if unsafe { libc::raise(signal) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// Install `handler` for SIGUSR1 to run on an alternate signal stack (`sigaltstack` and
    /// `SA_ONSTACK`), then call `run`.
    #[inline(never)]
    #[allow(
        clippy::fn_to_numeric_cast_any,
        clippy::large_stack_arrays,
        reason = "libc::sighandler_t is an integer typedef and SIGSTKSZ is the alternate signal stack buffer"
    )]
    pub fn run_with_sigusr1_on_alternate_stack(handler: extern "C" fn(libc::c_int), run: fn() -> !) -> std::io::Error
    {
        struct Restore
        {
            stack: libc::stack_t,
            action: Option<libc::sigaction>,
        }

        impl Drop for Restore
        {
            fn drop(&mut self)
            {
                if let Some(action) = &self.action {
                    // SAFETY: `action` was returned by `sigaction` for SIGUSR1.
                    unsafe { libc::sigaction(libc::SIGUSR1, action, std::ptr::null_mut()) };
                }
                // SAFETY: `stack` was returned by `sigaltstack`; restoring it (or a disabled
                // stack) stops the kernel from using this frame's buffer.
                unsafe { libc::sigaltstack(&raw const self.stack, std::ptr::null_mut()) };
            }
        }

        let mut buffer = [0u8; libc::SIGSTKSZ];
        let alternate = libc::stack_t {
            ss_sp: buffer.as_mut_ptr().cast(),
            ss_size: buffer.len(),
            ss_flags: 0,
        };
        // SAFETY: a zeroed `stack_t` is a valid value; `sigaltstack` fills it in.
        let mut previous_stack: libc::stack_t = unsafe { std::mem::zeroed() };
        // SAFETY: `buffer` outlives every use of the alternate stack: `restore` below puts
        // the previous stack back before `buffer` is dropped, on every path out of this frame.
        if unsafe { libc::sigaltstack(&raw const alternate, &raw mut previous_stack) } != 0 {
            return std::io::Error::last_os_error();
        }
        let mut restore = Restore {
            stack: previous_stack,
            action: None,
        };
        // SAFETY: a zeroed `sigaction` is a valid value; every field used is set below.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handler as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_ONSTACK;
        // SAFETY: as above; `sigaction` fills in the previous disposition.
        let mut previous_action: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: `handler` is a plain C-ABI function; installing it changes only this
        // process's disposition for SIGUSR1.
        if unsafe { libc::sigaction(libc::SIGUSR1, &raw const action, &raw mut previous_action) } != 0 {
            return std::io::Error::last_os_error();
        }
        restore.action = Some(previous_action);
        run()
    }

    /// Raise SIGUSR1 on the calling fixture worker.
    ///
    /// # Errors
    /// Returns the OS error if `raise` fails.
    pub fn raise_sigusr1() -> std::io::Result<()>
    {
        // SAFETY: SIGUSR1 is installed by the fixture before workers start.
        if unsafe { libc::raise(libc::SIGUSR1) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// The system-wide unique id of the calling thread (`pthread_threadid_np`).
    ///
    /// # Panics
    /// Panics if `pthread_threadid_np` fails.
    #[must_use]
    pub fn current_thread_unique_id() -> u64
    {
        let mut id = 0_u64;
        // SAFETY: pthread_self names the calling thread; `id` is valid for writes.
        let rc = unsafe { libc::pthread_threadid_np(libc::pthread_self(), &raw mut id) };
        assert_eq!(rc, 0, "pthread_threadid_np failed");
        id
    }

    /// Read a byte on the stepping fixture's blocking socket. Tests break on the
    /// SVC in the exported function so the syscall is the first instruction of the step.
    ///
    /// # Errors
    /// Returns the OS error if the read fails or hits EOF.
    #[cfg(target_arch = "aarch64")]
    pub fn read_step_fixture_byte(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u8>
    {
        use std::os::fd::AsRawFd;

        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        unsafe extern "C" fn ferros_step_fixture_read(_fd: libc::c_int, _byte: *mut u8) -> i64
        {
            core::arch::naked_asm!(
                "mov x2, #1",
                "mov x16, #3", // Darwin SYS_read
                "svc #0x80",
                "cneg x0, x0, cs", // Negate errno if the kernel set carry.
                "ret",
            );
        }

        let mut byte = 0;
        loop {
            // SAFETY: the socket stays open and the one-byte destination is writable.
            match unsafe { ferros_step_fixture_read(stream.as_raw_fd(), &raw mut byte) } {
                1 => return Ok(byte),
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                code if code == -i64::from(libc::EINTR) => {}
                code => {
                    return Err(i32::try_from(-code).map_or_else(
                        |_| std::io::Error::other(format!("read failed with {code}")),
                        std::io::Error::from_raw_os_error,
                    ));
                }
            }
        }
    }
}
