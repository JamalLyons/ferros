//! Whether the error a function returned is the one its caller passes on (see `error_chains`).
//!
//! That the next `?` comes after a call proves nothing: the caller can drop what the call returned
//! (`let _ = rollback();`), or put something else in its place. So the code after the call is
//! followed, and with it the value the call returned: from the registers or the memory it comes
//! back in, through the places the caller moves it to, until `?` looks at it or the caller
//! returns it (`arch::arm64_values`). Nothing else counts. Two things can happen on the way:
//!
//! - A call of a method in [`PASSES_ON`] with the value. What it returns is the value from there on.
//! - A call that is not given the value: drop glue, and a copy of memory.
//!
//! There may be no choice, with one exception. An `.await` asks whether the future is done. If it
//! is not, the function returns and has no error yet.
//!
//! The value can be inside another one, as in `Ok(first())`. That has another type, so the types
//! have to be the same wherever the value is handed on.
//!
//! Each byte of the value has to get there, in its place. What a call left in the registers can be
//! the tag of one error with the payload of another.
//!
//! Only code that is not optimized is that plain: there the compiler calls `branch` for a `?`.

use std::collections::HashMap;

use super::error_chains::Place;
use super::{FrameScopeId, Session};
use crate::arch::arm64_flow;
use crate::arch::arm64_values::{Convention, Layout, Values};
use crate::symbols::frames::DwarfFrames;
use crate::symbols::functions::normalize;
use crate::types::origin::is_std_symbol;
use crate::types::{Address, Architecture, StackFrame, SymbolName};
use crate::values::scope::{first_parameter_type, return_type};
use crate::values::types::{DieOffset, TypeKind};

/// Most instructions looked at for one question.
const MAX_INSTRUCTIONS: usize = 1024;

/// Most bytes of a function that is looked at.
const MAX_FUNCTION: u64 = 256 * 1024;

/// Most functions followed that only hand on what the next one returns.
const MAX_HANDED_ON: usize = 8;

/// Bytes of an instruction.
const LENGTH: u64 = 4;

/// The type with the methods in [`PASSES_ON`], and the method with which `?` looks at it.
const RESULT: [&str; 3] = ["core", "result", "Result"];
const BRANCH: &str = "branch";

/// Methods of a `Result` that return an `Err` for an `Err`, with the same error or one made
/// from it. Not `or`, `or_else` or `map_or_else`, which can put another in its place, and
/// not `ok` or `err`, after which there is no `Result`. The last four are those of `anyhow`
/// and `eyre`.
const PASSES_ON: &[&str] = &[
    "map",
    "map_err",
    "inspect",
    "inspect_err",
    "and_then",
    "context",
    "with_context",
    "wrap_err",
    "wrap_err_with",
];

/// Where the error that a call returns has to end up.
#[derive(Clone, Copy)]
pub(super) enum Goal<'a>
{
    /// At the `?` of this place, in the same function.
    Question(&'a Place),
    /// With the caller of the function.
    Caller,
}

/// An error that got where it has to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Kept
{
    /// A method made another error of it on the way.
    pub(super) is_changed: bool,
}

/// What is known where a thread can be.
struct Way
{
    at: u64,
    values: Values,
    /// The type of the value. An error can be a part of another value (`Ok(first())`), which
    /// then has another type.
    ty: Option<String>,
    is_changed: bool,
    /// The future an `.await` polls was asked whether it is done.
    is_asked: bool,
}

impl Session
{
    /// Whether a thread at `from` is sure to come to `to` in one call of the function that has
    /// `scope` at both, if everything it calls on the way returns. It is not sure to after a
    /// choice. A function that is inline does not return, but its code ends.
    pub(super) fn surely_reaches(&mut self, from: Address, to: Address, scope: &FrameScopeId) -> bool
    {
        if self.architecture() != Architecture::Arm64 {
            return false;
        }
        let mut at = from.value();
        for _ in 0..MAX_INSTRUCTIONS {
            if at == to.value() {
                return true;
            }
            if !self.is_code_of(Address::new(at), scope) {
                return false;
            }
            let instruction = self.instruction_at(at);
            match instruction.and_then(|insn| arm64_flow::successors(at, insn)).as_deref() {
                Some(&[next]) => at = next,
                _ => return false,
            }
        }
        false
    }

    /// Whether the instruction at `address` belongs to the copy of a function that has `scope`.
    /// What is inline in that one counts. A function with code of its own is only left by a return.
    fn is_code_of(&self, address: Address, scope: &FrameScopeId) -> bool
    {
        let FrameScopeId::Dwarf {
            scope_die_offset,
            inline_depth: 1..,
            ..
        } = scope
        else {
            return true;
        };
        let image = self.symbols.image_for_address(address);
        image.is_some_and(|image| {
            let address = image.file_address(address);
            let frames = address.and_then(|address| image.dwarf_frames(address).ok()?);
            frames.is_some_and(|frames| frames.has_scope(*scope_die_offset))
        })
    }

    /// Whether the code at `place` is known not to be optimized.
    pub(super) fn is_plain_code(&self, place: &Place) -> bool
    {
        let image = self.symbols.image_for_address(place.pc);
        let optimized = image.and_then(|image| image.is_optimized(image.file_address(place.pc)?));
        optimized == Some(false)
    }

    /// Whether the error that the call at `call` of the function at `callee` returned is sure to
    /// get to `goal`, and how. `None` when the code does not show it.
    pub(super) fn keeps_error(&mut self, callee: &Place, call: &Place, goal: Goal<'_>) -> Option<Kept>
    {
        if self.architecture() != Architecture::Arm64 {
            return None;
        }
        let polls = callee.symbol.as_ref().is_some_and(can_be_polled);
        let returned = self.result_of(callee.pc)?;
        // The registers still have what a call returned when the function itself returns nothing.
        let own = match goal {
            Goal::Caller => Some(
                self.result_of(call.pc)
                    .filter(|own| own.ty.is_some() && own.ty == returned.ty)?,
            ),
            Goal::Question(_) => None,
        };
        let mut layout = self.layout_of(call.pc)?;
        let values = layout.after_call(call.pc.value(), returned.convention)?;
        let mut ways = vec![Way {
            at: call.pc.value() + LENGTH,
            values,
            ty: returned.ty,
            is_changed: false,
            is_asked: false,
        }];
        let mut seen = HashMap::<u64, Vec<Values>>::new();
        let mut steps = 0;
        let mut kept = None;
        while let Some(mut way) = ways.pop() {
            steps += 1;
            if steps > MAX_INSTRUCTIONS {
                return None;
            }
            // Two ways can come together with different values. Each is followed to the end.
            let known = seen.entry(way.at).or_default();
            if known.contains(&way.values) {
                continue;
            }
            known.push(way.values.clone());
            let insn = layout.instruction(way.at)?;
            match self.called(Address::new(way.at), insn) {
                Called::Nothing => {}
                Called::Method(name) if name == BRANCH => {
                    let Goal::Question(question) = goal else { return None };
                    // Without types there is no harm: this `?` has an error, so the value is no `Ok`
                    // with the callee's error in it.
                    let takes = self.argument_type(called_address(way.at, insn)?);
                    let (takes, size) = takes.unzip();
                    let is_it = way.ty.is_none() || takes.is_none() || way.ty == takes;
                    if !is_it || !way.values.passes_result(size) {
                        return None;
                    }
                    if !self.leads_to(&layout, way.at + LENGTH, question) {
                        return None;
                    }
                    kept = Some(Kept {
                        is_changed: way.is_changed,
                    });
                    continue;
                }
                Called::Method(name) if PASSES_ON.contains(&name.as_str()) => {
                    let method = called_address(way.at, insn)?;
                    let takes = self.argument_type(method);
                    let (takes, size) = takes.unzip();
                    let made = self.result_of(method)?;
                    if takes.is_none() || way.ty != takes || !way.values.call_with_result(&layout, size, made.convention) {
                        return None;
                    }
                    way.ty = made.ty;
                    way.is_changed = true;
                    way.at += LENGTH;
                    ways.push(way);
                    continue;
                }
                Called::Other(None) if self.copies_memory(way.at, insn) => {
                    way.values.copy(&layout);
                    way.at += LENGTH;
                    ways.push(way);
                    continue;
                }
                Called::Other(Some(name)) if is_drop_glue(&name) => {
                    let size = self.dropped_size(called_address(way.at, insn)?);
                    if !way.values.call_without_result(&layout, size) {
                        return None;
                    }
                    way.at += LENGTH;
                    ways.push(way);
                    continue;
                }
                Called::Method(_) | Called::Other(_) => return None,
            }
            let next = arm64_flow::successors(way.at, insn)?;
            match next.as_slice() {
                [] => match &own {
                    Some(own) if way.values.is_returned(own.size, own.convention) => {
                        kept = Some(Kept {
                            is_changed: way.is_changed,
                        });
                    }
                    // The future is not done.
                    _ if way.is_asked => {}
                    _ => return None,
                },
                [next] => {
                    if *next == way.at + LENGTH {
                        way.values.step(&layout, insn);
                    }
                    way.at = *next;
                    ways.push(way);
                }
                both => {
                    let is_await = polls && !way.is_asked && call.at.is_some();
                    if !is_await || self.position_of(Address::new(way.at)) != call.at {
                        return None;
                    }
                    ways.extend(both.iter().map(|&at| Way {
                        at,
                        values: way.values.clone(),
                        ty: way.ty.clone(),
                        is_changed: way.is_changed,
                        is_asked: true,
                    }));
                }
            }
        }
        kept
    }

    /// Whether the `?` at `question` is the one whose `branch` returns to `from`: its
    /// `from_residual` is the first call on one side of its one choice.
    fn leads_to(&mut self, layout: &Layout, from: u64, question: &Place) -> bool
    {
        let mut ways = vec![(from, false)];
        for _ in 0..MAX_INSTRUCTIONS {
            let Some((at, chosen)) = ways.pop() else {
                return false;
            };
            if at == question.pc.value() {
                return true;
            }
            let Some(insn) = layout.instruction(at) else { continue };
            // The compiler copies a large error on the way.
            let goes_on = match self.called(Address::new(at), insn) {
                Called::Nothing => true,
                Called::Other(None) => self.copies_memory(at, insn),
                _ => false,
            };
            if !goes_on {
                continue;
            }
            match arm64_flow::successors(at, insn).as_deref() {
                Some(&[next]) => ways.push((next, chosen)),
                Some(both) if !chosen => ways.extend(both.iter().map(|&way| (way, true))),
                _ => {}
            }
        }
        false
    }

    /// The code of the function that contains `address`.
    fn layout_of(&mut self, address: Address) -> Option<Layout>
    {
        let image = self.symbols.image_for_address(address)?;
        let function = image.function_containing(address).ok()??;
        let size = function.end.value().checked_sub(function.entry.value())?;
        let size = usize::try_from(size).ok().filter(|_| size <= MAX_FUNCTION)?;
        let code = self.read_memory(function.entry, size).ok()?;
        let (code, _) = code.as_chunks();
        let code = code.iter().map(|insn| u32::from_le_bytes(*insn)).collect();
        Some(Layout::new(function.entry.value(), code))
    }

    /// What the function that contains `address` returns.
    fn result_of(&mut self, address: Address) -> Option<Returned>
    {
        let result = self.type_in(address, return_type);
        let mut layout = self.layout_of(address)?;
        let mut convention = layout.convention(result.as_ref().map(|(_, size)| *size));
        // A function that only hands on what it calls does not use the address for the result.
        // The one it calls tells, if that returns the same.
        for _ in 0..MAX_HANDED_ON {
            if convention != Convention::Registers || result.is_none() {
                break;
            }
            let call = layout.hands_address_to();
            let callee = call.and_then(|call| called_address(call, layout.instruction(call)?));
            let Some(callee) = callee.filter(|callee| self.type_in(*callee, return_type) == result) else {
                break;
            };
            layout = self.layout_of(callee)?;
            convention = layout.convention(result.as_ref().map(|(_, size)| *size));
        }
        Some(Returned {
            convention,
            size: result.as_ref().map(|(_, size)| *size),
            ty: result.map(|(name, _)| result_name(&name)),
        })
    }

    /// The type and the size of the first argument of the function that contains `address`.
    fn argument_type(&self, address: Address) -> Option<(String, u64)>
    {
        let (name, size) = self.type_in(address, first_parameter_type)?;
        Some((result_name(&name), size))
    }

    /// The size of the value that the drop glue at `address` drops, which it is given the
    /// address of.
    fn dropped_size(&self, address: Address) -> Option<u64>
    {
        let image = self.symbols.image_for_address(address)?;
        let frames = image.dwarf_frames(image.file_address(address)?).ok()??;
        let types = image.types().ok()?;
        let TypeKind::Pointer(pointer) = &types.get(types.type_at(first_parameter_type(&frames)?)?)?.kind else {
            return None;
        };
        types.get(pointer.pointee?)?.size
    }

    /// The name and the size of a type that the debug information of the function that contains
    /// `address` names.
    fn type_in(&self, address: Address, find: impl Fn(&DwarfFrames<'_>) -> Option<DieOffset>) -> Option<(String, u64)>
    {
        let image = self.symbols.image_for_address(address)?;
        let frames = image.dwarf_frames(image.file_address(address)?).ok()??;
        let types = image.types().ok()?;
        let ty = types.get(types.type_at(find(&frames)?)?)?;
        Some((ty.name.clone()?, ty.size?))
    }

    fn instruction_at(&mut self, address: u64) -> Option<u32>
    {
        let bytes = self.read_memory(Address::new(address), size_of::<u32>()).ok()?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// Whether the call `insn` at `at` is one of `memcpy` or `memmove`, which the compiler copies
    /// large values with. It goes through a few instructions that the linker made, which load
    /// the address from a table.
    fn copies_memory(&mut self, at: u64, insn: u32) -> bool
    {
        let Some(target) = called_address(at, insn) else {
            return false;
        };
        let linked = self.read_memory(target, 12).ok();
        let table = linked.and_then(|code| arm64_flow::jump_table(target.value(), &code));
        let entry = table.and_then(|table| self.read_memory(Address::new(table), 8).ok());
        let function = entry.and_then(|entry| Some(Address::new(u64::from_le_bytes(entry.try_into().ok()?))));
        let function = match (function, self.arch()) {
            (Some(function), Ok(arch)) => arch.strip_pointer_auth(function),
            _ => target,
        };
        let name = self.symbol_table_entry_name(function);
        name.is_some_and(|name| ["memcpy", "memmove"].iter().any(|copy| name.display_name().ends_with(copy)))
    }

    /// The file, line and column of the instruction at `address`, when all are known.
    fn position_of(&self, address: Address) -> Option<(String, u32, u32)>
    {
        let frames = self.symbols.symbolicate(address)?.frames;
        let location = frames.into_iter().next()?.location?;
        let column = location.column.filter(|column| *column != 0)?;
        Some((location.file, location.line?, column))
    }

    /// What `insn` at `at` calls.
    fn called(&self, at: Address, insn: u32) -> Called
    {
        let Ok(arch) = self.arch() else {
            return Called::Other(None);
        };
        if arch.call_return_address(at, &insn.to_le_bytes()).is_none() {
            return Called::Nothing;
        }
        // The last frame is the called function, and not one inlined at its start.
        let target = called_address(at.value(), insn);
        let called = target.and_then(|target| self.symbols.symbolicate(target)?.frames.pop());
        let Some(name) = called.map(|frame| frame.symbol) else {
            return Called::Other(None);
        };
        let path = normalize(name.display_name()).unwrap_or_default();
        match path.split_last() {
            Some((method, owner)) if owner == RESULT => Called::Method(method.clone()),
            _ => Called::Other(Some(name)),
        }
    }
}

/// What a function returns.
struct Returned
{
    convention: Convention,
    size: Option<u64>,
    /// The type, without the `Poll` around it, if the debug information says it.
    ty: Option<String>,
}

/// What an instruction calls.
enum Called
{
    /// It is no call.
    Nothing,
    /// A method of `core::result::Result`, also one of a trait.
    Method(String),
    /// Another function, if its name is known.
    Other(Option<SymbolName>),
}

/// Where the call `insn` at `at` goes, when the instruction says so.
fn called_address(at: u64, insn: u32) -> Option<Address>
{
    arm64_flow::called(at, insn).map(Address::new)
}

/// `name` without the `Poll` of a future's result.
fn result_name(name: &str) -> String
{
    let inner = name.strip_prefix("core::task::poll::Poll<");
    inner.and_then(|inner| inner.strip_suffix('>')).unwrap_or(name).to_owned()
}

fn last_segment(name: &SymbolName) -> Option<String>
{
    normalize(name.display_name())?.pop()
}

fn is_drop_glue(name: &SymbolName) -> bool
{
    is_std_symbol(name.display_name())
        && last_segment(name).is_some_and(|last| last == "drop_glue" || last == "drop_in_place")
}

/// Whether a call of `name` can be the one an `.await` makes: that of the body of an `async fn`
/// or block, which has the name of a closure (`{closure#0}`, or `{{closure}}` in the older name
/// mangling), or of a `Future::poll`.
fn can_be_polled(name: &SymbolName) -> bool
{
    last_segment(name).is_some_and(|last| last == "poll" || last.trim_start_matches('{').starts_with("closure"))
}

/// Whether `frame` is of `Result::from_residual`. The name has no path when the debug
/// information gives it none.
pub(super) fn is_from_residual(frame: &StackFrame) -> bool
{
    let name = frame.symbol.as_ref().and_then(last_segment);
    name.is_some_and(|last| last == "from_residual")
}
