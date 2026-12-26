//! The stop bundle: what a resume (`continue`, `next`, `step`, `finish`) brings along with
//! its stop when asked, delta stops (`--delta`), pinned expressions (`pin <path>`), and
//! the agent view of that stop.
//!
//! `--show operands,locals,bt:4` (rpc `"show": ["operands", "locals", "bt:4"]`) adds the
//! stopped line's operands, the selected frame's arguments and locals, and at most 4 of
//! the program's own frames with the rest counted in `bt_hidden`, so one call answers
//! what a resume, `locals` and `bt --user` would. `--delta` (rpc `"delta": true`) reports
//! only what changed since the cached base stop for the current frame (`base`, `changed`,
//! `new`, `gone`, `same`), falling back to full `locals` with `delta_fallback` whenever
//! an ADR 0004 fallback condition holds (`first_stop`, `thread_switched`, `restarted`,
//! `base_mismatch`, `missing_cfa`, `explicit_full`). `--view agent` (rpc `"view": "agent"`)
//! sends the compact [`AgentStop`](ferros_protocol::agent::AgentStop) record instead of
//! the v1 `stop`; `--full` keeps addresses and scopes in it and forces full output in
//! delta mode. A resume without these options (and with no active pins) answers exactly
//! as before.
//!
//! Each part is read best effort: one that cannot be read is left out and logged.

use ferros_controller::{DeltaOutcome, PinnedValue as ControllerPin};
use ferros_protocol::agent::{AgentViewOptions, StopView};
use ferros_protocol::params::{ResumeParams, Show};
use ferros_protocol::payloads::{DeltaChange, DeltaFallback, HiddenFrames, PinnedValue, StopDelta};
use ferros_protocol::stop::StopBundle;
use ferros_protocol::{Frame, FrameOrigin, Stop, Variable};
use ferros_utils::warn;

use super::Debugger;
use super::commands::{CommandError, parse_number};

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
    /// In the agent view, keep addresses, scopes, the pc and the thread; with `delta`,
    /// force full locals (`explicit_full`) and refresh the cached snapshot.
    pub full: bool,
    /// Report only what changed since the cached base stop for this frame.
    pub delta: bool,
    /// Optional expected base stop generation for a delta (`--base <n>`).
    pub base: Option<u64>,
}

impl ResumeOptions
{
    /// Split `--show <list>` (or `--show=<list>`), `--view <v1|agent>` (or `--view=...`),
    /// `--delta`, `--base <n>` (or `--base=<n>`) and `--full` out of `args`; the other
    /// words are returned, space-joined.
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
                "--show" | "--view" | "--base" => {
                    let value = inline
                        .or_else(|| words.next())
                        .ok_or_else(|| CommandError::invalid(format!("{flag} needs a value")))?;
                    if flag == "--show" {
                        let show = Show::parse(value).map_err(CommandError::invalid)?;
                        options.show.operands |= show.operands;
                        options.show.locals |= show.locals;
                        options.show.bt = show.bt.or(options.show.bt);
                    } else if flag == "--view" {
                        options.view = parse_view(value)?;
                    } else {
                        options.base = Some(parse_number(value)?);
                        options.delta = true;
                    }
                }
                "--delta" if inline.is_none() => options.delta = true,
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
    /// `invalid_argument` for an unknown `show` item or `base` with `delta: false`.
    pub fn from_params(params: &ResumeParams) -> Result<Self, CommandError>
    {
        let mut show = Show::default();
        for item in params.show.iter().flatten() {
            show.add(item).map_err(CommandError::invalid)?;
        }
        if params.base.is_some() && params.delta == Some(false) {
            return Err(CommandError::invalid("`base` requires `delta: true`"));
        }
        let delta = params.delta.unwrap_or_else(|| params.base.is_some());
        Ok(Self {
            show,
            view: params.view.unwrap_or_default(),
            full: params.full.unwrap_or(false),
            delta,
            base: params.base,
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
    /// `stop` with the bundle, delta and pins `options` asks for, in the view it asks for.
    /// A terminal stop has no bundle; with no options and no active pins, `stop` is
    /// returned unchanged.
    pub(crate) fn with_bundle(&mut self, mut stop: Stop, options: &ResumeOptions) -> Stop
    {
        if *options == ResumeOptions::default() && !self.has_pins {
            return stop;
        }
        if !stop.terminal && (!options.show.is_empty() || options.delta || self.has_pins) {
            self.read_bundle(&mut stop, options);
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

    fn read_bundle(&mut self, stop: &mut Stop, options: &ResumeOptions)
    {
        let mut bundle = StopBundle::default();
        let status = match self.controller.status() {
            Ok(status) => status,
            Err(error) => {
                warn!("cannot read the stop bundle: {error}");
                return;
            }
        };
        self.sync_value_handles(status.stop_generation);
        if options.show.operands {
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
        if let Some(limit) = options.show.bt {
            match self.controller.backtrace(FRAMES_READ) {
                Ok((frames, selected)) => {
                    let mut hidden = HiddenFrames::default();
                    let mut shown = Vec::new();
                    for frame in frames.iter().map(|frame| Frame::new(frame, frame.index == selected)) {
                        if frame.origin == FrameOrigin::User && shown.len() < limit {
                            shown.push(frame);
                        } else {
                            hidden.add(&frame.origin);
                        }
                    }
                    bundle.frames = Some(shown);
                    bundle.bt_hidden = Some(hidden);
                }
                Err(error) => warn!("cannot read the stop's backtrace: {error}"),
            }
        }
        if options.delta {
            self.read_delta(stop, options, &mut bundle);
        } else {
            if options.show.locals {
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
            if self.has_pins {
                match self.controller.evaluate_pins() {
                    Ok(pins) if !pins.is_empty() => {
                        bundle.pins = Some(self.register_pins(&pins));
                    }
                    Ok(_) => {}
                    Err(error) => warn!("cannot evaluate pinned expressions: {error}"),
                }
            }
        }
        // The stop stands in for `locals`, so it says what `locals` would.
        if bundle.locals.is_some() || bundle.delta.is_some() {
            stop.add_notices(&self.frame_notices(&status));
        }
        if !bundle.is_empty() {
            stop.bundle = Some(Box::new(bundle));
        }
    }

    fn read_delta(&mut self, stop: &Stop, options: &ResumeOptions, bundle: &mut StopBundle)
    {
        let source_file = stop.location.as_ref().and_then(|loc| loc.file.clone());
        let observation = match self.controller.observe_delta(options.base, options.full, source_file) {
            Ok(observation) => observation,
            Err(error) => {
                warn!("cannot compute stop delta: {error}");
                return;
            }
        };
        self.sync_value_handles(observation.stop_generation);
        if !observation.pins.is_empty() {
            bundle.pins = Some(self.register_pins(&observation.pins));
        }
        match observation.outcome {
            DeltaOutcome::Delta(delta) => {
                let changed = delta
                    .changed
                    .into_iter()
                    .map(|change| {
                        let handle = self.register_value_children(change.children);
                        self.name_value_handle(handle, &change.path);
                        DeltaChange {
                            path: change.path,
                            old: change.old,
                            new: change.new,
                            children_handle: handle,
                        }
                    })
                    .collect();
                let new = delta
                    .new
                    .iter()
                    .map(|value| {
                        let handle = self.register_value_children(value.children);
                        self.name_value_handle(handle, &value.name);
                        Variable::from(value).with_children_handle(handle)
                    })
                    .collect();
                bundle.delta_same_file = delta.same_file;
                bundle.delta = Some(StopDelta {
                    base: delta.base,
                    changed,
                    new,
                    gone: delta.gone,
                    same: delta.same,
                });
            }
            DeltaOutcome::Full { reason, locals } => {
                let rows = locals
                    .iter()
                    .map(|value| {
                        let handle = self.register_value_children(value.children);
                        self.name_value_handle(handle, &value.name);
                        Variable::from(value).with_children_handle(handle)
                    })
                    .collect();
                bundle.locals = Some(rows);
                bundle.delta_fallback = Some(DeltaFallback::from(reason));
            }
        }
    }

    fn register_pins(&mut self, pins: &[ControllerPin]) -> Vec<PinnedValue>
    {
        pins.iter()
            .map(|pin| {
                let handle = self.register_value_children(pin.children);
                self.name_value_handle(handle, &pin.path);
                PinnedValue::from_controller(pin, handle)
            })
            .collect()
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
        assert!(!options.delta);
        assert_eq!(options.base, None);
        assert_eq!(rest, "");

        let (options, rest) = ResumeOptions::split("--delta --base 3 --view=agent --full extra").unwrap();
        assert!(options.delta);
        assert_eq!(options.base, Some(3));
        assert_eq!(options.view, StopView::Agent);
        assert!(options.full);
        assert_eq!(rest, "extra");

        let (options, rest) = ResumeOptions::split("--base=7").unwrap();
        assert!(options.delta);
        assert_eq!(options.base, Some(7));
        assert_eq!(rest, "");

        let (options, rest) = ResumeOptions::split("").unwrap();
        assert_eq!(options, ResumeOptions::default());
        assert_eq!(rest, "");

        assert!(ResumeOptions::split("--show").is_err());
        assert!(ResumeOptions::split("--show registers").is_err());
        assert!(ResumeOptions::split("--show bt:0").is_err());
        assert!(ResumeOptions::split("--view json").is_err());
        assert!(ResumeOptions::split("--base").is_err());
        assert!(ResumeOptions::split("--base nope").is_err());
    }

    #[test]
    fn structured_resume_options()
    {
        let params = ResumeParams {
            show: Some(vec!["operands".to_owned(), "bt".to_owned()]),
            view: Some(StopView::Agent),
            full: None,
            delta: Some(true),
            base: Some(4),
        };
        let options = ResumeOptions::from_params(&params).unwrap();
        assert!(options.show.operands && !options.show.locals);
        assert_eq!(options.show.bt, Some(Show::DEFAULT_FRAMES));
        assert_eq!(options.view, StopView::Agent);
        assert!(options.delta);
        assert_eq!(options.base, Some(4));

        let bad = ResumeParams {
            delta: Some(false),
            base: Some(1),
            ..Default::default()
        };
        assert!(ResumeOptions::from_params(&bad).is_err());
    }
}
