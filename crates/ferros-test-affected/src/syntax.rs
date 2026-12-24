//! What a choice needs to know about one Rust source: its tokens, its items, the names it
//! imports. [`crate::scopes`] looks inside a function's body.
//!
//! Everything is a byte offset into the text, never a line: two versions compare by tokens, so
//! comments, layout and the attributes that change no behavior do not count.

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::Visit;

use crate::Result;
pub use crate::uses::{Binding, PathUse};
use crate::uses::{Paths, expand};

/// Attributes that change neither what an item does nor who can call it.
const INERT_ATTRIBUTES: &[&str] = &[
    "doc",
    "allow",
    "expect",
    "warn",
    "deny",
    "forbid",
    "must_use",
    "inline",
    "cold",
    "rustfmt",
    "clippy",
    // Which code outside the crate compiles.
    "non_exhaustive",
];

/// Derives that never look at doc comments.
const BLIND_DERIVES: &[&str] = &[
    "Debug",
    "Clone",
    "Copy",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Default",
    "Serialize",
    "Deserialize",
    "Error",
];

/// Byte offsets `start..end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range
{
    pub start: u32,
    pub end: u32,
}

impl Range
{
    pub const fn contains(self, at: u32) -> bool
    {
        self.start <= at && at < self.end
    }

    pub fn of(span: Span) -> Self
    {
        let range = span.byte_range();
        Self {
            start: offset(range.start),
            end: offset(range.end),
        }
    }

    pub const fn shifted(self, by: u32) -> Self
    {
        Self {
            start: self.start + by,
            end: self.end + by,
        }
    }
}

fn offset(value: usize) -> u32
{
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[derive(Clone, Copy, Debug)]
pub struct Token
{
    pub range: Range,
    pub ident: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind
{
    /// A function or method with or without a body.
    Fn,
    /// A struct, enum or union.
    Type,
    /// A type alias, also an associated one.
    Alias,
    /// A constant or static, also an associated one.
    Const,
    /// The header of an `impl` block.
    Impl,
    /// The header of a trait.
    Trait,
    /// A `macro_rules!` definition.
    Macro,
    /// A macro call in item position.
    MacroCall,
    /// A `use`, `extern crate` or `mod name;`.
    Import,
    /// A foreign function or anything else.
    Other,
}

/// The `impl` block or trait an item is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner
{
    /// The header's tokens, separated by spaces.
    pub header: String,
    /// The last name in the type an `impl` is for, or the trait's own name; empty when the
    /// type has none (a tuple, a slice).
    pub type_name: String,
    /// The last name of the trait an `impl` is of.
    pub of_trait: Option<String>,
    pub is_trait: bool,
}

#[derive(Clone, Debug)]
pub struct Item
{
    pub kind: Kind,
    pub name: String,
    /// The inline modules around it.
    pub modules: Vec<String>,
    pub owner: Option<Owner>,
    /// With its attributes.
    pub range: Range,
    /// Without them.
    pub code: Range,
    /// Attributes that can change behavior, as spaced tokens.
    pub attributes: Vec<String>,
    pub public: bool,
    pub is_const: bool,
    pub takes_self: bool,
    pub shape: Option<Shape>,
}

impl Item
{
    /// Whether the test harness runs it.
    pub fn is_test(&self) -> bool
    {
        self.kind == Kind::Fn
            && self
                .attributes
                .iter()
                .any(|text| text.contains("test") && !text.contains("cfg"))
    }

    /// Only its header, which ends where a brace opens.
    fn up_to(mut self, brace: Span) -> Self
    {
        self.range.end = Range::of(brace).start;
        self.code.end = self.range.end;
        self
    }

    /// The trait an `impl` around it is of.
    pub fn of_trait(&self) -> Option<&str>
    {
        self.owner.as_ref()?.of_trait.as_deref()
    }

    pub fn in_trait(&self) -> bool
    {
        self.owner.as_ref().is_some_and(|owner| owner.is_trait)
    }

    pub fn owner_name(&self) -> Option<&str>
    {
        self.owner
            .as_ref()
            .map(|owner| owner.type_name.as_str())
            .filter(|name| !name.is_empty())
    }
}

/// What a struct, enum or union is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape
{
    pub generics: String,
    /// The last names of the traits it derives.
    pub derives: Vec<String>,
    /// Fields of a struct or variants of an enum, with their attributes, in order.
    pub parts: Vec<(String, String)>,
    pub is_enum: bool,
    pub is_union: bool,
    /// An enum whose variants hold nothing, which `as` can turn into a number.
    pub fieldless: bool,
    /// The parts without their attributes.
    pub types: Vec<String>,
    /// The variants that say their number, and the number.
    pub numbers: Vec<(String, String)>,
    /// Its doc comments and those of its parts, when a derive can read them: clap prints them.
    pub docs: Vec<String>,
}

impl Shape
{
    /// What decides its size and layout: its generics, and its parts without their attributes.
    pub fn layout(&self) -> (&str, &[String])
    {
        (&self.generics, &self.types)
    }
}

/// One parsed source.
#[derive(Clone, Debug)]
pub struct Source
{
    pub text: String,
    pub tokens: Vec<Token>,
    /// By where they start; they do not overlap.
    pub items: Vec<Item>,
    pub bindings: Vec<Binding>,
    /// The same and those inside functions, without their modules.
    pub uses: Vec<Binding>,
    pub expressions: Vec<PathUse>,
    /// Attributes of the file itself that can change behavior.
    pub attributes: Vec<String>,
}

impl Source
{
    pub fn parse(text: &str) -> Result<Self>
    {
        let stream: TokenStream = text.parse().map_err(|error| format!("not Rust tokens: {error}"))?;
        let mut tokens = Vec::new();
        flatten(stream.clone(), &mut tokens, false);
        let file: syn::File = syn::parse2(stream)?;
        let mut source = Self {
            text: text.to_owned(),
            tokens,
            items: Vec::new(),
            bindings: Vec::new(),
            uses: Vec::new(),
            expressions: Vec::new(),
            attributes: Vec::new(),
        };
        source.attributes = source.live_attributes(&file.attrs);
        source.add_items(&file.items, &[]);
        source.items.sort_by_key(|item| item.range.start);
        let mut paths = Paths::default();
        paths.visit_file(&file);
        source.expressions = paths.found;
        source.uses = paths.uses;
        Ok(source)
    }

    pub fn text(&self, range: Range) -> &str
    {
        self.text.get(range.start as usize..range.end as usize).unwrap_or_default()
    }

    /// The tokens that start in `range`.
    pub fn tokens_in(&self, range: Range) -> &[Token]
    {
        let from = self.tokens.partition_point(|token| token.range.start < range.start);
        let to = self.tokens.partition_point(|token| token.range.start < range.end);
        self.tokens.get(from..to).unwrap_or_default()
    }

    /// The item around a byte offset.
    pub fn item_at(&self, at: u32) -> Option<&Item>
    {
        let after = self.items.partition_point(|item| item.range.start <= at);
        self.items.get(after.checked_sub(1)?).filter(|item| item.range.contains(at))
    }

    pub fn spaced(&self, range: Range) -> String
    {
        let words: Vec<&str> = self.tokens_in(range).iter().map(|token| self.text(token.range)).collect();
        words.join(" ")
    }

    /// Every place that names `name`, other than a call of a macro of that name: the indexes of
    /// its tokens.
    pub fn mentions<'a>(&'a self, name: &'a str) -> impl Iterator<Item = usize> + 'a
    {
        let words = self.words(name).filter(|index| !self.is_macro_call(*index));
        words.chain(self.format_strings(name))
    }

    /// The strings that say a constant as `{NAME}`, as a format string may.
    fn format_strings<'a>(&'a self, name: &'a str) -> impl Iterator<Item = usize> + 'a
    {
        // The last is a width or precision.
        let ways = [format!("{{{name}}}"), format!("{{{name}:"), format!("{name}$")];
        let tokens = self.tokens.iter().enumerate();
        tokens
            .filter(move |(_, token)| {
                !token.ident && name.starts_with(char::is_uppercase) && {
                    let text = self.text(token.range);
                    text.len() > name.len() && (ways.iter().any(|way| text.contains(way)))
                }
            })
            .map(|(index, _)| index)
    }

    /// Every place that calls the macro `name`.
    pub fn macro_calls<'a>(&'a self, name: &'a str) -> impl Iterator<Item = usize> + 'a
    {
        self.words(name).filter(|index| self.is_macro_call(*index))
    }

    fn is_macro_call(&self, index: usize) -> bool
    {
        self.neighbor(index, 1) == "!" && matches!(self.neighbor(index, 2), "(" | "[" | "{")
    }

    fn words<'a>(&'a self, name: &'a str) -> impl Iterator<Item = usize> + 'a
    {
        let tokens = self.tokens.iter().enumerate();
        tokens
            .filter(move |(_, token)| token.ident && self.text(token.range) == name)
            .map(|(index, _)| index)
    }

    /// Whether a token of a function is in a constant it defines, or in a `const` block.
    pub fn is_in_constant(&self, item: &Item, index: usize) -> bool
    {
        let first = self.tokens.partition_point(|token| token.range.start < item.code.start);
        let mut open = first;
        while open < index {
            // Not `*const T` and not the function's own.
            if self.neighbor(open, 0) != "const" || self.neighbor(open, -1) == "*" || self.neighbor(open, 1) == "fn" {
                open += 1;
                continue;
            }
            let block = self.neighbor(open, 1) == "{";
            let mut depth = 0_usize;
            let mut end = open + 1;
            while end < self.tokens.len() {
                match self.neighbor(end, 0) {
                    "{" | "(" | "[" => depth += 1,
                    "}" | ")" | "]" => depth = depth.saturating_sub(1),
                    ";" if depth == 0 => break,
                    _ => {}
                }
                if block && depth == 0 {
                    break;
                }
                end += 1;
            }
            if index < end {
                return true;
            }
            open = end;
        }
        false
    }

    /// Whether a token is in the length of an array, as in `[0; LENGTH]`.
    pub fn is_in_length(&self, index: usize) -> bool
    {
        let mut depth = 0_usize;
        for at in (0..index).rev() {
            match self.neighbor(at, 0) {
                "}" | ")" | "]" => depth += 1,
                "{" | "(" | "[" if depth == 0 => return false,
                "{" | "(" | "[" => depth -= 1,
                ";" if depth == 0 => {
                    // In a block a `;` ends a statement.
                    let mut depth = 0_usize;
                    for at in (0..at).rev() {
                        match self.neighbor(at, 0) {
                            "}" | ")" | "]" => depth += 1,
                            open @ ("{" | "(" | "[") if depth == 0 => return open == "[",
                            "{" | "(" | "[" => depth -= 1,
                            _ => {}
                        }
                    }
                    return false;
                }
                _ => {}
            }
        }
        false
    }

    /// A range of tokens without the `pub` or `pub(...)` it starts with.
    pub fn without_visibility(&self, range: Range) -> Range
    {
        let first = self.tokens.partition_point(|token| token.range.start < range.start);
        if self.neighbor(first, 0) != "pub" {
            return range;
        }
        let is_scoped =
            self.neighbor(first, 1) == "(" && matches!(self.neighbor(first, 2), "crate" | "super" | "self" | "in");
        let mut next = first + 1;
        if is_scoped {
            while !matches!(self.neighbor(next, 0), ")" | "") {
                next += 1;
            }
            next += 1;
        }
        let next = self.tokens.get(next);
        Range {
            start: next.map_or(range.start, |token| token.range.start),
            end: range.end,
        }
    }

    /// A function's tokens before its body, found without parsing it.
    pub fn signature(&self, item: &Item) -> &[Token]
    {
        let tokens = self.tokens_in(item.code);
        let mut depth = 0_usize;
        let end = tokens.iter().position(|token| {
            match self.text(token.range) {
                "(" | "[" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                "{" => return depth == 0,
                _ => {}
            }
            false
        });
        tokens.get(..end.unwrap_or(tokens.len())).unwrap_or_default()
    }

    /// A range of tokens without what only decides which code compiles: its visibility and the
    /// `const` of a function.
    pub fn without_qualifiers(&self, range: Range) -> Range
    {
        let range = self.without_visibility(range);
        let first = self.tokens.partition_point(|token| token.range.start < range.start);
        let is_function = matches!(self.neighbor(first, 1), "fn" | "unsafe" | "extern" | "async");
        match self.tokens.get(first + 1) {
            Some(next) if self.neighbor(first, 0) == "const" && is_function => Range {
                start: next.range.start,
                end: range.end,
            },
            _ => range,
        }
    }

    /// The first token at or after a byte offset.
    fn next_token(&self, at: u32) -> u32
    {
        let next = self.tokens.partition_point(|token| token.range.start < at);
        self.tokens.get(next).map_or(at, |token| token.range.start)
    }

    /// The text of the token `by` places from `index`.
    pub fn neighbor(&self, index: usize, by: isize) -> &str
    {
        index
            .checked_add_signed(by)
            .and_then(|at| self.tokens.get(at))
            .map_or("", |token| self.text(token.range))
    }

    fn live_attributes(&self, attributes: &[syn::Attribute]) -> Vec<String>
    {
        attributes
            .iter()
            .map(|attribute| self.spaced(Range::of(attribute.span())))
            .filter(|text| !text.is_empty())
            .collect()
    }

    fn add_items(&mut self, items: &[syn::Item], modules: &[String])
    {
        for item in items {
            self.add_item(item, modules);
        }
    }

    #[expect(clippy::too_many_lines, reason = "one arm per kind of item")]
    fn add_item(&mut self, item: &syn::Item, modules: &[String])
    {
        let new = |source: &Self, kind, name: String, attributes: &[syn::Attribute], span| {
            source.item(kind, name, attributes, span, modules, None)
        };
        let public = |vis: &syn::Visibility| matches!(vis, syn::Visibility::Public(_));
        match item {
            syn::Item::Fn(function) => {
                let mut new = new(self, Kind::Fn, function.sig.ident.to_string(), &function.attrs, item.span());
                new.is_const = function.sig.constness.is_some();
                new.public = public(&function.vis);
                self.items.push(new);
            }
            syn::Item::Struct(item) => {
                let mut new = new(self, Kind::Type, item.ident.to_string(), &item.attrs, item.span());
                let parts = self.fields(item.fields.iter());
                let mut shape = self.shape(&item.attrs, &item.generics, parts);
                shape.types = item
                    .fields
                    .iter()
                    .map(|field| self.bare(&field.attrs, field.span()))
                    .collect();
                let inner = item.fields.iter().flat_map(|field| &field.attrs);
                shape.docs = self.docs(&shape, item.attrs.iter().chain(inner));
                new.shape = Some(shape);
                new.public = public(&item.vis);
                self.items.push(new);
            }
            syn::Item::Union(item) => {
                let mut new = new(self, Kind::Type, item.ident.to_string(), &item.attrs, item.span());
                let parts = self.fields(item.fields.named.iter());
                new.shape = Some(Shape {
                    is_union: true,
                    types: item
                        .fields
                        .named
                        .iter()
                        .map(|field| self.bare(&field.attrs, field.span()))
                        .collect(),
                    ..self.shape(&item.attrs, &item.generics, parts)
                });
                new.public = public(&item.vis);
                self.items.push(new);
            }
            syn::Item::Enum(item) => {
                let mut new = new(self, Kind::Type, item.ident.to_string(), &item.attrs, item.span());
                let parts = item
                    .variants
                    .iter()
                    .map(|variant| (variant.ident.to_string(), self.spaced(Range::of(variant.span()))))
                    .collect();
                let mut shape = self.shape(&item.attrs, &item.generics, parts);
                let inner = item.variants.iter().flat_map(|variant| {
                    variant
                        .attrs
                        .iter()
                        .chain(variant.fields.iter().flat_map(|field| &field.attrs))
                });
                shape.docs = self.docs(&shape, item.attrs.iter().chain(inner));
                shape.is_enum = true;
                shape.types = item
                    .variants
                    .iter()
                    .map(|variant| self.bare(&variant.attrs, variant.span()))
                    .collect();
                shape.fieldless = item.variants.iter().all(|variant| variant.fields.is_empty());
                let numbered = item.variants.iter().filter_map(|variant| {
                    let (_, number) = variant.discriminant.as_ref()?;
                    Some((variant.ident.to_string(), self.spaced(Range::of(number.span()))))
                });
                shape.numbers = numbered.collect();
                new.shape = Some(shape);
                new.public = public(&item.vis);
                self.items.push(new);
            }
            syn::Item::Type(item) => {
                self.items
                    .push(new(self, Kind::Alias, item.ident.to_string(), &item.attrs, item.span()));
            }
            syn::Item::Const(item) => {
                self.items
                    .push(new(self, Kind::Const, item.ident.to_string(), &item.attrs, item.span()));
            }
            syn::Item::Static(item) => {
                self.items
                    .push(new(self, Kind::Const, item.ident.to_string(), &item.attrs, item.span()));
            }
            syn::Item::Macro(item) => {
                let (kind, name) = item.ident.as_ref().map_or_else(
                    || {
                        (
                            Kind::MacroCall,
                            item.mac.path.segments.last().map_or_default(|last| last.ident.to_string()),
                        )
                    },
                    |ident| (Kind::Macro, ident.to_string()),
                );
                self.items.push(new(self, kind, name, &item.attrs, item.span()));
            }
            syn::Item::Use(item) => {
                let mut import = new(self, Kind::Import, String::new(), &item.attrs, item.span());
                import.name = self.spaced(import.code);
                self.items.push(import);
                let mut leaves = Vec::new();
                expand(&item.tree, "", &mut leaves);
                self.bindings.extend(leaves.into_iter().map(|(name, path)| Binding {
                    name,
                    path,
                    public: !matches!(item.vis, syn::Visibility::Inherited),
                    modules: modules.to_vec(),
                }));
            }
            syn::Item::Mod(module) => {
                let Some((_, items)) = &module.content else {
                    self.items
                        .push(new(self, Kind::Import, module.ident.to_string(), &module.attrs, item.span()));
                    return;
                };
                let mut path = modules.to_vec();
                path.push(module.ident.to_string());
                if let Some((brace, _)) = &module.content {
                    let header = new(self, Kind::Import, module.ident.to_string(), &module.attrs, module.span());
                    self.items.push(header.up_to(brace.span.open()));
                }
                self.add_items(items, &path);
            }
            syn::Item::Impl(item) => {
                let type_name = last_name(&item.self_ty).unwrap_or_default();
                let of_trait = item
                    .trait_
                    .as_ref()
                    .and_then(|(_, path, _)| path.segments.last())
                    .map(|last| last.ident.to_string());
                let header = Range {
                    start: Range::of(item.span()).start,
                    end: Range::of(item.brace_token.span.open()).start,
                };
                self.add_owned(
                    &item.attrs,
                    header,
                    Owner {
                        header: String::new(),
                        type_name,
                        of_trait,
                        is_trait: false,
                    },
                    modules,
                );
                self.add_impl_items(item, modules);
            }
            syn::Item::Trait(item) => {
                let header = Range {
                    start: Range::of(item.span()).start,
                    end: Range::of(item.brace_token.span.open()).start,
                };
                let owner = Owner {
                    header: String::new(),
                    type_name: item.ident.to_string(),
                    of_trait: None,
                    is_trait: true,
                };
                self.add_owned(&item.attrs, header, owner, modules);
                self.add_trait_items(item, modules);
            }
            // A foreign item runs no code here: what names it matters, as for a constant.
            syn::Item::ForeignMod(foreign) => {
                let first = foreign
                    .items
                    .first()
                    .map_or_default(|item| self.spaced(Range::of(item.span())));
                let header = new(self, Kind::Other, format!("extern {first}"), &foreign.attrs, foreign.span());
                self.items.push(header.up_to(foreign.brace_token.span.open()));
                for item in &foreign.items {
                    let (name, attributes) = match item {
                        syn::ForeignItem::Fn(item) => (item.sig.ident.to_string(), &item.attrs),
                        syn::ForeignItem::Static(item) => (item.ident.to_string(), &item.attrs),
                        syn::ForeignItem::Type(item) => (item.ident.to_string(), &item.attrs),
                        _ => continue,
                    };
                    self.items.push(new(self, Kind::Const, name, attributes, item.span()));
                }
            }
            _ => self.items.push(new(self, Kind::Other, String::new(), &[], item.span())),
        }
    }

    /// The header of an `impl` or trait, and as its owner the one its items get.
    fn add_owned(&mut self, attributes: &[syn::Attribute], header: Range, mut owner: Owner, modules: &[String])
    {
        let kind = if owner.is_trait { Kind::Trait } else { Kind::Impl };
        let mut item = self.item(kind, owner.type_name.clone(), attributes, Span::call_site(), modules, None);
        item.range = header;
        item.code = Range {
            start: self.next_token(after(attributes, header.start)),
            end: header.end,
        };
        owner.header = self.spaced(item.code);
        item.owner = Some(owner);
        self.items.push(item);
    }

    fn add_impl_items(&mut self, block: &syn::ItemImpl, modules: &[String])
    {
        let owner = self.items.last().and_then(|item| item.owner.clone());
        for item in &block.items {
            let owner = owner.clone();
            let new = match item {
                syn::ImplItem::Fn(function) => Item {
                    is_const: function.sig.constness.is_some(),
                    takes_self: function.sig.receiver().is_some(),
                    public: matches!(function.vis, syn::Visibility::Public(_)),
                    ..self.item(
                        Kind::Fn,
                        function.sig.ident.to_string(),
                        &function.attrs,
                        item.span(),
                        modules,
                        owner,
                    )
                },
                syn::ImplItem::Const(constant) => self.item(
                    Kind::Const,
                    constant.ident.to_string(),
                    &constant.attrs,
                    item.span(),
                    modules,
                    owner,
                ),
                syn::ImplItem::Type(alias) => self.item(
                    Kind::Alias,
                    alias.ident.to_string(),
                    &alias.attrs,
                    item.span(),
                    modules,
                    owner,
                ),
                _ => self.item(Kind::MacroCall, String::new(), &[], item.span(), modules, owner),
            };
            self.items.push(new);
        }
    }

    fn add_trait_items(&mut self, block: &syn::ItemTrait, modules: &[String])
    {
        let owner = self.items.last().and_then(|item| item.owner.clone());
        for item in &block.items {
            let owner = owner.clone();
            let new = match item {
                syn::TraitItem::Fn(function) => Item {
                    takes_self: function.sig.receiver().is_some(),
                    public: true,
                    ..self.item(
                        Kind::Fn,
                        function.sig.ident.to_string(),
                        &function.attrs,
                        item.span(),
                        modules,
                        owner,
                    )
                },
                syn::TraitItem::Const(constant) => self.item(
                    Kind::Const,
                    constant.ident.to_string(),
                    &constant.attrs,
                    item.span(),
                    modules,
                    owner,
                ),
                syn::TraitItem::Type(alias) => self.item(
                    Kind::Alias,
                    alias.ident.to_string(),
                    &alias.attrs,
                    item.span(),
                    modules,
                    owner,
                ),
                _ => self.item(Kind::MacroCall, String::new(), &[], item.span(), modules, owner),
            };
            self.items.push(new);
        }
    }

    fn item(
        &self,
        kind: Kind,
        name: String,
        attributes: &[syn::Attribute],
        span: Span,
        modules: &[String],
        owner: Option<Owner>,
    ) -> Item
    {
        let range = Range::of(span);
        Item {
            kind,
            name,
            modules: modules.to_vec(),
            owner,
            range,
            code: Range {
                start: self.next_token(after(attributes, range.start)),
                end: range.end,
            },
            attributes: self.live_attributes(attributes),
            public: false,
            is_const: false,
            takes_self: false,
            shape: None,
        }
    }

    fn fields<'a>(&self, fields: impl Iterator<Item = &'a syn::Field>) -> Vec<(String, String)>
    {
        let name =
            |index: usize, field: &syn::Field| field.ident.as_ref().map_or_else(|| index.to_string(), ToString::to_string);
        fields
            .enumerate()
            .map(|(index, field)| {
                let range = Range::of(field.span());
                let attributes = Range {
                    start: range.start,
                    end: after(&field.attrs, range.start),
                };
                let text = [self.spaced(attributes), self.bare(&field.attrs, field.span())].join(" ");
                (name(index, field), text)
            })
            .collect()
    }

    fn shape(&self, attributes: &[syn::Attribute], generics: &syn::Generics, parts: Vec<(String, String)>) -> Shape
    {
        let mut derives = Vec::new();
        for attribute in attributes.iter().filter(|attribute| attribute.path().is_ident("derive")) {
            // A derive that does not parse derives nothing: rustc rejects it.
            let _ = attribute.parse_nested_meta(|meta| {
                derives.extend(meta.path.segments.last().map(|last| last.ident.to_string()));
                Ok(())
            });
        }
        let mut text = self.spaced(Range::of(generics.span()));
        text.push_str(
            &generics
                .where_clause
                .as_ref()
                .map_or_default(|clause| self.spaced(Range::of(clause.span()))),
        );
        Shape {
            generics: text,
            derives,
            parts,
            is_enum: false,
            is_union: false,
            fieldless: false,
            types: Vec::new(),
            numbers: Vec::new(),
            docs: Vec::new(),
        }
    }

    /// The tokens of something after its attributes and visibility.
    fn bare(&self, attributes: &[syn::Attribute], span: Span) -> String
    {
        let range = Range::of(span);
        self.spaced(self.without_visibility(Range {
            start: after(attributes, range.start),
            end: range.end,
        }))
    }

    /// The doc comments among `attributes`, when the type has a derive that may read them.
    fn docs<'a>(&self, shape: &Shape, attributes: impl Iterator<Item = &'a syn::Attribute>) -> Vec<String>
    {
        if shape.derives.iter().all(|name| BLIND_DERIVES.contains(&name.as_str())) {
            return Vec::new();
        }
        attributes
            .filter(|attribute| attribute.path().is_ident("doc"))
            .map(|attribute| self.text(Range::of(attribute.span())).to_owned())
            .collect()
    }
}

/// Where the code after an item's outer attributes starts.
fn after(attributes: &[syn::Attribute], start: u32) -> u32
{
    let outer = attributes
        .iter()
        .filter(|attribute| matches!(attribute.style, syn::AttrStyle::Outer));
    outer.map(|attribute| Range::of(attribute.span()).end).max().unwrap_or(start)
}

fn last_name(ty: &syn::Type) -> Option<String>
{
    match ty {
        syn::Type::Path(path) => path.path.segments.last().map(|last| last.ident.to_string()),
        syn::Type::Reference(reference) => last_name(&reference.elem),
        syn::Type::Group(group) => last_name(&group.elem),
        syn::Type::Paren(paren) => last_name(&paren.elem),
        syn::Type::TraitObject(object) => object.bounds.iter().find_map(|bound| match bound {
            syn::TypeParamBound::Trait(bound) => bound.path.segments.last().map(|last| last.ident.to_string()),
            _ => None,
        }),
        _ => None,
    }
}

/// The tokens of a stream in order, without inert attributes and without the comma rustfmt
/// adds when it wraps a list. `in_macro`: in a call or definition of a macro, which may read a
/// doc comment, so there it is a token.
pub fn flatten(stream: TokenStream, tokens: &mut Vec<Token>, in_macro: bool)
{
    // After `name!` or `name! other`, the next group is the macro's.
    let mut called = false;
    let mut trees = stream.into_iter().peekable();
    while let Some(tree) = trees.next() {
        match tree {
            TokenTree::Group(group) => {
                let (open, close) = (Range::of(group.span_open()), Range::of(group.span_close()));
                tokens.push(Token {
                    range: open,
                    ident: false,
                });
                let from = tokens.len();
                let commas = group.stream().into_iter().filter(|tree| is_punct(tree, ',')).count();
                let trailing = group.stream().into_iter().last().is_some_and(|tree| is_punct(&tree, ','));
                flatten(group.stream(), tokens, in_macro || called);
                called = false;
                // `(a,)` is a tuple.
                if trailing && tokens.len() > from && (commas > 1 || group.delimiter() != Delimiter::Parenthesis) {
                    tokens.pop();
                }
                tokens.push(Token {
                    range: close,
                    ident: false,
                });
            }
            TokenTree::Punct(punct) if punct.as_char() == '#' => {
                let mut rest = trees.clone();
                let bang = rest.peek().is_some_and(|tree| is_punct(tree, '!'));
                if bang {
                    rest.next();
                }
                let attribute = rest.next();
                if let Some(TokenTree::Group(group)) = attribute.as_ref().filter(|tree| is_inert(tree)) {
                    if in_macro && group.stream().to_string().starts_with("doc") {
                        let end = Range::of(group.span()).end;
                        let start = Range::of(punct.span()).start;
                        tokens.push(Token {
                            range: Range { start, end },
                            ident: false,
                        });
                    }
                    trees.next();
                    if bang {
                        trees.next();
                    }
                } else {
                    tokens.push(Token {
                        range: Range::of(punct.span()),
                        ident: false,
                    });
                }
            }
            // A lifetime: `'a` names no item.
            TokenTree::Punct(punct) if punct.as_char() == '\'' => {
                let mut range = Range::of(punct.span());
                if let Some(TokenTree::Ident(name)) = trees.next_if(|tree| matches!(tree, TokenTree::Ident(_))) {
                    range.end = Range::of(name.span()).end;
                }
                tokens.push(Token { range, ident: false });
            }
            TokenTree::Ident(ident) => tokens.push(Token {
                range: Range::of(ident.span()),
                ident: true,
            }),
            other => {
                called = is_punct(&other, '!') && tokens.last().is_some_and(|last| last.ident);
                tokens.push(Token {
                    range: Range::of(other.span()),
                    ident: false,
                });
            }
        }
    }
}

fn is_punct(tree: &TokenTree, wanted: char) -> bool
{
    matches!(tree, TokenTree::Punct(punct) if punct.as_char() == wanted)
}

fn is_inert(tree: &TokenTree) -> bool
{
    let TokenTree::Group(group) = tree else { return false };
    let first = group.stream().into_iter().next();
    group.delimiter() == Delimiter::Bracket
        && matches!(first, Some(TokenTree::Ident(name)) if INERT_ATTRIBUTES.iter().any(|inert| name == inert))
}
