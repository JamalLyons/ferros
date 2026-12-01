//! Inspect the values visible in the selected frame.

use ferros_core::values::format::FormatOptions;
use ferros_core::values::path::Path;

use super::{CommandError, CommandResult, Flow, ReplCommand, no_args};
use crate::repl::Ctx;

/// `locals`: show the selected frame's variables.
pub struct Locals;

impl ReplCommand for Locals
{
    fn names(&self) -> &'static [&'static str]
    {
        &["locals"]
    }

    fn summary(&self) -> &'static str
    {
        "show the selected frame's arguments and locals"
    }

    fn help(&self) -> &'static str
    {
        "locals\n\nList the arguments and local variables visible in the selected frame with their types and values."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("locals", args)?;
        let (variables, rendered) = ctx.session(|session| {
            let variables = session.selected_frame_variables()?;
            let rendered = session.format_variables(&variables, FormatOptions::default());
            Ok((variables, rendered))
        })?;
        if variables.is_empty() {
            writeln!(ctx.out, "No variables in scope.")?;
        }
        for (variable, (ty, text)) in variables.iter().zip(rendered) {
            let ty = ty.as_deref().unwrap_or("?");
            writeln!(ctx.out, "{}: {ty} = {text}", variable.name)?;
        }
        Ok(Flow::Continue)
    }
}

/// `print <path>`: show one of the selected frame's variables or a static, or a value inside it.
pub struct Print;

impl ReplCommand for Print
{
    fn names(&self) -> &'static [&'static str]
    {
        &["print"]
    }

    fn summary(&self) -> &'static str
    {
        "show a local or static, or a field, element or pointee inside one"
    }

    fn help(&self) -> &'static str
    {
        "print <path>\n\nShow the type and value of an argument or local variable in the selected frame, or of a \
         value reached from it:\n  name        the variable\n  name.field  a field of a struct or of an enum's \
         active variant (name.0 for a tuple field)\n  name[n]     an element of an array, slice, Vec, VecDeque, \
         LinkedList (link order), BinaryHeap (storage order), or a byte of a String or str; \
         n may be written 1_000, 0x10, 0o7 or 0b1\n  name[key]   a HashMap or BTreeMap value; \
         use integers (including negative signed keys), true, false, 'c', or \"text\" for &str and String keys\n  *name       the value a \
         reference, Box, raw pointer, Rc, Arc, live Weak, Pin, Cell, RefCell or Cow points to or holds\n  \
         (path)      grouping, as in (*name).field\n\nQuoted keys accept \\n, \\r, \\t, \\0, \\\\, \\' and \\\". \
         Map lookup reads target memory and limits the number of entries scanned.\n\nname may also be a static of the main executable, by its \
         qualified name (crate::module::NAME) or a trailing part of it (module::NAME, NAME); a static in an impl \
         method is named after its impl, as globals lists it (<crate::Type>::f::NAME, \
         <crate::Type as crate::Trait>::f::NAME, or crate::{impl#N}::f::NAME for older compilers). A local of the same name comes first. The output names the \
         static, as in 'LIMIT (static my_crate::config::LIMIT): u16 = 512', and a name several statics share is \
         an error listing each with its address. Field access and indexing look through references, boxes, Rc, \
         Arc, Pin, cells and Cow; raw pointers and Weak need an explicit *. Function calls and operators are not \
         supported."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        if args.is_empty() {
            return Err(CommandError::new("usage: print <path>"));
        }
        let path = Path::parse(args).map_err(|error| CommandError::new(format!("invalid path '{args}': {error}")))?;
        let evaluated = path.clone();
        let (variable, is_static, (ty, text)) = ctx.with_session(move |session| {
            let path = evaluated;
            let root = path.root();
            let variables = session.selected_frame_variables()?;
            // Outer scopes precede inner scopes, so the last declaration wins when shadowed.
            // A local shadows a static of the same name, as in Rust.
            let (variable, is_static) =
                if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
                    (variable, false)
                } else {
                    let found = session.static_variable(root)?.ok_or_else(|| {
                        CommandError::new(format!("no variable or static named '{root}' in the selected frame"))
                    })?;
                    (found.variable, true)
                };
            let formatted = session
                .format_path(&variable, &path, FormatOptions::default())
                .map_err(|error| CommandError::new(format!("cannot evaluate '{path}': {error}")))?;
            Ok::<_, CommandError>((variable, is_static, formatted))
        })??;
        let ty = ty.as_deref().unwrap_or("?");
        // Name the static the root resolved to, so a short name that matched a static of
        // another module or crate shows which one.
        if is_static {
            write!(ctx.out, "{path} (static {}): ", variable.name)?;
        } else {
            write!(ctx.out, "{path}: ")?;
        }
        writeln!(ctx.out, "{ty} = {text}")?;
        Ok(Flow::Continue)
    }
}
