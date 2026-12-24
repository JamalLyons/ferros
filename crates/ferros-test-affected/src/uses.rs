//! The names a source says in expressions and in its `use` declarations.

use syn::visit::{self, Visit};

use crate::syntax::{Range, Token, flatten};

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

/// `<name it binds>` and `<full path>` of every leaf of a `use` tree.
pub fn expand(tree: &syn::UseTree, prefix: &str, leaves: &mut Vec<(String, String)>)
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

/// Collects the paths where an expression may stand.
#[derive(Default)]
pub struct Paths
{
    pub found: Vec<PathUse>,
    pub uses: Vec<Binding>,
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
    fn visit_item_use(&mut self, node: &'ast syn::ItemUse)
    {
        let mut leaves = Vec::new();
        expand(&node.tree, "", &mut leaves);
        self.uses.extend(leaves.into_iter().map(|(name, path)| Binding {
            name,
            path,
            public: false,
            modules: Vec::new(),
        }));
    }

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
        flatten(node.tokens.clone(), &mut tokens, true);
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
