//! Pane 8, Registers: the selected frame's registers (an extra pane, `docs/design/tui.md`,
//! section 2).
//!
//! Frame 0 shows the selected thread's registers as the REPL's `registers` command names
//! and orders them (`pc`, `sp`, `fp`, `lr`, the status register, then `x0`..`x28` on
//! arm64). A caller frame shows the registers the unwind recovered for it
//! ([`FrameRegisters`]): `pc`, `sp`, `fp`, `lr`, then the general registers, each only when
//! recovered. The pane asks the driver for them with [`Cmd::Registers`] once per stop,
//! thread and frame, and only once it has been opened (an extra pane not in the layout asks
//! for nothing).
//!
//! A register whose value differs from the one read for the same thread and frame at the
//! previous stop is marked with [`Glyphs::changed`](super::super::glyphs::Glyphs::changed)
//! before its name and drawn in the warning color, so the mark never depends on color. The
//! first stop the pane sees marks nothing.
//!
//! `x` switches the values between hex (`0x0000000100003f2c`) and decimal; `j`/`k` scroll.
//! The footer names the base, and the frame when it is a caller's.

use std::cell::Cell;
use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{Architecture, FrameRegisters, Registers, ThreadId};
use ferros_protocol::payloads::RegisterSet;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _, Wrap};

use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// The line shown while the program runs.
pub const RUNNING: &str = "(program running: registers are shown at the next stop)";

/// The line shown before the first stop.
pub const STARTING: &str = "(registers are shown at the first stop)";

/// The line shown while the selected frame's registers are read.
pub const READING: &str = "(reading registers)";

/// The line shown for a caller frame the unwind recovered no register of.
pub const NONE_RECOVERED: &str = "(no registers recovered for this frame)";

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "scroll",
    },
    Help {
        keys: "x",
        action: "hex / decimal",
    },
];

/// One named register value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Register
{
    /// The register's name (`pc`, `x0`).
    pub name: String,
    /// Its value.
    pub value: u64,
}

impl Register
{
    fn new(name: impl Into<String>, value: u64) -> Self
    {
        Self {
            name: name.into(),
            value,
        }
    }
}

/// A thread's registers (frame 0), named and ordered as the REPL's `registers` command
/// prints them.
#[must_use]
pub fn thread_registers(thread: ThreadId, registers: &Registers) -> Vec<Register>
{
    let set = RegisterSet::new(thread, registers);
    let mut named = vec![
        Register::new("pc", set.pc.0),
        Register::new("sp", set.sp.0),
        Register::new("fp", set.fp.0),
    ];
    if let Some(lr) = set.lr {
        named.push(Register::new("lr", lr.0));
    }
    named.push(Register::new(set.status_name, set.status.0));
    named.extend(set.general.into_iter().map(|value| Register::new(value.name, value.value.0)));
    named
}

/// The highest DWARF register number a [`FrameRegisters`] can hold (arm64 `pc`).
const LAST_DWARF_REGISTER: u16 = 32;

/// A caller frame's recovered registers, each only when the unwind recovered it: on arm64
/// `pc`, `sp`, `fp`, `lr`, then `x0`..`x28`; otherwise `r<N>` in DWARF order.
#[must_use]
pub fn frame_registers(architecture: Architecture, registers: &FrameRegisters) -> Vec<Register>
{
    let arm64 = architecture == Architecture::Arm64;
    let order: Vec<u16> = if arm64 {
        [32, 31, 29, 30].into_iter().chain(0..29).collect()
    } else {
        (0..=LAST_DWARF_REGISTER).collect()
    };
    order
        .into_iter()
        .filter_map(|number| {
            let value = registers.dwarf_register(number)?;
            let name = match (arm64, number) {
                (true, 29) => "fp".to_owned(),
                (true, 30) => "lr".to_owned(),
                (true, 31) => "sp".to_owned(),
                (true, 32) => "pc".to_owned(),
                (true, number) => format!("x{number}"),
                (false, number) => format!("r{number}"),
            };
            Some(Register::new(name, value))
        })
        .collect()
}

/// `value` as the pane prints it: 16 hex digits after `0x`, or decimal.
#[must_use]
pub fn format_value(value: u64, hex: bool) -> String
{
    if hex { format!("{value:#018x}") } else { value.to_string() }
}

/// The registers read for one thread and frame of the current stop.
#[derive(Debug)]
struct Read
{
    thread: ThreadId,
    frame: usize,
    registers: Result<Vec<Register>, String>,
}

/// The Registers pane.
#[derive(Debug)]
pub struct RegistersPane
{
    /// Values in hex (the default) or decimal (`x`).
    hex: bool,
    /// The stop the pane's reads belong to.
    generation: u64,
    /// The stop, thread and frame last asked for, so each is asked once.
    asked: Option<(u64, ThreadId, usize)>,
    /// The last read of this stop.
    read: Option<Read>,
    /// The values read at this stop, by thread and frame.
    this_stop: HashMap<(ThreadId, usize), Vec<Register>>,
    /// The values read at the previous stop the pane saw: what a change is measured against.
    last_stop: HashMap<(ThreadId, usize), Vec<Register>>,
    /// The first row on screen.
    top: Cell<usize>,
    /// How many rows the last draw had room for.
    height: Cell<usize>,
}

impl Default for RegistersPane
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl RegistersPane
{
    /// An empty pane in hex.
    #[must_use]
    pub fn new() -> Self
    {
        Self {
            hex: true,
            generation: 0,
            asked: None,
            read: None,
            this_stop: HashMap::new(),
            last_stop: HashMap::new(),
            top: Cell::new(0),
            height: Cell::new(1),
        }
    }

    /// The read for the model's selected thread and frame, if it arrived.
    fn current(&self, model: &Model) -> Option<&Read>
    {
        let thread = model.selected_thread?;
        self.read
            .as_ref()
            .filter(|read| read.thread == thread && read.frame == model.selected_frame)
    }

    /// The line shown instead of registers, when there are none to list.
    fn placeholder(&self, model: &Model) -> Option<String>
    {
        match model.run {
            RunState::Starting => return Some(STARTING.to_owned()),
            RunState::Running => return Some(RUNNING.to_owned()),
            RunState::Stopped | RunState::Exited => {}
        }
        match self.current(model).map(|read| &read.registers) {
            None => Some(READING.to_owned()),
            Some(Err(error)) => Some(format!("(cannot read registers: {error})")),
            Some(Ok(registers)) if registers.is_empty() => Some(NONE_RECOVERED.to_owned()),
            Some(Ok(_)) => None,
        }
    }

    /// Whether `register` of `thread`'s frame `frame` differs from its value at the
    /// previous stop. A register not read then is not marked.
    fn changed(&self, thread: ThreadId, frame: usize, register: &Register) -> bool
    {
        self.last_stop.get(&(thread, frame)).is_some_and(|before| {
            before
                .iter()
                .find(|known| known.name == register.name)
                .is_some_and(|known| known.value != register.value)
        })
    }

    /// How many rows the current read has.
    fn rows(&self, model: &Model) -> usize
    {
        match self.current(model).map(|read| &read.registers) {
            Some(Ok(registers)) => registers.len(),
            _ => 0,
        }
    }

    fn scroll_to(&self, model: &Model, top: usize)
    {
        let last = self.rows(model).saturating_sub(self.height.get());
        self.top.set(top.min(last));
    }
}

impl Pane for RegistersPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Registers
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        if let Some(text) = self.placeholder(model) {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        let Some(read) = self.current(model) else {
            return;
        };
        let Ok(registers) = &read.registers else {
            return;
        };
        let height = usize::from(area.height).max(1);
        self.height.set(height);
        self.scroll_to(model, self.top.get());
        let dim = model.run == RunState::Exited;
        let width = registers.iter().map(|register| register.name.len()).max().unwrap_or(0);
        let lines: Vec<Line<'static>> = registers
            .iter()
            .skip(self.top.get())
            .take(height)
            .map(|register| {
                let changed = self.changed(read.thread, read.frame, register);
                let mark = if changed { view.glyphs.changed } else { " " };
                let role = match (dim, changed) {
                    (true, _) => Role::Dim,
                    (false, true) => Role::Warning,
                    (false, false) => Role::Normal,
                };
                Line::from(vec![
                    Span::styled(format!("{mark} {:<width$} ", register.name), view.style(role)),
                    Span::styled(
                        format_value(register.value, self.hex),
                        view.style(if dim { Role::Dim } else { role }),
                    ),
                ])
            })
            .collect();
        Paragraph::new(lines).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        let top = self.top.get();
        let page = self.height.get().max(1);
        match key.code {
            KeyCode::Char('x') => self.hex = !self.hex,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_to(model, top.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_to(model, top + 1),
            KeyCode::PageUp => self.scroll_to(model, top.saturating_sub(page)),
            KeyCode::PageDown => self.scroll_to(model, top + page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll_to(model, 0),
            KeyCode::End | KeyCode::Char('G') => self.scroll_to(model, usize::MAX),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled(Vec::new())
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn footer(&self, view: &View<'_>) -> Option<String>
    {
        if !matches!(view.model.run, RunState::Stopped | RunState::Exited) {
            return None;
        }
        let base = if self.hex { "hex" } else { "dec" };
        match view.model.selected_frame {
            0 => Some(base.to_owned()),
            frame => Some(format!("frame {frame} {} {base}", view.glyphs.separator)),
        }
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                if snapshot.stop_generation != self.generation {
                    self.generation = snapshot.stop_generation;
                    self.last_stop = std::mem::take(&mut self.this_stop);
                    self.read = None;
                }
                true
            }
            Update::Registers {
                stop_generation,
                thread,
                frame,
                registers,
            } => {
                if *stop_generation != self.generation {
                    return false;
                }
                if let Ok(registers) = registers {
                    self.this_stop.insert((*thread, *frame), registers.clone());
                }
                self.read = Some(Read {
                    thread: *thread,
                    frame: *frame,
                    registers: registers.clone(),
                });
                true
            }
            _ => false,
        }
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped {
            return Vec::new();
        }
        let Some(thread) = model.selected_thread else {
            return Vec::new();
        };
        let key = (model.stop_generation, thread, model.selected_frame);
        if self.asked == Some(key) {
            return Vec::new();
        }
        self.asked = Some(key);
        vec![Cmd::Registers {
            thread,
            frame: model.selected_frame,
        }]
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.this_stop.len() + self.last_stop.len()
    }
}

#[cfg(test)]
mod tests;
