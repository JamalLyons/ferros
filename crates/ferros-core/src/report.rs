//! Portable bug-report diagnostic model, home-directory redaction, and human-readable
//! formatting.
//!
//! Platform crates populate the OS-specific fields and permission checks; this module
//! stays free of operating-system APIs and object-file formats so the report data,
//! redaction, and rendering can be tested on any host.

use std::fmt::{self, Write as _};
use std::path::Path;

/// Wire type tag for JSON diagnostic reports.
pub const REPORT_TYPE: &str = "report";

/// Schema version for JSON diagnostic reports.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// Base URL for filing a new GitHub issue on Ferros.
pub const NEW_ISSUE_URL: &str = "https://github.com/JamalLyons/ferros/issues/new";

/// Outcome of a single diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus
{
    /// The check passed.
    Pass,
    /// The check found a problem that blocks debugging.
    Fail,
    /// The check found a non-fatal caveat or configuration note.
    Warn,
    /// The probe failed, was unavailable, or does not apply on this host.
    Unknown,
}

impl CheckStatus
{
    /// Lowercase wire string for this status.
    #[must_use]
    pub const fn as_str(self) -> &'static str
    {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Warn => "warn",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for CheckStatus
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(self.as_str())
    }
}

/// One permission or environment check in a [`DiagnosticReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportCheck
{
    /// Stable kebab-case identifier (e.g. `debugger-entitlement`).
    pub id: String,
    /// Short human-readable label for text output (e.g. `debugger entitlement`).
    pub label: String,
    /// Outcome of the check.
    pub status: CheckStatus,
    /// One-line summary of what was observed.
    pub detail: String,
    /// Optional command or hint to resolve a non-passing check.
    pub fix: Option<String>,
}

impl ReportCheck
{
    /// Create a check with no fix hint.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>, status: CheckStatus, detail: impl Into<String>) -> Self
    {
        Self {
            id: id.into(),
            label: label.into(),
            status,
            detail: detail.into(),
            fix: None,
        }
    }

    /// Attach a fix hint to this check.
    #[must_use]
    pub fn with_fix(mut self, fix: impl Into<String>) -> Self
    {
        self.fix = Some(fix.into());
        self
    }
}

/// Version and build metadata of the running `ferros` executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FerrosInfo
{
    /// Crate version (`CARGO_PKG_VERSION`).
    pub version: String,
    /// Git commit hash when baked into the build, or `None` when unknown.
    pub commit: Option<String>,
    /// Build profile (`debug` or `release`).
    pub profile: String,
}

/// Host operating system and hardware facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo
{
    /// Operating system name (e.g. `std::env::consts::OS`).
    pub os: String,
    /// Operating system product version, when known.
    pub os_version: Option<String>,
    /// Operating system build identifier, when known.
    pub os_build: Option<String>,
    /// CPU architecture (e.g. `std::env::consts::ARCH`).
    pub arch: String,
    /// CPU model or brand string, when known.
    pub cpu: Option<String>,
    /// Whether the process is running under binary translation, when applicable and known.
    pub rosetta: Option<bool>,
    /// Logical CPU count, when known.
    pub cpus: Option<u32>,
    /// Physical memory in MiB, when known.
    pub memory_mib: Option<u64>,
}

/// Installed toolchain versions relevant to building and debugging Rust programs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolsInfo
{
    /// Platform developer tools version, when present.
    pub developer_tools: Option<String>,
    /// `rustc` version, when present.
    pub rustc: Option<String>,
    /// `cargo` version, when present.
    pub cargo: Option<String>,
}

/// Inspection summary for a target binary passed via `--target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo
{
    /// Path to the inspected binary (redacted with `~` when under the home directory).
    pub path: String,
    /// Whether the path exists on disk, or `None` if unknown.
    pub exists: Option<bool>,
    /// Whether the file is a native executable for this platform, or `None` if unknown.
    pub executable: Option<bool>,
    /// Whether the executable carries the hardened-runtime flag, or `None` if unknown.
    pub hardened_runtime: Option<bool>,
    /// Summary of debug information presence (e.g. `embedded`, `companion`, `none`), or `None` if unknown.
    pub debug_info: Option<String>,
    /// Code signature summary, or `None` if unknown.
    pub signature: Option<String>,
    /// CPU architecture of the binary (e.g. `arm64`, `x86_64`, `universal (arm64, x86_64)`),
    /// or `None` if unknown.
    pub architecture: Option<String>,
    /// Why this debugger cannot debug the binary's architecture and what to do, or `None`
    /// when the architecture is supported or unknown.
    pub architecture_warning: Option<String>,
}

impl TargetInfo
{
    /// Create a target summary with all probes unknown.
    #[must_use]
    pub fn unknown(path: impl Into<String>) -> Self
    {
        Self {
            path: path.into(),
            exists: None,
            executable: None,
            hardened_runtime: None,
            debug_info: None,
            signature: None,
            architecture: None,
            architecture_warning: None,
        }
    }
}

/// Complete diagnostic report produced by `ferros report`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport
{
    /// Version and build profile of `ferros`.
    pub ferros: FerrosInfo,
    /// Host operating system and hardware summary.
    pub system: SystemInfo,
    /// Installed developer tools and Rust toolchain versions.
    pub tools: ToolsInfo,
    /// Permission and environment checks.
    pub checks: Vec<ReportCheck>,
    /// Redacted log directory path, when known.
    pub logs: Option<String>,
    /// Target binary inspection, when `--target` was provided.
    pub target: Option<TargetInfo>,
    /// Optional error code supplied on the command line.
    pub code: Option<String>,
    /// Whether [`Self::code`] matched a known stable error code, when a code was provided.
    pub code_known: Option<bool>,
}

impl DiagnosticReport
{
    /// Replace occurrences of `home` with `~` across every path and check detail in the
    /// report so the output is safe to paste into a public issue.
    pub fn redact(&mut self, home: Option<&Path>)
    {
        if let Some(logs) = &mut self.logs {
            *logs = redact_home(logs, home);
        }
        if let Some(target) = &mut self.target {
            target.path = redact_home(&target.path, home);
            if let Some(sig) = &mut target.signature {
                *sig = redact_home(sig, home);
            }
            if let Some(debug_info) = &mut target.debug_info {
                *debug_info = redact_home(debug_info, home);
            }
        }
        for check in &mut self.checks {
            check.detail = redact_home(&check.detail, home);
            if let Some(fix) = &mut check.fix {
                *fix = redact_home(fix, home);
            }
        }
    }

    /// Render the core human-readable report body without the trailing GitHub issue URL.
    #[must_use]
    pub fn render_body(&self) -> String
    {
        let mut out = String::new();
        let commit = self.ferros.commit.as_deref().unwrap_or("unknown");
        let _ = writeln!(out, "ferros report");
        let _ = writeln!(
            out,
            "  ferros: {} (commit {commit}, {})",
            self.ferros.version, self.ferros.profile
        );

        let mut system_parts = Vec::new();
        let os_label = match (&self.system.os_version, &self.system.os_build) {
            (Some(ver), Some(build)) => format!("{} {ver} ({build})", self.system.os),
            (Some(ver), None) => format!("{} {ver}", self.system.os),
            (None, _) => self.system.os.clone(),
        };
        system_parts.push(os_label);
        system_parts.push(self.system.arch.clone());
        if let Some(cpu) = &self.system.cpu {
            system_parts.push(cpu.clone());
        }
        if let Some(rosetta) = self.system.rosetta {
            system_parts.push(format!("Rosetta: {}", if rosetta { "yes" } else { "no" }));
        }
        if let Some(cpus) = self.system.cpus {
            system_parts.push(format!("{cpus} CPUs"));
        }
        if let Some(mem) = self.system.memory_mib {
            system_parts.push(format!("{mem} MiB"));
        }
        let _ = writeln!(out, "  system: {}", system_parts.join(", "));

        let mut tool_parts = Vec::new();
        if let Some(dev) = &self.tools.developer_tools {
            tool_parts.push(dev.clone());
        } else {
            tool_parts.push("developer tools unknown".to_owned());
        }
        match &self.tools.rustc {
            Some(ver) => tool_parts.push(format!("rustc {ver}")),
            None => tool_parts.push("rustc unknown".to_owned()),
        }
        match &self.tools.cargo {
            Some(ver) => tool_parts.push(format!("cargo {ver}")),
            None => tool_parts.push("cargo unknown".to_owned()),
        }
        let _ = writeln!(out, "  tools:  {}", tool_parts.join(", "));

        if !self.checks.is_empty() {
            let _ = writeln!(out, "  checks:");
            let width = self.checks.iter().map(|c| c.label.len()).max().unwrap_or(0);
            for check in &self.checks {
                let _ = writeln!(
                    out,
                    "    {:<width$}  {:<7}  {}",
                    check.label,
                    check.status.as_str(),
                    check.detail,
                    width = width
                );
                if let Some(fix) = &check.fix
                    && check.status != CheckStatus::Pass
                {
                    let _ = writeln!(out, "    {:width$}           fix: {fix}", "", width = width);
                }
            }
        }

        if let Some(target) = &self.target {
            let _ = writeln!(out, "  target: {}", target.path);
            let exists = match target.exists {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            };
            let executable = match target.executable {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            };
            let hardened = match target.hardened_runtime {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            };
            let debug_info = target.debug_info.as_deref().unwrap_or("unknown");
            let signature = target.signature.as_deref().unwrap_or("unknown");
            let architecture = target.architecture.as_deref().unwrap_or("unknown");
            let _ = writeln!(out, "    exists:           {exists}");
            let _ = writeln!(out, "    executable:       {executable}");
            let _ = writeln!(out, "    hardened runtime: {hardened}");
            let _ = writeln!(out, "    debug info:       {debug_info}");
            let _ = writeln!(out, "    signature:        {signature}");
            let _ = writeln!(out, "    architecture:     {architecture}");
            if let Some(warning) = &target.architecture_warning {
                let _ = writeln!(out, "    warning:          {warning}");
            }
        }

        if let Some(code) = &self.code {
            let suffix = if self.code_known == Some(false) {
                " (unrecognized)"
            } else {
                ""
            };
            let _ = writeln!(out, "  code:   {code}{suffix}");
        }

        let logs = self.logs.as_deref().unwrap_or("unknown");
        let _ = writeln!(out, "  logs:   {logs}");

        out
    }

    /// Build a prefilled GitHub new-issue URL carrying this report in its body.
    #[must_use]
    pub fn github_issue_url(&self) -> String
    {
        let title = match &self.code {
            Some(code) => format!("Bug report ({code})"),
            None => "Bug report".to_owned(),
        };
        let body = format!(
            "## What happened\n\nDescribe the problem and steps to reproduce.\n\n## Diagnostics\n\n```\n{}```\n",
            self.render_body()
        );
        format!(
            "{NEW_ISSUE_URL}?title={}&body={}",
            percent_encode(&title),
            percent_encode(&body)
        )
    }

    /// Render the full human-readable output, ending with one short line that links to
    /// [`NEW_ISSUE_URL`].
    #[must_use]
    pub fn render_text(&self) -> String
    {
        let mut out = self.render_body();
        let _ = writeln!(out);
        let _ = writeln!(out, "To file an issue, paste the output above at: {NEW_ISSUE_URL}");
        out
    }

    /// Render the full human-readable output, ending with the prefilled
    /// [`github_issue_url`](Self::github_issue_url) instead of the short link.
    #[must_use]
    pub fn render_text_with_issue_url(&self) -> String
    {
        let mut out = self.render_body();
        let _ = writeln!(out);
        let _ = writeln!(out, "To file an issue with the output above prefilled, open:");
        let _ = writeln!(out, "{}", self.github_issue_url());
        out
    }
}

/// Replace `home` with `~` when formatting a single path.
#[must_use]
pub fn redact_path(path: &Path, home: Option<&Path>) -> String
{
    redact_home(&path.to_string_lossy(), home)
}

/// Replace every path occurrence of `home` in `text` with `~`.
///
/// Only matches on path boundaries so a home directory `/Users/alice` does not rewrite
/// `/Users/alice2/foo` into `~2/foo`.
#[must_use]
pub fn redact_home(text: &str, home: Option<&Path>) -> String
{
    let Some(home) = home else {
        return text.to_owned();
    };
    let home_str = home.to_string_lossy();
    let trimmed = home_str.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(trimmed) {
        out.push_str(before);
        let boundary = after.is_empty()
            || matches!(
                after.as_bytes()[0],
                b'/' | b'\\' | b' ' | b'\t' | b'\n' | b'\r' | b'\'' | b'"' | b')' | b']' | b',' | b';' | b':'
            );
        if boundary {
            out.push('~');
            rest = after;
        } else {
            out.push_str(trimmed);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Percent-encode a string for a URL query parameter (RFC 3986 unreserved characters pass through).
fn percent_encode(input: &str) -> String
{
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use super::*;

    fn sample_report() -> DiagnosticReport
    {
        DiagnosticReport {
            ferros: FerrosInfo {
                version: "0.1.0".to_owned(),
                commit: None,
                profile: "release".to_owned(),
            },
            system: SystemInfo {
                os: "testos".to_owned(),
                os_version: Some("15.0".to_owned()),
                os_build: Some("24A100".to_owned()),
                arch: "aarch64".to_owned(),
                cpu: Some("Test CPU".to_owned()),
                rosetta: Some(false),
                cpus: Some(8),
                memory_mib: Some(16384),
            },
            tools: ToolsInfo {
                developer_tools: Some("Command Line Tools 16.0".to_owned()),
                rustc: Some("1.100.0".to_owned()),
                cargo: Some("1.100.0".to_owned()),
            },
            checks: vec![
                ReportCheck::new("debugger-signature", "signature", CheckStatus::Pass, "valid ad-hoc"),
                ReportCheck::new(
                    "debugger-entitlement",
                    "debugger entitlement",
                    CheckStatus::Fail,
                    "/Users/alice/.cargo/bin/ferros lacks com.apple.security.cs.debugger",
                )
                .with_fix("just sign-debugger /Users/alice/.cargo/bin/ferros"),
            ],
            logs: Some("/Users/alice/.ferros".to_owned()),
            target: Some(TargetInfo {
                path: "/Users/alice/projects/app/target/debug/app".to_owned(),
                exists: Some(true),
                executable: Some(true),
                hardened_runtime: Some(false),
                debug_info: Some("embedded".to_owned()),
                signature: Some("valid (ad-hoc)".to_owned()),
                architecture: Some("x86_64".to_owned()),
                architecture_warning: Some("x86_64 only; rebuild for arm64".to_owned()),
            }),
            code: Some("permission_denied".to_owned()),
            code_known: Some(true),
        }
    }

    #[test]
    fn redact_home_replaces_exact_and_child_paths()
    {
        let home = Path::new("/Users/alice");
        assert_eq!(redact_home("/Users/alice", Some(home)), "~");
        assert_eq!(redact_home("/Users/alice/.ferros", Some(home)), "~/.ferros");
        assert_eq!(
            redact_home("run `just sign-debugger /Users/alice/bin/ferros`", Some(home)),
            "run `just sign-debugger ~/bin/ferros`"
        );
    }

    #[test]
    fn redact_home_respects_trailing_slash_and_boundaries()
    {
        let home = Path::new("/Users/alice/");
        assert_eq!(redact_home("/Users/alice/.ferros", Some(home)), "~/.ferros");
        assert_eq!(redact_home("/Users/alice2/.ferros", Some(home)), "/Users/alice2/.ferros");
        assert_eq!(redact_home("/Users/alice/.ferros", None), "/Users/alice/.ferros");
        assert_eq!(redact_home("/tmp/foo", Some(Path::new("/"))), "/tmp/foo");
    }

    #[test]
    fn report_redacts_all_user_paths()
    {
        let mut report = sample_report();
        report.redact(Some(Path::new("/Users/alice")));

        assert_eq!(report.logs.as_deref(), Some("~/.ferros"));
        assert_eq!(
            report.target.as_ref().map(|t| t.path.as_str()),
            Some("~/projects/app/target/debug/app")
        );
        assert_eq!(
            report.checks[1].detail,
            "~/.cargo/bin/ferros lacks com.apple.security.cs.debugger"
        );
        assert_eq!(
            report.checks[1].fix.as_deref(),
            Some("just sign-debugger ~/.cargo/bin/ferros")
        );
    }

    #[test]
    fn render_text_contains_sections_and_issue_url()
    {
        let mut report = sample_report();
        report.redact(Some(Path::new("/Users/alice")));

        let rendered = report.render_text();
        assert!(rendered.contains("ferros: 0.1.0 (commit unknown, release)"), "{rendered}");
        assert!(
            rendered.contains("system: testos 15.0 (24A100), aarch64, Test CPU, Rosetta: no, 8 CPUs, 16384 MiB"),
            "{rendered}"
        );
        assert!(
            rendered.contains("tools:  Command Line Tools 16.0, rustc 1.100.0, cargo 1.100.0"),
            "{rendered}"
        );
        assert!(rendered.contains("debugger entitlement"), "{rendered}");
        assert!(rendered.contains("fix: just sign-debugger ~/.cargo/bin/ferros"), "{rendered}");
        assert!(rendered.contains("target: ~/projects/app/target/debug/app"), "{rendered}");
        assert!(rendered.contains("code:   permission_denied"), "{rendered}");
        assert!(rendered.contains("logs:   ~/.ferros"), "{rendered}");
        assert!(rendered.contains("architecture:     x86_64"), "{rendered}");
        assert!(
            rendered.contains("warning:          x86_64 only; rebuild for arm64"),
            "{rendered}"
        );
        assert!(!rendered.contains("/Users/alice"), "{rendered}");
    }

    #[test]
    fn render_text_ends_with_one_short_issue_link()
    {
        let rendered = sample_report().render_text();
        let last = rendered.trim_end().lines().last().expect("a last line");
        assert_eq!(
            last,
            "To file an issue, paste the output above at: https://github.com/JamalLyons/ferros/issues/new"
        );
        assert!(!rendered.contains("?title="), "{rendered}");
        assert!(!rendered.contains("%20"), "{rendered}");
    }

    #[test]
    fn render_text_with_issue_url_ends_with_prefilled_url()
    {
        let mut report = sample_report();
        report.redact(Some(Path::new("/Users/alice")));
        let rendered = report.render_text_with_issue_url();
        let last = rendered.trim_end().lines().last().expect("a last line");
        assert!(
            last.starts_with(
                "https://github.com/JamalLyons/ferros/issues/new?title=Bug%20report%20%28permission_denied%29&body="
            ),
            "{rendered}"
        );
        assert!(!rendered.contains("/Users/alice"), "{rendered}");
    }

    #[test]
    fn render_text_shows_unknown_architecture_without_warning()
    {
        let mut report = sample_report();
        report.target = Some(TargetInfo::unknown("/tmp/app"));
        let rendered = report.render_text();
        assert!(rendered.contains("architecture:     unknown"), "{rendered}");
        assert!(!rendered.contains("warning:"), "{rendered}");
    }
}
