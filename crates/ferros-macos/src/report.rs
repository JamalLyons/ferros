//! macOS diagnostic probes for `ferros report`.
//!
//! Every probe is read-only, never invokes `sudo`, and degrades to `unknown` when a tool
//! or system query is unavailable. Pure parsers are separated from OS calls so unit tests
//! can verify them without depending on the host's configuration.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Constants and FFI ----`: Security framework constants, `TASKPORT_RIGHT`,
//!   and `SessionGetInfo`.
//! - `---- Public probes ----`: `probe_system`, `probe_developer_tools`, `probe_checks`,
//!   `inspect_target`, `inspect_macho_bytes`, and target architecture helpers
//!   (`host_architecture`, `architecture_name`, `record_architecture`,
//!   `architecture_warning`).
//! - `---- Code signing and self checks ----`: `CodeSignInfo`, `probe_codesign`,
//!   `parse_codesign_details`, install-specific fixes (`signature_fix_hint`,
//!   `entitlement_fix_hint`, over `entitlement::InstallKind`), `probe_self_signature`,
//!   `evaluate_self_signature`, `probe_self_entitlement`, and `evaluate_self_entitlement`.
//! - `---- Host policy probes ----`: `DevToolsSecurity`, `system.privilege.taskport`
//!   authorization rule parsing and evaluation, and `csrutil` SIP status.
//! - `---- System and subprocess helpers ----`: developer tools version parsers,
//!   `has_graphic_access`, `probe_rosetta`, `sysctl_*`, and `run_quiet*`.
//! - `---- Tests ----`: unit tests for parsers, hint selection, and host probes.

use std::ffi::{CStr, CString, c_int, c_void};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use ferros_core::report::{CheckStatus, ReportCheck, SystemInfo, TargetInfo};
use object::{Object as _, ObjectKind};

use crate::entitlement::{
    BREW_REINSTALL_FIX, DEBUGGER_ENTITLEMENT, DebuggerAccess, FERROS_SETUP_FIX, InstallKind, debugger_access,
};
use crate::macho::debuginfo::{
    CompanionSearch, DebugInfoOptions, discover_companion, has_debug_map, has_dwarf, universal_slices,
};

// ---- Constants and FFI ----

/// `callerSecuritySession` from `<Security/AuthSession.h>`.
const CALLER_SECURITY_SESSION: u32 = u32::MAX;
/// `sessionHasGraphicAccess` from `<Security/AuthSession.h>`.
const SESSION_HAS_GRAPHIC_ACCESS: u32 = 0x0010;
/// `errSessionSuccess` from `<Security/AuthSession.h>`.
const ERR_SESSION_SUCCESS: i32 = 0;

/// Authorization right controlling `task_for_pid`.
pub(crate) const TASKPORT_RIGHT: &str = "system.privilege.taskport";

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SessionGetInfo(session: u32, session_id: *mut u32, attributes: *mut u32) -> i32;
}

// ---- Public probes ----

/// Collect macOS operating system and hardware facts.
#[must_use]
pub fn probe_system() -> SystemInfo
{
    let os_version = sysctl_string("kern.osproductversion");
    let os_build = sysctl_string("kern.osversion");
    let cpu = sysctl_string("machdep.cpu.brand_string");
    let rosetta = probe_rosetta();
    let cpus = sysctl_i32("hw.logicalcpu")
        .ok()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .and_then(|n| u32::try_from(n.get()).ok())
        });
    let memory_mib = sysctl_u64("hw.memsize").map(|bytes| bytes / (1024 * 1024));

    SystemInfo {
        os: "macOS".to_owned(),
        os_version,
        os_build,
        arch: std::env::consts::ARCH.to_owned(),
        cpu,
        rosetta,
        cpus,
        memory_mib,
    }
}

/// Probe Xcode or Command Line Tools version without triggering an install prompt.
#[must_use]
pub fn probe_developer_tools() -> Option<String>
{
    let output = run_quiet("xcode-select", &["-p"])?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        return None;
    }
    if path.contains(".app/Contents/Developer")
        && let Some(xcode_out) = run_quiet("xcodebuild", &["-version"])
        && xcode_out.status.success()
        && let Some(parsed) = parse_xcodebuild_version(&String::from_utf8_lossy(&xcode_out.stdout))
    {
        return Some(parsed);
    }
    if let Some(pkg_out) = run_quiet("pkgutil", &["--pkg-info=com.apple.pkg.CLTools_Executables"])
        && pkg_out.status.success()
        && let Some(parsed) = parse_cltools_pkg_info(&String::from_utf8_lossy(&pkg_out.stdout))
    {
        return Some(parsed);
    }
    None
}

/// Collect macOS debugger permission checks for the running executable and host.
#[must_use]
pub fn probe_checks() -> Vec<ReportCheck>
{
    let exe = std::env::current_exe()
        .ok()
        .map(|path| fs::canonicalize(&path).unwrap_or(path));
    vec![
        probe_self_signature(exe.as_deref()),
        probe_self_entitlement(exe.as_deref()),
        probe_devtools_security(),
        probe_taskport_rule(),
        probe_sip(),
    ]
}

/// Inspect a target binary passed to `ferros report --target <BINARY>`.
///
/// Never fails or writes to disk: missing or unreadable targets leave fields as `None`
/// (rendered as `unknown`).
#[must_use]
pub fn inspect_target(path: &Path) -> TargetInfo
{
    let mut info = TargetInfo::unknown(path.display().to_string());
    match path.try_exists() {
        Ok(true) => info.exists = Some(true),
        Ok(false) => {
            info.exists = Some(false);
            return info;
        }
        Err(_) => return info,
    }

    if let Ok(bytes) = fs::read(path) {
        inspect_macho_bytes(path, &bytes, &mut info);
    }

    if let Some(sig) = probe_codesign(path) {
        info.hardened_runtime = sig.hardened_runtime;
        info.signature = Some(sig.summary());
    }

    info
}

fn inspect_macho_bytes(path: &Path, bytes: &[u8], info: &mut TargetInfo)
{
    let slice_bytes = match universal_slices(bytes) {
        Some(Ok(slices)) => {
            let arches: Vec<object::Architecture> = slices.iter().map(|s| s.architecture).collect();
            record_architecture(info, &arches, true);
            let host_arch = host_architecture();
            slices
                .iter()
                .find(|s| s.architecture == host_arch)
                .or_else(|| slices.first())
                .and_then(|s| s.data.ok())
        }
        Some(Err(_)) => None,
        None => Some(bytes),
    };

    let Some(slice_bytes) = slice_bytes else {
        info.executable = Some(false);
        return;
    };

    let Ok(file) = object::File::parse(slice_bytes) else {
        info.executable = Some(false);
        return;
    };

    let is_macho = matches!(file, object::File::MachO32(_) | object::File::MachO64(_));
    if !is_macho {
        info.executable = Some(false);
        return;
    }

    if info.architecture.is_none() {
        record_architecture(info, &[file.architecture()], false);
    }
    info.executable = Some(file.kind() == ObjectKind::Executable);

    if has_dwarf(&file) {
        info.debug_info = Some("embedded".to_owned());
        return;
    }

    let options = DebugInfoOptions {
        dsymutil: None,
        ..DebugInfoOptions::default()
    };
    if let Ok(Some(search)) = CompanionSearch::for_executable(path, &file, &options)
        && discover_companion(path, &search, &options, || false).is_ok()
    {
        info.debug_info = Some("dSYM".to_owned());
        return;
    }

    if has_debug_map(&file) {
        info.debug_info = Some("debug map (no dSYM)".to_owned());
    } else {
        info.debug_info = Some("none".to_owned());
    }
}

/// The architecture this process runs as.
fn host_architecture() -> object::Architecture
{
    match std::env::consts::ARCH {
        "aarch64" => object::Architecture::Aarch64,
        "x86_64" => object::Architecture::X86_64,
        _ => object::Architecture::Unknown,
    }
}

/// Short name for a CPU architecture as `file` and `lipo` print it.
fn architecture_name(architecture: object::Architecture) -> String
{
    match architecture {
        object::Architecture::Aarch64 => "arm64".to_owned(),
        object::Architecture::X86_64 => "x86_64".to_owned(),
        object::Architecture::I386 => "i386".to_owned(),
        object::Architecture::Arm => "arm".to_owned(),
        other => format!("{other:?}").to_lowercase(),
    }
}

/// Fill `info.architecture` from the binary's slice `arches` (`universal` when it is a
/// multi-architecture file) and warn when no slice is arm64, the only architecture the
/// backend debugs.
fn record_architecture(info: &mut TargetInfo, arches: &[object::Architecture], universal: bool)
{
    let names: Vec<String> = arches.iter().copied().map(architecture_name).collect();
    info.architecture = Some(if universal {
        format!("universal ({})", names.join(", "))
    } else {
        names.join(", ")
    });
    info.architecture_warning = architecture_warning(arches, &names);
}

/// The warning for a binary with slice `arches`, or `None` when one of them is arm64.
fn architecture_warning(arches: &[object::Architecture], names: &[String]) -> Option<String>
{
    if arches.is_empty() || arches.contains(&object::Architecture::Aarch64) {
        return None;
    }
    let what = if arches.iter().all(|arch| *arch == object::Architecture::X86_64) {
        "x86_64 only".to_owned()
    } else {
        format!("no arm64 slice ({})", names.join(", "))
    };
    Some(format!(
        "{what}: ferros debugs arm64 programs; rebuild for aarch64-apple-darwin (`cargo build --target \
         aarch64-apple-darwin`) and confirm with `file <binary>`"
    ))
}

// ---- Code signing and self checks ----

/// Parsed summary of `codesign --verify` and `codesign -dv --verbose=2`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CodeSignInfo
{
    valid: Option<bool>,
    unsigned: bool,
    adhoc: bool,
    authority: Option<String>,
    hardened_runtime: Option<bool>,
    invalid_reason: Option<String>,
}

impl CodeSignInfo
{
    fn summary(&self) -> String
    {
        if self.unsigned {
            return "unsigned".to_owned();
        }
        let kind = if self.adhoc {
            "ad-hoc".to_owned()
        } else if let Some(auth) = &self.authority {
            auth.clone()
        } else {
            "signed".to_owned()
        };
        match self.valid {
            Some(true) => format!("valid ({kind})"),
            Some(false) => match &self.invalid_reason {
                Some(reason) => format!("invalid ({reason})"),
                None => "invalid".to_owned(),
            },
            None => kind,
        }
    }
}

fn probe_codesign(path: &Path) -> Option<CodeSignInfo>
{
    let verify = run_quiet_path("codesign", &["--verify"], path)?;
    let verify_stderr = String::from_utf8_lossy(&verify.stderr).trim().to_owned();

    if !verify.status.success() && verify_stderr.contains("code object is not signed at all") {
        return Some(CodeSignInfo {
            valid: Some(false),
            unsigned: true,
            adhoc: false,
            authority: None,
            hardened_runtime: Some(false),
            invalid_reason: None,
        });
    }

    let detail = run_quiet_path("codesign", &["-dv", "--verbose=2"], path)?;
    let detail_stderr = String::from_utf8_lossy(&detail.stderr);
    let mut parsed = parse_codesign_details(&detail_stderr);
    parsed.valid = Some(verify.status.success());
    if !verify.status.success() && !verify_stderr.is_empty() {
        parsed.invalid_reason = Some(verify_stderr.lines().next().unwrap_or(&verify_stderr).trim().to_owned());
    }
    Some(parsed)
}

fn parse_codesign_details(stderr: &str) -> CodeSignInfo
{
    let mut info = CodeSignInfo {
        valid: None,
        unsigned: false,
        adhoc: false,
        authority: None,
        hardened_runtime: None,
        invalid_reason: None,
    };

    for line in stderr.lines() {
        let trimmed = line.trim();
        if trimmed.contains("code object is not signed at all") {
            info.unsigned = true;
            info.hardened_runtime = Some(false);
        } else if trimmed == "Signature=adhoc" {
            info.adhoc = true;
        } else if let Some(auth) = trimmed.strip_prefix("Authority=")
            && info.authority.is_none()
        {
            info.authority = Some(auth.trim().to_owned());
        } else if let Some((_, after)) = trimmed.split_once("flags=0x") {
            let hex: String = after.chars().take_while(char::is_ascii_hexdigit).collect();
            if let Ok(value) = u32::from_str_radix(&hex, 16) {
                // CS_RUNTIME = 0x10000
                info.hardened_runtime = Some((value & 0x0001_0000) != 0);
            } else if after.contains("(runtime") || after.contains(",runtime") {
                info.hardened_runtime = Some(true);
            }
        }
    }

    info
}

fn signature_fix_hint(exe: &Path) -> String
{
    match InstallKind::of(exe) {
        InstallKind::Homebrew => BREW_REINSTALL_FIX.to_owned(),
        InstallKind::Source => format!("just sign-debugger {}", exe.display()),
        InstallKind::Standalone => FERROS_SETUP_FIX.to_owned(),
    }
}

fn entitlement_fix_hint(exe: Option<&Path>) -> String
{
    let Some(path) = exe else {
        return "just install".to_owned();
    };
    match InstallKind::of(path) {
        InstallKind::Homebrew => BREW_REINSTALL_FIX.to_owned(),
        InstallKind::Source => format!("just install (or `just sign-debugger {}`)", path.display()),
        InstallKind::Standalone => FERROS_SETUP_FIX.to_owned(),
    }
}

fn probe_self_signature(exe: Option<&Path>) -> ReportCheck
{
    let id = "debugger-signature";
    let label = "signature";
    let Some(exe) = exe else {
        return ReportCheck::new(id, label, CheckStatus::Unknown, "cannot determine current executable");
    };
    let Some(sig) = probe_codesign(exe) else {
        return ReportCheck::new(id, label, CheckStatus::Unknown, "codesign unavailable");
    };
    evaluate_self_signature(exe, sig)
}

fn evaluate_self_signature(exe: &Path, sig: CodeSignInfo) -> ReportCheck
{
    let id = "debugger-signature";
    let label = "signature";
    let fix = signature_fix_hint(exe);
    if sig.unsigned {
        return ReportCheck::new(id, label, CheckStatus::Fail, "not signed").with_fix(fix);
    }
    match sig.valid {
        Some(true) => {
            let desc = if sig.adhoc {
                "ad hoc".to_owned()
            } else if let Some(auth) = sig.authority {
                auth
            } else {
                "valid".to_owned()
            };
            ReportCheck::new(id, label, CheckStatus::Pass, desc)
        }
        Some(false) => {
            let detail = match sig.invalid_reason {
                Some(reason) => format!("invalid: {reason}"),
                None => "signature does not verify".to_owned(),
            };
            ReportCheck::new(id, label, CheckStatus::Fail, detail).with_fix(fix)
        }
        None => ReportCheck::new(id, label, CheckStatus::Unknown, "could not verify signature"),
    }
}

fn probe_self_entitlement(exe: Option<&Path>) -> ReportCheck
{
    evaluate_self_entitlement(debugger_access(), exe)
}

fn evaluate_self_entitlement(access: DebuggerAccess, exe: Option<&Path>) -> ReportCheck
{
    let id = "debugger-entitlement";
    let label = "debugger entitlement";
    match access {
        DebuggerAccess::Root => ReportCheck::new(id, label, CheckStatus::Pass, "running as root"),
        DebuggerAccess::Entitled => ReportCheck::new(id, label, CheckStatus::Pass, format!("has {DEBUGGER_ENTITLEMENT}")),
        DebuggerAccess::Missing => {
            let fix = entitlement_fix_hint(exe);
            ReportCheck::new(id, label, CheckStatus::Fail, format!("missing {DEBUGGER_ENTITLEMENT}")).with_fix(fix)
        }
    }
}

// ---- Host policy probes ----

fn probe_devtools_security() -> ReportCheck
{
    let Some(output) = run_quiet("DevToolsSecurity", &["-status"]) else {
        return evaluate_devtools_security(None, -1);
    };
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stdout.trim().is_empty() {
        stderr.trim().to_owned()
    } else {
        stdout.trim().to_owned()
    };
    evaluate_devtools_security(Some(&text), code)
}

fn evaluate_devtools_security(output: Option<&str>, status: i32) -> ReportCheck
{
    let id = "devtools-security";
    let label = "developer tools";
    let fix = "sudo DevToolsSecurity -enable";
    let Some(text) = output else {
        return ReportCheck::new(id, label, CheckStatus::Unknown, "DevToolsSecurity -status did not run");
    };
    if status != 0 {
        let detail = if text.is_empty() {
            "DevToolsSecurity -status failed".to_owned()
        } else {
            format!("DevToolsSecurity -status failed: {text}")
        };
        return ReportCheck::new(id, label, CheckStatus::Unknown, detail);
    }
    let trimmed = text.trim();
    if trimmed.contains("disabled") {
        ReportCheck::new(id, label, CheckStatus::Fail, trimmed).with_fix(fix)
    } else if trimmed.contains("enabled") {
        ReportCheck::new(id, label, CheckStatus::Pass, trimmed)
    } else {
        ReportCheck::new(
            id,
            label,
            CheckStatus::Warn,
            format!("unexpected DevToolsSecurity output: {trimmed}"),
        )
        .with_fix(fix)
    }
}

/// Classification of the `system.privilege.taskport` authorization rule, matching
/// `ferros-dev doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TaskportRule
{
    Allow,
    Deny,
    User
    {
        group: Option<String>,
        authenticate: bool,
    },
    Other(String),
}

impl TaskportRule
{
    /// Whether this rule requires interactive user authentication (`authenticate-user`).
    pub(crate) const fn requires_user_auth(&self) -> bool
    {
        matches!(self, Self::User { authenticate: true, .. })
    }
}

pub(crate) fn read_taskport_rule() -> Option<TaskportRule>
{
    let output = run_quiet("security", &["authorizationdb", "read", TASKPORT_RIGHT])?;
    if !output.status.success() {
        return None;
    }
    let xml = String::from_utf8_lossy(&output.stdout);
    parse_taskport_plist(&xml)
}

fn probe_taskport_rule() -> ReportCheck
{
    evaluate_taskport_rule(read_taskport_rule().as_ref(), has_graphic_access())
}

fn parse_taskport_plist(xml: &str) -> Option<TaskportRule>
{
    let class = plist_string_value(xml, "class");
    match class.as_deref() {
        Some("allow") => Some(TaskportRule::Allow),
        Some("deny") => Some(TaskportRule::Deny),
        Some("user") => {
            let group = plist_string_value(xml, "group");
            let authenticate = plist_bool_value(xml, "authenticate-user").unwrap_or(true);
            Some(TaskportRule::User { group, authenticate })
        }
        Some("rule") => {
            let rules = plist_rule_values(xml);
            if rules.len() == 1 && rules[0] == "allow" {
                Some(TaskportRule::Allow)
            } else if rules.iter().any(|r| r == "deny") {
                Some(TaskportRule::Deny)
            } else if rules.len() == 1 && rules[0] == "is-developer" {
                Some(TaskportRule::User {
                    group: Some("_developer".to_owned()),
                    authenticate: false,
                })
            } else if rules.len() == 1 && rules[0] == "authenticate-developer" {
                Some(TaskportRule::User {
                    group: Some("_developer".to_owned()),
                    authenticate: true,
                })
            } else {
                Some(TaskportRule::Other(format!("class rule, rule {}", rules.join(","))))
            }
        }
        Some(other) => Some(TaskportRule::Other(format!("class {other}"))),
        None => None,
    }
}

fn plist_after_key<'a>(xml: &'a str, key: &str) -> Option<&'a str>
{
    let needle = format!("<key>{key}</key>");
    let (_, after) = xml.split_once(needle.as_str())?;
    Some(after.trim_start())
}

fn plist_string_value(xml: &str, key: &str) -> Option<String>
{
    let after = plist_after_key(xml, key)?;
    let rest = after.strip_prefix("<string>")?;
    let (value, _) = rest.split_once("</string>")?;
    Some(value.to_owned())
}

fn plist_bool_value(xml: &str, key: &str) -> Option<bool>
{
    let after = plist_after_key(xml, key)?;
    if after.starts_with("<true/>") {
        Some(true)
    } else if after.starts_with("<false/>") {
        Some(false)
    } else {
        None
    }
}

fn plist_rule_values(xml: &str) -> Vec<String>
{
    let Some(after) = plist_after_key(xml, "rule") else {
        return Vec::new();
    };
    if let Some(rest) = after.strip_prefix("<string>")
        && let Some((value, _)) = rest.split_once("</string>")
    {
        return vec![value.to_owned()];
    }
    if let Some(rest) = after.strip_prefix("<array>")
        && let Some((mut rest, _)) = rest.split_once("</array>")
    {
        let mut out = Vec::new();
        while let Some((_, from_start)) = rest.split_once("<string>") {
            let Some((value, after_end)) = from_start.split_once("</string>") else {
                break;
            };
            out.push(value.to_owned());
            rest = after_end;
        }
        return out;
    }
    Vec::new()
}

fn evaluate_taskport_rule(rule: Option<&TaskportRule>, graphic: bool) -> ReportCheck
{
    let id = "taskport-rule";
    let label = "taskport rule";
    let Some(rule) = rule else {
        return ReportCheck::new(id, label, CheckStatus::Unknown, format!("cannot read {TASKPORT_RIGHT}"));
    };
    match rule {
        TaskportRule::Allow => ReportCheck::new(id, label, CheckStatus::Pass, "allow (task_for_pid never asks)"),
        TaskportRule::Deny => ReportCheck::new(id, label, CheckStatus::Fail, "deny (task_for_pid is always refused)")
            .with_fix(format!(
                "sudo security authorizationdb write {TASKPORT_RIGHT} authenticate-developer"
            )),
        TaskportRule::User {
            group,
            authenticate: false,
        } => {
            let group_name = group.as_deref().unwrap_or("none");
            ReportCheck::new(
                id,
                label,
                CheckStatus::Pass,
                format!("class user, group {group_name}, authenticate-user false"),
            )
        }
        TaskportRule::User {
            group,
            authenticate: true,
        } => {
            let group_name = group.as_deref().unwrap_or("none");
            let note = if group_name == "_developer" { " (macOS default)" } else { "" };
            if graphic {
                ReportCheck::new(
                    id,
                    label,
                    CheckStatus::Pass,
                    format!("class user, group {group_name}, authenticate-user true{note}"),
                )
            } else {
                ReportCheck::new(
                    id,
                    label,
                    CheckStatus::Warn,
                    format!("class user, group {group_name}, authenticate-user true (no graphic session to approve dialog)"),
                )
                .with_fix(format!("sudo security authorizationdb write {TASKPORT_RIGHT} allow"))
            }
        }
        TaskportRule::Other(text) => ReportCheck::new(id, label, CheckStatus::Warn, text.clone())
            .with_fix(format!("security authorizationdb read {TASKPORT_RIGHT}")),
    }
}

fn probe_sip() -> ReportCheck
{
    let Some(output) = run_quiet("csrutil", &["status"]) else {
        return evaluate_sip(None, -1);
    };
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stdout.trim().is_empty() {
        stderr.trim().to_owned()
    } else {
        stdout.trim().to_owned()
    };
    evaluate_sip(Some(&text), code)
}

fn evaluate_sip(output: Option<&str>, status: i32) -> ReportCheck
{
    let id = "sip";
    let label = "SIP";
    let Some(text) = output else {
        return ReportCheck::new(id, label, CheckStatus::Unknown, "csrutil status unavailable");
    };
    if status != 0 {
        return ReportCheck::new(id, label, CheckStatus::Unknown, "csrutil status unavailable");
    }
    let first_line = text.lines().next().unwrap_or("").trim();
    let lower = first_line.to_ascii_lowercase();
    if lower.contains("disabled") {
        ReportCheck::new(id, label, CheckStatus::Warn, "disabled")
    } else if lower.contains("enabled") {
        ReportCheck::new(id, label, CheckStatus::Pass, "enabled")
    } else if first_line.is_empty() {
        ReportCheck::new(id, label, CheckStatus::Unknown, "unknown")
    } else {
        ReportCheck::new(id, label, CheckStatus::Warn, first_line)
    }
}

// ---- System and subprocess helpers ----

fn parse_xcodebuild_version(output: &str) -> Option<String>
{
    let mut version = None;
    let mut build = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Xcode ") {
            version = Some(rest.trim().to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("Build version ") {
            build = Some(rest.trim().to_owned());
        }
    }
    let version = version?;
    match build {
        Some(build) if !build.is_empty() => Some(format!("Xcode {version} ({build})")),
        _ => Some(format!("Xcode {version}")),
    }
}

fn parse_cltools_pkg_info(output: &str) -> Option<String>
{
    for line in output.lines() {
        if let Some(ver) = line.trim().strip_prefix("version:") {
            let ver = ver.trim();
            if !ver.is_empty() {
                return Some(format!("Command Line Tools {ver}"));
            }
        }
    }
    None
}

pub(crate) fn has_graphic_access() -> bool
{
    let mut session: u32 = 0;
    let mut attrs: u32 = 0;
    // SAFETY: `SessionGetInfo` writes to the two stack-allocated out pointers.
    let status = unsafe { SessionGetInfo(CALLER_SECURITY_SESSION, &raw mut session, &raw mut attrs) };
    status == ERR_SESSION_SUCCESS && (attrs & SESSION_HAS_GRAPHIC_ACCESS) != 0
}

fn probe_rosetta() -> Option<bool>
{
    match sysctl_i32("sysctl.proc_translated") {
        Ok(1) => Some(true),
        Ok(0) => Some(false),
        Err(errno) if errno == libc::ENOENT => Some(false),
        _ => None,
    }
}

fn sysctl_string(name: &str) -> Option<String>
{
    let c_name = CString::new(name).ok()?;
    let mut size: usize = 0;
    // SAFETY: Passing null oldp queries the required buffer size for the sysctl key.
    let rc = unsafe { libc::sysctlbyname(c_name.as_ptr(), std::ptr::null_mut(), &raw mut size, std::ptr::null_mut(), 0) };
    if rc != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `buf` is allocated to `size` bytes as reported by the previous `sysctlbyname` call.
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            buf.as_mut_ptr().cast::<c_void>(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    buf.truncate(size);
    if !buf.contains(&0) {
        buf.push(0);
    }
    CStr::from_bytes_until_nul(&buf)
        .ok()
        .and_then(|s| s.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn sysctl_i32(name: &str) -> Result<i32, c_int>
{
    let c_name = CString::new(name).map_err(|_| libc::EINVAL)?;
    let mut value: i32 = 0;
    let mut size = std::mem::size_of::<i32>();
    // SAFETY: `value` is a stack `i32` with matching `size`.
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            (&raw mut value).cast::<c_void>(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 {
        Ok(value)
    } else {
        // SAFETY: `__error` returns a thread-local pointer to `errno`.
        Err(unsafe { *libc::__error() })
    }
}

fn sysctl_u64(name: &str) -> Option<u64>
{
    let c_name = CString::new(name).ok()?;
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `value` is a stack `u64` with matching `size`.
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            (&raw mut value).cast::<c_void>(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0).then_some(value)
}

fn run_quiet(program: &str, args: &[&str]) -> Option<std::process::Output>
{
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()
}

fn run_quiet_path(program: &str, args: &[&str], path: &Path) -> Option<std::process::Output>
{
    Command::new(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()
}

// ---- Tests ----

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::entitlement::is_homebrew_install;

    #[test]
    fn parse_codesign_adhoc_and_hardened_runtime()
    {
        let adhoc = "Executable=/tmp/foo\nCodeDirectory v=20400 size=263 flags=0x2(adhoc) hashes=3+2\nSignature=adhoc\n";
        let info = parse_codesign_details(adhoc);
        assert!(info.adhoc);
        assert!(!info.unsigned);
        assert_eq!(info.hardened_runtime, Some(false));
        assert_eq!(info.authority, None);

        let hardened = "Executable=/tmp/bar\nCodeDirectory v=20500 size=512 flags=0x10000(runtime)\nAuthority=Developer ID \
                        Application: Example\n";
        let info = parse_codesign_details(hardened);
        assert!(!info.adhoc);
        assert_eq!(info.hardened_runtime, Some(true));
        assert_eq!(info.authority.as_deref(), Some("Developer ID Application: Example"));
    }

    #[test]
    fn evaluate_devtools_security_handles_enabled_disabled_and_errors()
    {
        assert_eq!(
            evaluate_devtools_security(Some("Developer mode is currently enabled."), 0).status,
            CheckStatus::Pass
        );
        let disabled = evaluate_devtools_security(Some("Developer mode is currently disabled."), 0);
        assert_eq!(disabled.status, CheckStatus::Fail);
        assert_eq!(disabled.fix.as_deref(), Some("sudo DevToolsSecurity -enable"));
        assert_eq!(evaluate_devtools_security(None, -1).status, CheckStatus::Unknown);
    }

    #[test]
    fn parse_and_evaluate_taskport_plist()
    {
        let default_xml = r#"
<plist version="1.0"><dict>
  <key>authenticate-user</key><true/>
  <key>class</key><string>user</string>
  <key>group</key><string>_developer</string>
</dict></plist>"#;
        let rule = parse_taskport_plist(default_xml).expect("parse default rule");
        assert_eq!(
            rule,
            TaskportRule::User {
                group: Some("_developer".to_owned()),
                authenticate: true,
            }
        );
        assert_eq!(evaluate_taskport_rule(Some(&rule), true).status, CheckStatus::Pass);
        assert_eq!(evaluate_taskport_rule(Some(&rule), false).status, CheckStatus::Warn);

        let allow_xml = r#"<plist><dict><key>class</key><string>rule</string><key>rule</key><array><string>allow</string></array></dict></plist>"#;
        assert_eq!(parse_taskport_plist(allow_xml), Some(TaskportRule::Allow));

        let deny_xml = r#"<plist><dict><key>class</key><string>deny</string></dict></plist>"#;
        let deny = parse_taskport_plist(deny_xml).expect("parse deny");
        assert_eq!(evaluate_taskport_rule(Some(&deny), true).status, CheckStatus::Fail);
    }

    #[test]
    fn parse_codesign_details_keeps_non_ascii_text_around_flags()
    {
        // Paths and authorities are user data: multibyte text next to the markers parses
        // instead of slicing inside a character.
        let details = "Executable=/tmp/é\nCodeDirectory v=20500 flags=0x10000(runtime)é\nAuthority=Développeur ✓\n";
        let info = parse_codesign_details(details);
        assert_eq!(info.hardened_runtime, Some(true));
        assert_eq!(info.authority.as_deref(), Some("Développeur ✓"));

        let info = parse_codesign_details("flags=0xé\n");
        assert_eq!(info.hardened_runtime, None);
    }

    #[test]
    fn parse_taskport_plist_keeps_non_ascii_values()
    {
        let user = "<plist><dict>é<key>class</key><string>user</string><key>group</key><string>dév✓</string></dict></plist>";
        assert_eq!(
            parse_taskport_plist(user),
            Some(TaskportRule::User {
                group: Some("dév✓".to_owned()),
                authenticate: true,
            })
        );

        let rules =
            "<key>class</key><string>rule</string><key>rule</key><array>é<string>ü</string>✓<string>allow</string></array>";
        assert_eq!(plist_rule_values(rules), vec!["ü".to_owned(), "allow".to_owned()]);
        assert_eq!(
            parse_taskport_plist(rules),
            Some(TaskportRule::Other("class rule, rule ü,allow".to_owned()))
        );

        // Unterminated values are absent, not a panic.
        assert_eq!(plist_string_value("<key>class</key><string>é", "class"), None);
        assert!(plist_rule_values("<key>rule</key><array><string>é").is_empty());
    }

    #[test]
    fn evaluate_sip_handles_enabled_disabled_and_unavailable()
    {
        assert_eq!(
            evaluate_sip(Some("System Integrity Protection status: enabled."), 0).status,
            CheckStatus::Pass
        );
        assert_eq!(
            evaluate_sip(Some("System Integrity Protection status: disabled."), 0).status,
            CheckStatus::Warn
        );
        assert_eq!(evaluate_sip(None, -1).status, CheckStatus::Unknown);
    }

    #[test]
    fn parse_developer_tools_versions()
    {
        assert_eq!(
            parse_xcodebuild_version("Xcode 27.2\nBuild version 27B52\n").as_deref(),
            Some("Xcode 27.2 (27B52)")
        );
        assert_eq!(
            parse_cltools_pkg_info("package-id: com.apple.pkg.CLTools_Executables\nversion: 27.2.0.0\n").as_deref(),
            Some("Command Line Tools 27.2.0.0")
        );
    }

    #[test]
    fn inspect_missing_target_returns_unknown_fields()
    {
        let missing = Path::new("/nonexistent/ferros-report-target-xyz");
        let info = inspect_target(missing);
        assert_eq!(info.exists, Some(false));
        assert_eq!(info.executable, None);
        assert_eq!(info.hardened_runtime, None);
        assert_eq!(info.debug_info, None);
        assert_eq!(info.signature, None);
        assert_eq!(info.architecture, None);
        assert_eq!(info.architecture_warning, None);
    }

    #[test]
    fn record_architecture_flags_targets_without_an_arm64_slice()
    {
        use object::Architecture::{Aarch64, I386, X86_64};

        let mut info = TargetInfo::unknown("app");
        record_architecture(&mut info, &[Aarch64], false);
        assert_eq!(info.architecture.as_deref(), Some("arm64"));
        assert_eq!(info.architecture_warning, None);

        record_architecture(&mut info, &[X86_64, Aarch64], true);
        assert_eq!(info.architecture.as_deref(), Some("universal (x86_64, arm64)"));
        assert_eq!(info.architecture_warning, None);

        record_architecture(&mut info, &[X86_64], false);
        assert_eq!(info.architecture.as_deref(), Some("x86_64"));
        let warning = info.architecture_warning.clone().expect("x86_64 warning");
        assert!(warning.starts_with("x86_64 only:"), "{warning}");
        assert!(warning.contains("aarch64-apple-darwin"), "{warning}");
        assert!(warning.contains("file <binary>"), "{warning}");

        record_architecture(&mut info, &[X86_64, I386], true);
        assert_eq!(info.architecture.as_deref(), Some("universal (x86_64, i386)"));
        let warning = info.architecture_warning.clone().expect("no-arm64 warning");
        assert!(warning.starts_with("no arm64 slice (x86_64, i386):"), "{warning}");
    }

    #[test]
    fn inspect_own_test_binary_reports_host_architecture()
    {
        let exe = std::env::current_exe().expect("current exe");
        let info = inspect_target(&exe);
        assert_eq!(
            info.architecture.as_deref(),
            Some(architecture_name(host_architecture()).as_str())
        );
        assert_eq!(info.architecture_warning, None);
    }

    #[test]
    fn probe_system_populates_macos_facts()
    {
        let sys = probe_system();
        assert_eq!(sys.os, "macOS");
        assert!(sys.os_version.is_some());
        assert!(sys.cpus.is_some_and(|n| n > 0));
        assert!(sys.memory_mib.is_some_and(|m| m > 0));
    }

    #[test]
    fn is_homebrew_install_detects_prefixes_and_cellar_paths()
    {
        assert!(is_homebrew_install(Path::new("/opt/homebrew/bin/ferros")));
        assert!(is_homebrew_install(Path::new("/opt/homebrew/Cellar/ferros/0.1.0/bin/ferros")));
        assert!(is_homebrew_install(Path::new("/usr/local/Cellar/ferros/0.1.0/bin/ferros")));
        assert!(is_homebrew_install(Path::new(
            "/home/linuxbrew/.linuxbrew/Cellar/ferros/0.1.0/bin/ferros"
        )));
        assert!(is_homebrew_install(Path::new(
            "/Users/alice/homebrew/Cellar/ferros/0.1.0/bin/ferros"
        )));

        assert!(!is_homebrew_install(Path::new("/Users/alice/ferros/target/debug/ferros")));
        assert!(!is_homebrew_install(Path::new("/Users/alice/.cargo/bin/ferros")));
        assert!(!is_homebrew_install(Path::new("/usr/local/bin/ferros")));
        assert!(!is_homebrew_install(Path::new("/opt/homebrew-custom/bin/ferros")));
    }

    #[test]
    fn self_signature_and_entitlement_hints_choose_brew_or_just()
    {
        let brew_exe = Path::new("/opt/homebrew/Cellar/ferros/0.1.0/bin/ferros");
        let repo_exe = Path::new("/Users/alice/ferros/target/debug/ferros");

        let unsigned = CodeSignInfo {
            valid: Some(false),
            unsigned: true,
            adhoc: false,
            authority: None,
            hardened_runtime: Some(false),
            invalid_reason: None,
        };
        let invalid = CodeSignInfo {
            valid: Some(false),
            unsigned: false,
            adhoc: true,
            authority: None,
            hardened_runtime: Some(false),
            invalid_reason: Some("modified".to_owned()),
        };

        let brew_unsigned = evaluate_self_signature(brew_exe, unsigned.clone());
        assert_eq!(brew_unsigned.status, CheckStatus::Fail);
        assert_eq!(brew_unsigned.fix.as_deref(), Some("brew reinstall ferros"));

        let brew_invalid = evaluate_self_signature(brew_exe, invalid.clone());
        assert_eq!(brew_invalid.status, CheckStatus::Fail);
        assert_eq!(brew_invalid.fix.as_deref(), Some("brew reinstall ferros"));

        let repo_unsigned = evaluate_self_signature(repo_exe, unsigned);
        assert_eq!(repo_unsigned.status, CheckStatus::Fail);
        assert_eq!(
            repo_unsigned.fix.as_deref(),
            Some("just sign-debugger /Users/alice/ferros/target/debug/ferros")
        );

        let repo_invalid = evaluate_self_signature(repo_exe, invalid);
        assert_eq!(repo_invalid.status, CheckStatus::Fail);
        assert_eq!(
            repo_invalid.fix.as_deref(),
            Some("just sign-debugger /Users/alice/ferros/target/debug/ferros")
        );

        let brew_ent = evaluate_self_entitlement(DebuggerAccess::Missing, Some(brew_exe));
        assert_eq!(brew_ent.status, CheckStatus::Fail);
        assert_eq!(brew_ent.fix.as_deref(), Some("brew reinstall ferros"));

        let repo_ent = evaluate_self_entitlement(DebuggerAccess::Missing, Some(repo_exe));
        assert_eq!(repo_ent.status, CheckStatus::Fail);
        assert_eq!(
            repo_ent.fix.as_deref(),
            Some("just install (or `just sign-debugger /Users/alice/ferros/target/debug/ferros`)")
        );

        let none_ent = evaluate_self_entitlement(DebuggerAccess::Missing, None);
        assert_eq!(none_ent.status, CheckStatus::Fail);
        assert_eq!(none_ent.fix.as_deref(), Some("just install"));
    }

    /// A standalone install (`cargo install ferros`) can sign itself, so its fix is
    /// `ferros setup` (issue #1108).
    #[test]
    fn standalone_signature_and_entitlement_hints_name_ferros_setup()
    {
        let cargo_exe = Path::new("/Users/alice/.cargo/bin/ferros");
        let entitlement = evaluate_self_entitlement(DebuggerAccess::Missing, Some(cargo_exe));
        assert_eq!(entitlement.status, CheckStatus::Fail);
        assert_eq!(entitlement.fix.as_deref(), Some("ferros setup"));
        let unsigned = CodeSignInfo {
            valid: Some(false),
            unsigned: true,
            adhoc: false,
            authority: None,
            hardened_runtime: Some(false),
            invalid_reason: None,
        };
        let signature = evaluate_self_signature(cargo_exe, unsigned);
        assert_eq!(signature.fix.as_deref(), Some("ferros setup"));
    }
}
