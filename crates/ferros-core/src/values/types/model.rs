//! The DWARF type model: identities, type kinds, composite members, and enums.

use crate::types::SourceLocation;

// ---- Identities ----
/// The offset of a debugging information entry in its image's `.debug_info` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DieOffset(pub u64);

/// A resolved type in one [`TypeTable`](super::TypeTable). Ids are dense, start at zero and are never reused;
/// an id means nothing in another image's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeId(pub(super) u32);

impl TypeId
{
    /// The id's position in its table's arena.
    #[must_use]
    pub const fn index(self) -> usize
    {
        self.0 as usize
    }
}

// ---- The model ----
/// One type of the target program.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Type
{
    /// The entry the type was read from.
    pub die: DieOffset,
    /// Qualified name (`core::option::Option<u32>`, `&u16`, `(u8, u32)`), or a derived one
    /// for an unnamed array (`[u16; 4]`) or pointer (`*mut T`). `None` for other unnamed
    /// types.
    pub name: Option<String>,
    /// Size in bytes: `DW_AT_byte_size`, or for a pointer without one the unit's address
    /// size, for an array its element size times its lengths, for a typedef or qualifier
    /// its target's size.
    pub size: Option<u64>,
    /// Alignment in bytes (`DW_AT_alignment`), when DWARF records it.
    pub alignment: Option<u64>,
    /// Whether the entry is only a declaration (`DW_AT_declaration`): its members are
    /// described elsewhere, if anywhere.
    pub declaration: bool,
    /// What kind of type it is and what it is made of.
    pub kind: TypeKind,
}

/// The structure of a [`Type`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TypeKind
{
    /// A primitive (`DW_TAG_base_type`): integers, floats, `bool`, `char`, and `()`.
    Base(BaseEncoding),
    /// A struct or class (`DW_TAG_structure_type`, `DW_TAG_class_type`) without a variant
    /// part.
    Struct(Composite),
    /// A Rust tuple: a struct named `(..)` whose members are `__0`, `__1`, ...
    Tuple(Composite),
    /// A union (`DW_TAG_union_type`). Members without a location are at offset 0.
    Union(Composite),
    /// A Rust enum: a struct with a `DW_TAG_variant_part`.
    Enum(RustEnum),
    /// A C-like enumeration (`DW_TAG_enumeration_type`), which is also how rustc describes
    /// a Rust enum whose variants carry no data.
    Enumeration(Enumeration),
    /// An array (`DW_TAG_array_type`).
    Array(ArrayType),
    /// A reference, raw pointer, `Box` or other thin pointer (`DW_TAG_pointer_type`,
    /// `DW_TAG_reference_type`, `DW_TAG_rvalue_reference_type`). Fat pointers (`&[T]`,
    /// `&str`, `&dyn Trait`) are structs.
    Pointer(PointerType),
    /// Another name for `target` (`DW_TAG_typedef`).
    Typedef(Option<TypeId>),
    /// `target` with a qualifier (`const`, `volatile`, ...).
    Qualified
    {
        /// Which qualifier.
        qualifier: Qualifier,
        /// The qualified type; `None` for a qualified `void`.
        target: Option<TypeId>,
    },
    /// A function type (`DW_TAG_subroutine_type`), the pointee of a function pointer.
    Function(FunctionType),
    /// A type DWARF names but does not describe (`DW_TAG_unspecified_type`).
    Unspecified,
    /// A type entry with a tag this model does not describe.
    Unsupported(u16),
    /// The entry could not be read; the string says why.
    Unreadable(String),
}

/// How a base type's bytes encode its value (`DW_AT_encoding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BaseEncoding
{
    /// Two's complement integer.
    Signed,
    /// Unsigned integer (also `()`, which rustc describes as a zero-sized unsigned type).
    Unsigned,
    /// IEEE floating point.
    Float,
    /// `bool`.
    Boolean,
    /// A Unicode scalar value (`char`, `DW_ATE_UTF`).
    Char,
    /// A C `signed char`.
    SignedChar,
    /// A C `unsigned char`.
    UnsignedChar,
    /// Another `DW_ATE_*` value, or none.
    Other(u8),
}

/// The members of a struct, tuple or union.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Composite
{
    /// Data members, in DWARF order (declaration order, not layout order).
    pub members: Vec<Member>,
    /// Generic parameters (`DW_TAG_template_type_parameter`, `DW_TAG_template_value_parameter`).
    pub template_params: Vec<TemplateParam>,
}

impl Composite
{
    /// The member named `name`.
    #[must_use]
    pub fn member(&self, name: &str) -> Option<&Member>
    {
        self.members.iter().find(|member| member.name.as_deref() == Some(name))
    }

    /// The type parameter named `name` (`T` of `Option<T>`).
    #[must_use]
    pub fn template_param(&self, name: &str) -> Option<&TemplateParam>
    {
        self.template_params.iter().find(|param| param.name.as_deref() == Some(name))
    }
}

/// One data member (`DW_TAG_member`, or a base class through `DW_TAG_inheritance`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Member
{
    /// The member's name (`x`, or `__0` for a tuple field); `None` for an anonymous member
    /// or a discriminant.
    pub name: Option<String>,
    /// The member's type.
    pub ty: Option<TypeId>,
    /// Byte offset from the start of the containing type (`DW_AT_data_member_location`).
    pub offset: Option<u64>,
    /// Bit offset from the start of the containing type, for a bit field
    /// (`DW_AT_data_bit_offset`).
    pub bit_offset: Option<u64>,
    /// Width in bits, for a bit field (`DW_AT_bit_size`).
    pub bit_size: Option<u64>,
    /// Whether the compiler made the member up (`DW_AT_artificial`), as rustc does for an
    /// enum's discriminant.
    pub artificial: bool,
}

/// A generic parameter of a type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TemplateParam
{
    /// The parameter's name (`T`).
    pub name: Option<String>,
    /// The type argument, or the type of a value argument.
    pub ty: Option<TypeId>,
    /// The raw bits of a value argument (a const generic), when it has one.
    pub value: Option<u128>,
}

/// A Rust enum: the struct rustc emits around a `DW_TAG_variant_part`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RustEnum
{
    /// Members of the struct outside the variant part (rustc emits none).
    pub members: Vec<Member>,
    /// Generic parameters of the enum, inherited from its payload structs if absent here.
    pub template_params: Vec<TemplateParam>,
    /// The member `DW_AT_discr` names, whose bits select the variant: an explicit tag, or
    /// the niche of a niche-encoded enum. `None` for an enum of which one variant at most can
    /// hold a value, which needs no discriminant; it can have other variants, such as the `Ok`
    /// of a `Result<Infallible, E>`.
    pub discriminant: Option<Member>,
    /// The variants, in DWARF order.
    pub variants: Vec<Variant>,
}

impl RustEnum
{
    /// The generic parameter named `name`, if DWARF describes one.
    #[must_use]
    pub fn template_param(&self, name: &str) -> Option<&TemplateParam>
    {
        self.template_params.iter().find(|param| param.name.as_deref() == Some(name))
    }

    /// The variant named `name`.
    #[must_use]
    pub fn variant(&self, name: &str) -> Option<&Variant>
    {
        self.variants.iter().find(|variant| variant.name.as_deref() == Some(name))
    }

    /// The variant a discriminant whose raw bits are `raw` selects: the first variant whose
    /// values contain it, else the default variant. In a niche-encoded enum that can be a
    /// variant no value can have (`A(Infallible)`), because rustc gives those a tag too.
    #[must_use]
    pub fn variant_for(&self, raw: u128) -> Option<&Variant>
    {
        self.variants
            .iter()
            .find(|variant| variant.discriminant.contains(raw))
            .or_else(|| {
                self.variants
                    .iter()
                    .find(|variant| variant.discriminant == Discriminant::Default)
            })
    }
}

/// One variant of a [`RustEnum`] (`DW_TAG_variant`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variant
{
    /// The variant's name: the name of its first named member (`Some`, `Circle`).
    pub name: Option<String>,
    /// The discriminant values that select this variant.
    pub discriminant: Discriminant,
    /// The variant's members. rustc emits one, named after the variant, whose type is a
    /// struct holding the variant's fields at their offsets in the whole enum.
    pub members: Vec<Member>,
    /// Where the source declares the variant: the `DW_AT_decl_file` and `DW_AT_decl_line`
    /// of its member. For a coroutine's `SuspendN` state rustc gives the line of the
    /// `.await` (or `yield`) it is suspended at. `None` when DWARF records no file.
    pub source: Option<SourceLocation>,
}

/// The discriminant values that select a [`Variant`], as raw bits of the discriminant
/// member at its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discriminant
{
    /// No values: the variant every value no other variant claims selects (the dataful
    /// variant of a niche-encoded enum).
    Default,
    /// The listed values (`DW_AT_discr_value`: one value, or `DW_AT_discr_list`: values and
    /// ranges). Empty when DWARF encodes them in a form this model does not read.
    Values(Vec<DiscriminantRange>),
}

impl Discriminant
{
    /// Whether these values include `raw`. [`Default`](Self::Default) contains nothing; see
    /// [`RustEnum::variant_for`].
    #[must_use]
    pub fn contains(&self, raw: u128) -> bool
    {
        match self {
            Self::Default => false,
            Self::Values(ranges) => ranges.iter().any(|range| range.contains(raw)),
        }
    }
}

/// An inclusive range of raw discriminant values. A range whose `low` is above its `high`
/// wraps around the discriminant's width, as a niche range can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiscriminantRange
{
    /// The first value.
    pub low: u128,
    /// The last value.
    pub high: u128,
}

impl DiscriminantRange
{
    /// The range holding `value` alone.
    #[must_use]
    pub const fn single(value: u128) -> Self
    {
        Self { low: value, high: value }
    }

    /// Whether `raw` is in the range.
    #[must_use]
    pub const fn contains(&self, raw: u128) -> bool
    {
        if self.low <= self.high {
            self.low <= raw && raw <= self.high
        } else {
            raw >= self.low || raw <= self.high
        }
    }
}

/// A C-like enumeration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Enumeration
{
    /// The integer type that holds the value.
    pub underlying: Option<TypeId>,
    /// The named values, in DWARF order.
    pub enumerators: Vec<Enumerator>,
}

/// One named value of an [`Enumeration`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Enumerator
{
    /// The value's name.
    pub name: Option<String>,
    /// The value's raw bits at the enumeration's size.
    pub value: Option<u128>,
}

/// An array type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ArrayType
{
    /// The element type.
    pub element: Option<TypeId>,
    /// The length of each dimension, outermost first; `None` for a dimension whose length
    /// DWARF does not give as a constant. Rust arrays have one dimension.
    pub lengths: Vec<Option<u64>>,
}

/// A thin pointer type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PointerType
{
    /// What kind of pointer, from the tag and the Rust name.
    pub kind: PointerKind,
    /// The pointed-to type; `None` for a pointer to `void`.
    pub pointee: Option<TypeId>,
}

/// What a [`PointerType`] is in Rust terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PointerKind
{
    /// `&T` or `&mut T` (and C++ references, as mutable).
    Reference
    {
        /// `&mut`.
        mutable: bool,
    },
    /// `*const T` or `*mut T` (and unnamed pointers, as `*mut`).
    Raw
    {
        /// `*mut`.
        mutable: bool,
    },
    /// `Box<T>`, which rustc describes as a pointer named after the box.
    Box,
    /// Another named pointer, such as a function pointer (`fn(u32) -> u32`).
    Other,
}

/// A type qualifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Qualifier
{
    /// `DW_TAG_const_type`.
    Const,
    /// `DW_TAG_volatile_type`.
    Volatile,
    /// `DW_TAG_restrict_type`.
    Restrict,
    /// `DW_TAG_atomic_type`.
    Atomic,
    /// `DW_TAG_immutable_type`.
    Immutable,
}

/// A function type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct FunctionType
{
    /// The return type; `None` for a function that returns nothing.
    pub return_type: Option<TypeId>,
    /// The parameter types, in order.
    pub parameters: Vec<Option<TypeId>>,
}
