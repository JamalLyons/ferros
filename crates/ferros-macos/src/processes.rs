//! Enumerate running macOS processes and classify whether the current user can attach.
//!
//! Uses `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_ALL)` so system and root-owned processes
//! appear alongside the current user's processes (unlike `proc_pidinfo(PROC_PIDTBSDINFO)`,
//! which refuses other users' processes when unprivileged). Executable paths come from
//! `proc_pidpath`, and code-signing protection flags come from `csops(CS_OPS_STATUS)`.

use std::collections::HashMap;
use std::ffi::{CStr, OsStr};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fmt, io};

use ferros_core::ProcessId;

/// Size of Darwin's `struct kinfo_proc` on 64-bit targets (`<sys/sysctl.h>`).
const KINFO_PROC_SIZE: usize = 648;
/// Byte offset of `kp_proc.p_starttime.tv_sec` (`i64`) in `struct kinfo_proc`.
const KINFO_START_SEC_OFFSET: usize = 0;
/// Byte offset of `kp_proc.p_starttime.tv_usec` (`i32`) in `struct kinfo_proc`.
const KINFO_START_USEC_OFFSET: usize = 8;
/// Byte offset of `kp_proc.p_flag` (`i32`) in `struct kinfo_proc`.
const KINFO_P_FLAG_OFFSET: usize = 32;
/// Byte offset of `kp_proc.p_stat` (`u8`) in `struct kinfo_proc`.
const KINFO_P_STAT_OFFSET: usize = 36;
/// Byte offset of `kp_proc.p_pid` (`i32`) in `struct kinfo_proc`.
const KINFO_P_PID_OFFSET: usize = 40;
/// Byte offset of `kp_proc.p_comm` (`[u8; 17]`) in `struct kinfo_proc`.
const KINFO_P_COMM_OFFSET: usize = 243;
/// Length of `kp_proc.p_comm` (`MAXCOMLEN + 1`).
const KINFO_P_COMM_LEN: usize = 17;
/// Byte offset of `kp_eproc.e_ucred.cr_uid` (`u32`) in `struct kinfo_proc`.
const KINFO_EUID_OFFSET: usize = 420;

/// Process status `SZOMB` (`<sys/proc.h>`): exited, awaiting collection by parent.
const SZOMB: u8 = 5;
/// `P_SUGID` (`<sys/proc.h>`): process has set privileges since last exec.
const P_SUGID: i32 = 0x0000_0100;
/// `P_SYSTEM` (`<sys/proc.h>`): kernel/system process.
const P_SYSTEM: i32 = 0x0000_0200;
/// `P_TRACED` (`<sys/proc.h>`): already being traced by a debugger.
const P_TRACED: i32 = 0x0000_0800;
/// `PROC_FLAG_TRACED` (`<sys/proc_info.h>`): [`P_TRACED`] as `proc_pidinfo` reports it.
pub(crate) const PROC_FLAG_TRACED: u32 = 2;
/// `PROC_FLAG_EXEC` (`<sys/proc_info.h>`): the process has replaced its program since it was
/// forked. `posix_spawn` counts as well.
pub(crate) const PROC_FLAG_EXEC: u32 = 0x4000;
/// `P_TRANSLATED` (`<sys/proc.h>`): running under Rosetta 2 (x86-64 on arm64).
const P_TRANSLATED: i32 = 0x0002_0000;

/// `CS_OPS_STATUS` (`<sys/codesign.h>`): read dynamic code-signing flags.
const CS_OPS_STATUS: libc::c_uint = 0;
/// `CS_GET_TASK_ALLOW` (`<sys/codesign.h>`): binary explicitly allows `task_for_pid`.
const CS_GET_TASK_ALLOW: u32 = 0x0000_0004;
/// `CS_RESTRICT` (`<sys/codesign.h>`): restricted process (SIP/AMFI blocks attach).
const CS_RESTRICT: u32 = 0x0000_0800;
/// `CS_RUNTIME` (`<sys/codesign.h>`): hardened runtime (blocks attach without `CS_GET_TASK_ALLOW`).
const CS_RUNTIME: u32 = 0x0001_0000;
/// `CS_PLATFORM_BINARY` (`<sys/codesign.h>`): Apple platform binary (protected by SIP).
const CS_PLATFORM_BINARY: u32 = 0x0400_0000;

/// Maximum `sysctl(KERN_PROC_ALL)` retry attempts when the process table grows mid-call.
const MAX_SYSCTL_ATTEMPTS: usize = 5;

/// Whether the current user can attach to a process, or why attaching is blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachability
{
    /// The process appears attachable by the current user.
    Attachable,
    /// Attaching is blocked for the given reason.
    NotAttachable(NotAttachableReason),
}

impl Attachability
{
    /// Returns `true` when the process appears attachable by the current user.
    #[must_use]
    pub const fn is_attachable(self) -> bool
    {
        matches!(self, Self::Attachable)
    }
}

/// Why a process cannot be attached to by the current user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAttachableReason
{
    /// The process is the debugger itself.
    CurrentProcess,
    /// Owned by a different user while the debugger is not running as root.
    DifferentUser,
    /// Protected by macOS code-signing or System Integrity Protection (platform binary,
    /// restricted binary, hardened runtime without `get-task-allow`, or kernel process).
    SystemProtected,
    /// Already being traced by another debugger.
    AlreadyTraced,
    /// Running under an architecture this backend does not support (for example x86-64).
    UnsupportedArchitecture,
}

impl fmt::Display for NotAttachableReason
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let label = match self {
            Self::CurrentProcess => "current process",
            Self::DifferentUser => "different user",
            Self::SystemProtected => "system protected",
            Self::AlreadyTraced => "already traced",
            Self::UnsupportedArchitecture => "unsupported architecture",
        };
        f.write_str(label)
    }
}

/// Information about one running process returned by [`list_processes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry
{
    /// Process identifier.
    pub pid: ProcessId,
    /// Display name: the executable's filename when its path is known, otherwise the
    /// kernel's short process name (`p_comm`).
    pub name: String,
    /// Full path to the process executable, when reported by the kernel.
    pub path: Option<PathBuf>,
    /// Effective user owning the process (username when resolvable, otherwise numeric UID).
    pub user: String,
    /// Effective UID of the process.
    pub uid: u32,
    /// Wall-clock time when the process started, when reported by the kernel.
    pub start_time: Option<SystemTime>,
    /// Whether the current user can attach to this process, or why not.
    pub attachability: Attachability,
}

/// End every process of the group that `leader` leads with `SIGKILL`. A group that is already
/// gone is fine.
///
/// Call it before the leader is waited for: until then no other group can get its number.
///
/// For a helper process started in a group of its own, to end it with the processes it
/// started. A process that moved to another group is not reached.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for a pid that names no group of its own (0 and 1 would
/// mean the caller's group and every process), or the OS error of `kill`: `EPERM` when all that
/// is left is a leader that has ended.
pub fn kill_process_group(leader: ProcessId) -> io::Result<()>
{
    let group = libc::pid_t::try_from(leader.raw())
        .ok()
        .filter(|group| *group > 1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not the leader of a process group"))?;
    // SAFETY: `kill` takes plain integers; a negative pid below -1 names a process group.
    if unsafe { libc::kill(-group, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(()),
        _ => Err(error),
    }
}

/// Whether the child process `child` has ended. Its status stays for a later wait, and its pid
/// stays taken until then.
///
/// # Errors
///
/// The OS error of `waitid`: `ECHILD` when `child` is no child of this process, or was waited
/// for.
pub fn child_has_ended(child: ProcessId) -> io::Result<bool>
{
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    let options = libc::WEXITED | libc::WNOWAIT | libc::WNOHANG;
    loop {
        // SAFETY: `info` is a live `siginfo_t`, and all its bytes may be zero.
        if unsafe { libc::waitid(libc::P_PID, child.raw(), info.as_mut_ptr(), options) } == 0 {
            // SAFETY: zeroed above, and filled by `waitid` when the child has ended.
            return Ok(unsafe { info.assume_init() }.si_pid != 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// List running processes on this macOS host, sorted by PID ascending.
///
/// System and other-user processes are included and marked with
/// [`Attachability::NotAttachable`] rather than silently omitted. Zombies and kernel
/// pseudo-process PID 0 are skipped.
///
/// # Errors
///
/// Returns an I/O error if the kernel rejects `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_ALL)`.
pub fn list_processes() -> io::Result<Vec<ProcessEntry>>
{
    let raw = read_kinfo_procs()?;
    let self_pid = std::process::id();
    // SAFETY: `geteuid` takes no arguments and only reads this process's credentials.
    let my_euid = unsafe { libc::geteuid() };

    let mut user_cache: HashMap<u32, String> = HashMap::new();
    let mut entries = Vec::with_capacity(raw.len() / KINFO_PROC_SIZE);

    for chunk in raw.as_chunks::<KINFO_PROC_SIZE>().0 {
        let Some(parsed) = parse_kinfo_proc(chunk) else {
            continue;
        };
        if parsed.pid == 0 || parsed.stat == SZOMB {
            continue;
        }

        let pid_raw = parsed.pid;
        let path = process_path(pid_raw);
        let name = display_name(path.as_deref(), &parsed.comm);
        let user = user_cache
            .entry(parsed.uid)
            .or_insert_with(|| resolve_username(parsed.uid))
            .clone();
        let cs_flags = read_cs_flags(pid_raw);
        let attachability = classify_attachability(ClassifyInput {
            pid: pid_raw,
            self_pid,
            uid: parsed.uid,
            my_euid,
            p_flag: parsed.p_flag,
            cs_flags,
        });

        entries.push(ProcessEntry {
            pid: ProcessId::new(pid_raw),
            name,
            path,
            user,
            uid: parsed.uid,
            start_time: parsed.start_time,
            attachability,
        });
    }

    entries.sort_by_key(|entry| entry.pid);
    entries.dedup_by_key(|entry| entry.pid);
    Ok(entries)
}

/// Parsed fields extracted from one `struct kinfo_proc` record.
#[derive(Debug, PartialEq, Eq)]
struct ParsedKinfo
{
    pid: u32,
    uid: u32,
    p_flag: i32,
    stat: u8,
    comm: String,
    start_time: Option<SystemTime>,
}

/// Inputs to [`classify_attachability`].
#[derive(Debug, Clone, Copy)]
struct ClassifyInput
{
    pid: u32,
    self_pid: u32,
    uid: u32,
    my_euid: u32,
    p_flag: i32,
    cs_flags: Option<u32>,
}

/// Classify whether the current user can attach to a process from its kernel metadata.
fn classify_attachability(input: ClassifyInput) -> Attachability
{
    if input.pid == input.self_pid {
        return Attachability::NotAttachable(NotAttachableReason::CurrentProcess);
    }
    if input.p_flag & P_SYSTEM != 0 {
        return Attachability::NotAttachable(NotAttachableReason::SystemProtected);
    }
    if let Some(flags) = input.cs_flags {
        let protected = (flags & CS_GET_TASK_ALLOW) == 0 && (flags & (CS_RESTRICT | CS_RUNTIME | CS_PLATFORM_BINARY)) != 0;
        if protected {
            return Attachability::NotAttachable(NotAttachableReason::SystemProtected);
        }
    }
    if input.my_euid != 0 && input.uid != input.my_euid {
        return Attachability::NotAttachable(NotAttachableReason::DifferentUser);
    }
    if input.my_euid != 0 && (input.p_flag & P_SUGID != 0) {
        return Attachability::NotAttachable(NotAttachableReason::SystemProtected);
    }
    if input.p_flag & P_TRACED != 0 {
        return Attachability::NotAttachable(NotAttachableReason::AlreadyTraced);
    }
    if input.p_flag & P_TRANSLATED != 0 {
        return Attachability::NotAttachable(NotAttachableReason::UnsupportedArchitecture);
    }
    Attachability::Attachable
}

/// Read the raw `kinfo_proc` table from `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_ALL)`.
fn read_kinfo_procs() -> io::Result<Vec<u8>>
{
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL];

    for _ in 0..MAX_SYSCTL_ATTEMPTS {
        let mut size: libc::size_t = 0;
        // SAFETY: `mib` has 3 valid entries; passing null `oldp` queries the byte length.
        let probe = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if probe != 0 {
            return Err(io::Error::last_os_error());
        }
        if size == 0 {
            return Ok(Vec::new());
        }

        // Add headroom so processes spawned between the size query and the read still fit.
        let capacity = size.saturating_add(size / 4).saturating_add(KINFO_PROC_SIZE * 16);
        let mut buffer = vec![0_u8; capacity];
        let mut filled = buffer.len();
        // SAFETY: `buffer` is writable for `filled` bytes and outlives the `sysctl` call.
        let result = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &raw mut filled,
                std::ptr::null_mut(),
                0,
            )
        };
        if result == 0 {
            buffer.truncate(filled);
            return Ok(buffer);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOMEM) {
            continue;
        }
        return Err(error);
    }

    Err(io::Error::other("process table kept growing across sysctl retries"))
}

/// Owner, parent and flags of one process, from the one `proc_pidinfo` flavor the kernel
/// answers for every user's processes. `None` when the process is gone.
pub(crate) fn short_info(pid: u32) -> Option<libc::proc_bsdshortinfo>
{
    let raw = libc::pid_t::try_from(pid).ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdshortinfo>::zeroed();
    let size = crate::conv::size_of_c_int::<libc::proc_bsdshortinfo>();
    // SAFETY: `info` is aligned and writable for `size` bytes.
    let written = unsafe { libc::proc_pidinfo(raw, libc::PROC_PIDT_SHORTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
    // SAFETY: the struct holds only integers, for which the zeroed bytes are valid too.
    (written == size).then(|| unsafe { info.assume_init() })
}

/// Why macOS refuses to let this user debug `pid`, when the reason is that the process
/// belongs to another user (#1441). `None` for this user's own process, for root (which
/// may debug other users' processes), and for a process that is gone.
pub(crate) fn other_user_message(pid: ProcessId) -> Option<String>
{
    // SAFETY: `geteuid` only reads this process's credentials.
    let me = unsafe { libc::geteuid() };
    let owner = short_info(pid.raw())?.pbsi_uid;
    (me != 0 && owner != me).then(|| {
        format!(
            "process {pid} belongs to another user ({}); macOS lets {} debug only their own processes",
            resolve_username(owner),
            resolve_username(me)
        )
    })
}

/// Whether a debugger already traces `pid`.
pub(crate) fn is_traced(pid: ProcessId) -> bool
{
    short_info(pid.raw()).is_some_and(|info| info.pbsi_flags & PROC_FLAG_TRACED != 0)
}

/// The message for a process that another debugger traces (#1441). It names that debugger
/// when it can: macOS makes the tracer the parent of the process it traces.
pub(crate) fn already_traced_message(pid: ProcessId) -> String
{
    let tracer = short_info(pid.raw())
        .filter(|info| info.pbsi_flags & PROC_FLAG_TRACED != 0)
        .map(|info| info.pbsi_ppid)
        // launchd adopts a process whose tracer ended.
        .filter(|&parent| parent > 1)
        .and_then(|parent| {
            let path = process_path(parent)?;
            Some(format!(": {} (pid {parent})", path.file_name()?.to_string_lossy()))
        })
        .unwrap_or_default();
    format!("another debugger is already attached to process {pid}{tracer}; detach or quit it first")
}

/// Extract fields from one `KINFO_PROC_SIZE`-byte `struct kinfo_proc` slice.
fn parse_kinfo_proc(record: &[u8]) -> Option<ParsedKinfo>
{
    if record.len() < KINFO_PROC_SIZE {
        return None;
    }
    let pid_i32 = read_i32_ne(record, KINFO_P_PID_OFFSET)?;
    let pid = u32::try_from(pid_i32).ok()?;
    let uid = read_u32_ne(record, KINFO_EUID_OFFSET)?;
    let p_flag = read_i32_ne(record, KINFO_P_FLAG_OFFSET)?;
    let stat = *record.get(KINFO_P_STAT_OFFSET)?;

    let comm_bytes = record.get(KINFO_P_COMM_OFFSET..KINFO_P_COMM_OFFSET + KINFO_P_COMM_LEN)?;
    let comm_end = comm_bytes.iter().position(|&b| b == 0).unwrap_or(comm_bytes.len());
    let comm = String::from_utf8_lossy(&comm_bytes[..comm_end]).into_owned();

    let tv_sec = read_i64_ne(record, KINFO_START_SEC_OFFSET)?;
    let tv_usec = read_i32_ne(record, KINFO_START_USEC_OFFSET)?;
    let start_time = start_time_from_timeval(tv_sec, tv_usec);

    Some(ParsedKinfo {
        pid,
        uid,
        p_flag,
        stat,
        comm,
        start_time,
    })
}

/// Convert a `(tv_sec, tv_usec)` timestamp since the Unix epoch into [`SystemTime`].
fn start_time_from_timeval(tv_sec: i64, tv_usec: i32) -> Option<SystemTime>
{
    if tv_sec <= 0 || !(0..1_000_000).contains(&tv_usec) {
        return None;
    }
    let secs = u64::try_from(tv_sec).ok()?;
    let nanos = u32::try_from(tv_usec).ok()?.checked_mul(1_000)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

/// Read the full executable path for `pid` via `proc_pidpath`.
fn process_path(pid: u32) -> Option<PathBuf>
{
    let pid_i32 = i32::try_from(pid).ok()?;
    libproc::libproc::proc_pid::pidpath(pid_i32)
        .ok()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// Pick the best display name: full executable filename if known, otherwise `p_comm`.
fn display_name(path: Option<&Path>, comm: &str) -> String
{
    if let Some(file_name) = path.and_then(Path::file_name).and_then(OsStr::to_str)
        && !file_name.is_empty()
    {
        return file_name.to_owned();
    }
    comm.to_owned()
}

/// Query code-signing status flags for `pid` via `csops(CS_OPS_STATUS)`.
fn read_cs_flags(pid: u32) -> Option<u32>
{
    let pid_t = libc::pid_t::try_from(pid).ok()?;
    let mut flags: u32 = 0;
    // SAFETY: `flags` is writable for `size_of::<u32>()` bytes.
    let rc = unsafe { crate::ffi::csops(pid_t, CS_OPS_STATUS, (&raw mut flags).cast(), std::mem::size_of::<u32>()) };
    (rc == 0).then_some(flags)
}

/// Resolve a numeric UID to a username via `getpwuid_r`, falling back to its decimal form.
fn resolve_username(uid: u32) -> String
{
    let mut buf_len: usize = 4096;
    for _ in 0..4 {
        let mut pwd = MaybeUninit::<libc::passwd>::uninit();
        let mut buffer = vec![0_u8; buf_len];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `pwd` and `buffer` are valid writable storage of the sizes passed;
        // `result` receives either null or a pointer to `pwd` on success.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &raw mut result,
            )
        };
        if rc == 0 {
            if !result.is_null() {
                // SAFETY: `getpwuid_r` initialized `pwd` when `rc == 0 && !result.is_null()`.
                let pwd = unsafe { pwd.assume_init() };
                if !pwd.pw_name.is_null() {
                    // SAFETY: `pw_name` points into `buffer` and is NUL-terminated.
                    let name = unsafe { CStr::from_ptr(pwd.pw_name) };
                    return name.to_string_lossy().into_owned();
                }
            }
            return uid.to_string();
        }
        if rc == libc::ERANGE {
            buf_len = buf_len.saturating_mul(2);
            continue;
        }
        break;
    }
    uid.to_string()
}

fn read_i32_ne(bytes: &[u8], offset: usize) -> Option<i32>
{
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_ne_bytes(slice))
}

fn read_u32_ne(bytes: &[u8], offset: usize) -> Option<u32>
{
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(slice))
}

fn read_i64_ne(bytes: &[u8], offset: usize) -> Option<i64>
{
    let slice: [u8; 8] = bytes.get(offset..offset + 8)?.try_into().ok()?;
    Some(i64::from_ne_bytes(slice))
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn base_input() -> ClassifyInput
    {
        ClassifyInput {
            pid: 2000,
            self_pid: 1000,
            uid: 501,
            my_euid: 501,
            p_flag: 0,
            cs_flags: Some(0x2200_0201), // ad-hoc/linker signed user process
        }
    }

    #[test]
    fn normal_same_user_process_is_attachable()
    {
        assert_eq!(classify_attachability(base_input()), Attachability::Attachable);
        assert!(Attachability::Attachable.is_attachable());
    }

    #[test]
    fn current_process_is_not_attachable()
    {
        let mut input = base_input();
        input.pid = input.self_pid;
        assert_eq!(
            classify_attachability(input),
            Attachability::NotAttachable(NotAttachableReason::CurrentProcess)
        );
    }

    #[test]
    fn platform_restricted_and_hardened_runtime_are_system_protected()
    {
        for flag in [CS_PLATFORM_BINARY, CS_RESTRICT, CS_RUNTIME] {
            let mut input = base_input();
            input.cs_flags = Some(flag);
            assert_eq!(
                classify_attachability(input),
                Attachability::NotAttachable(NotAttachableReason::SystemProtected),
                "expected SystemProtected for flag {flag:#x}"
            );
        }
    }

    #[test]
    fn get_task_allow_overrides_hardened_runtime()
    {
        let mut input = base_input();
        input.cs_flags = Some(CS_RUNTIME | CS_GET_TASK_ALLOW);
        assert_eq!(classify_attachability(input), Attachability::Attachable);
    }

    #[test]
    fn different_user_is_marked_when_not_root()
    {
        let mut input = base_input();
        input.uid = 0;
        input.cs_flags = Some(0);
        assert_eq!(
            classify_attachability(input),
            Attachability::NotAttachable(NotAttachableReason::DifferentUser)
        );

        input.my_euid = 0;
        assert_eq!(classify_attachability(input), Attachability::Attachable);
    }

    #[test]
    fn system_protected_takes_precedence_over_different_user()
    {
        let mut input = base_input();
        input.pid = 1;
        input.uid = 0;
        input.cs_flags = Some(CS_PLATFORM_BINARY | CS_RESTRICT | CS_RUNTIME);
        assert_eq!(
            classify_attachability(input),
            Attachability::NotAttachable(NotAttachableReason::SystemProtected)
        );
    }

    #[test]
    fn traced_sugid_system_and_translated_flags_are_classified()
    {
        let mut system = base_input();
        system.p_flag = P_SYSTEM;
        assert_eq!(
            classify_attachability(system),
            Attachability::NotAttachable(NotAttachableReason::SystemProtected)
        );

        let mut sugid = base_input();
        sugid.p_flag = P_SUGID;
        assert_eq!(
            classify_attachability(sugid),
            Attachability::NotAttachable(NotAttachableReason::SystemProtected)
        );

        let mut traced = base_input();
        traced.p_flag = P_TRACED;
        assert_eq!(
            classify_attachability(traced),
            Attachability::NotAttachable(NotAttachableReason::AlreadyTraced)
        );

        let mut translated = base_input();
        translated.p_flag = P_TRANSLATED;
        assert_eq!(
            classify_attachability(translated),
            Attachability::NotAttachable(NotAttachableReason::UnsupportedArchitecture)
        );
    }

    #[test]
    fn display_name_prefers_path_filename_over_truncated_comm()
    {
        let path = Path::new("/tmp/ferros-fixture-conditional_breakpoints");
        assert_eq!(
            display_name(Some(path), "ferros-fixture-c"),
            "ferros-fixture-conditional_breakpoints"
        );
        assert_eq!(display_name(None, "launchd"), "launchd");
    }

    #[test]
    fn parse_kinfo_proc_reads_expected_fields()
    {
        let mut buf = vec![0_u8; KINFO_PROC_SIZE];
        buf[KINFO_START_SEC_OFFSET..KINFO_START_SEC_OFFSET + 8].copy_from_slice(&1_700_000_000_i64.to_ne_bytes());
        buf[KINFO_START_USEC_OFFSET..KINFO_START_USEC_OFFSET + 4].copy_from_slice(&250_000_i32.to_ne_bytes());
        buf[KINFO_P_FLAG_OFFSET..KINFO_P_FLAG_OFFSET + 4].copy_from_slice(&P_TRACED.to_ne_bytes());
        buf[KINFO_P_STAT_OFFSET] = 2; // SRUN
        buf[KINFO_P_PID_OFFSET..KINFO_P_PID_OFFSET + 4].copy_from_slice(&4242_i32.to_ne_bytes());
        buf[KINFO_P_COMM_OFFSET..KINFO_P_COMM_OFFSET + 6].copy_from_slice(b"ferros");
        buf[KINFO_EUID_OFFSET..KINFO_EUID_OFFSET + 4].copy_from_slice(&501_u32.to_ne_bytes());

        let parsed = parse_kinfo_proc(&buf).expect("valid kinfo_proc");
        assert_eq!(parsed.pid, 4242);
        assert_eq!(parsed.uid, 501);
        assert_eq!(parsed.p_flag, P_TRACED);
        assert_eq!(parsed.stat, 2);
        assert_eq!(parsed.comm, "ferros");
        assert_eq!(
            parsed.start_time,
            Some(SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 250_000_000))
        );
    }

    #[test]
    fn start_time_rejects_zero_and_out_of_range_microseconds()
    {
        assert_eq!(start_time_from_timeval(0, 0), None);
        assert_eq!(start_time_from_timeval(-1, 0), None);
        assert_eq!(start_time_from_timeval(100, -1), None);
        assert_eq!(start_time_from_timeval(100, 1_000_000), None);
    }

    #[test]
    fn a_group_ends_after_its_leader_which_keeps_its_status()
    {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command, Stdio};

        let mut leader = Command::new("/bin/sh")
            .args(["-c", "/bin/sleep 600 & echo $!; exit 7"])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("start sh");
        let id = ProcessId::new(leader.id());
        while !child_has_ended(id).expect("a child") {
            std::thread::sleep(Duration::from_millis(1));
        }
        kill_process_group(id).expect("the sleep is left");
        // The pipe ends only when the sleep, which holds it too, is gone.
        let printed = io::read_to_string(leader.stdout.take().expect("stdout")).expect("read");
        assert!(printed.trim().parse::<u32>().is_ok(), "{printed}");
        assert_eq!(leader.wait().expect("the status").code(), Some(7));
        assert!(child_has_ended(id).is_err(), "waited for");
    }
}
