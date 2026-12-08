//! Serializable architecture, register, and duration types for backend traces.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{decode_hex, encode_hex};
use crate::arch::{Arch, Arm64, UndefinedReturnAddress};
use crate::backend::BackendError;
use crate::types::{Address, Architecture, FloatingPointState, Registers, VectorRegisterValue};

/// Serializable representation of [`Duration`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceDuration
{
    /// Whole seconds.
    pub secs: u64,
    /// Sub-second nanoseconds (`0..1_000_000_000`).
    pub nanos: u32,
}

impl From<Duration> for TraceDuration
{
    fn from(duration: Duration) -> Self
    {
        Self {
            secs: duration.as_secs(),
            nanos: duration.subsec_nanos(),
        }
    }
}

impl From<TraceDuration> for Duration
{
    fn from(duration: TraceDuration) -> Self
    {
        Self::new(duration.secs, duration.nanos)
    }
}

/// Serializable representation of [`Architecture`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceArchitecture
{
    /// 64-bit ARM.
    Arm64,
    /// 64-bit x86.
    X86_64,
    /// Another or unrecognized architecture name.
    Unknown(String),
}

impl From<Architecture> for TraceArchitecture
{
    fn from(arch: Architecture) -> Self
    {
        match arch {
            Architecture::Arm64 => Self::Arm64,
            Architecture::X86_64 => Self::X86_64,
            Architecture::Unknown(name) => Self::Unknown(name.to_owned()),
        }
    }
}

impl TraceArchitecture
{
    /// Convert back to [`Architecture`]. Unknown names map to `"unknown"` to avoid leaking
    /// heap allocations into `'static`.
    #[must_use]
    pub fn to_architecture(&self) -> Architecture
    {
        match self {
            Self::Arm64 => Architecture::Arm64,
            Self::X86_64 => Architecture::X86_64,
            Self::Unknown(_) => Architecture::Unknown("unknown"),
        }
    }
}

/// Serializable representation of [`UndefinedReturnAddress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceUndefinedReturnAddress
{
    /// Frame has no caller.
    EndOfStack,
    /// Return address is in the link register.
    LinkRegister,
}

impl From<UndefinedReturnAddress> for TraceUndefinedReturnAddress
{
    fn from(rule: UndefinedReturnAddress) -> Self
    {
        match rule {
            UndefinedReturnAddress::EndOfStack => Self::EndOfStack,
            UndefinedReturnAddress::LinkRegister => Self::LinkRegister,
        }
    }
}

impl From<TraceUndefinedReturnAddress> for UndefinedReturnAddress
{
    fn from(rule: TraceUndefinedReturnAddress) -> Self
    {
        match rule {
            TraceUndefinedReturnAddress::EndOfStack => Self::EndOfStack,
            TraceUndefinedReturnAddress::LinkRegister => Self::LinkRegister,
        }
    }
}

/// Serializable snapshot of a configured [`Arch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceArch
{
    /// Underlying CPU architecture.
    pub architecture: TraceArchitecture,
    /// Number of significant user-address bits (used by arm64 pointer-auth stripping).
    pub addressable_bits: Option<u8>,
    /// Meaning of an undefined return-address rule in call frame information.
    pub undefined_return_address: TraceUndefinedReturnAddress,
}

impl TraceArch
{
    /// Capture the configuration of `arch`.
    #[must_use]
    pub fn from_arch(arch: &dyn Arch) -> Self
    {
        let architecture = TraceArchitecture::from(arch.architecture());
        let addressable_bits = match arch.architecture() {
            Architecture::Arm64 => {
                let bits = arch.strip_pointer_auth(Address::new(u64::MAX)).value().count_ones();
                u8::try_from(bits).ok()
            }
            Architecture::X86_64 | Architecture::Unknown(_) => None,
        };
        Self {
            architecture,
            addressable_bits,
            undefined_return_address: arch.undefined_return_address().into(),
        }
    }

    /// Reconstruct an [`Arch`] from this snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError::Unsupported`] if the architecture or configuration is not
    /// supported by the engine.
    pub fn to_arch(&self) -> Result<Arc<dyn Arch>, BackendError>
    {
        match &self.architecture {
            TraceArchitecture::Arm64 => {
                let bits = self.addressable_bits.unwrap_or(Arm64::DEFAULT_ADDRESSABLE_BITS);
                let arm64 =
                    Arm64::with_addressable_bits(bits)?.with_undefined_return_address(self.undefined_return_address.into());
                Ok(Arc::new(arm64))
            }
            TraceArchitecture::X86_64 => Err(BackendError::Unsupported(
                "x86_64 architecture support is not implemented".into(),
            )),
            TraceArchitecture::Unknown(name) => Err(BackendError::Unsupported(format!("unknown architecture: {name}"))),
        }
    }
}

/// Serializable representation of [`FloatingPointState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TraceFloatingPointState
{
    /// ARM64 FPSR or equivalent.
    pub fpsr: Option<u32>,
    /// ARM64 FPCR or equivalent.
    pub fpcr: Option<u32>,
    /// x86-64 MXCSR or equivalent.
    pub mxcsr: Option<u32>,
}

impl From<FloatingPointState> for TraceFloatingPointState
{
    fn from(state: FloatingPointState) -> Self
    {
        Self {
            fpsr: state.fpsr,
            fpcr: state.fpcr,
            mxcsr: state.mxcsr,
        }
    }
}

impl From<TraceFloatingPointState> for FloatingPointState
{
    fn from(state: TraceFloatingPointState) -> Self
    {
        Self {
            fpsr: state.fpsr,
            fpcr: state.fpcr,
            mxcsr: state.mxcsr,
        }
    }
}

/// Serializable representation of [`Registers`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceRegisters
{
    /// Program counter.
    pub pc: u64,
    /// Stack pointer.
    pub sp: u64,
    /// Frame pointer.
    pub fp: u64,
    /// General-purpose register slots.
    pub general: Vec<u64>,
    /// Status/flags register.
    pub status: u64,
    /// 128-bit SIMD/vector registers, each encoded as a 32-character lowercase hex string.
    pub vector: Vec<String>,
    /// Floating-point status and control registers.
    pub floating: TraceFloatingPointState,
    /// Architecture of this register set.
    pub architecture: TraceArchitecture,
}

impl From<&Registers> for TraceRegisters
{
    fn from(regs: &Registers) -> Self
    {
        Self {
            pc: regs.pc.value(),
            sp: regs.sp.value(),
            fp: regs.fp.value(),
            general: regs.general.clone(),
            status: regs.status,
            vector: regs.vector.iter().map(|v| encode_hex(v.bytes())).collect(),
            floating: regs.floating.into(),
            architecture: regs.architecture().into(),
        }
    }
}

impl TryFrom<TraceRegisters> for Registers
{
    type Error = String;

    fn try_from(regs: TraceRegisters) -> Result<Self, Self::Error>
    {
        let mut vector = Vec::with_capacity(regs.vector.len());
        for hex in &regs.vector {
            let bytes = decode_hex(hex)?;
            let array: [u8; 16] = bytes
                .try_into()
                .map_err(|vec: Vec<u8>| format!("expected 16-byte vector register, got {} bytes", vec.len()))?;
            vector.push(VectorRegisterValue::from_bytes(array));
        }
        let mut out = Registers::new().with_arch(regs.architecture.to_architecture());
        out.pc = Address::new(regs.pc);
        out.sp = Address::new(regs.sp);
        out.fp = Address::new(regs.fp);
        out.general = regs.general;
        out.status = regs.status;
        out.vector = vector;
        out.floating = regs.floating.into();
        Ok(out)
    }
}
