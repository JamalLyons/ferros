//! Whether a host's System Integrity Protection configuration refuses `task_for_pid` on a
//! restricted binary.
//!
//! `csrutil status` is the probe. A fully enabled configuration enforces debugging
//! restrictions (`CSR_ALLOW_TASK_FOR_PID` clear): a Hardened Runtime program without
//! `get-task-allow`, and an Apple platform binary, both refuse a debugger. `csrutil disable`
//! sets that allow bit, and a custom configuration says so on its `Debugging Restrictions`
//! line. That line decides when it is present; the one-line summary decides otherwise.
//! Unrecognized text is [`None`], so a caller does not treat an unknown host as unrestricted.
//!
//! The same setting decides what `exec` of a platform binary does to a debugged process. macOS
//! takes the debugger's exception port away only while it enforces the restrictions; otherwise
//! the program is followed like any other. GitHub-hosted macOS runners do not enforce them.

/// Whether `csrutil status` output says this host refuses `task_for_pid` on a restricted
/// binary.
///
/// `Some(true)` enforces the refusal, `Some(false)` does not, and [`None`] is text this
/// parser does not recognize (no summary and no usable `Debugging Restrictions` line).
///
/// A `Debugging Restrictions` line wins over the summary. `Kernel Debugging Restrictions`
/// is a different flag and is ignored.
#[must_use]
pub fn debugging_restrictions_enforced(csrutil_status: &str) -> Option<bool>
{
    let mut saw_debugging_line = false;
    for line in csrutil_status.lines() {
        let Some(rest) = line.trim().strip_prefix("Debugging Restrictions:") else {
            continue;
        };
        saw_debugging_line = true;
        if let Some(enforced) = restriction_state(rest) {
            return Some(enforced);
        }
    }
    if saw_debugging_line {
        return None;
    }
    let summary = csrutil_status
        .lines()
        .find_map(|line| line.trim().strip_prefix("System Integrity Protection status:"))?;
    restriction_state(summary)
}

/// Whether this host refuses a debugger on a Hardened Runtime program without
/// `get-task-allow` and on an Apple platform binary.
///
/// # Panics
///
/// Panics when `csrutil` cannot be run or prints a status [`debugging_restrictions_enforced`]
/// does not know: a test must not take an unknown host for an unrestricted one.
#[cfg(target_os = "macos")]
#[must_use]
pub fn host_enforces_debugging_restrictions() -> bool
{
    let output = std::process::Command::new("/usr/bin/csrutil")
        .arg("status")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("ferros-tests: cannot run csrutil status: {error}"));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "ferros-tests: csrutil status failed ({:?}): {text}",
        output.status
    );
    debugging_restrictions_enforced(&text).unwrap_or_else(|| {
        panic!(
            "ferros-tests: unrecognized csrutil status; cannot tell whether this host refuses restricted binaries:\n{text}"
        )
    })
}

/// `enabled` or `disabled`, ignoring a trailing `.` or `,` on the first word.
fn restriction_state(text: &str) -> Option<bool>
{
    let word = text.split_whitespace().next()?;
    let word = word.trim_end_matches(['.', ',']);
    if word.eq_ignore_ascii_case("enabled") {
        Some(true)
    } else if word.eq_ignore_ascii_case("disabled") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests
{
    use super::debugging_restrictions_enforced;

    /// `csrutil status` text: one line per entry, joined the way the tool prints them.
    fn status(lines: &[&str]) -> String
    {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    #[test]
    fn fully_enabled_and_fully_disabled_summaries()
    {
        assert_eq!(
            debugging_restrictions_enforced("System Integrity Protection status: enabled.\n"),
            Some(true)
        );
        assert_eq!(
            debugging_restrictions_enforced("System Integrity Protection status: disabled."),
            Some(false)
        );
    }

    #[test]
    fn custom_configuration_follows_the_debugging_restrictions_line()
    {
        let lines = vec![
            "System Integrity Protection status: unknown (Custom Configuration).",
            "",
            "Configuration:",
            "\tApple Internal: disabled",
            "\tKext Signing: enabled",
            "\tFilesystem Protections: enabled",
            "\tDebugging Restrictions: enabled",
            "\tDTrace Restrictions: disabled",
        ]
        .into_boxed_slice();
        let reported = status(&lines);
        assert_eq!(debugging_restrictions_enforced(&reported), Some(true));

        let allowed = reported.replace("\tDebugging Restrictions: enabled\n", "\tDebugging Restrictions: disabled\n");
        assert_eq!(debugging_restrictions_enforced(&allowed), Some(false));
    }

    #[test]
    fn debugging_restrictions_line_wins_over_the_summary()
    {
        let reported = status(&[
            "System Integrity Protection status: enabled.",
            "Debugging Restrictions: disabled",
        ]);
        assert_eq!(debugging_restrictions_enforced(&reported), Some(false));
    }

    #[test]
    fn kernel_debugging_line_is_not_the_task_for_pid_policy()
    {
        let reported = status(&[
            "System Integrity Protection status: unknown (Custom Configuration).",
            "\tKernel Debugging Restrictions: disabled",
            "\tDebugging Restrictions: enabled",
        ]);
        assert_eq!(debugging_restrictions_enforced(&reported), Some(true));
    }

    #[test]
    fn unrecognized_text_is_inconclusive()
    {
        assert_eq!(debugging_restrictions_enforced(""), None);
        assert_eq!(
            debugging_restrictions_enforced("System Integrity Protection status: unknown (Custom Configuration).\n"),
            None
        );
        assert_eq!(
            debugging_restrictions_enforced("Debugging Restrictions: maybe\nSystem Integrity Protection status: enabled.\n"),
            None
        );
        assert_eq!(debugging_restrictions_enforced("Kext Signing: enabled\n"), None);
    }
}
