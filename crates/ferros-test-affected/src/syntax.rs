//! What a choice needs to know about one Rust source: its tokens, its items, the names it
//! imports, and, for a function body, which parts run only under a condition.
//!
//! Everything is a byte offset into the text, never a line: two versions compare by tokens, so
//! comments, layout and the attributes that change no behavior do not count.

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::Result;

/// Attributes that change neither what an item does nor who can call it.
const INERT_ATTRIBUTES: &[&str] = &[
    "doc", "allow", "expect", "warn", "deny", "forbid", "must_use", "inline", "cold", "rustfmt", "clippy",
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

    fn of(span: Span) -> Self
    {
        let range = span.byte_range();
        Self {
            start: offset(range.start),
            end: offset(range.end),
        }
    }

    const fn shifted(self, by: u32) -> Self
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
}

/// One name a `use` brings in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Binding
{
    /// `*` for a glob.
    pub name: String,
    pub path: String,
    pub public: bool,
    pub modules: Vec<String>,
}

/// A path where an expression may stand, by the ranges of its last two names. In a macro call
/// every name counts.
#[derive(Clone, Copy, Debug)]
pub struct PathUse
{
    pub qualifier: Option<Range>,
    pub name: Range,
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
        flatten(stream.clone(), &mut tokens);
        let file: syn::File = syn::parse2(stream)?;
        let mut source = Self {
            text: text.to_owned(),
            tokens,
            items: Vec::new(),
            bindings: Vec::new(),
            expressions: Vec::new(),
            attributes: Vec::new(),
        };
        source.attributes = source.live_attributes(&file.attrs);
        source.add_items(&file.items, &[]);
        source.items.sort_by_key(|item| item.range.start);
        let mut paths = Paths::default();
        paths.visit_file(&file);
        source.expressions = paths.found;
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

    /// Every place that names `name`: the indexes of its tokens.
    pub fn mentions<'a>(&'a self, name: &'a str) -> impl Iterator<Item = usize> + 'a
    {
        self.tokens
            .iter()
            .enumerate()
            .filter(move |(_, token)| token.ident && self.text(token.range) == name)
            .map(|(index, _)| index)
    }

    /// The text of the token `by` places from `index`.
    pub fn neighbor(&self, index: usize, by: isize) -> &str
    {
        index
            .checked_add_signed(by)
            .and_then(|at| self.tokens.get(at))
            .map_or("", |token| self.text(token.range))
    }

    /// The parts of a function's body, or `None` when it has none.
    pub fn body(&self, item: &Item) -> Option<Scope>
    {
        let text = self.text(item.code);
        let function: syn::ItemFn = syn::parse_str(text.strip_prefix("default ").unwrap_or(text)).ok()?;
        let mut scope = block(&function.block);
        let skipped = if text.starts_with("default ") { 8 } else { 0 };
        scope.shift(item.code.start + skipped);
        Some(scope)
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
                new.shape = Some(self.shape(&item.attrs, &item.generics, parts));
                new.public = public(&item.vis);
                self.items.push(new);
            }
            syn::Item::Union(item) => {
                let mut new = new(self, Kind::Type, item.ident.to_string(), &item.attrs, item.span());
                let parts = self.fields(item.fields.named.iter());
                new.shape = Some(Shape {
                    is_union: true,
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
                new.shape = Some(Shape {
                    is_enum: true,
                    fieldless: item.variants.iter().all(|variant| variant.fields.is_empty()),
                    ..self.shape(&item.attrs, &item.generics, parts)
                });
                new.public = public(&item.vis);
                self.items.push(new);
            }
            syn::Item::Type(item) => {
                self.items
                    .push(new(self, Kind::Alias, item.ident.to_string(), &item.attrs, item.span()))
            }
            syn::Item::Const(item) => {
                self.items
                    .push(new(self, Kind::Const, item.ident.to_string(), &item.attrs, item.span()))
            }
            syn::Item::Static(item) => {
                self.items
                    .push(new(self, Kind::Const, item.ident.to_string(), &item.attrs, item.span()))
            }
            syn::Item::Macro(item) => {
                let (kind, name) = item.ident.as_ref().map_or_else(
                    || {
                        (
                            Kind::MacroCall,
                            item.mac
                                .path
                                .segments
                                .last()
                                .map(|last| last.ident.to_string())
                                .unwrap_or_default(),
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
            start: after(attributes, header.start),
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
                start: after(attributes, range.start),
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
            .map(|(index, field)| (name(index, field), self.spaced(Range::of(field.span()))))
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
                .map(|clause| self.spaced(Range::of(clause.span())))
                .unwrap_or_default(),
        );
        Shape {
            generics: text,
            derives,
            parts,
            is_enum: false,
            is_union: false,
            fieldless: false,
        }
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

/// `<name it binds>` and `<full path>` of every leaf of a `use` tree.
fn expand(tree: &syn::UseTree, prefix: &str, leaves: &mut Vec<(String, String)>)
{
    match tree {
        syn::UseTree::Path(path) => expand(&path.tree, &format!("{prefix}{}::", path.ident), leaves),
        syn::UseTree::Name(name) if name.ident == "self" => {
            let path = prefix.trim_end_matches("::");
            leaves.push((path.rsplit("::").next().unwrap_or(path).to_owned(), path.to_owned()));
        }
        syn::UseTree::Name(name) => leaves.push((name.ident.to_string(), format!("{prefix}{}", name.ident))),
        syn::UseTree::Rename(rename) => {
            let path = format!("{prefix}{}", rename.ident);
            leaves.push((rename.rename.to_string(), path.trim_end_matches("::self").to_owned()));
        }
        syn::UseTree::Glob(_) => leaves.push(("*".to_owned(), format!("{prefix}*"))),
        syn::UseTree::Group(group) => group.items.iter().for_each(|tree| expand(tree, prefix, leaves)),
    }
}

/// The tokens of a stream in order, without inert attributes and without the comma rustfmt
/// adds when it wraps a list.
fn flatten(stream: TokenStream, tokens: &mut Vec<Token>)
{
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
                flatten(group.stream(), tokens);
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
                if rest.next().is_some_and(|tree| is_inert(&tree)) {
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
            other => tokens.push(Token {
                range: Range::of(other.span()),
                ident: false,
            }),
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

/// Collects the paths where an expression may stand.
#[derive(Default)]
struct Paths
{
    found: Vec<PathUse>,
}

impl Paths
{
    fn add(&mut self, path: &syn::Path)
    {
        let mut names = path.segments.iter().rev().map(|segment| Range::of(segment.ident.span()));
        if let Some(name) = names.next() {
            self.found.push(PathUse {
                qualifier: names.next(),
                name,
            });
        }
    }
}

impl<'ast> Visit<'ast> for Paths
{
    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct)
    {
        self.add(&node.path);
        visit::visit_expr_struct(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath)
    {
        self.add(&node.path);
        visit::visit_expr_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro)
    {
        let mut tokens = Vec::new();
        flatten(node.tokens.clone(), &mut tokens);
        let mut previous: Option<Token> = None;
        for token in tokens {
            if token.ident {
                // `a::b`: two colons, so two bytes, between the names when nothing is spaced.
                let qualifier = previous
                    .filter(|before| before.range.end + 2 == token.range.start)
                    .map(|before| before.range);
                self.found.push(PathUse {
                    qualifier,
                    name: token.range,
                });
                previous = Some(token);
            }
        }
    }
}

/// Code that runs from its first step to its last unless it leaves early.
#[derive(Clone, Debug)]
pub struct Scope
{
    pub range: Range,
    pub steps: Vec<Step>,
}

/// A statement, or the expression that is a whole scope.
#[derive(Clone, Debug)]
pub struct Step
{
    pub range: Range,
    /// The parts that run only under a condition, or later: branches, loop bodies, closures.
    pub nested: Vec<Nested>,
    /// An item, whose scope is the block around it.
    pub is_item: bool,
}

#[derive(Clone, Debug)]
pub enum Nested
{
    Scope(Scope),
    Arms(Range, Vec<Arm>),
}

#[derive(Clone, Debug)]
pub struct Arm
{
    /// The pattern and its guard.
    pub pattern: Range,
    pub body: Scope,
}

impl Nested
{
    pub const fn range(&self) -> Range
    {
        match self {
            Self::Scope(scope) => scope.range,
            Self::Arms(range, _) => *range,
        }
    }

    pub fn scopes(&self) -> Vec<&Scope>
    {
        match self {
            Self::Scope(scope) => vec![scope],
            Self::Arms(_, arms) => arms.iter().map(|arm| &arm.body).collect(),
        }
    }
}

impl Scope
{
    fn shift(&mut self, by: u32)
    {
        self.range = self.range.shifted(by);
        for step in &mut self.steps {
            step.range = step.range.shifted(by);
            for nested in &mut step.nested {
                match nested {
                    Nested::Scope(scope) => scope.shift(by),
                    Nested::Arms(range, arms) => {
                        *range = range.shifted(by);
                        for arm in arms {
                            arm.pattern = arm.pattern.shifted(by);
                            arm.body.shift(by);
                        }
                    }
                }
            }
        }
    }
}

fn block(node: &syn::Block) -> Scope
{
    let steps = node.stmts.iter().map(|statement| {
        let mut parts = Parts::default();
        parts.visit_stmt(statement);
        Step {
            range: Range::of(statement.span()),
            nested: parts.found,
            is_item: matches!(statement, syn::Stmt::Item(_)),
        }
    });
    Scope {
        range: Range::of(node.brace_token.span.join()),
        steps: steps.collect(),
    }
}

fn expression(node: &syn::Expr) -> Scope
{
    if let syn::Expr::Block(inner) = node
        && inner.label.is_none()
        && inner.attrs.is_empty()
    {
        return block(&inner.block);
    }
    let mut parts = Parts::default();
    parts.visit_expr(node);
    let range = Range::of(node.span());
    Scope {
        range,
        steps: vec![Step {
            range,
            nested: parts.found,
            is_item: false,
        }],
    }
}

/// Collects the outermost conditional parts of a statement. A macro call is opaque.
#[derive(Default)]
struct Parts
{
    found: Vec<Nested>,
}

impl<'ast> Visit<'ast> for Parts
{
    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf)
    {
        self.visit_expr(&node.cond);
        self.found.push(Nested::Scope(block(&node.then_branch)));
        if let Some((_, branch)) = &node.else_branch {
            self.found.push(Nested::Scope(expression(branch)));
        }
    }

    fn visit_expr_match(&mut self, node: &'ast syn::ExprMatch)
    {
        self.visit_expr(&node.expr);
        let arms = node.arms.iter().map(|arm| {
            let end = arm
                .guard
                .as_ref()
                .map_or_else(|| Range::of(arm.pat.span()).end, |(_, guard)| Range::of(guard.span()).end);
            Arm {
                pattern: Range {
                    start: Range::of(arm.span()).start,
                    end,
                },
                body: expression(&arm.body),
            }
        });
        self.found
            .push(Nested::Arms(Range::of(node.brace_token.span.join()), arms.collect()));
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile)
    {
        self.visit_expr(&node.cond);
        self.found.push(Nested::Scope(block(&node.body)));
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop)
    {
        self.visit_expr(&node.expr);
        self.found.push(Nested::Scope(block(&node.body)));
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop)
    {
        self.found.push(Nested::Scope(block(&node.body)));
    }

    fn visit_expr_block(&mut self, node: &'ast syn::ExprBlock)
    {
        self.found.push(Nested::Scope(block(&node.block)));
    }

    fn visit_expr_unsafe(&mut self, node: &'ast syn::ExprUnsafe)
    {
        self.found.push(Nested::Scope(block(&node.block)));
    }

    fn visit_expr_async(&mut self, node: &'ast syn::ExprAsync)
    {
        self.found.push(Nested::Scope(block(&node.block)));
    }

    fn visit_expr_closure(&mut self, node: &'ast syn::ExprClosure)
    {
        self.found.push(Nested::Scope(expression(&node.body)));
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary)
    {
        self.visit_expr(&node.left);
        if matches!(node.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
            self.found.push(Nested::Scope(expression(&node.right)));
        } else {
            self.visit_expr(&node.right);
        }
    }

    fn visit_local(&mut self, node: &'ast syn::Local)
    {
        let Some(init) = &node.init else { return };
        self.visit_expr(&init.expr);
        if let Some((_, diverge)) = &init.diverge {
            self.found.push(Nested::Scope(expression(diverge)));
        }
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {}
}
