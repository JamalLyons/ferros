//! # Pseudo-terminal capture
//!
//! [`PtyCapture`] runs a launched program on a pseudo-terminal of its own, so an
//! interactive program reads what a front end types and sees a terminal on its standard
//! descriptors (`isatty` is true), instead of the pipes of [`PipeCapture`](crate::PipeCapture).
//!
//! ## How a launch is connected
//!
//! Each [`open`](ferros_core::backend::StdioCapture::open) makes a pty pair
//! (`posix_openpt`, `grantpt`, `unlockpt`) and names its program side (the slave,
//! `TIOCPTYGNAME`). The program opens that path as stdin, stdout and stderr through
//! `posix_spawn` file actions ([`StdioSpec::Path`]), in a session of its own
//! ([`ProcessGroup::NewSession`], `POSIX_SPAWN_SETSID`), so no group of the debugger's
//! session stops or hangs up with it.
//!
//! The debugger keeps the master. Its reader is the program's stdout; stderr shares the
//! terminal, so everything arrives on the stdout stream, and the stderr stream is empty.
//! Input is written to the same master: the terminal's line discipline echoes it and
//! edits it (canonical mode) as any terminal does. The master is non-blocking, so a
//! write the full input queue cannot take fails with `WouldBlock` instead of blocking the
//! controller; the reader waits with `poll` instead.
//!
//! The terminal is the program's controlling terminal: the launch makes it so (see
//! "Controlling terminal" in the launch module), so `/dev/tty` opens in the program and
//! the terminal's signal keys signal its foreground group: `^C` written as input stops
//! the program with `SIGINT` under the debugger.
//!
//! The debugger opens the program side once (`O_NOCTTY`) to set the window size, and
//! its reader holds that descriptor until end of file: the size lasts only while some
//! descriptor keeps the terminal open, and output still unread when the program exits is
//! kept. A session leader that exits with its controlling terminal open on no other
//! descriptor can have macOS discard what the master has not read (seen with a forked
//! child that did not exec); with the debugger's descriptor open, the exit waits until
//! the master read it. The exit then revokes the terminal, the debugger's descriptor
//! included, so the reader still sees end of file after the last byte. A stop settles
//! the stream with [`TIOCOUTQ`] (the master's `FIONREAD` counts the program's unread
//! input instead).
//!
//! ## Detaching
//!
//! A detached program keeps its terminal. If the master closed when the debugger exits,
//! the terminal would hang up: the program's reads would end and its writes fail. The handoff clears the master's
//! `O_NONBLOCK` and gives a duplicate of it to a `/bin/cat` that reads and discards until
//! the terminal closes, as [`PipeCapture`](crate::PipeCapture) does for a pipe.
//!
//! [`TIOCOUTQ`]: libc::TIOCOUTQ

use std::ffi::{CStr, OsStr};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::PathBuf;

use ferros_core::backend::{
    CaptureEndpoints, CapturedInput, CapturedStream, OutputHandoff, ProcessGroup, StdioCapture, StdioSpec,
};

use crate::launch::{PipeProbe, ProbeWakeups, drain_in_background, duplicate_above_stdio};

/// Columns of a [`PtyCapture`] terminal unless [`PtyCapture::with_size`] says otherwise.
pub const DEFAULT_COLUMNS: u16 = 80;
/// Rows of a [`PtyCapture`] terminal unless [`PtyCapture::with_size`] says otherwise.
pub const DEFAULT_ROWS: u16 = 24;

/// Runs each launched program on a pseudo-terminal of its own
/// ([`ferros_core::backend::StdioCapture`]): its stdin, stdout and stderr are the
/// terminal, and the controller writes its input
/// ([`CapturedInput`]). Output (stdout and stderr together) is captured as stdout. See
/// the [module docs](self).
#[derive(Debug)]
pub struct PtyCapture
{
    columns: u16,
    rows: u16,
    wakeups: ProbeWakeups,
}

impl Default for PtyCapture
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl PtyCapture
{
    /// A capture whose terminals are [`DEFAULT_COLUMNS`] by [`DEFAULT_ROWS`].
    #[must_use]
    pub fn new() -> Self
    {
        Self::with_size(DEFAULT_COLUMNS, DEFAULT_ROWS)
    }

    /// A capture whose terminals are `columns` by `rows`.
    #[must_use]
    pub fn with_size(columns: u16, rows: u16) -> Self
    {
        Self {
            columns,
            rows,
            wakeups: ProbeWakeups::default(),
        }
    }
}

/// Fail with the last OS error, described, when `result` is negative.
fn check(result: libc::c_int, what: &str) -> std::io::Result<libc::c_int>
{
    if result < 0 {
        let error = Error::last_os_error();
        return Err(Error::new(error.kind(), format!("pseudo-terminal: {what}: {error}")));
    }
    Ok(result)
}

/// A new pty master, above descriptor 2 and close-on-exec, and the path of its program side.
fn open_pair() -> std::io::Result<(OwnedFd, PathBuf)>
{
    // SAFETY: posix_openpt takes flags and returns a new descriptor or -1.
    let fd = check(unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) }, "open")?;
    // SAFETY: `fd` is a new descriptor that nothing else owns.
    let master = unsafe { OwnedFd::from_raw_fd(fd) };
    // Above 2 (a closed standard descriptor stays closed) and close-on-exec.
    let master = duplicate_above_stdio(&master)?;
    // SAFETY: grantpt and unlockpt take the master descriptor this function owns.
    check(unsafe { libc::grantpt(master.as_raw_fd()) }, "grant")?;
    // SAFETY: as above.
    check(unsafe { libc::unlockpt(master.as_raw_fd()) }, "unlock")?;
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: TIOCPTYGNAME writes a NUL-terminated path of at most 128 bytes into `name`.
    let named = unsafe { libc::ioctl(master.as_raw_fd(), libc::c_ulong::from(libc::TIOCPTYGNAME), name.as_mut_ptr()) };
    check(named, "name the terminal")?;
    // SAFETY: the ioctl succeeded, so `name` holds a NUL-terminated string.
    let name = unsafe { CStr::from_ptr(name.as_ptr()) };
    Ok((master, PathBuf::from(OsStr::from_bytes(name.to_bytes()))))
}

/// Set `O_NONBLOCK` on `fd`'s open file (every duplicate shares it) on or off.
fn set_nonblocking(fd: &OwnedFd, on: bool) -> std::io::Result<()>
{
    // SAFETY: F_GETFL only reads the open file's status flags.
    let flags = check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) }, "read flags")?;
    let flags = if on {
        flags | libc::O_NONBLOCK
    } else {
        flags & !libc::O_NONBLOCK
    };
    // SAFETY: F_SETFL only changes the open file's status flags.
    check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags) }, "set flags")?;
    Ok(())
}

/// The debugger's reader of a pty master: waits with `poll` while the non-blocking master
/// has nothing, and reports the terminal's hangup (`EIO`) as end of file. It holds the
/// debugger's descriptor on the program side until then (see the [module docs](self)).
struct PtyReader
{
    master: OwnedFd,
    _program_side: OwnedFd,
}

impl Read for PtyReader
{
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>
    {
        loop {
            // SAFETY: `buffer` is valid for `buffer.len()` bytes; the descriptor is owned.
            let read = unsafe { libc::read(self.master.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
            if let Ok(read) = usize::try_from(read) {
                return Ok(read);
            }
            let error = Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EIO) => return Ok(0),
                Some(libc::EINTR) => {}
                Some(libc::EAGAIN) => {
                    let mut entry = libc::pollfd {
                        fd: self.master.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: `entry` is one valid pollfd for the owned descriptor.
                    if unsafe { libc::poll(&raw mut entry, 1, -1) } < 0 {
                        let error = Error::last_os_error();
                        if error.kind() != ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                }
                _ => return Err(error),
            }
        }
    }
}

/// The debugger's writer of a pty master: never blocks (the master is non-blocking), so a
/// full input queue fails with [`ErrorKind::WouldBlock`].
struct PtyWriter(OwnedFd);

impl Write for PtyWriter
{
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize>
    {
        // SAFETY: `bytes` is valid for `bytes.len()` bytes; the descriptor is owned.
        let written = unsafe { libc::write(self.0.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
        usize::try_from(written).map_err(|_| Error::last_os_error())
    }

    fn flush(&mut self) -> std::io::Result<()>
    {
        Ok(())
    }
}

/// The [`OutputHandoff`] of a [`PtyCapture`] launch: a duplicate of the master.
struct PtyHandoff
{
    master: OwnedFd,
}

impl OutputHandoff for PtyHandoff
{
    fn hand_off(self: Box<Self>) -> std::io::Result<()>
    {
        // `cat` reads a blocking descriptor; an `EAGAIN` would end it and hang up the program.
        set_nonblocking(&self.master, false)?;
        drain_in_background(&self.master)
    }
}

impl StdioCapture for PtyCapture
{
    fn open(&mut self) -> std::io::Result<CaptureEndpoints>
    {
        let (master, terminal) = open_pair()?;
        // The debugger's own descriptor on the program side, held by the reader: the window
        // size lasts only while the terminal is open, and the program's last output is
        // kept until read. O_NOCTTY: never the debugger's terminal.
        let program_side = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(&terminal)?;
        let program_side = duplicate_above_stdio(&program_side)?;
        let size = libc::winsize {
            ws_row: self.rows,
            ws_col: self.columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // The program side, which accepts it before the program opened it (the master
        // does not on macOS).
        // SAFETY: TIOCSWINSZ reads one `winsize` through the pointer.
        let sized = unsafe { libc::ioctl(program_side.as_raw_fd(), libc::TIOCSWINSZ, &raw const size) };
        check(sized, "set the size")?;
        set_nonblocking(&master, true)?;
        let probe = PipeProbe::with_request(&master, libc::TIOCOUTQ, self.wakeups.0.clone())?;
        let reader = PtyReader {
            master: duplicate_above_stdio(&master)?,
            _program_side: program_side,
        };
        let writer = PtyWriter(duplicate_above_stdio(&master)?);
        let handoff = PtyHandoff {
            master: duplicate_above_stdio(&master)?,
        };
        // Dropping `master` here leaves the duplicates, which share its open file.
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: StdioSpec::Path(terminal.clone()),
                reader: Box::new(reader),
                probe: Some(Box::new(probe)),
            },
            stderr: CapturedStream {
                spec: StdioSpec::Path(terminal.clone()),
                reader: Box::new(std::io::empty()),
                probe: None,
            },
            stdin: Some(CapturedInput {
                spec: StdioSpec::Path(terminal),
                writer: Box::new(writer),
                process_group: Some(ProcessGroup::NewSession),
            }),
            launch_guard: Box::new(()),
            handoff: Some(Box::new(handoff)),
        })
    }
}

#[cfg(test)]
mod tests
{
    use std::io::{Read as _, Write as _};

    use ferros_core::backend::{StdioCapture as _, StdioSpec};

    use super::PtyCapture;

    #[test]
    fn the_program_side_is_a_terminal_that_echoes_input_and_carries_output()
    {
        let mut endpoints = PtyCapture::new().open().expect("open");
        let StdioSpec::Path(terminal) = &endpoints.stdout.spec else {
            panic!("a path spec: {:?}", endpoints.stdout.spec);
        };
        let input = endpoints.stdin.as_mut().expect("a terminal takes input");
        assert!(matches!(&input.spec, StdioSpec::Path(path) if path == terminal));
        let mut program = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(terminal)
            .expect("open the program side");
        program.write_all(b"out\n").expect("program writes");
        input.writer.write_all(b"in\n").expect("debugger writes");
        let mut line = [0; 3];
        program.read_exact(&mut line).expect("program reads");
        assert_eq!(&line, b"in\n");
        let mut seen = Vec::new();
        let mut buffer = [0; 64];
        while !(seen.windows(5).any(|w| w == b"out\r\n") && seen.windows(4).any(|w| w == b"in\r\n")) {
            let read = endpoints.stdout.reader.read(&mut buffer).expect("read");
            assert_ne!(read, 0, "end of file too early: {seen:?}");
            seen.extend_from_slice(&buffer[..read]);
        }
    }
}

#[cfg(test)]
mod spawn_tests
{
    use std::io::Read as _;

    use ferros_core::backend::{LaunchSpec, StdioCapture as _};

    use super::PtyCapture;

    /// A program spawned on the terminal sees a terminal on stdin and the capture's window
    /// size, which the launch guard keeps until the program opened the terminal.
    #[test]
    fn a_spawned_program_sees_the_terminal_and_its_size()
    {
        let mut endpoints = PtyCapture::with_size(132, 40).open().expect("open");
        let input = endpoints.stdin.take().expect("input");
        let mut spec = LaunchSpec::new("/bin/stty")
            .arg("size")
            .stdin(input.spec)
            .stdout(endpoints.stdout.spec)
            .stderr(endpoints.stderr.spec);
        spec.process_group = input.process_group;
        let pid = crate::launch::LaunchManager::launch(&spec).expect("launch");
        drop(endpoints.launch_guard);
        // SAFETY: `pid` is a suspended child just spawned; SIGCONT resumes it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        let mut output = String::new();
        endpoints
            .stdout
            .reader
            .read_to_string(&mut output)
            .expect("read to end of file");
        let mut status = 0;
        // SAFETY: `pid` is this process's own child.
        assert_eq!(unsafe { libc::waitpid(pid, &raw mut status, 0) }, pid);
        assert_eq!(output, "40 132\r\n");
    }

    /// What a program on its controlling terminal printed right before it exited is read
    /// even when nothing read it before the exit: the reader's descriptor on the program
    /// side makes the exit wait for the read instead of discarding the output.
    #[test]
    fn output_unread_at_exit_is_kept()
    {
        let mut endpoints = PtyCapture::new().open().expect("open");
        let input = endpoints.stdin.take().expect("input");
        let mut spec = LaunchSpec::new("/bin/echo")
            .arg("bye")
            .stdin(input.spec)
            .stdout(endpoints.stdout.spec)
            .stderr(endpoints.stderr.spec);
        spec.process_group = input.process_group;
        let pid = crate::launch::LaunchManager::launch(&spec).expect("launch");
        drop(endpoints.launch_guard);
        // SAFETY: `pid` is a suspended child just spawned; SIGCONT resumes it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        // Long enough for `echo` to write and reach its exit before any read.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut output = String::new();
        endpoints
            .stdout
            .reader
            .read_to_string(&mut output)
            .expect("read to end of file");
        let mut status = 0;
        // SAFETY: `pid` is this process's own child.
        assert_eq!(unsafe { libc::waitpid(pid, &raw mut status, 0) }, pid);
        assert_eq!(output, "bye\r\n");
    }
}
