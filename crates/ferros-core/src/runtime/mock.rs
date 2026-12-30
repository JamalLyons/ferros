//! A made-up runtime for tests: exit sources chosen by the test, and a signal trampoline
//! with a simple saved-state layout.
//!
//! [`MockRuntime::with_signal_trampoline`] names the code range of a trampoline. A caller
//! frame whose pc lies in it, and whose frame pointer is known, has its saved state at
//! `fp + 16`, as little-endian `u64` words: `x0`-`x28`, then `fp`, `lr`, `sp` and `pc`
//! ([`MockRuntime::CONTEXT_WORDS`] words). The state ends right after them. V0-V31, two words
//! each, may be read from there; they are outside the state so that a test can leave them out.

use std::ops::Range;
use std::sync::Arc;

use super::{ExitSource, MemoryAccess, SignalContext, TargetRuntime, TrampolineFrame};
use crate::types::{Address, Architecture, Registers, VectorRegisterValue};

/// The made-up runtime of the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct MockRuntime
{
    exits: Vec<ExitSource>,
    trampoline: Option<Range<u64>>,
    panic_entries: Vec<String>,
    /// When set, `is_image_load_event` checks that `general[0]` equals this value.
    image_load_mode: Option<u64>,
}

impl MockRuntime
{
    /// General registers saved before `fp`, `lr`, `sp` and `pc`.
    pub const GENERAL_WORDS: u64 = 29;
    /// Words of saved state.
    pub const CONTEXT_WORDS: u64 = Self::GENERAL_WORDS + 4;
    /// Offset of the saved state from the trampoline frame's `fp`.
    pub const CONTEXT_OFFSET: u64 = 16;
    /// Offset of the saved `fp` in the state.
    pub const FP: u64 = 8 * Self::GENERAL_WORDS;
    /// Offset of the saved `lr`.
    pub const LR: u64 = Self::FP + 8;
    /// Offset of the saved `sp`.
    pub const SP: u64 = Self::FP + 16;
    /// Offset of the saved `pc`.
    pub const PC: u64 = Self::FP + 24;
    /// Offset of V0.
    pub const VECTORS: u64 = Self::PC + 8;

    /// A runtime with no exit sources and no signal trampoline.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// This runtime with `source` among its exit sources.
    #[must_use]
    pub fn with_exit_source(mut self, source: ExitSource) -> Self
    {
        self.exits.push(source);
        self
    }

    /// This runtime with a signal trampoline whose code is `code`.
    #[must_use]
    pub fn with_signal_trampoline(mut self, code: Range<u64>) -> Self
    {
        self.trampoline = Some(code);
        self
    }

    /// This runtime with `name` among its panic entry symbols.
    #[must_use]
    pub fn with_panic_entry(mut self, name: impl Into<String>) -> Self
    {
        self.panic_entries.push(name.into());
        self
    }

    /// Require `registers.general[0] == mode` for [`TargetRuntime::is_image_load_event`]
    /// to return `true`.
    #[must_use]
    pub fn with_image_load_mode(mut self, mode: u64) -> Self
    {
        self.image_load_mode = Some(mode);
        self
    }

    /// This runtime as a session holds it.
    #[must_use]
    pub fn into_shared(self) -> Arc<dyn TargetRuntime>
    {
        Arc::new(self)
    }
}

impl TargetRuntime for MockRuntime
{
    fn exit_sources(&self) -> &[ExitSource]
    {
        &self.exits
    }

    fn has_panic_entries(&self) -> bool
    {
        !self.panic_entries.is_empty()
    }

    fn is_panic_entry(&self, raw: &str) -> bool
    {
        self.panic_entries.iter().any(|entry| entry == raw)
    }

    fn is_image_load_event(&self, registers: &Registers) -> bool
    {
        self.image_load_mode
            .is_none_or(|mode| registers.general.first().copied() == Some(mode))
    }

    fn signal_context(&self, memory: &dyn MemoryAccess, frame: &TrampolineFrame) -> Option<SignalContext>
    {
        let code = self.trampoline.as_ref()?;
        if frame.architecture != Architecture::Arm64 || !code.contains(&frame.pc.value()) {
            return None;
        }
        let context = frame.fp?.value().checked_add(Self::CONTEXT_OFFSET)?;
        let read = |offset: u64| memory.read_u64(Address::new(context.checked_add(offset)?)).ok();
        let mut general = Vec::new();
        for index in 0..Self::GENERAL_WORDS {
            general.push(read(8 * index)?);
        }
        let vector: Option<Vec<_>> = (0..32)
            .map(|index| {
                let low = read(Self::VECTORS + 16 * index)?;
                let high = read(Self::VECTORS + 16 * index + 8)?;
                Some(VectorRegisterValue::from_u128(u128::from(high) << 64 | u128::from(low)))
            })
            .collect();
        Some(SignalContext {
            general,
            vector: vector.unwrap_or_default(),
            fp: read(Self::FP)?,
            lr: read(Self::LR)?,
            sp: read(Self::SP)?,
            pc: read(Self::PC)?,
            frame_end: Address::new(context.checked_add(8 * Self::CONTEXT_WORDS)?),
        })
    }
}
