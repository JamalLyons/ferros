//! Interpret map key literals using the target's key type and byte order.

use super::{Location, resolved};
use crate::types::Address;
use crate::values::format::{ValueFormatter, ValueView, unsigned};
use crate::values::path::IndexLiteral;
use crate::values::pretty::{fat_pointer, field, vec_layout};
use crate::values::types::{BaseEncoding, TypeId, TypeKind, TypeTable};

const MAX_KEY_BYTES: usize = 4096;
const STRING: &str = "alloc::string::String";

pub(super) enum Key<'a>
{
    Scalar
    {
        size: usize,
        bits: u128,
        encoding: BaseEncoding,
    },
    Text
    {
        size: usize, text: &'a str, owned: bool
    },
}

impl<'a> Key<'a>
{
    pub(super) fn new(ty: TypeId, literal: &'a IndexLiteral, types: &TypeTable) -> Result<Self, String>
    {
        let ty = resolved(types, ty).ok_or("unknown map key type")?;
        let name = ty.name.as_deref().unwrap_or("<unknown>");
        let unsupported = || format!("unsupported map key type {name}");
        let size = ty.size.and_then(|size| usize::try_from(size).ok()).ok_or_else(unsupported)?;
        let mismatch = || format!("expected a key literal of type {name}");
        if matches!(name, STRING | "&str") {
            let IndexLiteral::String(text) = literal else {
                return Err(mismatch());
            };
            if text.len() > MAX_KEY_BYTES {
                return Err(format!("map string key exceeds {MAX_KEY_BYTES} bytes"));
            }
            return Ok(Self::Text {
                size,
                text,
                owned: name == STRING,
            });
        }
        let TypeKind::Base(encoding) = ty.kind else {
            return Err(unsupported());
        };
        if !(1..=16).contains(&size) {
            return Err(unsupported());
        }
        let bits = match encoding {
            BaseEncoding::Boolean => match literal {
                IndexLiteral::Bool(value) => u128::from(*value),
                _ => return Err(mismatch()),
            },
            BaseEncoding::Char => match literal {
                IndexLiteral::Char(value) => u128::from(u32::from(*value)),
                _ => return Err(mismatch()),
            },
            BaseEncoding::Signed | BaseEncoding::SignedChar | BaseEncoding::Unsigned | BaseEncoding::UnsignedChar => {
                let IndexLiteral::Integer { magnitude, negative } = *literal else {
                    return Err(mismatch());
                };
                let signed = matches!(encoding, BaseEncoding::Signed | BaseEncoding::SignedChar);
                let mask = u128::MAX >> (128 - size * 8);
                let max = if signed { (mask >> 1) + u128::from(negative) } else { mask };
                if magnitude > max || (negative && !signed) {
                    return Err(format!("integer map key is out of range for {name}"));
                }
                if negative {
                    magnitude.wrapping_neg() & mask
                } else {
                    magnitude
                }
            }
            _ => return Err(unsupported()),
        };
        Ok(Self::Scalar { size, bits, encoding })
    }

    pub(super) fn matches(&self, key: Location, formatter: &mut ValueFormatter<'_>) -> Result<bool, String>
    {
        let size = match *self {
            Self::Scalar { size, .. } | Self::Text { size, .. } => size,
        };
        let bytes = formatter.read_memory(key.address, size).map_err(|err| err.to_string())?;
        let types = formatter.types();
        let endian = formatter.endian();
        match *self {
            Self::Scalar { bits, encoding, .. } => {
                let actual = unsigned(&bytes, endian).ok_or("invalid scalar key bytes")?;
                match encoding {
                    BaseEncoding::Boolean if actual > 1 => return Err("invalid bool map key".to_owned()),
                    BaseEncoding::Char if u32::try_from(actual).ok().and_then(char::from_u32).is_none() => {
                        return Err("invalid char map key".to_owned());
                    }
                    _ => {}
                }
                Ok(actual == bits)
            }
            Self::Text { text, owned, .. } => {
                let view = ValueView {
                    ty: key.ty,
                    bytes: &bytes,
                    address: None,
                };
                let (address, len, element) = if owned {
                    let vec = field(view, "vec", types)
                        .and_then(|vec| vec_layout(vec, types, endian))
                        .ok_or("invalid String key layout")?;
                    if vec.len > vec.capacity {
                        return Err("String key length exceeds capacity".to_owned());
                    }
                    (vec.address, vec.len, vec.element)
                } else {
                    fat_pointer(view, types, endian).ok_or("invalid str key layout")?
                };
                if !resolved(types, element).is_some_and(|ty| ty.size == Some(1) && ty.name.as_deref() == Some("u8"))
                    || address == Address::ZERO
                {
                    return Err("invalid map string key data".to_owned());
                }
                if len != text.len() as u64 {
                    return Ok(false);
                }
                let data = formatter.read_memory(address, text.len()).map_err(|err| err.to_string())?;
                Ok(data == text.as_bytes())
            }
        }
    }
}
