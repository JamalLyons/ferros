//! Whether this process may call `task_for_pid`.
//!
//! macOS grants that call to root and to a process whose code signature carries
//! `com.apple.security.cs.debugger`. A Cargo rebuild leaves `target/debug/ferros`
//! with only the linker's ad-hoc signature, so a direct run fails. The CLI prints
//! [`missing_debugger_entitlement_warning`] before that failure.

use std::ffi::{c_char, c_void};
use std::path::Path;

/// Entitlement macOS requires for `task_for_pid` when the process is not root.
pub const DEBUGGER_ENTITLEMENT: &str = "com.apple.security.cs.debugger";

/// `kCFStringEncodingUTF8` from `CFString.h`.
const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFTypeRef = *const c_void;
type CFErrorRef = *mut c_void;
type SecTaskRef = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFAllocatorRef, c_str: *const c_char, encoding: u32) -> CFStringRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTaskCreateFromSelf(allocator: CFAllocatorRef) -> SecTaskRef;
    fn SecTaskCopyValueForEntitlement(task: SecTaskRef, entitlement: CFStringRef, error: *mut CFErrorRef) -> CFTypeRef;
}

/// Why a following `task_for_pid` will or will not be refused for lack of the debugger entitlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DebuggerAccess
{
    /// Effective uid is 0, so the kernel allows `task_for_pid` without the entitlement.
    Root,
    /// This process's signature carries [`DEBUGGER_ENTITLEMENT`] and the kernel granted it.
    Entitled,
    /// Not root, and the entitlement is absent or could not be read.
    Missing,
}

/// This process's debugger access: root, the entitlement, or neither.
pub(crate) fn debugger_access() -> DebuggerAccess
{
    // SAFETY: `geteuid` only reads the calling process's credentials.
    if unsafe { libc::geteuid() } == 0 {
        return DebuggerAccess::Root;
    }
    if has_debugger_entitlement() {
        DebuggerAccess::Entitled
    } else {
        DebuggerAccess::Missing
    }
}

/// Whether the kernel granted this process [`DEBUGGER_ENTITLEMENT`].
///
/// `SecTaskCopyValueForEntitlement` reads the entitlement the kernel holds for the
/// running task, which is what `task_for_pid` checks. A missing or unreadable value
/// is treated as absent so the CLI warns instead of failing with only `KERN_FAILURE`.
fn has_debugger_entitlement() -> bool
{
    let name = c"com.apple.security.cs.debugger";
    // SAFETY: `name` is a NUL-terminated constant. Each CoreFoundation object created
    // here is released before return. `CFGetTypeID` and `CFBooleanGetValue` run only on
    // the non-null value `SecTaskCopyValueForEntitlement` returned.
    unsafe {
        let task = SecTaskCreateFromSelf(std::ptr::null());
        if task.is_null() {
            return false;
        }
        let key = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), CF_STRING_ENCODING_UTF8);
        if key.is_null() {
            CFRelease(task.cast());
            return false;
        }
        let mut error: CFErrorRef = std::ptr::null_mut();
        let value = SecTaskCopyValueForEntitlement(task, key, &raw mut error);
        let granted = !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value) != 0;
        if !value.is_null() {
            CFRelease(value);
        }
        if !error.is_null() {
            CFRelease(error.cast());
        }
        CFRelease(key);
        CFRelease(task.cast());
        granted
    }
}

/// One-line warning when this process lacks the debugger entitlement, or `None` when
/// it is root or the entitlement is present.
///
/// The line names `just install` and `just sign-debugger` with this executable's path,
/// so a direct run of an unsigned `ferros` says how to fix it before `task_for_pid` fails.
#[must_use]
pub fn missing_debugger_entitlement_warning() -> Option<String>
{
    if debugger_access() != DebuggerAccess::Missing {
        return None;
    }
    Some(debugger_entitlement_warning(std::env::current_exe().ok().as_deref()))
}

/// The warning line for a binary at `exe` that lacks the debugger entitlement.
///
/// `None` means the path is unknown; the sign command then uses the placeholder `<path>`.
fn debugger_entitlement_warning(exe: Option<&Path>) -> String
{
    let sign = match exe {
        Some(path) => format!("`just sign-debugger {}`", shell_quote(path)),
        None => "`just sign-debugger <path>`".to_owned(),
    };
    let which = exe.map_or_else(|| "this binary".to_owned(), |path| path.display().to_string());
    format!("warning: {which} lacks {DEBUGGER_ENTITLEMENT}, so task_for_pid will fail; run `just install` or {sign}")
}

/// What to do when `task_for_pid` is refused, chosen by cause.
///
/// - When this process lacks [`DEBUGGER_ENTITLEMENT`], returns [`host_hint`] to sign the
///   executable hosting ferros.
/// - When the entitlement is present, there is no graphic session (such as over SSH), and
///   the `system.privilege.taskport` rule requires user authentication, names the missing
///   graphic session and its fixes.
/// - Otherwise, names the likely target restrictions.
///
/// Front-end neutral: serves both the `ferros` CLI and `ferros-sdk` embedders, and
/// suggests no CLI launch command. It never repeats `ferros report`: the
/// `permission_denied` remedy front ends print beside it already says to run it.
#[must_use]
pub(crate) fn task_for_pid_hint() -> String
{
    let access = debugger_access();
    if access == DebuggerAccess::Missing {
        return host_hint(std::env::current_exe().ok().as_deref());
    }
    let graphic_access = crate::report::has_graphic_access();
    let taskport_needs_auth =
        !graphic_access && crate::report::read_taskport_rule().is_some_and(|rule| rule.requires_user_auth());
    task_for_pid_hint_for(
        access,
        std::env::current_exe().ok().as_deref(),
        graphic_access,
        taskport_needs_auth,
    )
}

/// Pure hint selector for [`task_for_pid_hint`].
fn task_for_pid_hint_for(
    access: DebuggerAccess,
    exe: Option<&Path>,
    graphic_access: bool,
    taskport_needs_auth: bool,
) -> String
{
    match access {
        DebuggerAccess::Missing => host_hint(exe),
        DebuggerAccess::Entitled if !graphic_access && taskport_needs_auth => format!(
            "This binary has the `{DEBUGGER_ENTITLEMENT}` entitlement, but macOS cannot show the Developer Tools Access \
             authorization dialog without a graphic session (such as over SSH). Run from a desktop session to approve the \
             dialog once, or allow headless debugging with `sudo security authorizationdb write {} allow`.",
            crate::report::TASKPORT_RIGHT,
        ),
        DebuggerAccess::Entitled | DebuggerAccess::Root => "macOS refused debugger access although this process may debug; \
                                                            the target may be restricted (such as by Hardened Runtime or \
                                                            System Integrity Protection)."
            .to_owned(),
    }
}

/// [`task_for_pid_hint`] for an unsigned executable at `exe`; `None` uses `<binary>`.
fn host_hint(exe: Option<&Path>) -> String
{
    let (which, sign) = match exe {
        Some(path) => (format!("({})", path.display()), shell_quote(path)),
        None => (String::new(), "<binary>".to_owned()),
    };
    let which = if which.is_empty() {
        String::new()
    } else {
        format!(" {which}")
    };
    format!(
        "Sign the executable that hosts ferros{which} with the `{DEBUGGER_ENTITLEMENT}` entitlement (from the ferros \
         repository root: `just sign-debugger {sign}`), then rerun the signed binary."
    )
}

/// One shell word for `path`: unchanged when it is a plain path, otherwise single-quoted.
fn shell_quote(path: &Path) -> String
{
    let text = path.display().to_string();
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | '=' | ':' | '@' | '%' | ','));
    if plain {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use super::{DebuggerAccess, debugger_entitlement_warning, host_hint, task_for_pid_hint_for};

    #[test]
    fn host_hint_names_the_host_executable_not_the_cli()
    {
        let hint = host_hint(Some(Path::new("/tmp/my embedder")));
        assert!(hint.contains("executable that hosts ferros (/tmp/my embedder)"), "{hint}");
        assert!(hint.contains("`just sign-debugger '/tmp/my embedder'`"), "{hint}");
        assert!(hint.contains("com.apple.security.cs.debugger"), "{hint}");
        assert!(!hint.contains("ferros launch"), "{hint}");
        assert!(!hint.contains("path-to-ferros"), "{hint}");
    }

    #[test]
    fn host_hint_without_a_path_names_the_placeholder()
    {
        let hint = host_hint(None);
        assert!(hint.contains("executable that hosts ferros with"), "{hint}");
        assert!(hint.contains("`just sign-debugger <binary>`"), "{hint}");
    }

    #[test]
    fn warning_names_install_and_sign_debugger()
    {
        let line = debugger_entitlement_warning(Some(Path::new("/tmp/ferros")));
        assert!(line.starts_with("warning: "), "{line}");
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("com.apple.security.cs.debugger"), "{line}");
        assert!(line.contains("`just install`"), "{line}");
        assert!(line.contains("`just sign-debugger /tmp/ferros`"), "{line}");
        assert!(line.contains("task_for_pid"), "{line}");
    }

    #[test]
    fn warning_quotes_a_path_the_shell_would_split()
    {
        let line = debugger_entitlement_warning(Some(Path::new("/tmp/my ferros")));
        assert!(line.contains("`just sign-debugger '/tmp/my ferros'`"), "{line}");
    }

    #[test]
    fn warning_without_a_path_names_the_placeholder()
    {
        let line = debugger_entitlement_warning(None);
        assert!(line.contains("this binary lacks"), "{line}");
        assert!(line.contains("`just install`"), "{line}");
        assert!(line.contains("`just sign-debugger <path>`"), "{line}");
    }

    #[test]
    fn task_for_pid_hint_missing_entitlement_gives_signing_hint()
    {
        for graphic_access in [false, true] {
            for taskport_needs_auth in [false, true] {
                let hint = task_for_pid_hint_for(
                    DebuggerAccess::Missing,
                    Some(Path::new("/opt/homebrew/bin/ferros")),
                    graphic_access,
                    taskport_needs_auth,
                );
                assert!(
                    hint.contains("Sign the executable that hosts ferros (/opt/homebrew/bin/ferros)"),
                    "{hint}"
                );
                assert!(hint.contains("`just sign-debugger /opt/homebrew/bin/ferros`"), "{hint}");
                assert!(hint.contains("com.apple.security.cs.debugger"), "{hint}");
                assert!(!hint.contains("graphic session"), "{hint}");
            }
        }
    }

    #[test]
    fn task_for_pid_hint_signed_without_graphic_session_and_auth_rule_names_ssh_fixes()
    {
        let hint = task_for_pid_hint_for(
            DebuggerAccess::Entitled,
            Some(Path::new("/opt/homebrew/bin/ferros")),
            false,
            true,
        );
        assert!(!hint.contains("Sign the executable"), "{hint}");
        assert!(!hint.contains("just sign-debugger"), "{hint}");
        assert!(hint.contains("graphic session"), "{hint}");
        assert!(hint.contains("SSH"), "{hint}");
        assert!(hint.contains("desktop session"), "{hint}");
        assert!(
            hint.contains("sudo security authorizationdb write system.privilege.taskport allow"),
            "{hint}"
        );
        // The `permission_denied` remedy already says to run `ferros report`.
        assert!(!hint.contains("ferros report"), "{hint}");
        assert!(!hint.contains("ferros launch"), "{hint}");
        assert!(!hint.contains("sudo ferros"), "{hint}");
    }

    #[test]
    fn task_for_pid_hint_signed_with_graphic_session_or_no_auth_names_target_restrictions()
    {
        let cases = [
            (DebuggerAccess::Entitled, true, true),
            (DebuggerAccess::Entitled, true, false),
            (DebuggerAccess::Entitled, false, false),
            (DebuggerAccess::Root, false, true),
            (DebuggerAccess::Root, true, false),
        ];
        for (access, graphic_access, taskport_needs_auth) in cases {
            let hint = task_for_pid_hint_for(
                access,
                Some(Path::new("/opt/homebrew/bin/ferros")),
                graphic_access,
                taskport_needs_auth,
            );
            assert!(
                hint.contains("Hardened Runtime"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("ferros report"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("Sign the executable"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("just sign-debugger"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("graphic session"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("ferros launch"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
            assert!(
                !hint.contains("sudo ferros"),
                "{access:?} {graphic_access} {taskport_needs_auth}: {hint}"
            );
        }
    }
}
