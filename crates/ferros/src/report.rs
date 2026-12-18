//! `ferros report`: collect system and permission diagnostics for bug reports.

use std::ffi::OsStr;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use ferros_core::report::{
    CheckStatus, DiagnosticReport, FerrosInfo, REPORT_SCHEMA_VERSION, REPORT_TYPE, ReportCheck, SystemInfo, TargetInfo,
    ToolsInfo,
};
use ferros_protocol::ErrorCode;
use serde::Serialize;

use crate::{config, platform};

/// Collect a redacted [`DiagnosticReport`] for the running `ferros` executable and host.
#[must_use]
pub fn collect(target: Option<&Path>, code: Option<&str>) -> DiagnosticReport
{
    let ferros = FerrosInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: option_env!("FERROS_GIT_COMMIT").filter(|s| !s.is_empty()).map(str::to_owned),
        profile: if cfg!(debug_assertions) { "debug" } else { "release" }.to_owned(),
    };
    let system = platform::probe_report_system();
    let tools = ToolsInfo {
        developer_tools: platform::probe_report_developer_tools(),
        rustc: probe_tool_version("rustc"),
        cargo: probe_tool_version("cargo"),
    };
    let mut checks = platform::probe_report_checks();
    checks.push(probe_install_path_check(
        std::env::var_os("PATH").as_deref(),
        std::env::current_exe().ok().as_deref(),
    ));
    let logs = Some(ferros_utils::log_directory().display().to_string());
    let target = target.map(platform::inspect_report_target);
    let code_known = code.map(is_known_error_code);

    let mut report = DiagnosticReport {
        ferros,
        system,
        tools,
        checks,
        logs,
        target,
        code: code.map(str::to_owned),
        code_known,
    };
    report.redact(config::home_from_env().as_deref());
    report
}

/// How `ferros report` prints the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format
{
    /// Human-readable text ending with a short GitHub issue link.
    Text,
    /// Human-readable text ending with a GitHub issue URL prefilled with the report.
    TextWithIssueUrl,
    /// One JSON object.
    Json,
}

/// Run `ferros report` and write the report to stdout in `format`.
pub fn run(format: Format, target: Option<&Path>, code: Option<&str>) -> ExitCode
{
    let report = collect(target, code);
    let output = match format {
        Format::Text => report.render_text(),
        Format::TextWithIssueUrl => report.render_text_with_issue_url(),
        Format::Json => render_json(&report),
    };
    let mut stdout = io::stdout().lock();
    if writeln!(stdout, "{}", output.trim_end()).is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Whether `code` matches a stable `snake_case` [`ErrorCode`].
#[must_use]
pub fn is_known_error_code(code: &str) -> bool
{
    ErrorCode::ALL.iter().any(|known| known.as_str() == code)
}

/// Render `report` as one pretty-printed JSON object with stable `snake_case` keys.
///
/// Any GitHub issue URL is intentionally omitted from `--json` output so the
/// structured object stays compact and machine-friendly.
#[must_use]
pub fn render_json(report: &DiagnosticReport) -> String
{
    let wire = WireReport::from(report);
    serde_json::to_string_pretty(&wire).unwrap_or_else(|_| "{}".to_owned())
}

#[derive(Serialize)]
struct WireReport<'a>
{
    #[serde(rename = "type")]
    kind: &'static str,
    schema: u32,
    ferros: WireFerros<'a>,
    system: WireSystem<'a>,
    tools: WireTools<'a>,
    checks: Vec<WireCheck<'a>>,
    logs: Option<&'a str>,
    target: Option<WireTarget<'a>>,
    code: Option<&'a str>,
}

#[derive(Serialize)]
struct WireFerros<'a>
{
    version: &'a str,
    commit: Option<&'a str>,
    profile: &'a str,
}

#[derive(Serialize)]
struct WireSystem<'a>
{
    os: &'a str,
    os_version: Option<&'a str>,
    os_build: Option<&'a str>,
    arch: &'a str,
    cpu: Option<&'a str>,
    rosetta: Option<bool>,
    cpus: Option<u32>,
    memory_mib: Option<u64>,
}

#[derive(Serialize)]
struct WireTools<'a>
{
    developer_tools: Option<&'a str>,
    rustc: Option<&'a str>,
    cargo: Option<&'a str>,
}

#[derive(Serialize)]
struct WireCheck<'a>
{
    id: &'a str,
    status: &'static str,
    detail: &'a str,
    fix: Option<&'a str>,
}

#[derive(Serialize)]
struct WireTarget<'a>
{
    path: &'a str,
    exists: Option<bool>,
    executable: Option<bool>,
    hardened_runtime: Option<bool>,
    debug_info: Option<&'a str>,
    signature: Option<&'a str>,
    architecture: Option<&'a str>,
    architecture_warning: Option<&'a str>,
}

impl<'a> From<&'a DiagnosticReport> for WireReport<'a>
{
    fn from(report: &'a DiagnosticReport) -> Self
    {
        Self {
            kind: REPORT_TYPE,
            schema: REPORT_SCHEMA_VERSION,
            ferros: WireFerros::from(&report.ferros),
            system: WireSystem::from(&report.system),
            tools: WireTools::from(&report.tools),
            checks: report.checks.iter().map(WireCheck::from).collect(),
            logs: report.logs.as_deref(),
            target: report.target.as_ref().map(WireTarget::from),
            code: report.code.as_deref(),
        }
    }
}

impl<'a> From<&'a FerrosInfo> for WireFerros<'a>
{
    fn from(info: &'a FerrosInfo) -> Self
    {
        Self {
            version: &info.version,
            commit: info.commit.as_deref(),
            profile: &info.profile,
        }
    }
}

impl<'a> From<&'a SystemInfo> for WireSystem<'a>
{
    fn from(info: &'a SystemInfo) -> Self
    {
        Self {
            os: &info.os,
            os_version: info.os_version.as_deref(),
            os_build: info.os_build.as_deref(),
            arch: &info.arch,
            cpu: info.cpu.as_deref(),
            rosetta: info.rosetta,
            cpus: info.cpus,
            memory_mib: info.memory_mib,
        }
    }
}

impl<'a> From<&'a ToolsInfo> for WireTools<'a>
{
    fn from(info: &'a ToolsInfo) -> Self
    {
        Self {
            developer_tools: info.developer_tools.as_deref(),
            rustc: info.rustc.as_deref(),
            cargo: info.cargo.as_deref(),
        }
    }
}

impl<'a> From<&'a ReportCheck> for WireCheck<'a>
{
    fn from(check: &'a ReportCheck) -> Self
    {
        Self {
            id: &check.id,
            status: check.status.as_str(),
            detail: &check.detail,
            fix: check.fix.as_deref(),
        }
    }
}

impl<'a> From<&'a TargetInfo> for WireTarget<'a>
{
    fn from(info: &'a TargetInfo) -> Self
    {
        Self {
            path: &info.path,
            exists: info.exists,
            executable: info.executable,
            hardened_runtime: info.hardened_runtime,
            debug_info: info.debug_info.as_deref(),
            signature: info.signature.as_deref(),
            architecture: info.architecture.as_deref(),
            architecture_warning: info.architecture_warning.as_deref(),
        }
    }
}

fn probe_tool_version(tool: &str) -> Option<String>
{
    let output = Command::new(tool)
        .arg("--version")
        // Never trigger a rustup network download from a read-only diagnostic command.
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_tool_version(tool, &String::from_utf8_lossy(&output.stdout))
}

fn parse_tool_version(tool: &str, stdout: &str) -> Option<String>
{
    let first_line = stdout.lines().next()?.trim();
    let mut parts = first_line.split_whitespace();
    let name = parts.next()?;
    let version = parts.next()?;
    if name == tool && !version.is_empty() {
        Some(version.to_owned())
    } else {
        None
    }
}

struct PathInstall
{
    path: PathBuf,
    canonical: PathBuf,
}

fn probe_install_path_check(path_env: Option<&OsStr>, current_exe: Option<&Path>) -> ReportCheck
{
    let mut found: Vec<PathInstall> = Vec::new();
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join("ferros");
            if !platform::is_executable_file(&candidate) {
                continue;
            }
            let canonical = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if found.iter().any(|existing| existing.canonical == canonical) {
                continue;
            }
            found.push(PathInstall {
                path: candidate,
                canonical,
            });
        }
    }

    match found.as_slice() {
        [] => {
            let detail = current_exe.map_or_else(
                || "not on PATH".to_owned(),
                |exe| format!("not on PATH (running {})", exe.display()),
            );
            ReportCheck::new("install-path", "install path", CheckStatus::Pass, detail)
        }
        [only] => ReportCheck::new(
            "install-path",
            "install path",
            CheckStatus::Pass,
            format_install_entry(only, None),
        ),
        [first, rest @ ..] => {
            let mut entries = Vec::with_capacity(found.len());
            entries.push(format_install_entry(first, Some("active")));
            for shadowed in rest {
                entries.push(format_install_entry(shadowed, Some("shadowed")));
            }
            let has_homebrew = found.iter().any(is_homebrew_install);
            let has_non_homebrew = found.iter().any(|entry| !is_homebrew_install(entry));
            let fix = if has_homebrew && has_non_homebrew {
                "keep one install: run 'brew uninstall ferros' or 'just uninstall'"
            } else {
                "remove the duplicate ferros binary so only one install is on PATH"
            };
            ReportCheck::new(
                "install-path",
                "install path",
                CheckStatus::Warn,
                format!("multiple installs on PATH: {}", entries.join(", ")),
            )
            .with_fix(fix)
        }
    }
}

fn is_homebrew_install(entry: &PathInstall) -> bool
{
    let path = entry.path.to_string_lossy();
    let canonical = entry.canonical.to_string_lossy();
    canonical.contains("/Cellar/ferros/") || path.starts_with("/opt/homebrew/") || path.starts_with("/usr/local/Cellar/")
}

fn format_install_entry(entry: &PathInstall, role: Option<&str>) -> String
{
    let mut tags = Vec::new();
    if is_homebrew_install(entry) {
        tags.push("Homebrew");
    }
    if let Some(role) = role {
        tags.push(role);
    }
    if tags.is_empty() {
        entry.path.display().to_string()
    } else {
        format!("{} ({})", entry.path.display(), tags.join(", "))
    }
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use ferros_core::report::CheckStatus;
    use serde_json::Value;

    use super::*;

    fn stub_report() -> DiagnosticReport
    {
        let mut report = DiagnosticReport {
            ferros: FerrosInfo {
                version: "0.1.0-alpha.0".to_owned(),
                commit: None,
                profile: "debug".to_owned(),
            },
            system: SystemInfo {
                os: "macOS".to_owned(),
                os_version: Some("26.0".to_owned()),
                os_build: Some("25A100".to_owned()),
                arch: "aarch64".to_owned(),
                cpu: Some("Apple M-series".to_owned()),
                rosetta: Some(false),
                cpus: Some(8),
                memory_mib: Some(16384),
            },
            tools: ToolsInfo {
                developer_tools: Some("Command Line Tools 26.0".to_owned()),
                rustc: Some("1.100.0".to_owned()),
                cargo: Some("1.100.0".to_owned()),
            },
            checks: vec![
                ReportCheck::new("debugger-signature", "signature", CheckStatus::Pass, "ad hoc"),
                ReportCheck::new(
                    "debugger-entitlement",
                    "debugger entitlement",
                    CheckStatus::Fail,
                    "missing com.apple.security.cs.debugger",
                )
                .with_fix("just sign-debugger /Users/alice/.cargo/bin/ferros"),
            ],
            logs: Some("/Users/alice/.ferros".to_owned()),
            target: None,
            code: None,
            code_known: None,
        };
        report.redact(Some(Path::new("/Users/alice")));
        report
    }

    #[test]
    fn json_shape_matches_stable_contract()
    {
        let report = stub_report();
        let json_text = render_json(&report);
        let value: Value = serde_json::from_str(&json_text).expect("valid json");

        assert_eq!(value["type"], "report");
        assert_eq!(value["schema"], 1);
        assert_eq!(value["ferros"]["version"], "0.1.0-alpha.0");
        assert_eq!(value["ferros"]["commit"], Value::Null);
        assert_eq!(value["ferros"]["profile"], "debug");
        assert_eq!(value["system"]["os"], "macOS");
        assert_eq!(value["system"]["os_version"], "26.0");
        assert_eq!(value["system"]["os_build"], "25A100");
        assert_eq!(value["system"]["arch"], "aarch64");
        assert_eq!(value["system"]["rosetta"], false);
        assert_eq!(value["system"]["cpus"], 8);
        assert_eq!(value["system"]["memory_mib"], 16384);
        assert_eq!(value["tools"]["developer_tools"], "Command Line Tools 26.0");
        assert_eq!(value["tools"]["rustc"], "1.100.0");
        assert_eq!(value["tools"]["cargo"], "1.100.0");
        assert_eq!(value["checks"][0]["id"], "debugger-signature");
        assert_eq!(value["checks"][0]["status"], "pass");
        assert_eq!(value["checks"][1]["id"], "debugger-entitlement");
        assert_eq!(value["checks"][1]["status"], "fail");
        assert_eq!(value["checks"][1]["fix"], "just sign-debugger ~/.cargo/bin/ferros");
        assert_eq!(value["logs"], "~/.ferros");
        assert_eq!(value["target"], Value::Null);
        assert_eq!(value["code"], Value::Null);
        assert!(!json_text.contains("/Users/alice"));
    }

    #[test]
    fn json_includes_target_and_code_when_present()
    {
        let mut report = stub_report();
        report.target = Some(TargetInfo {
            path: "/Users/alice/app".to_owned(),
            exists: Some(true),
            executable: Some(true),
            hardened_runtime: Some(true),
            debug_info: Some("embedded".to_owned()),
            signature: Some("valid (ad-hoc)".to_owned()),
            architecture: Some("x86_64".to_owned()),
            architecture_warning: Some("x86_64 only".to_owned()),
        });
        report.code = Some("permission_denied".to_owned());
        report.code_known = Some(true);
        report.redact(Some(Path::new("/Users/alice")));

        let value: Value = serde_json::from_str(&render_json(&report)).expect("valid json");
        assert_eq!(value["target"]["path"], "~/app");
        assert_eq!(value["target"]["exists"], true);
        assert_eq!(value["target"]["executable"], true);
        assert_eq!(value["target"]["hardened_runtime"], true);
        assert_eq!(value["target"]["debug_info"], "embedded");
        assert_eq!(value["target"]["signature"], "valid (ad-hoc)");
        assert_eq!(value["target"]["architecture"], "x86_64");
        assert_eq!(value["target"]["architecture_warning"], "x86_64 only");
        assert_eq!(value["code"], "permission_denied");
    }

    #[test]
    fn parse_tool_version_extracts_semver()
    {
        assert_eq!(
            parse_tool_version("rustc", "rustc 1.100.0 (abc1234 2026-01-01)\n").as_deref(),
            Some("1.100.0")
        );
        assert_eq!(
            parse_tool_version("cargo", "cargo 1.100.0 (def5678 2026-01-01)\n").as_deref(),
            Some("1.100.0")
        );
        assert_eq!(parse_tool_version("rustc", "error: no default toolchain"), None);
    }

    #[test]
    fn validates_known_stable_error_codes()
    {
        assert!(is_known_error_code("permission_denied"));
        assert!(is_known_error_code("no_debug_info"));
        assert!(!is_known_error_code("not_a_real_code"));
    }
}
