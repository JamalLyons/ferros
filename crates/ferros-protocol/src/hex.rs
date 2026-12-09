//! Hex encoding of addresses and frame identifiers.
//!
//! Contract v1 writes addresses as lowercase `0x`-prefixed hex without zero padding (the
//! `{:#x}` form), and writes [`FrameId`] (a `u128`, past JSON's exact integer range) the
//! same way. Reading accepts upper- or lowercase digits after a `0x` prefix.
//!
//! Each surface has one address format (#669): JSON (`--json`, `ferros rpc`) never pads;
//! DAP (`ferros dap`) and the REPL's register, memory and backtrace text pad to 16 digits
//! (`0x0000000100003f40`), the fixed width a disassembly or register view lines up on.

use std::fmt;

use ferros_core::types::{Address, FrameId};
use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A target address, serialized as `"0x..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HexAddress(pub u64);

/// A [`FrameId`], serialized as `"0x..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HexFrameId(pub u128);

impl From<Address> for HexAddress
{
    fn from(address: Address) -> Self
    {
        Self(address.value())
    }
}

impl From<u64> for HexAddress
{
    fn from(value: u64) -> Self
    {
        Self(value)
    }
}

impl From<FrameId> for HexFrameId
{
    fn from(id: FrameId) -> Self
    {
        Self(id.raw())
    }
}

impl fmt::Display for HexAddress
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{:#x}", self.0)
    }
}

impl fmt::Display for HexFrameId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{:#x}", self.0)
    }
}

impl Serialize for HexAddress
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        serializer.collect_str(self)
    }
}

impl Serialize for HexFrameId
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>
    {
        serializer.collect_str(self)
    }
}

/// The digits of a `0x`-prefixed hex string, or a serde error naming what was expected.
fn digits<'a, E: de::Error>(text: &'a str, expected: &'static str) -> Result<&'a str, E>
{
    text.strip_prefix("0x")
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| E::invalid_value(Unexpected::Str(text), &expected))
}

impl<'de> Deserialize<'de> for HexAddress
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        const EXPECTED: &str = "a 0x-prefixed 64-bit hex address";
        let text = String::deserialize(deserializer)?;
        let digits = digits::<D::Error>(&text, EXPECTED)?;
        u64::from_str_radix(digits, 16)
            .map(Self)
            .map_err(|_| de::Error::invalid_value(Unexpected::Str(&text), &EXPECTED))
    }
}

impl<'de> Deserialize<'de> for HexFrameId
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>
    {
        const EXPECTED: &str = "a 0x-prefixed 128-bit hex frame id";
        let text = String::deserialize(deserializer)?;
        let digits = digits::<D::Error>(&text, EXPECTED)?;
        u128::from_str_radix(digits, 16)
            .map(Self)
            .map_err(|_| de::Error::invalid_value(Unexpected::Str(&text), &EXPECTED))
    }
}
