//! Render the active variant described by DWARF, and find it for `print <path>`.

use std::fmt;
use std::sync::Arc;

use gimli::RunTimeEndian;

use super::PrettyPrinter;
use crate::values::format::{ValueFormatter, ValueView, unsigned};
use crate::values::tree::{self, Children};
use crate::values::types::{Discriminant, Member, RustEnum, Type, TypeKind, TypeTable, Variant};

pub(in crate::values) const COW_NAME: &str = "alloc::borrow::Cow<";

pub(super) struct EnumPrinter;

impl PrettyPrinter for EnumPrinter
{
    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        matches!(ty.kind, TypeKind::Enum(_) | TypeKind::Enumeration(_))
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some(ty) = formatter.types().get(value.ty) else {
            return formatter.unavailable("enum type unknown");
        };
        match &ty.kind {
            TypeKind::Enum(layout) => format_rust_enum(value, ty.name.as_deref(), layout, formatter),
            TypeKind::Enumeration(layout) => {
                let Some(raw) = unsigned(value.bytes, formatter.endian()) else {
                    return formatter.unavailable("enum discriminant bytes invalid");
                };
                layout
                    .enumerators
                    .iter()
                    .filter(|enumerator| enumerator.value == Some(raw))
                    .find_map(|enumerator| enumerator.name.clone())
                    .unwrap_or_else(|| unknown_variant(raw))
            }
            _ => formatter.unavailable("enum layout unknown"),
        }
    }

    // Only the active variant's fields, at the offsets `format_variant` reads them from.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let ty = types.get(value.ty)?;
        let TypeKind::Enum(layout) = &ty.kind else {
            return None;
        };
        let variant = active_variant(value, layout, types, formatter.endian()).ok()?;
        let place = tree::place_of(value);
        let children = match variant_payload(variant, ty.name.as_deref(), types) {
            Some(payload) => Children::fields(
                tree::fields(&place, payload.fields(), payload.member.offset?, types),
                payload.fields(),
            ),
            None => Children::fields(tree::fields(&place, &variant.members, 0, types), &variant.members),
        }?;
        // A query sees through a `Cow`, as `print` paths do.
        let cow = ty.name.as_deref().is_some_and(|name| name.starts_with(COW_NAME));
        Some(if cow { children.transparent() } else { children })
    }
}

fn format_rust_enum(
    value: ValueView<'_>,
    enum_name: Option<&str>,
    layout: &RustEnum,
    formatter: &mut ValueFormatter<'_>,
) -> String
{
    match active_variant(value, layout, formatter.types(), formatter.endian()) {
        Ok(variant) => format_variant(value, enum_name, variant, formatter),
        Err(VariantError::Unknown(raw)) => unknown_variant(raw),
        Err(VariantError::Unreadable(reason)) => formatter.unavailable(reason),
    }
}

/// Why [`active_variant`] found no variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::values) enum VariantError
{
    /// The discriminant's layout or bytes cannot be read.
    Unreadable(&'static str),
    /// No variant claims the discriminant's raw bits.
    Unknown(u128),
}

impl fmt::Display for VariantError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Unreadable(reason) => f.write_str(reason),
            Self::Unknown(raw) => write!(f, "unknown variant: {raw:#x}"),
        }
    }
}

/// The variant `value`, an enum with `layout`, holds: the one its discriminant (an explicit
/// tag or a niche) selects, or the only possible variant of an enum without a discriminant.
pub(super) fn active_variant<'l>(
    value: ValueView<'_>,
    layout: &'l RustEnum,
    types: &TypeTable,
    endian: RunTimeEndian,
) -> Result<&'l Variant, VariantError>
{
    let tag = layout
        .discriminant
        .as_ref()
        .and_then(|discriminant| value.member(discriminant, types))
        .map(|tag| tag.bytes);
    variant_for_tag(layout, tag, types, endian)
}

/// The variant `tag`, the bytes of `layout.discriminant`, selects, for a caller that read
/// only those bytes. `tag` is ignored, and may be `None`, when the enum has no
/// discriminant; `None` for an enum with one is unreadable.
///
/// An enum without a discriminant is in the one variant that can hold a value. That is known
/// when `types` proves that every other variant has a field without a possible value, such as
/// the `Ok` of a `Result<Infallible, E>`. When two variants could hold one, none is chosen.
pub(in crate::values) fn variant_for_tag<'l>(
    layout: &'l RustEnum,
    tag: Option<&[u8]>,
    types: &TypeTable,
    endian: RunTimeEndian,
) -> Result<&'l Variant, VariantError>
{
    if layout.discriminant.is_some() {
        let raw = tag
            .and_then(|tag| unsigned(tag, endian))
            .ok_or(VariantError::Unreadable("enum discriminant layout or bytes unknown"))?;
        // rustc numbers the impossible variants of a niche-encoded enum too, and such a number
        // can mean something else: in `enum E { A(Infallible), B(bool), C, D }`, `A`'s is 0,
        // which is `B(false)`, and after 256 variants a one-byte tag starts again. So they are
        // passed over while another variant can explain the tag.
        let variants = || layout.variants.iter();
        return variants()
            .find(|variant| variant.discriminant.contains(raw) && !types.is_impossible_variant(variant))
            .or_else(|| variants().find(|variant| variant.discriminant == Discriminant::Default))
            .or_else(|| layout.variant_for(raw))
            .ok_or(VariantError::Unknown(raw));
    }
    // A variant with a tag belongs to a discriminant that could not be read.
    if layout
        .variants
        .iter()
        .any(|variant| variant.discriminant != Discriminant::Default)
    {
        return Err(VariantError::Unreadable("enum has no readable discriminant"));
    }
    let mut possible = layout.variants.iter().filter(|variant| !types.is_impossible_variant(variant));
    match (possible.next(), possible.next()) {
        (Some(variant), None) => Ok(variant),
        (Some(_), Some(_)) => Err(VariantError::Unreadable("enum has no readable discriminant")),
        (None, _) => Err(VariantError::Unreadable("enum has no variant that can hold a value")),
    }
}

/// The struct rustc wraps a variant's fields in, named after the variant.
pub(in crate::values) struct VariantPayload<'v>
{
    /// The variant's one member, whose type the payload struct is.
    pub(in crate::values) member: &'v Member,
    ty: Arc<Type>,
}

impl<'v> VariantPayload<'v>
{
    pub(super) const fn new(member: &'v Member, ty: Arc<Type>) -> Self
    {
        Self { member, ty }
    }

    /// The payload struct's last name segment (`Some`, or a coroutine's `Suspend0`).
    pub(super) fn name(&self) -> Option<&str>
    {
        let name = self.ty.name.as_deref()?;
        Some(name.rsplit_once("::").map_or(name, |(_, last)| last))
    }

    /// The payload struct's fields, at offsets from [`member`](Self::member).
    pub(in crate::values) fn fields(&self) -> &[Member]
    {
        match &self.ty.kind {
            TypeKind::Struct(payload) => &payload.members,
            _ => &[],
        }
    }
}

/// The payload struct of `variant`, or `None` when the variant is not described that way.
pub(in crate::values) fn variant_payload<'v>(
    variant: &'v Variant,
    enum_name: Option<&str>,
    types: &TypeTable,
) -> Option<VariantPayload<'v>>
{
    let ([member], Some(enum_name)) = (variant.members.as_slice(), enum_name) else {
        return None;
    };
    // A coroutine names its variants by index and its payload structs by state.
    if let Some((_, payload)) = super::futures::coroutine_state(variant, enum_name, types) {
        return Some(payload);
    }
    let ty = types.get(member.ty?)?;
    let qualified = ty.name.as_deref()?;
    if qualified.strip_prefix(enum_name)?.strip_prefix("::") != Some(variant.name.as_deref()?) || ty.declaration {
        return None;
    }
    if !matches!(ty.kind, TypeKind::Struct(_)) {
        return None;
    }
    Some(VariantPayload { member, ty })
}

/// The name `variant` is shown by: its own, or a coroutine's state (`Suspend0`) for a
/// variant rustc names by index.
pub(in crate::values) fn variant_label(variant: &Variant, enum_name: Option<&str>, types: &TypeTable) -> String
{
    enum_name
        .and_then(|enum_name| super::futures::coroutine_state(variant, enum_name, types))
        .and_then(|(_, payload)| payload.name().map(str::to_owned))
        .or_else(|| variant.name.clone())
        .unwrap_or_else(|| "?".to_owned())
}

fn format_variant(
    value: ValueView<'_>,
    enum_name: Option<&str>,
    variant: &Variant,
    formatter: &mut ValueFormatter<'_>,
) -> String
{
    let name = variant.name.as_deref().unwrap_or("?");
    // Flatten the payload wrapper so the field formatter applies the enum's depth and
    // element limits.
    if let Some(payload) = variant_payload(variant, enum_name, formatter.types()) {
        if payload.fields().is_empty() {
            return name.to_owned();
        }
        let Some(payload_view) = value.member(payload.member, formatter.types()) else {
            return formatter.unavailable("variant payload layout or bytes unknown");
        };
        return formatter.format_members(payload_view, payload.fields(), Some(name));
    }
    if variant.members.is_empty() {
        return name.to_owned();
    }
    formatter.format_members(value, &variant.members, Some(name))
}

fn unknown_variant(raw: u128) -> String
{
    format!("<unknown variant: {raw:#x}>")
}

#[cfg(test)]
mod tests
{
    use gimli::constants::*;
    use gimli::write::{AttributeValue as W, UnitEntryId};

    use super::*;
    use crate::error::DebuggerError;
    use crate::values::format::FormatOptions;
    use crate::values::types::test_dwarf::{Builder, base, member, name};

    /// A variant: its name, its tag if it has one, and the type of its field.
    type Row<'a> = (&'a str, Option<u8>, Option<UnitEntryId>);

    /// The enum `text` as rustc describes it: a payload struct for each variant, and the tag, a
    /// `u8` at offset 0, when `tag` gives its type.
    fn add_enum(b: &mut Builder, text: &str, size: u8, tag: Option<UnitEntryId>, variants: &[Row<'_>]) -> UnitEntryId
    {
        let root = b.root();
        let sized = |text| [name(text), (DW_AT_byte_size, W::Data1(size))];
        let id = b.add(root, DW_TAG_structure_type, &sized(text));
        let part = b.add(id, DW_TAG_variant_part, &[]);
        if let Some(tag) = tag {
            let tag = member(b, part, None, tag, 0);
            b.set(part, DW_AT_discr, W::UnitRef(tag));
        }
        for &(text, value, field) in variants {
            let payload = b.add(id, DW_TAG_structure_type, &sized(text));
            if let Some(field) = field {
                member(b, payload, Some("__0"), field, 0);
            }
            let value = value.map(|value| (DW_AT_discr_value, W::Data1(value)));
            let variant = b.add(part, DW_TAG_variant, value.as_slice());
            member(b, variant, Some(text), payload, 0);
        }
        id
    }

    fn show(types: &TypeTable, ty: &str, bytes: &[u8]) -> String
    {
        let mut read = |address, _| Err(DebuggerError::InvalidArgument(format!("no memory at {address}")));
        let mut formatter = ValueFormatter::reading(types, RunTimeEndian::Little, FormatOptions::default(), &mut read);
        let ty = types.type_named(ty).expect(ty);
        formatter.format(ValueView {
            ty,
            bytes,
            address: None,
        })
    }

    const NO_DISCRIMINANT: &str = "<unavailable: enum has no readable discriminant>";
    const NO_VALUE: &str = "<unavailable: enum has no variant that can hold a value>";

    #[test]
    fn an_enum_without_a_discriminant_is_in_its_only_possible_variant()
    {
        let mut b = Builder::new();
        let int = base(&mut b, "u8", 1, DW_ATE_unsigned);
        // What `Infallible` is before Rust 1.100, and since.
        let void = add_enum(&mut b, "Infallible", 0, None, &[]);
        let never = base(&mut b, "!", 0, DW_ATE_unsigned);
        let fail = add_enum(
            &mut b,
            "Fail",
            1,
            Some(int),
            &[("Io", Some(0), None), ("Gone", Some(1), None)],
        );
        for (suffix, none) in [("Infallible", void), ("!", never)] {
            let mut result = |text: String, size, ok, err| {
                add_enum(&mut b, &text, size, None, &[("Ok", None, Some(ok)), ("Err", None, Some(err))]);
            };
            result(format!("Residual<{suffix}, u8>"), 1, none, int);
            result(format!("Residual<{suffix}, Fail>"), 1, none, fail);
            result(format!("Residual<u8, {suffix}>"), 1, int, none);
            result(format!("Residual<{suffix}, {suffix}>"), 0, none, none);
            add_enum(
                &mut b,
                &format!("Maybe<{suffix}>"),
                0,
                None,
                &[("None", None, None), ("Some", None, Some(none))],
            );
        }
        add_enum(&mut b, "Single", 1, None, &[("Only", None, Some(int))]);
        let types = b.table();

        for none in ["Infallible", "!"] {
            assert_eq!(show(&types, &format!("Residual<{none}, u8>"), &[7]), "Err(7)");
            assert_eq!(show(&types, &format!("Residual<{none}, Fail>"), &[1]), "Err(Gone)");
            assert_eq!(show(&types, &format!("Residual<u8, {none}>"), &[8]), "Ok(8)");
            assert_eq!(show(&types, &format!("Residual<{none}, {none}>"), &[]), NO_VALUE);
            assert_eq!(show(&types, &format!("Maybe<{none}>"), &[]), "None");
        }
        assert_eq!(show(&types, "Single", &[9]), "Only(9)");
        assert_eq!(show(&types, "Infallible", &[]), NO_VALUE);
    }

    #[test]
    fn an_enum_without_a_discriminant_is_unavailable_when_two_variants_are_possible()
    {
        let mut b = Builder::new();
        let int = base(&mut b, "u8", 1, DW_ATE_unsigned);
        let never = base(&mut b, "!", 0, DW_ATE_unsigned);
        // Named as an uninhabited type is, but its debug info does not say so.
        let root = b.root();
        let opaque = b.add(
            root,
            DW_TAG_structure_type,
            &[name("Infallible"), (DW_AT_declaration, W::Flag(true))],
        );
        let row = |text, field| (text, None, Some(field));
        add_enum(&mut b, "Both", 1, None, &[row("A", int), row("B", int)]);
        add_enum(&mut b, "Units", 0, None, &[("A", None, None), ("B", None, None)]);
        add_enum(&mut b, "Three", 1, None, &[row("A", never), row("B", int), row("C", int)]);
        add_enum(&mut b, "Opaque", 1, None, &[row("A", opaque), row("B", int)]);
        // Tags without the discriminant they are values of.
        add_enum(
            &mut b,
            "Lost",
            1,
            None,
            &[("A", Some(0), Some(never)), ("B", None, Some(int))],
        );
        add_enum(&mut b, "Alone", 1, None, &[("A", Some(0), Some(int))]);
        let types = b.table();

        for (ty, bytes) in [
            ("Both", &[1][..]),
            ("Units", &[]),
            ("Three", &[1]),
            ("Opaque", &[1]),
            ("Lost", &[1]),
            ("Alone", &[1]),
        ] {
            assert_eq!(show(&types, ty, bytes), NO_DISCRIMINANT, "{ty}");
        }
    }

    #[test]
    fn a_tag_never_selects_an_impossible_variant_over_a_possible_one()
    {
        let mut b = Builder::new();
        let int = base(&mut b, "u8", 1, DW_ATE_unsigned);
        let never = base(&mut b, "!", 0, DW_ATE_unsigned);
        // What rustc writes for `enum { A(Infallible), B(bool), C, D }`: `A`'s tag is a value of
        // `B`.
        let niche = [
            ("A", Some(0), Some(never)),
            ("B", None, Some(int)),
            ("C", Some(2), None),
            ("D", Some(3), None),
        ];
        add_enum(&mut b, "Niche", 1, Some(int), &niche);
        // After 256 variants the tags start again: `C` has the one of `A`, listed first.
        let wrapped = [
            ("A", Some(2), Some(never)),
            ("Z", Some(2), Some(never)),
            ("B", None, Some(int)),
            ("C", Some(2), None),
        ];
        add_enum(&mut b, "Wrapped", 1, Some(int), &wrapped);
        // Without a default variant the tag is all there is.
        add_enum(
            &mut b,
            "Tagged",
            1,
            Some(int),
            &[("A", Some(0), Some(never)), ("C", Some(1), None)],
        );
        let types = b.table();

        for (byte, expected) in [(0, "B(0)"), (1, "B(1)"), (2, "C"), (3, "D")] {
            assert_eq!(show(&types, "Niche", &[byte]), expected);
        }
        assert_eq!(show(&types, "Wrapped", &[2]), "C");
        assert_eq!(show(&types, "Wrapped", &[1]), "B(1)");
        assert!(
            show(&types, "Tagged", &[0]).starts_with("A("),
            "{}",
            show(&types, "Tagged", &[0])
        );
        assert_eq!(show(&types, "Tagged", &[1]), "C");
        assert_eq!(show(&types, "Tagged", &[2]), "<unknown variant: 0x2>");
    }
}
