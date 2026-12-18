//! Startup notices: what the CLI said before the TUI's screen opened (config errors, the
//! `--resign` copy, a missing-entitlement or logging warning), logged to the Console.

use super::{AppState, Message};
use crate::tui::msg::{ConsoleText, Update};
use crate::tui::theme::Role;

impl AppState
{
    /// Log what the CLI said before the screen opened (config errors, the `--resign` copy,
    /// a missing-entitlement warning) to the Console, where stderr would be hidden by the
    /// alternate screen. The first `error:` or `warning:` notice also goes to the message line
    /// unless it already shows something (a `[tui]` config error).
    pub fn startup_notices(&mut self, notices: &[String])
    {
        if notices.is_empty() {
            return;
        }
        let banner = notices.iter().find_map(|notice| startup_banner(notice));
        let mut output = String::new();
        for notice in notices {
            for line in notice.lines() {
                output.push_str(line);
                output.push('\n');
            }
        }
        self.engine(Update::Console(ConsoleText {
            input: None,
            output,
            error: None,
            hint: None,
        }));
        if self.message.is_none()
            && let Some(banner) = banner
        {
            self.message = Some(banner);
        }
        self.flow.redraw = true;
    }
}

/// The message line for a startup `notice` that is an `error:` or a `warning:`: its first
/// line, pointing at the Console when the rest is there. `None` for a `note:` or other text.
fn startup_banner(notice: &str) -> Option<Message>
{
    let mut lines = notice.lines();
    let first = lines.next()?.trim_end();
    let role = if first.starts_with("error:") {
        Role::Error
    } else if first.starts_with("warning:") {
        Role::Warning
    } else {
        return None;
    };
    let text = if lines.next().is_some() {
        format!("{}; see Console", first.trim_end_matches(':'))
    } else {
        first.to_owned()
    };
    Some(Message { text, role })
}
