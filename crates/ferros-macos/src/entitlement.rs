//! Whether this process may call `task_for_pid`.
//!
//! macOS grants that call to root and to a process whose code signature carries
//! `com.apple.security.cs.debugger`. A Cargo rebuild leaves `target/debug/ferros`
//! with only the linker's ad-hoc signature, so a direct run fails. The CLI prints
//! [`missing_debugger_entitlement_warning`] before that failure.
//!
//! The fix each message names depends on how the binary was installed
//! (`InstallKind`): `brew reinstall ferros` for Homebrew, `just sign-debugger` for a
//! build inside a ferros checkout, and otherwise `ferros setup` in CLI output
//! ([`missing_debugger_entitlement_warning`]) or a plain `codesign` command in the
//! front-end-neutral `task_for_pid` hint an embedder also sees.

use std::ffi::{c_char, c_void};
use std::path::{Component, Path};

/// Entitlement macOS requires for `task_for_pid` when the process is not root.
pub const DEBUGGER_ENTITLEMENT: &str = "com.apple.security.cs.debugger";

/// Fix for a Homebrew-managed `ferros` binary.
pub(crate) const BREW_REINSTALL_FIX: &str = "brew reinstall ferros";

/// Fix for a standalone `ferros` binary (such as `cargo install ferros`): it signs itself
/// ([`crate::setup::sign_current_exe`]).
pub(crate) const FERROS_SETUP_FIX: &str = "ferros setup";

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

/// How the binary at a path was installed, which decides the signing fix to suggest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallKind
{
    /// Under a Homebrew prefix or `Cellar/ferros`: `brew reinstall ferros` restores the signature.
    Homebrew,
    /// A Cargo build under a `target/` directory, as in a ferros checkout: `just sign-debugger`.
    Source,
    /// Anywhere else (`~/.cargo/bin`, a copied binary, an embedder): `ferros setup` in CLI output, a
    /// plain `codesign` command in the `task_for_pid` hint embedders also see.
    Standalone,
}

impl InstallKind
{
    /// The kind of install `exe` looks like, from its path alone.
    pub(crate) fn of(exe: &Path) -> Self
    {
        if is_homebrew_install(exe) {
            Self::Homebrew
        } else if is_cargo_target_build(exe) {
            Self::Source
        } else {
            Self::Standalone
        }
    }
}

/// Returns `true` when `exe` looks like a Homebrew-managed `ferros` binary.
///
/// Matches either a `Cellar/ferros` path-component pair (covering custom Homebrew
/// prefixes after symlink canonicalization) or the standard Homebrew prefixes
/// `/opt/homebrew`, `/usr/local/Cellar`, and `/home/linuxbrew/.linuxbrew`.
pub(crate) fn is_homebrew_install(exe: &Path) -> bool
{
    if exe.starts_with("/opt/homebrew")
        || exe.starts_with("/usr/local/Cellar")
        || exe.starts_with("/home/linuxbrew/.linuxbrew")
    {
        return true;
    }
    follows(exe, "Cellar", "ferros")
}

/// Whether `exe` sits inside a Cargo `target/<profile>/` directory.
fn is_cargo_target_build(exe: &Path) -> bool
{
    exe.parent().is_some_and(|dir| {
        dir.components()
            .any(|component| matches!(component, Component::Normal(name) if name == "target"))
    })
}

/// Whether a `first` component is directly followed by a `second` one in `path`.
fn follows(path: &Path, first: &str, second: &str) -> bool
{
    let mut prev = false;
    for component in path.components() {
        if let Component::Normal(name) = component {
            if prev && name == second {
                return true;
            }
            prev = name == first;
        } else {
            prev = false;
        }
    }
    false
}

/// The `codesign` command that adds [`DEBUGGER_ENTITLEMENT`] to the binary at `target`.
fn codesign_command(target: &str) -> String
{
    format!("codesign --force --sign - --entitlements <plist granting {DEBUGGER_ENTITLEMENT}> {target}")
}

/// One-line warning when this process lacks the debugger entitlement, or `None` when
/// it is root or the entitlement is present.
///
/// The fix depends on the install (`InstallKind`): `brew reinstall ferros`, `just
/// install` or `just sign-debugger` with this executable's path, or `ferros setup`,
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
    let which = exe.map_or_else(|| "this binary".to_owned(), |path| path.display().to_string());
    let target = exe.map_or_else(|| "<path>".to_owned(), shell_quote);
    let fix = match exe.map(InstallKind::of) {
        Some(InstallKind::Homebrew) => format!("run `{BREW_REINSTALL_FIX}`"),
        Some(InstallKind::Standalone) => format!("run `{FERROS_SETUP_FIX}` to sign it"),
        Some(InstallKind::Source) | None => format!("run `just install` or `just sign-debugger {target}`"),
    };
    format!("warning: {which} lacks {DEBUGGER_ENTITLEMENT}, so task_for_pid will fail; {fix}")
}

/// Whether `ferros launch --resign` could get past a refused `task_for_pid`.
///
/// `false` when this process itself lacks [`DEBUGGER_ENTITLEMENT`] (re-signing the target
/// does not help an unsigned debugger), or when there is no graphic session and the
/// `system.privilege.taskport` rule needs user authentication (as over SSH). Otherwise
/// `true`: the target may be hardened or an Apple system binary.
#[must_use]
pub fn resign_hint_applies() -> bool
{
    match debugger_access() {
        DebuggerAccess::Missing => false,
        DebuggerAccess::Root => true,
        DebuggerAccess::Entitled => {
            crate::report::has_graphic_access()
                || !crate::report::read_taskport_rule().is_some_and(|rule| rule.requires_user_auth())
        }
    }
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
    let which = exe.map_or_else(String::new, |path| format!(" ({})", path.display()));
    let target = exe.map_or_else(|| "<binary>".to_owned(), shell_quote);
    match exe.map(InstallKind::of) {
        Some(InstallKind::Homebrew) => format!(
            "This Homebrew install of ferros{which} lacks the `{DEBUGGER_ENTITLEMENT}` entitlement; run \
             `{BREW_REINSTALL_FIX}`, then rerun it."
        ),
        Some(InstallKind::Standalone) => format!(
            "Sign the executable that hosts ferros{which} with the `{DEBUGGER_ENTITLEMENT}` entitlement (`{}`), or \
             reinstall it, then rerun the signed binary.",
            codesign_command(&target)
        ),
        Some(InstallKind::Source) | None => format!(
            "Sign the executable that hosts ferros{which} with the `{DEBUGGER_ENTITLEMENT}` entitlement (from the ferros \
             repository root: `just sign-debugger {target}`), then rerun the signed binary."
        ),
    }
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

    use super::{DebuggerAccess, InstallKind, debugger_entitlement_warning, host_hint, task_for_pid_hint_for};

    const REPO_EXE: &str = "/Users/alice/ferros/target/debug/ferros";
    const BREW_EXE: &str = "/opt/homebrew/bin/ferros";

    #[test]
    fn host_hint_names_the_host_executable_not_the_cli()
    {
        let hint = host_hint(Some(Path::new("/src/my app/target/debug/embedder")));
        assert!(
            hint.contains("executable that hosts ferros (/src/my app/target/debug/embedder)"),
            "{hint}"
        );
        assert!(
            hint.contains("`just sign-debugger '/src/my app/target/debug/embedder'`"),
            "{hint}"
        );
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
        let line = debugger_entitlement_warning(Some(Path::new(REPO_EXE)));
        assert!(line.starts_with("warning: "), "{line}");
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("com.apple.security.cs.debugger"), "{line}");
        assert!(line.contains("`just install`"), "{line}");
        assert!(
            line.contains("`just sign-debugger /Users/alice/ferros/target/debug/ferros`"),
            "{line}"
        );
        assert!(line.contains("task_for_pid"), "{line}");
    }

    #[test]
    fn warning_quotes_a_path_the_shell_would_split()
    {
        let line = debugger_entitlement_warning(Some(Path::new("/tmp/my ferros/target/debug/ferros")));
        assert!(
            line.contains("`just sign-debugger '/tmp/my ferros/target/debug/ferros'`"),
            "{line}"
        );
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
                    Some(Path::new(REPO_EXE)),
                    graphic_access,
                    taskport_needs_auth,
                );
                assert!(
                    hint.contains(&format!("Sign the executable that hosts ferros ({REPO_EXE})")),
                    "{hint}"
                );
                assert!(hint.contains(&format!("`just sign-debugger {REPO_EXE}`")), "{hint}");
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

    #[test]
    fn install_kind_tells_homebrew_source_and_standalone_apart()
    {
        assert_eq!(InstallKind::of(Path::new(BREW_EXE)), InstallKind::Homebrew);
        assert_eq!(
            InstallKind::of(Path::new("/opt/homebrew/Cellar/ferros/0.1.0/bin/ferros")),
            InstallKind::Homebrew
        );
        assert_eq!(
            InstallKind::of(Path::new("/Users/alice/homebrew/Cellar/ferros/0.1.0/bin/ferros")),
            InstallKind::Homebrew
        );
        assert_eq!(InstallKind::of(Path::new(REPO_EXE)), InstallKind::Source);
        assert_eq!(
            InstallKind::of(Path::new("/Users/alice/ferros/target/release/ferros")),
            InstallKind::Source
        );
        assert_eq!(
            InstallKind::of(Path::new("/Users/alice/.cargo/bin/ferros")),
            InstallKind::Standalone
        );
        assert_eq!(InstallKind::of(Path::new("/usr/local/bin/ferros")), InstallKind::Standalone);
        assert_eq!(InstallKind::of(Path::new("/tmp/target")), InstallKind::Standalone);
    }

    #[test]
    fn homebrew_warning_and_hint_recommend_brew_reinstall_only()
    {
        let line = debugger_entitlement_warning(Some(Path::new(BREW_EXE)));
        let hint = host_hint(Some(Path::new(BREW_EXE)));
        for text in [&line, &hint] {
            assert!(text.contains("`brew reinstall ferros`"), "{text}");
            assert!(text.contains("com.apple.security.cs.debugger"), "{text}");
            assert!(!text.contains("just sign-debugger"), "{text}");
            assert!(!text.contains("just install"), "{text}");
            assert!(!text.contains("codesign"), "{text}");
        }
        assert!(line.starts_with("warning: /opt/homebrew/bin/ferros lacks"), "{line}");
        assert!(hint.contains("(/opt/homebrew/bin/ferros)"), "{hint}");
        for graphic_access in [false, true] {
            let hint = task_for_pid_hint_for(DebuggerAccess::Missing, Some(Path::new(BREW_EXE)), graphic_access, true);
            assert!(hint.contains("`brew reinstall ferros`"), "{hint}");
            assert!(!hint.contains("just sign-debugger"), "{hint}");
        }
    }

    #[test]
    fn standalone_warning_names_ferros_setup_and_hint_gives_codesign()
    {
        let exe = Path::new("/Users/alice/bin/my ferros");
        let line = debugger_entitlement_warning(Some(exe));
        assert!(line.contains("run `ferros setup` to sign it"), "{line}");
        let hint = host_hint(Some(exe));
        // The `task_for_pid` hint also reaches embedders, whose host is not `ferros`.
        assert!(
            hint.contains(
                "`codesign --force --sign - --entitlements <plist granting com.apple.security.cs.debugger> \
                 '/Users/alice/bin/my ferros'`"
            ),
            "{hint}"
        );
        assert!(hint.contains("reinstall"), "{hint}");
        assert!(!hint.contains("ferros setup"), "{hint}");
        for text in [&line, &hint] {
            assert!(!text.contains("just sign-debugger"), "{text}");
            assert!(!text.contains("just install"), "{text}");
            assert!(!text.contains("brew"), "{text}");
        }
        assert!(
            hint.contains("executable that hosts ferros (/Users/alice/bin/my ferros)"),
            "{hint}"
        );
    }
}
