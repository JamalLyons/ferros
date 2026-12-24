//! The parts of a function's body that run only under a condition, and those that do nothing.

use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::syntax::{Item, Range, Source};

impl Source
{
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

    /// The parts of a function that only give a new field a value that does nothing: such a
    /// field in a struct literal, and `self.field = value;`. `is_new` tells a type's new fields.
    pub fn idle_parts(&self, item: &Item, is_new: &dyn Fn(&str, &str) -> bool) -> Vec<Range>
    {
        let Ok(function) = syn::parse_str::<syn::ItemFn>(self.text(item.code)) else {
            return Vec::new();
        };
        let mut idle = IdleParts {
            owner: item.owner_name().unwrap_or_default(),
            is_new,
            found: Vec::new(),
        };
        idle.visit_item_fn(&function);
        idle.found.into_iter().map(|range| range.shifted(item.code.start)).collect()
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

/// Collects the parts of a function that only give a new field a value that does nothing.
struct IdleParts<'a>
{
    owner: &'a str,
    is_new: &'a dyn Fn(&str, &str) -> bool,
    found: Vec<Range>,
}

impl<'ast> Visit<'ast> for IdleParts<'_>
{
    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct)
    {
        let name = node.path.segments.last().map_or_default(|last| last.ident.to_string());
        let name = if name == "Self" { self.owner } else { &name };
        let mut comma_before: Option<Range> = None;
        for (number, pair) in node.fields.pairs().enumerate() {
            let (field, comma) = pair.into_tuple();
            let comma = comma.map(|comma| Range::of(comma.span()));
            if let syn::Member::Named(member) = &field.member
                && field.colon_token.is_some()
                && (self.is_new)(name, &member.to_string())
                && is_idle(&field.expr)
            {
                let mut range = Range::of(field.span());
                // With the comma that would not be there without it.
                match (comma, comma_before) {
                    (_, Some(before)) if number + 1 == node.fields.len() => range.start = before.start,
                    (Some(after), _) => range.end = after.end,
                    _ => {}
                }
                self.found.push(range);
            }
            comma_before = comma;
        }
        visit::visit_expr_struct(self, node);
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt)
    {
        if let syn::Stmt::Expr(syn::Expr::Assign(assign), Some(_)) = node
            && let syn::Expr::Field(field) = &*assign.left
            && let (syn::Expr::Path(of), syn::Member::Named(member)) = (&*field.base, &field.member)
            && of.path.is_ident("self")
            && (self.is_new)(self.owner, &member.to_string())
            && is_idle(&assign.right)
        {
            self.found.push(Range::of(node.span()));
        }
        visit::visit_stmt(self, node);
    }
}

/// Whether an expression has no effect and makes a value whose drop has none: a literal, a
/// constant or variant, or an empty value of a standard type.
fn is_idle(node: &syn::Expr) -> bool
{
    const EMPTY: &[&str] = &[
        "Vec",
        "VecDeque",
        "String",
        "PathBuf",
        "HashMap",
        "HashSet",
        "BTreeMap",
        "BTreeSet",
        "Cell",
        "RefCell",
        "Mutex",
        "RwLock",
        "Arc",
        "Rc",
        "Box",
        "AtomicBool",
        "AtomicU32",
        "AtomicU64",
        "AtomicUsize",
        "OnceCell",
        "OnceLock",
    ];
    match node {
        syn::Expr::Lit(_) => true,
        // Not a variable: its value could be anything.
        syn::Expr::Path(path) => {
            let last = path.path.segments.last().map_or_default(|last| last.ident.to_string());
            last.starts_with(char::is_uppercase)
        }
        syn::Expr::Tuple(tuple) => tuple.elems.iter().all(is_idle),
        syn::Expr::Array(array) => array.elems.iter().all(is_idle),
        syn::Expr::Macro(call) => call.mac.path.is_ident("vec") && call.mac.tokens.is_empty(),
        syn::Expr::Call(call) => {
            let syn::Expr::Path(function) = &*call.func else {
                return false;
            };
            let mut names = function.path.segments.iter().rev().map(|segment| segment.ident.to_string());
            let (name, of) = (names.next().unwrap_or_default(), names.next().unwrap_or_default());
            let is_empty = matches!(name.as_str(), "new" | "default") && EMPTY.contains(&of.as_str());
            (is_empty || name == "Some") && call.args.iter().all(is_idle)
        }
        _ => false,
    }
}
