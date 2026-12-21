//! The stop bundle: what a resume (`continue`, `next`, `step`, `finish`) brings along with
//! its stop when asked, and the agent view of that stop.
//!
//! `--show operands,locals,bt:4` (rpc `"show": ["operands", "locals", "bt:4"]`) adds the
//! stopped line's operands, the selected frame's arguments and locals, and at most 4 of
//! the program's own frames with the rest counted in `bt_hidden`, so one call answers
//! what a resume, `locals` and `bt --user` would. `--view agent` (rpc `"view": "agent"`)
//! sends the compact [`AgentStop`](ferros_protocol::agent::AgentStop) record instead of
//! the v1 `stop`; `--full` keeps addresses and scopes in it. A resume without these
//! options answers exactly as before.
//!
//! Each part is read best effort: one that cannot be read is left out and logged.

use ferros_protocol::agent::{AgentViewOptions, StopView};
use ferros_protocol::params::{ResumeParams, Show};
use ferros_protocol::payloads::HiddenFrames;
use ferros_protocol::stop::StopBundle;
use ferros_protocol::{Frame, FrameOrigin, Stop, Variable};
use ferros_utils::warn;

use super::Debugger;
use super::commands::CommandError;

/// Most frames read to find the program's own frames for `bt`.
const FRAMES_READ: usize = 256;

/// The commands that take [`ResumeOptions`], by canonical name.
pub const TAKES_OPTIONS: &[&str] = &["continue", "next", "step", "finish"];

/// What a resume's stop brings along and in which view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResumeOptions
{
    /// The parts of the bundle.
    pub show: Show,
    /// The stop's shape.
    pub view: StopView,
    /// In the agent view, keep addresses, scopes, the pc and the thread.
    pub full: bool,
}

impl ResumeOptions
{
    /// Split `--show <list>` (or `--show=<list>`), `--view <v1|agent>` (or `--view=...`)
    /// and `--full` out of `args`; the other words are returned, space-joined.
    ///
    /// # Errors
    ///
    /// `invalid_argument` for a missing or unknown value.
    pub fn split(args: &str) -> Result<(Self, String), CommandError>
    {
        let mut options = Self::default();
        let mut rest = Vec::new();
        let mut words = args.split_whitespace();
        while let Some(word) = words.next() {
            let (flag, inline) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (word, None),
            };
            match flag {
                "--show" | "--view" => {
                    let value = inline
                        .or_else(|| words.next())
                        .ok_or_else(|| CommandError::invalid(format!("{flag} needs a value")))?;
                    if flag == "--show" {
                        let show = Show::parse(value).map_err(CommandError::invalid)?;
                        options.show.operands |= show.operands;
                        options.show.locals |= show.locals;
                        options.show.bt = show.bt.or(options.show.bt);
                    } else {
                        options.view = parse_view(value)?;
                    }
                }
                "--full" if inline.is_none() => options.full = true,
                _ => rest.push(word),
            }
        }
        Ok((options, rest.join(" ")))
    }

    /// The options of a structured resume request.
    ///
    /// # Errors
    ///
    /// `invalid_argument` for an unknown `show` item.
    pub fn from_params(params: &ResumeParams) -> Result<Self, CommandError>
    {
        let mut show = Show::default();
        for item in params.show.iter().flatten() {
            show.add(item).map_err(CommandError::invalid)?;
        }
        Ok(Self {
            show,
            view: params.view.unwrap_or_default(),
            full: params.full.unwrap_or(false),
        })
    }
}

fn parse_view(value: &str) -> Result<StopView, CommandError>
{
    match value {
        "v1" => Ok(StopView::V1),
        "agent" => Ok(StopView::Agent),
        other => Err(CommandError::invalid(format!("unknown view '{other}' (use v1 or agent)"))),
    }
}

impl Debugger
{
    /// `stop` with the bundle `options` asks for, in the view it asks for. A terminal
    /// stop has no bundle; with no options, `stop` is returned unchanged.
    pub(crate) fn with_bundle(&mut self, mut stop: Stop, options: &ResumeOptions) -> Stop
    {
        if *options == ResumeOptions::default() {
            return stop;
        }
        if !stop.terminal && !options.show.is_empty() {
            self.read_bundle(&mut stop, options.show);
        }
        if options.view == StopView::Agent {
            let base_dir = std::env::current_dir().ok().map(|dir| dir.display().to_string());
            stop = stop.into_agent_view(&AgentViewOptions {
                full: options.full,
                base_dir,
            });
        }
        stop
    }

    fn read_bundle(&mut self, stop: &mut Stop, show: Show)
    {
        let mut bundle = StopBundle::default();
        match self.controller.status() {
            Ok(status) => self.sync_value_handles(status.stop_generation),
            Err(error) => {
                warn!("cannot read the stop bundle: {error}");
                return;
            }
        }
        if show.operands {
            bundle.operands = match stop.source_line.clone() {
                None => Some(Vec::new()),
                Some(line) => match self.controller.source_operands(line) {
                    Ok(values) => Some(values.iter().map(Variable::from).collect()),
                    Err(error) => {
                        warn!("cannot read the stopped line's operands: {error}");
                        None
                    }
                },
            };
        }
        if let Some(limit) = show.bt {
            match self.controller.backtrace(FRAMES_READ) {
                Ok((frames, selected)) => {
                    let mut hidden = HiddenFrames::default();
                    let mut shown = Vec::new();
                    for frame in frames.iter().map(|frame| Frame::new(frame, frame.index == selected)) {
                        if frame.origin == FrameOrigin::User && shown.len() < limit {
                            shown.push(frame);
                        } else {
                            hidden.add(frame.origin);
                        }
                    }
                    bundle.frames = Some(shown);
                    bundle.bt_hidden = Some(hidden);
                }
                Err(error) => warn!("cannot read the stop's backtrace: {error}"),
            }
        }
        if show.locals {
            match self.controller.locals() {
                Ok(values) => {
                    let rows = values
                        .iter()
                        .map(|value| {
                            let handle = self.register_value_children(value.children);
                            self.name_value_handle(handle, &value.name);
                            Variable::from(value).with_children_handle(handle)
                        })
                        .collect();
                    bundle.locals = Some(rows);
                }
                Err(error) => warn!("cannot read the stop's locals: {error}"),
            }
        }
        if !bundle.is_empty() {
            stop.bundle = Some(Box::new(bundle));
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn splits_resume_options_from_arguments()
    {
        let (options, rest) = ResumeOptions::split("--show operands,locals,bt:4 --view agent").unwrap();
        assert!(options.show.operands && options.show.locals);
        assert_eq!(options.show.bt, Some(4));
        assert_eq!(options.view, StopView::Agent);
        assert!(!options.full);
        assert_eq!(rest, "");

        let (options, rest) = ResumeOptions::split("--show=locals --full extra").unwrap();
        assert!(options.show.locals && !options.show.operands);
        assert!(options.full);
        assert_eq!(rest, "extra");

        let (options, rest) = ResumeOptions::split("").unwrap();
        assert_eq!(options, ResumeOptions::default());
        assert_eq!(rest, "");

        assert!(ResumeOptions::split("--show").is_err());
        assert!(ResumeOptions::split("--show registers").is_err());
        assert!(ResumeOptions::split("--show bt:0").is_err());
        assert!(ResumeOptions::split("--view json").is_err());
    }

    #[test]
    fn structured_resume_options()
    {
        let params = ResumeParams {
            show: Some(vec!["operands".to_owned(), "bt".to_owned()]),
            view: Some(StopView::Agent),
            full: None,
        };
        let options = ResumeOptions::from_params(&params).unwrap();
        assert!(options.show.operands && !options.show.locals);
        assert_eq!(options.show.bt, Some(Show::DEFAULT_FRAMES));
        assert_eq!(options.view, StopView::Agent);
    }
}
