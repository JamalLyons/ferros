//! Unit tests of [`crate::launch`]: pipe capture, child cleanup, and spawn failures.

mod pipe_tests
{
    use std::io::{Read as _, Write as _};

    use ferros_core::backend::{StdioCapture as _, StdioSpec};

    use crate::launch::PipeCapture;

    #[test]
    fn a_pipe_reader_sees_what_is_written_then_end_of_file()
    {
        let mut endpoints = PipeCapture::new().open().expect("open");
        let StdioSpec::Descriptor(fd) = endpoints.stdout.spec else {
            panic!("a descriptor spec: {:?}", endpoints.stdout.spec);
        };
        let mut program_end = std::fs::OpenOptions::new()
            .write(true)
            .open(format!("/dev/fd/{fd}"))
            .expect("writer");
        drop(endpoints.launch_guard);
        program_end.write_all(b"hello").expect("write");
        drop(program_end);
        let mut text = String::new();
        endpoints.stdout.reader.read_to_string(&mut text).expect("read");
        assert_eq!(text, "hello");
        // Nobody opened stderr's write end: end of file once the guard is gone.
        let mut nothing = Vec::new();
        endpoints.stderr.reader.read_to_end(&mut nothing).expect("read stderr");
        assert!(nothing.is_empty());
    }

    /// Set in the child process that runs [`closed_stdio_body`].
    const CLOSED_STDIO_CHILD: &str = "FERROS_CLOSED_STDIO_CHILD";

    /// Closing fds 0-2 is process-wide state: under plain `cargo test` it would race the
    /// other tests of this binary on their threads. So the test re-runs itself, alone and
    /// single-threaded, in a child process, and only that child closes them.
    #[test]
    fn closed_stdio_fds_stay_closed_and_captured_streams_survive_exec()
    {
        if std::env::var_os(CLOSED_STDIO_CHILD).is_some() {
            closed_stdio_body();
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "launch::tests::pipe_tests::closed_stdio_fds_stay_closed_and_captured_streams_survive_exec",
                "--exact",
                "--test-threads=1",
            ])
            .env(CLOSED_STDIO_CHILD, "1")
            .output()
            .expect("run the test in a child process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "child run failed: {}\nstdout:\n{stdout}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn closed_stdio_body()
    {
        use ferros_core::backend::LaunchSpec;

        struct RestoreStdio([Option<libc::c_int>; 3]);
        impl Drop for RestoreStdio
        {
            fn drop(&mut self)
            {
                for (target, saved) in self.0.iter().enumerate() {
                    if let Some(fd) = saved {
                        // SAFETY: `fd` is a valid duplicate of the original standard fd.
                        unsafe {
                            let _ = libc::dup2(*fd, libc::c_int::try_from(target).expect("standard fd"));
                            let _ = libc::close(*fd);
                        }
                    }
                }
            }
        }

        let mut saved = [None; 3];
        for (target, slot) in saved.iter_mut().enumerate() {
            // SAFETY: F_DUPFD_CLOEXEC duplicates an open descriptor; EBADF if already closed.
            let dup = unsafe {
                libc::fcntl(
                    libc::c_int::try_from(target).expect("standard fd"),
                    libc::F_DUPFD_CLOEXEC,
                    libc::STDERR_FILENO + 1,
                )
            };
            if dup >= 0 {
                *slot = Some(dup);
            }
            // SAFETY: closing standard fds for the duration of this test.
            unsafe {
                let _ = libc::close(libc::c_int::try_from(target).expect("standard fd"));
            }
        }
        let _restore = RestoreStdio(saved);

        let mut endpoints = PipeCapture::new().open().expect("open");

        // All three standard descriptors must remain closed after opening pipes and probes.
        for fd in 0..=2 {
            // SAFETY: F_GETFD only queries the descriptor table.
            let res = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(res < 0, "fd {fd} was unexpectedly occupied after PipeCapture::open");
        }
        assert!(matches!(endpoints.stdout.spec, StdioSpec::Descriptor(fd) if fd > 2));
        assert!(matches!(endpoints.stderr.spec, StdioSpec::Descriptor(fd) if fd > 2));

        let spec = LaunchSpec::new("/bin/sh")
            .arg("-c")
            .arg("read line <&0 2>/dev/null; echo \"stdin:$?\"; echo out; echo err >&2")
            .stdin(StdioSpec::Inherit)
            .stdout(endpoints.stdout.spec)
            .stderr(endpoints.stderr.spec);
        let pid = crate::launch::LaunchManager::launch(&spec).expect("launch");
        drop(endpoints.launch_guard);

        // SAFETY: `pid` is a suspended child we just spawned; SIGCONT resumes it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        let mut status: libc::c_int = 0;
        // SAFETY: `pid` is our direct child.
        let waited = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        assert_eq!(waited, pid);
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "status={status}");

        let mut out = String::new();
        endpoints.stdout.reader.read_to_string(&mut out).expect("read stdout");
        let mut err = String::new();
        endpoints.stderr.reader.read_to_string(&mut err).expect("read stderr");

        assert!(
            out.starts_with("stdin:") && !out.starts_with("stdin:0\n") && out.ends_with("\nout\n"),
            "unexpected stdout: {out:?}"
        );
        assert_eq!(err, "err\n");
    }
}

mod cleanup_tests
{
    use crate::launch::ChildCleanup;

    #[test]
    fn only_detach_transfers_an_unreaped_child()
    {
        let child = ChildCleanup::default();
        assert!(!child.reap().expect("empty handle"));
        child.launched(123);
        child.traced();
        assert!(!child.reap().expect("backend owns child"));
        assert!(!child.terminal_wait());
        assert!(child.terminal_wait());
        child.detach(false);
        // Even after detach, a reaped child cannot authorize a wait on its old pid.
        assert!(!child.reap().expect("already reaped"));
        assert!(!child.reap().expect("clone shares consumption"));
    }
}

mod launch_failure_tests
{
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use ferros_core::backend::BackendError;
    use ferros_core::error::DebuggerError;

    use crate::launch::launch_failure;

    /// The `Os` code and message of `launch_failure(program, errno)`.
    fn os(program: &Path, errno: libc::c_int) -> (i64, String)
    {
        match launch_failure(program, program, errno) {
            DebuggerError::Backend(BackendError::Os { code, message }) => (code, message),
            other => panic!("expected Backend(Os), got {other:?}"),
        }
    }

    #[test]
    fn eacces_on_a_directory_names_the_directory()
    {
        let dir = std::env::temp_dir();
        let (code, message) = os(&dir, libc::EACCES);
        assert_eq!(code, i64::from(libc::EACCES));
        assert!(message.contains("is a directory"), "{message}");
    }

    #[test]
    fn eacces_on_a_file_without_execute_bits_names_the_permission()
    {
        let path = std::env::temp_dir().join(format!("ferros-launch-unit-nox-{}", std::process::id()));
        fs::write(&path, b"x").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        let (code, message) = os(&path, libc::EACCES);
        let _ = fs::remove_file(&path);
        assert_eq!(code, i64::from(libc::EACCES));
        assert!(message.contains("execute permission"), "{message}");
    }

    #[test]
    fn eacces_on_an_executable_is_not_a_permission_denial()
    {
        // `/bin/sh` is executable, so the `EACCES` came from elsewhere (a working
        // directory or stdio path); it still never maps to `PermissionDenied`.
        let (code, message) = os(Path::new("/bin/sh"), libc::EACCES);
        assert_eq!(code, i64::from(libc::EACCES));
        assert!(message.contains("Permission denied"), "{message}");
    }

    #[test]
    fn enoexec_and_ebadarch_name_the_format()
    {
        let (code, message) = os(Path::new("/etc/hosts"), libc::ENOEXEC);
        assert_eq!(code, i64::from(libc::ENOEXEC));
        assert!(message.contains("not a Mach-O executable"), "{message}");
        let (code, message) = os(Path::new("/etc/hosts"), libc::EBADARCH);
        assert_eq!(code, i64::from(libc::EBADARCH));
        assert!(message.contains("CPU architecture"), "{message}");
    }

    #[test]
    fn other_errnos_keep_their_kind()
    {
        match launch_failure(Path::new("/x"), Path::new("/x"), libc::ENOENT) {
            DebuggerError::Io(io) => assert_eq!(io.kind(), std::io::ErrorKind::NotFound),
            other => panic!("expected Io, got {other:?}"),
        }
    }
}
