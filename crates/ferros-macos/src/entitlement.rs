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

/// What to do when `task_for_pid` is refused: sign the executable hosting ferros.
///
/// Front-end neutral: it names this process's executable (the `ferros` CLI, or an
/// embedder linking `ferros-sdk`), not `ferros` itself, and suggests no CLI command, so
/// each front end adds its own next step.
#[must_use]
pub(crate) fn sign_host_hint() -> String
{
    host_hint(std::env::current_exe().ok().as_deref())
}

/// [`sign_host_hint`] for an executable at `exe`; `None` uses the placeholder `<binary>`.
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

    use super::{debugger_entitlement_warning, host_hint};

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
}
