//! Variable inspection through a stopped session.

use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use super::Session;
use crate::error::{DebuggerError, Result};
use crate::symbols::frames::UnitLabel;
use crate::symbols::{BinaryImage, ImageId};
use crate::types::{Address, FrameKind, FrameRegisters, ThreadId};
use crate::values::format::{FormatOptions, FormattedValue, ValueFormatter, format_raw};
use crate::values::location::{Unavailable, ValueLocation};
use crate::values::operands::{self, MAX_OPERANDS, SourceOperand};
use crate::values::path::{Path, PathError, Place, Storage};
use crate::values::pretty::{LockPrinter, PRINTERS, PrettyPrinter};
use crate::values::scope::{Variable, frame_variables};
use crate::values::tree;
use crate::values::types::{DieOffset, TypeId};

/// Format-neutral scope identity of one logical stack frame, for cross-stop frame
/// matching (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameScopeId
{
    /// Frame backed by DWARF debug information: its image, scope DIE offset
    /// (`DW_TAG_subprogram` for physical frames, `DW_TAG_inlined_subroutine` for inlined
    /// frames), and inline depth (`0` for physical, `depth + 1` for inlined).
    Dwarf
    {
        /// The image whose debug information contains the scope DIE.
        image_id: ImageId,
        /// Section-relative `.debug_info` offset of the scope DIE.
        scope_die_offset: u64,
        /// `0` for physical frames, `depth + 1` for inlined frames.
        inline_depth: u8,
    },
    /// Frame without DWARF debug information, identified by its symbol name and loaded
    /// image (when known).
    Symbol
    {
        /// The loaded image containing the frame's code, when known.
        image_id: Option<ImageId>,
        /// Raw symbol name when non-empty, else display name.
        symbol: String,
    },
}

/// Stable cross-stop identity of one logical stack frame: thread, Canonical Frame Address,
/// and scope (ADR 0004). Separate from [`FrameId`](crate::types::FrameId), which hashes
/// `pc` and `sp` and changes on every step.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FrameKey
{
    /// Owning thread.
    pub thread: ThreadId,
    /// Physical frame's Canonical Frame Address (`FrameRegisters::cfa()`).
    pub cfa: Address,
    /// Logical frame's scope (DWARF subprogram/inlined DIE or symbol name).
    pub scope: FrameScopeId,
}

/// Why a stopped frame has no variables to list although its function may have some
/// ([`Session::no_variable_info`]). [`Display`](fmt::Display) is one line that says so and
/// how to build with them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NoVariableInfo
{
    /// The function's crate has no variable information, as when it was built with
    /// `debug = 1`, `"limited"` or `"line-tables-only"`.
    Crate
    {
        /// The crate's name. Unknown for an incremental build, Cargo's default for the
        /// crates of a workspace.
        name: Option<String>,
        /// The crate's root source file, such as `<package>/src/lib.rs`, which tells it from
        /// every other crate.
        root: PathBuf,
    },
    /// The function is from a crate that came compiled with the Rust toolchain, which has
    /// no variable information whatever the program's build asks for.
    ToolchainCrate
    {
        /// The crate's name (`std`, `core`).
        name: String,
    },
    /// The function is from a file in another language, compiled without variable
    /// information.
    File
    {
        /// The file, as the compiler recorded it.
        path: String,
    },
    /// The image has no debug information for the code.
    Image
    {
        /// The file of the image.
        path: PathBuf,
        /// For a program that has none at all, why not and what to do about it. `None` when
        /// it has some for other code, and for a library: the build setting of the program
        /// does not decide what those have.
        reason: Option<String>,
    },
}

impl fmt::Display for NoVariableInfo
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Crate { name, root } => {
                match name {
                    Some(name) => write!(f, "crate {name} ({})", root.display())?,
                    None => write!(f, "the crate at {}", root.display())?,
                }
                f.write_str(
                    " has no variable information: if its Cargo profile (such as [profile.dev]) sets less than `debug = \
                     2`, set that and rebuild to see its variables",
                )
            }
            Self::ToolchainCrate { name } => write!(
                f,
                "crate {name} has no variable information: it came compiled with the Rust toolchain"
            ),
            Self::File { path } => write!(
                f,
                "{path} has no variable information: compile it with full debug information to see its variables"
            ),
            Self::Image {
                path,
                reason: Some(reason),
            } => write!(
                f,
                "{} has no debug information, so the variables of this code are unknown: {reason}",
                path.display()
            ),
            Self::Image { path, reason: None } => write!(
                f,
                "{} has no debug information for this code, so its variables are unknown",
                path.display()
            ),
        }
    }
}

/// `no variable or static named <root>`, and why there can be none when the frame's build
/// has no variable information.
pub(super) fn not_found(root: &str, missing: Option<&NoVariableInfo>) -> String
{
    match missing {
        Some(missing) => format!("no variable or static named `{root}` ({missing})"),
        None => format!("no variable or static named `{root}`"),
    }
}

impl Session
{
    /// Stable cross-stop identity of the selected logical frame, or `None` when the frame
    /// has no Canonical Frame Address (`FrameRegisters::cfa()`) or has neither DWARF debug
    /// information nor a symbol name (ADR 0004).
    ///
    /// # Errors
    ///
    /// As for [`Self::selected_stack_frame`].
    pub fn selected_frame_key(&mut self) -> Result<Option<FrameKey>>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.frame_key_for(thread, self.selected_frame())
    }

    /// Stable cross-stop identity of logical frame `index` of `thread`, or `None` when the
    /// frame has no Canonical Frame Address (`FrameRegisters::cfa()`) or has neither DWARF
    /// debug information nor a symbol name (ADR 0004).
    ///
    /// # Errors
    ///
    /// As for [`Self::stack_trace_for`], or [`DebuggerError::FrameNotFound`] when `index`
    /// is past the end of the stack.
    pub fn frame_key_for(&mut self, thread: ThreadId, index: usize) -> Result<Option<FrameKey>>
    {
        let trace = self.stack_trace_with_registers_for(thread, index.saturating_add(1))?;
        let frame = trace.frames().get(index).ok_or_else(|| DebuggerError::FrameNotFound {
            index,
            count: trace.frames().len(),
        })?;
        let Some(cfa) = trace.frame_registers(index).and_then(FrameRegisters::cfa) else {
            return Ok(None);
        };
        let pc = trace.lookup_address(index).expect("a stack frame has a lookup address");
        let image = self.symbols.image_for_address(pc);
        if let Some(image) = &image
            && image.has_debug_info()
            && let Some(file_pc) = image.file_address(pc)
            && let Ok(Some(frames)) = image.dwarf_frames(file_pc)
            && let Some(scope_die_offset) = frames.scope_debug_info_offset(frame.kind)
        {
            let inline_depth = match frame.kind {
                FrameKind::Physical => 0,
                FrameKind::Inlined { depth, .. } => depth.saturating_add(1),
            };
            return Ok(Some(FrameKey {
                thread: frame.thread,
                cfa,
                scope: FrameScopeId::Dwarf {
                    image_id: image.id(),
                    scope_die_offset,
                    inline_depth,
                },
            }));
        }
        let Some(symbol) = &frame.symbol else {
            return Ok(None);
        };
        let name = if !symbol.raw().is_empty() {
            symbol.raw().to_owned()
        } else {
            symbol.display_name().to_owned()
        };
        if name.is_empty() {
            return Ok(None);
        }
        Ok(Some(FrameKey {
            thread: frame.thread,
            cfa,
            scope: FrameScopeId::Symbol {
                image_id: image.as_ref().map(|image| image.id()),
                symbol: name,
            },
        }))
    }
    /// Read the parameters and locals in scope for the selected logical frame.
    ///
    /// Frame selection includes inline frames. A caller's scopes and location lists
    /// are evaluated at the call instruction. A frame without source debug information
    /// returns an empty list. Unavailable values have a reason on their own entry.
    /// Arguments precede locals, and outer lexical scopes precede nested scopes. The
    /// compiler's own resume argument of an `async fn` or `async` block body
    /// (`_task_context`) is not a source variable and is not listed. Such a body lists each
    /// captured argument once: the local it was moved into when that holds the live value,
    /// else the capture when its bytes still read as the value moved out (no pointer inside),
    /// else neither.
    ///
    /// # Errors
    ///
    /// As for [`Self::selected_stack_frame`], or when frame scopes cannot be read from
    /// the image's debug information.
    pub fn selected_frame_variables(&mut self) -> Result<Vec<Variable>>
    {
        self.frame_variables(self.selected_frame())
    }

    /// Read the parameters and locals in scope for `index` of the selected thread.
    ///
    /// `index` uses [`Self::stack_trace`] ordering. The selected frame is unchanged.
    ///
    /// # Errors
    ///
    /// As for [`Self::selected_frame_variables`].
    pub fn frame_variables(&mut self, index: usize) -> Result<Vec<Variable>>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.frame_variables_for(thread, index)
    }

    /// Read the parameters and locals in scope for `index` of `thread`.
    ///
    /// `index` uses [`Self::stack_trace_for`] ordering. The selected thread and frame are
    /// unchanged.
    ///
    /// # Errors
    ///
    /// As for [`Self::stack_trace_for`], or when frame scopes cannot be read from the
    /// image's debug information.
    pub fn frame_variables_for(&mut self, thread: ThreadId, index: usize) -> Result<Vec<Variable>>
    {
        let trace = self.stack_trace_with_registers_for(thread, index.saturating_add(1))?;
        let frame = trace.frames().get(index).ok_or_else(|| DebuggerError::FrameNotFound {
            index,
            count: trace.frames().len(),
        })?;
        let pc = trace.lookup_address(index).expect("a stack frame has a lookup address");
        let regs = trace.frame_registers(index).expect("a stack frame has register state");
        let Some(image) = self.symbols.image_for_address(pc) else {
            return Ok(Vec::new());
        };
        if !image.has_debug_info() {
            return Ok(Vec::new());
        }
        let Some(file_pc) = image.file_address(pc) else {
            return Ok(Vec::new());
        };
        let debug_info_error = |detail| DebuggerError::NoDebugInfo {
            path: image.path().to_path_buf(),
            detail: format!("failed to walk variable DWARF at PC {file_pc:#x}: {detail}"),
        };
        let Some(frames) = image.dwarf_frames(file_pc).map_err(debug_info_error)? else {
            return Ok(Vec::new());
        };
        let mut variables = frame_variables(
            frames,
            file_pc,
            frame.kind,
            image.id(),
            regs,
            |address, len| self.read_memory(address, len),
            |address| image.runtime_address(address),
        )
        .map_err(debug_info_error)?;
        variables.retain(|variable| !is_coroutine_resume_argument(&image, variable));
        if let Some(function) = frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()) {
            variables = self.live_resume_variables(&image, &function, variables);
        }
        Ok(variables)
    }

    /// Why frame `index` of `thread` has no variables to list although its function may have
    /// some: its build has no variable information. `None` when it has, so an empty
    /// [`frame_variables_for`](Self::frame_variables_for) means that nothing is in scope,
    /// for the dynamic loader's code, where a launched program stops before any of its own
    /// has run, and for code in no listed image. A
    /// variable the compiler optimized out is still listed, with the reason.
    ///
    /// The answer is about the frame's function: one program can have a crate with variable
    /// information and one without, and an inlined function is judged by its own crate.
    ///
    /// # Errors
    ///
    /// As for [`Self::frame_variables_for`].
    pub fn no_variable_info(&mut self, thread: ThreadId, index: usize) -> Result<Option<NoVariableInfo>>
    {
        let trace = self.stack_trace_with_registers_for(thread, index.saturating_add(1))?;
        let frame = trace.frames().get(index).ok_or_else(|| DebuggerError::FrameNotFound {
            index,
            count: trace.frames().len(),
        })?;
        let pc = trace.lookup_address(index).expect("a stack frame has a lookup address");
        let Some((listed, is_program)) = self.listed_image(pc) else {
            return Ok(None);
        };
        if self.runtime.is_dynamic_loader(&listed) {
            return Ok(None);
        }
        let Some(image) = self.symbols.image_for_address(pc) else {
            // Listed, but nothing could be read of it.
            return Ok(Some(NoVariableInfo::Image {
                path: listed,
                reason: None,
            }));
        };
        let no_debug_info = |reason| {
            Some(NoVariableInfo::Image {
                path: image.path().to_path_buf(),
                reason,
            })
        };
        if let Some(error) = image.debug_error() {
            let reason = match error {
                DebuggerError::NoDebugInfo { detail, .. } => detail.clone(),
                error => error.to_string(),
            };
            return Ok(no_debug_info(is_program.then_some(reason)));
        }
        let Some(file_pc) = image.file_address(pc) else {
            return Ok(no_debug_info(None));
        };
        let frames = image.dwarf_frames(file_pc).map_err(|detail| DebuggerError::NoDebugInfo {
            path: image.path().to_path_buf(),
            detail: format!("failed to read the frame at PC {file_pc:#x}: {detail}"),
        })?;
        let Some(frames) = frames else {
            return Ok(no_debug_info(None));
        };
        Ok(frames.without_variables(frame.kind).map(|unit| match unit {
            UnitLabel::Crate { name, root } => NoVariableInfo::Crate { name, root },
            UnitLabel::ToolchainCrate(name) => NoVariableInfo::ToolchainCrate { name },
            UnitLabel::File(path) => NoVariableInfo::File { path },
        }))
    }

    /// The operands on `source_line`, the text of the line frame `index` of `thread` is
    /// stopped on, each evaluated in that frame's scope as `print` would: `c.limits.max`
    /// and `c.limits.min` for a subtraction that overflowed. An inline frame uses the
    /// inlined function's scope.
    ///
    /// An operand is a run of the line matching a [`Path`]: a name, then `.field`, `.0` or
    /// `[literal]`, after any prefix `*`. A call keeps its receiver (`v` for `v.len()`) and a
    /// function or macro name is no operand, so a line of only a macro and literals has
    /// none. Runs whose root is neither a variable in scope (the innermost when shadowed)
    /// nor a static are skipped; the rest are returned in source order, without repeats,
    /// at most [`MAX_OPERANDS`]. Evaluation reads target memory only and never runs
    /// target code; an operand that cannot be evaluated carries its [`PathError`].
    ///
    /// # Errors
    ///
    /// As for [`Self::frame_variables_for`].
    pub fn source_line_operands(
        &mut self,
        thread: ThreadId,
        index: usize,
        source_line: &str,
        options: FormatOptions,
    ) -> Result<Vec<SourceOperand>>
    {
        let paths = operands::candidates(source_line);
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let variables = self.frame_variables_for(thread, index)?;
        let mut found = Vec::new();
        for path in paths {
            if found.len() == MAX_OPERANDS {
                break;
            }
            let root = match variables.iter().rfind(|variable| variable.name == path.root()) {
                Some(variable) => variable.clone(),
                None => match self.static_variable(path.root()) {
                    Ok(Some(found)) => found.variable,
                    Ok(None) | Err(_) => continue,
                },
            };
            let value = self.format_path(&root, &path, options);
            found.push(SourceOperand { path, value });
        }
        Ok(found)
    }

    /// Render a variable from the current stop: its type name, if known, its text and,
    /// when it could not be read, why. Readable bytes fall back to hex when the type is
    /// missing. A memory-backed variable over the read limit still renders from its
    /// address when its type can be formatted from a prefix (such as an array), matching
    /// [`Self::variable_node`].
    pub fn format_variable(&mut self, variable: &Variable, options: FormatOptions) -> FormattedValue
    {
        self.format_variable_with_images(variable, options, &OnceCell::new())
    }

    /// Render variables in input order, sharing one image refresh if a symbol lookup is needed.
    pub fn format_variables(&mut self, variables: &[Variable], options: FormatOptions) -> Vec<FormattedValue>
    {
        let images_current = OnceCell::new();
        variables
            .iter()
            .map(|variable| self.format_variable_with_images(variable, options, &images_current))
            .collect()
    }

    #[tracing::instrument(level = "trace", name = "format_variable", skip_all, fields(name = %variable.name))]
    pub(super) fn format_variable_with_images(
        &mut self,
        variable: &Variable,
        options: FormatOptions,
        images_current: &OnceCell<bool>,
    ) -> FormattedValue
    {
        let raw = |type_name: Option<String>| match variable.value.bytes.as_deref() {
            Ok(bytes) => FormattedValue::new(type_name, format_raw(Ok(bytes))),
            Err(reason) => FormattedValue::unavailable(type_name, reason),
        };
        let Some(image) = self.symbols.image_by_id(variable.image_id) else {
            return raw(variable.type_name.clone());
        };
        let Ok(types) = image.types() else {
            return raw(variable.type_name.clone());
        };
        let Some(ty) = variable
            .type_offset
            .and_then(|offset| types.type_at(DieOffset(offset.0 as u64)))
        else {
            return raw(variable.type_name.clone());
        };
        let name = types
            .get(ty)
            .and_then(|ty| ty.name.clone())
            .or_else(|| variable.type_name.clone());
        let Ok(storage) = variable_storage(variable) else {
            return raw(name);
        };
        self.format_storage(&image, ty, name, &storage, options, images_current)
    }

    /// Evaluate `path` from `root`, the variable named by [`Path::root`], and render the
    /// value it selects: its type name, if known, its text and, when it could not be read,
    /// why. A path that is only the variable's name renders as [`Self::format_variable`].
    /// A path into a memory-backed variable can use its address when the complete value
    /// is unavailable.
    ///
    /// # Errors
    ///
    /// A [`PathError`] naming the segment that cannot be evaluated: an unknown field, an
    /// index out of bounds, a null dereference, an unreadable pointer or a value of the
    /// wrong kind.
    pub fn format_path(
        &mut self,
        root: &Variable,
        path: &Path,
        options: FormatOptions,
    ) -> std::result::Result<FormattedValue, PathError>
    {
        if path.is_variable() {
            return Ok(self.format_variable(root, options));
        }
        let (image, place) = self.evaluate_path(root, path)?;
        let types = image.types().map_err(|_| PathError::root(path, "type unknown"))?;
        let name = types.get(place.ty).and_then(|ty| ty.name.clone());
        Ok(self.format_storage(&image, place.ty, name, &place.storage, options, &OnceCell::new()))
    }

    pub(super) fn format_storage(
        &mut self,
        image: &Arc<BinaryImage>,
        ty: TypeId,
        type_name: Option<String>,
        storage: &Storage,
        options: FormatOptions,
        images_current: &OnceCell<bool>,
    ) -> FormattedValue
    {
        let place = Place {
            ty,
            storage: storage.clone(),
        };
        let rendered = self.with_formatter(image, options, images_current, |formatter| {
            let text = tree::summary(&place, formatter);
            (text, formatter.whole_unavailable())
        });
        match rendered {
            Some((text, None)) => FormattedValue::new(type_name, text),
            Some((_, Some(reason))) => FormattedValue::unavailable(type_name, reason),
            None => FormattedValue::unavailable(type_name, Unavailable::SizeUnknown),
        }
    }

    /// Run `f` with a formatter for `image`'s types that reads the stopped target, names
    /// function pointers and asks the platform runtime about locks. `None` when the
    /// image's types cannot be read.
    pub(super) fn with_formatter<R>(
        &mut self,
        image: &Arc<BinaryImage>,
        options: FormatOptions,
        images_current: &OnceCell<bool>,
        f: impl FnOnce(&mut ValueFormatter<'_>) -> R,
    ) -> Option<R>
    {
        let types = image.types().ok()?;
        // Lock printers ask the platform runtime about system mutexes.
        let runtime = Arc::clone(&self.runtime);
        let locks = LockPrinter::with_runtime(runtime.as_ref());
        let printers: Vec<&dyn PrettyPrinter> = std::iter::once(&locks as &dyn PrettyPrinter)
            .chain(PRINTERS.iter().copied())
            .collect();
        let session = RefCell::new(self);
        let refresh_images = |session: &mut Self| {
            images_current
                .get_or_init(|| {
                    session.begin_symbol_request();
                    session.require_stopped().and_then(|()| session.load_images()).is_ok()
                })
                .then_some(())
        };
        let mut read = |address, len| session.borrow_mut().read_memory(address, len);
        let mut image_lookup = |address| {
            let mut session = session.borrow_mut();
            refresh_images(&mut session)?;
            let _ = session.load_symbols_for_address(address);
            session.symbols.image_for_address(address)
        };
        let mut function_symbol = |address| {
            let mut session = session.borrow_mut();
            let address = session.arch().map_or(address, |arch| arch.strip_pointer_auth(address));
            if address == Address::ZERO {
                return None;
            }
            refresh_images(&mut session)?;
            let _ = session.load_symbols_for_address(address);
            if let Some(name) = session
                .symbols
                .image_for_address(address)
                .and_then(|image| image.function_name_at(address).map(str::to_owned))
            {
                return Some(name);
            }
            let name = session.symbol_table_entry_name(address)?;
            Some(name.display_name().to_owned())
        };
        let mut formatter = ValueFormatter::reading(types, image.endian(), options, &mut read)
            .with_image_lookup(&mut image_lookup)
            .with_function_symbols(&mut function_symbol)
            .with_printers(&printers);
        Some(f(&mut formatter))
    }
}

/// The type of the argument rustc passes a coroutine's resume function.
const RESUME_TY: &str = "core::future::ResumeTy";

/// Whether `variable`, from `image`, is the argument rustc passes a coroutine's resume
/// function: an `async fn` or `async` block body's `_task_context`, which holds the poll's
/// `Context`. rustc names it and its compiler-internal type (`core::future::ResumeTy`)
/// itself, so no source variable matches both.
fn is_coroutine_resume_argument(image: &BinaryImage, variable: &Variable) -> bool
{
    if variable.name != "_task_context" || variable.type_name.as_deref() != RESUME_TY.rsplit("::").next() {
        return false;
    }
    let Ok(types) = image.types() else {
        return false;
    };
    variable
        .type_offset
        .and_then(|offset| types.type_at(DieOffset(offset.0 as u64)))
        .and_then(|ty| types.get(ty))
        .is_some_and(|ty| ty.name.as_deref() == Some(RESUME_TY))
}

pub(super) fn memory_address(variable: &Variable) -> Option<Address>
{
    match variable.value.location {
        Some(ValueLocation::Memory(address)) => Some(address),
        _ => None,
    }
}

/// Storage for formatting, node description, and path evaluation from `variable`.
///
/// Only an over-limit memory-backed variable falls back to its address: any other failure
/// keeps its own reason instead of surfacing as a later read error.
pub(super) fn variable_storage(variable: &Variable) -> std::result::Result<Storage, &Unavailable>
{
    let address = memory_address(variable);
    match (&variable.value.bytes, address) {
        (Ok(bytes), _) => Ok(Storage::Bytes(bytes.clone(), address)),
        (Err(Unavailable::TooLarge), Some(address)) => Ok(Storage::Memory(address)),
        (Err(reason), _) => Err(reason),
    }
}
