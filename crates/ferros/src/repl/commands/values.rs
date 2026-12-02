//! Inspect the values visible in the selected frame.

use ferros_core::controller::{Evaluation, ValueOrigin};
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
        let variables = ctx.controller().locals()?;
        if variables.is_empty() {
            writeln!(ctx.out, "No variables in scope.")?;
        }
        for variable in &variables {
            let ty = variable.type_name.as_deref().unwrap_or("?");
            writeln!(ctx.out, "{}: {ty} = {}", variable.name, variable.text)?;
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
        let value = match ctx.controller().evaluate(path.clone())? {
            Evaluation::Value(value) => value,
            Evaluation::NotFound => {
                return Err(CommandError::new(format!(
                    "no variable or static named '{}' in the selected frame",
                    path.root()
                )));
            }
            Evaluation::Invalid(error) => return Err(CommandError::new(format!("cannot evaluate '{path}': {error}"))),
        };
        let (ty, text) = (value.type_name.as_deref().unwrap_or("?"), &value.text);
        // Name the static the root resolved to, so a short name that matched a static of
        // another module or crate shows which one.
        if matches!(value.origin, ValueOrigin::Static { .. }) {
            write!(ctx.out, "{path} (static {}): ", value.name)?;
        } else {
            write!(ctx.out, "{path}: ")?;
        }
        writeln!(ctx.out, "{ty} = {text}")?;
        Ok(Flow::Continue)
    }
}
