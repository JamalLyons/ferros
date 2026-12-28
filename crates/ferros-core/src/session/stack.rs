//! Stack traces and symbolication.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use super::Session;
use super::breakpoints::{TrapOriginals, overlay_traps};
use super::images::SessionSymtab;
use crate::backend::Backend;
use crate::error::{DebuggerError, Result};
use crate::objfile::{ImageProbe, MappedSymbols, ObjectFormat, SymbolIndex, TargetMemory};
use crate::runtime::MemoryAccess;
use crate::symbols::Symbolication;
use crate::symbols::demangle::make_symbol_name;
use crate::symbols::unwind::{FunctionRange, FunctionRanges, StackUnwinder};
use crate::types::{
    Address, CallerProof, FrameRegisters, MemoryRegion, StackFrame, StackTrace, SymbolName, SymbolSource, ThreadId,
};

/// Cached stack trace for one thread within a single stop.
pub(super) struct CachedStack
{
    trace: StackTrace,
    requested_max: usize,
    /// True if a listed image's symbol-table read failed while naming frames, so a later
    /// call in the same stop can retry naming unnamed frames without re-unwinding.
    needs_symtab_retry: bool,
}

/// [`MemoryAccess`] over a backend.
///
/// The unwinder reads through `&self` while [`Backend::read_memory`] needs `&mut`, so the
/// borrow is kept in a `RefCell`. The unwinder never reads re-entrantly, so the borrow
/// never conflicts.
///
/// Executable regions are listed once per trace, on the first question, so a trace that
/// never needs them (a single frame) does not ask the backend. A backend that cannot list
/// regions answers every address as executable.
///
/// Enabled software breakpoints read as their original bytes, as through
/// [`Session::read_memory`]: the unwinder decodes prologue and epilogue instructions, and
/// a stop at a breakpoint is often on one of them.
struct BackendMemory<'a>
{
    backend: RefCell<&'a mut dyn Backend>,
    executable: OnceCell<Option<Vec<MemoryRegion>>>,
    traps: TrapOriginals,
}

impl<'a> BackendMemory<'a>
{
    fn new(backend: &'a mut dyn Backend, traps: TrapOriginals) -> Self
    {
        Self {
            backend: RefCell::new(backend),
            executable: OnceCell::new(),
            traps,
        }
    }
}

impl MemoryAccess for BackendMemory<'_>
{
    fn read_u64(&self, address: Address) -> Result<u64>
    {
        let mut bytes = self.backend.borrow_mut().read_memory(address, 8)?;
        overlay_traps(&self.traps, address, &mut bytes);
        let bytes: [u8; 8] = bytes.try_into().map_err(|bytes: Vec<u8>| {
            DebuggerError::InvalidArgument(format!(
                "read {} bytes instead of 8 at 0x{:016x}",
                bytes.len(),
                address.value()
            ))
        })?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn is_executable(&self, address: Address) -> bool
    {
        let regions = self.executable.get_or_init(|| {
            let regions = self.backend.borrow_mut().memory_regions().ok()?;
            Some(regions.into_iter().filter(MemoryRegion::is_executable).collect())
        });
        regions
            .as_ref()
            .is_none_or(|regions| regions.iter().any(|region| region.start <= address && address < region.end))
    }
}

impl Session
{
    /// Unwind the selected thread's stack, at most `max_frames` logical frames (inlined
    /// frames included), innermost first.
    ///
    /// The unwind sources and their order are described in
    /// `symbols/unwind/`. Every frame's pc lies in executable
    /// memory as the backend reports it ([`Backend::memory_regions`]); the trace ends at
    /// the thread's base instead of guessing. Caller frames are symbolicated at their call
    /// instruction, so their line is the call site.
    ///
    /// The backend's images are loaded into the symbol cache first (see
    /// [`images`](Self::images)). A frame whose code has no DWARF (std linked without
    /// debug info, the dynamic loader, system libraries) is named from its
    /// image's symbol table instead, read from the target's memory through the session's
    /// [`ObjectFormat`]; code in no listed image is named
    /// from the image whose header precedes it in memory, if the format searches for one.
    /// Its symbol's [`source`](crate::types::SymbolName::source) is
    /// [`SymbolSource::SymbolTable`] and it has no location (see [`objfile`](crate::objfile)).
    /// A frame with neither has no symbol. Memory is read through the backend as
    /// little-endian 64-bit words.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::NoThreadSelected`] if the process has no
    /// thread, [`DebuggerError::Backend`] with `Unsupported` for an architecture without
    /// an [`Arch`](crate::arch::Arch), or an error from the backend.
    ///
    /// # Image list
    ///
    /// Each call refreshes the image list once ([`Backend::images`]) and uses that list
    /// for every frame of the trace; [`symbolicate`](Self::symbolicate) does the same per
    /// call. The list is deliberately not kept from one public call to the next, even
    /// within one stop: a backend may report images loaded or unloaded while the process
    /// is stopped (an attach, a mock that changes its list, a loader that another task
    /// drives), and a kept list would then resolve addresses against images that are gone.
    /// A caller that symbolicates many addresses of one stop pays one enumeration per call,
    /// and the symbol cache keeps each image's parsed symbols across those calls (#244).
    ///
    /// [`Backend::images`]: crate::backend::Backend::images
    pub fn stack_trace(&mut self, max_frames: usize) -> Result<Vec<StackFrame>>
    {
        Ok(self.stack_trace_with_registers(max_frames)?.frames)
    }

    /// Unwind `thread`'s stack, at most `max_frames` logical frames (inlined frames
    /// included), innermost first. The selected thread and frame are unchanged.
    ///
    /// See [`stack_trace`](Self::stack_trace) for the ordering, symbolication, and image
    /// list semantics.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::Backend`] with `NotFound` for an unknown thread or
    /// `Unsupported` for an architecture without an [`Arch`](crate::arch::Arch), or an
    /// error from the backend.
    pub fn stack_trace_for(&mut self, thread: ThreadId, max_frames: usize) -> Result<Vec<StackFrame>>
    {
        Ok(self.stack_trace_with_registers_for(thread, max_frames)?.frames)
    }

    /// Unwind frames, their registers and their DWARF lookup addresses together.
    /// All entries in the result refer to the same walk and its image list. See
    /// [`stack_trace`](Self::stack_trace) for the ordering and frame limit.
    ///
    /// # Errors
    ///
    /// The same errors as [`stack_trace`](Self::stack_trace).
    pub fn stack_trace_with_registers(&mut self, max_frames: usize) -> Result<StackTrace>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.stack_trace_with_registers_for(thread, max_frames)
    }

    /// Unwind `thread`'s frames, their registers, and their DWARF lookup addresses
    /// together. The selected thread and frame are unchanged.
    ///
    /// Within one stop, repeated calls reuse the cached unwind for `thread` unless the
    /// requested frame budget exceeds a truncated cached trace, target memory or
    /// registers are written, the backend's image list changes, or a frame's image whose
    /// load failed loads after its inputs changed.
    ///
    /// # Errors
    ///
    /// The same errors as [`stack_trace_for`](Self::stack_trace_for).
    #[tracing::instrument(level = "debug", name = "stack_trace", skip(self), fields(thread = thread.raw()))]
    pub fn stack_trace_with_registers_for(&mut self, thread: ThreadId, max_frames: usize) -> Result<StackTrace>
    {
        self.require_stopped()?;
        let mut images_refreshed = false;
        if let Some(cached) = self.stack_cache.get(&thread) {
            let mut addresses: Vec<Address> = cached.trace.frames.iter().map(|frame| frame.pc).collect();
            addresses.extend_from_slice(&cached.trace.lookups);
            addresses.sort_unstable();
            addresses.dedup();
            self.load_images()?;
            images_refreshed = true;
            // A failed load retries when its inputs change (see `symbolicate`); a load that
            // now succeeds invalidates the cache, so the trace below walks again.
            self.begin_symbol_request();
            for address in addresses {
                self.load_symbols_for_frame(address);
            }
            if let Some(cached) = self.stack_cache.get(&thread)
                && (max_frames <= cached.requested_max || cached.trace.frames().len() < cached.requested_max)
            {
                let mut trace = cached.trace.clone();
                let retry = cached.needs_symtab_retry;
                if retry {
                    let still_failed = self.name_frames_from_symbol_tables(&mut trace.frames, &trace.lookups);
                    if let Some(entry) = self.stack_cache.get_mut(&thread) {
                        entry.trace = trace.clone();
                        entry.needs_symtab_retry = still_failed;
                    }
                }
                trace.truncate(max_frames);
                return Ok(trace);
            }
        }
        let mut stack = self.unwind_stack(thread, max_frames, images_refreshed)?;
        let needs_symtab_retry = self.name_frames_from_symbol_tables(&mut stack.frames, &stack.lookups);
        self.stack_cache.insert(
            thread,
            CachedStack {
                trace: stack.clone(),
                requested_max: max_frames,
                needs_symtab_retry,
            },
        );
        Ok(stack)
    }

    /// Read the selected stopped thread's registers for a logical stack frame.
    ///
    /// `index` follows [`stack_trace`](Self::stack_trace), starting at zero and including
    /// inline frames. An inline frame uses its physical frame's registers and CFA.
    /// Returns `None` if the trace ends before `index`. Indices refer to the current stop.
    /// Use [`stack_trace_with_registers`](Self::stack_trace_with_registers) to read
    /// multiple frames from one unwind.
    ///
    /// # Errors
    ///
    /// The same errors as [`stack_trace`](Self::stack_trace).
    pub fn frame_registers(&mut self, index: usize) -> Result<Option<FrameRegisters>>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.frame_registers_for(thread, index)
    }

    /// Read `thread`'s registers for logical stack frame `index`.
    ///
    /// `index` follows [`stack_trace_for`](Self::stack_trace_for), starting at zero and
    /// including inline frames. The selected thread and frame are unchanged.
    ///
    /// # Errors
    ///
    /// The same errors as [`stack_trace_for`](Self::stack_trace_for).
    pub fn frame_registers_for(&mut self, thread: ThreadId, index: usize) -> Result<Option<FrameRegisters>>
    {
        let stack = self.stack_trace_with_registers_for(thread, index.saturating_add(1))?;
        Ok(stack.frame_registers(index).cloned())
    }

    fn unwind_stack(&mut self, thread: ThreadId, max_frames: usize, images_refreshed: bool) -> Result<StackTrace>
    {
        self.require_stopped()?;
        let registers = self.backend.read_registers(thread)?;
        if !images_refreshed {
            self.load_images()?;
        }
        self.begin_symbol_request();

        // Missing symbols never prevent returning raw stack frames.
        self.load_symbols_for_frame(registers.pc);
        let arch = self.arch()?;
        // Functions from symbol tables for frames stopped at an instruction (not a return
        // address) in code without debug information; see "Code outside loaded
        // images" in `symbols/unwind/`.
        let mut functions = FunctionRanges::new();
        if let Some(function) = self.undescribed_function(registers.pc) {
            functions.insert(registers.pc, function);
        }
        // Each pass repeats only after a successful load, which marks one live image as
        // loaded, or after a new function start for a pc, of which a trace has at most one
        // per frame stopped at an instruction. Thus this loop terminates, even when a
        // caller's newly available CFI reveals further images that the frame-pointer
        // pass missed. A failed load is not retried within this request, so a bad image
        // is read at most once per trace.
        loop {
            let stack = {
                let traps = self.trap_originals();
                let memory = BackendMemory::new(self.backend.as_mut(), traps);
                StackUnwinder::new(&*arch, &self.symbols, &memory)
                    .with_runtime(self.runtime.as_ref())
                    .with_functions(&functions)
                    .unwind_stack(thread, &registers, max_frames)?
            };
            let mut added = false;
            for (frame, &lookup) in stack.frames.iter().zip(&stack.lookups) {
                added |= self.load_symbols_for_frame(frame.pc);
                // A caller is symbolicated at its call instruction, which can lie in the
                // previous image when the call was the image's last instruction.
                added |= self.load_symbols_for_frame(lookup);
                // A frame looked up at its own pc was stopped there (innermost, or
                // interrupted by a signal), so its function's prologue can be analysed.
                if lookup == frame.pc
                    && !functions.contains_key(&frame.pc)
                    && let Some(function) = self.undescribed_function(frame.pc)
                {
                    functions.insert(frame.pc, function);
                    added = true;
                }
            }
            if !added {
                return Ok(stack);
            }
        }
    }

    /// The function containing `pc` from a listed image's mapped symbol table and function
    /// starts, when no debug information the symbol cache loaded describes it.
    fn undescribed_function(&mut self, pc: Address) -> Option<FunctionRange>
    {
        if self.symbols.image_for_address(pc).is_some() && self.symbols.symbolicate(pc).is_some() {
            return None;
        }
        // Reads the table and the index, as naming the frame will.
        let named = matches!(self.listed_symbol_table_name(pc, SymbolMatch::Containing).0, Some(Some(_)));
        let index = self.listed_index(pc)?;
        let symbol = self.listed_function(pc).filter(|_| named);
        let Some((start, end)) = index.function_range(pc) else {
            let (start, end) = symbol?;
            return Some(FunctionRange {
                start,
                end,
                before: None,
                label: false,
                confirmed: false,
            });
        };
        if let Some((label, _)) = symbol.filter(|&(label, _)| label > start) {
            return Some(FunctionRange {
                start: label,
                end,
                before: Some(start),
                label: true,
                confirmed: true,
            });
        }
        let last = start.value().checked_sub(1).map(Address::new);
        Some(FunctionRange {
            start,
            end,
            before: last.and_then(|last| index.function_range(last)).map(|(start, _)| start),
            label: false,
            confirmed: true,
        })
    }

    /// The frames of [`stack_trace_for`](Self::stack_trace_for) that are certain to follow each
    /// other without a gap, innermost first, up to the first one that `wanted` accepts.
    ///
    /// An unwinder can miss a function that has no frame record, and then a later frame is not
    /// the one that made the call. This ends before the first frame reached by a step that
    /// neither unwind information nor the instructions prove, so a front end can say where a
    /// program stopped without naming a wrong place.
    ///
    /// # Errors
    ///
    /// The same errors as [`stack_trace_for`](Self::stack_trace_for).
    pub fn certain_frames(
        &mut self,
        thread: ThreadId,
        max_frames: usize,
        wanted: impl Fn(&StackFrame) -> bool,
    ) -> Result<Vec<StackFrame>>
    {
        let mut trace = self.stack_trace_with_registers_for(thread, max_frames)?;
        let proofs: Vec<_> = trace.caller_proofs().collect();
        let mut end = 0;
        for (frames, call, proof) in proofs {
            if let Some(index) = trace.frames[frames.clone()].iter().position(&wanted) {
                end = frames.start + index + 1;
                break;
            }
            end = frames.end;
            let certain = match proof {
                CallerProof::Certain => true,
                CallerProof::Chain => self.has_frame_record_at(call)?,
                CallerProof::None => false,
            };
            if !certain {
                break;
            }
        }
        trace.frames.truncate(end);
        Ok(trace.frames)
    }

    /// Whether the function that contains the call instruction `call` had built its frame
    /// record by then.
    fn has_frame_record_at(&mut self, call: Address) -> Result<bool>
    {
        let functions: FunctionRanges = self
            .undescribed_function(call)
            .map(|function| (call, function))
            .into_iter()
            .collect();
        let arch = self.arch()?;
        let traps = self.trap_originals();
        let memory = BackendMemory::new(self.backend.as_mut(), traps);
        Ok(StackUnwinder::new(&*arch, &self.symbols, &memory)
            .with_functions(&functions)
            .has_frame_record_at(call))
    }

    /// The symbol-table name of the function containing `pc` in a listed image, and the
    /// address that function starts at: what `symbol + offset` is written from.
    pub(super) fn symbol_table_function(&mut self, pc: Address) -> Option<(SymbolName, Address)>
    {
        let name = self.listed_symbol_table_name(pc, SymbolMatch::Containing).0??;
        Some((name, self.listed_function(pc)?.0))
    }

    /// The symbols of the listed image whose code contains `pc`, if a lookup read them already.
    fn listed_index(&self, pc: Address) -> Option<&dyn SymbolIndex>
    {
        self.loaded_images
            .iter()
            .filter_map(|image| image.symtab.as_ref())
            .find(|entry| entry.symbols.contains(pc))?
            .index
            .as_deref()
    }

    /// The start of the symbol-table function containing `pc` and of the next function, from
    /// the listed image whose table and index a lookup already read.
    fn listed_function(&self, pc: Address) -> Option<(Address, Option<Address>)>
    {
        let index = self.listed_index(pc)?;
        let key = index.lookup(pc)?;
        let start = index
            .symbols()
            .take_while(|&(start, _)| start <= pc)
            .filter(|&(_, found)| found == key)
            .last()
            .map(|(start, _)| start)?;
        let next = index.symbols().map(|(start, _)| start).find(|&start| start > pc);
        Some((start, next))
    }

    /// Name each physical frame that has no DWARF symbol from its image's symbol table.
    /// Returns whether any listed image's symbol-table read failed, so cached traces can
    /// retry naming unnamed frames on a later call within the same stop.
    ///
    /// `lookups` holds each frame's lookup address from the unwinder, in the order of
    /// `frames`: the address the frame's code is found at, which is its call instruction
    /// for a caller and its pc for a frame no call reached.
    fn name_frames_from_symbol_tables(&mut self, frames: &mut [StackFrame], lookups: &[Address]) -> bool
    {
        // Backtraces only probe unlisted headers when the backend reports an image list.
        if self.loaded_images.is_empty() {
            return false;
        }
        let mut unlisted = UnlistedImages::default();
        let mut symtab_failed = false;
        for (frame, &lookup) in frames.iter_mut().zip(lookups) {
            if frame.symbol.is_some() {
                continue;
            }
            let (listed, failed) = self.listed_symbol_table_name(lookup, SymbolMatch::Containing);
            symtab_failed |= failed;
            frame.symbol = listed.flatten().or_else(|| {
                unlisted.symbol_table_name(
                    self.format.as_ref(),
                    self.backend.as_mut(),
                    lookup,
                    SymbolMatch::Containing,
                    self.symbol_request,
                )
            });
        }
        symtab_failed
    }
}

impl UnlistedImages
{
    /// Name an address using the nearest matching header in its executable region.
    /// Cache successful and failed header probes so other addresses can reuse them.
    fn symbol_table_name(
        &mut self,
        format: &dyn ObjectFormat,
        backend: &mut dyn Backend,
        address: Address,
        matching: SymbolMatch,
        request: u64,
    ) -> Option<SymbolName>
    {
        let alignment = format.unlisted_image_alignment()?;
        let regions = self.regions.get_or_insert_with(|| match backend.memory_regions() {
            Ok(regions) => regions.into_iter().filter(MemoryRegion::is_executable).collect(),
            Err(error) => {
                tracing::debug!("no image header search for {address}: listing memory regions: {error}");
                Vec::new()
            }
        });
        let region = regions
            .iter()
            .find(|region| region.start <= address && address < region.end)?;
        if let Some(entry) = self.images.iter_mut().find(|entry| entry.symbols.contains(address)) {
            return name_in(backend, entry, address, matching, request).0;
        }
        let start = region.start.value();
        tracing::debug!("searching for the header of an unlisted image containing {address}");
        let symbols = self.search_image_header(format, &mut BackendTarget(backend), alignment, start, address)?;
        self.images.push(SessionSymtab::new(symbols));
        let entry = self.images.last_mut()?;
        name_in(backend, entry, address, matching, request).0
    }

    /// The symbol table of the nearest image header at or before `address`, on an
    /// `alignment` boundary no lower than `start`, whose code contains `address`.
    fn search_image_header(
        &mut self,
        format: &dyn ObjectFormat,
        memory: &mut dyn TargetMemory,
        alignment: u64,
        start: u64,
        address: Address,
    ) -> Option<Arc<dyn MappedSymbols>>
    {
        if !alignment.is_power_of_two() {
            tracing::debug!("no image header search: alignment {alignment:#x} is not a power of two");
            return None;
        }
        let mut at = address.value() & !(alignment - 1);
        for _ in 0..MAX_HEADER_SEARCH_STEPS {
            if at < start {
                return None;
            }
            match self
                .probes
                .entry(at)
                .or_insert_with(|| format.probe_unlisted_image(memory, Address::new(at)))
            {
                ImageProbe::Image(symbols) if symbols.contains(address) => return Some(Arc::clone(symbols)),
                ImageProbe::Image(_) => tracing::debug!("image header at 0x{at:x} does not contain {address}"),
                ImageProbe::Nothing => {}
                ImageProbe::Unreadable => {
                    tracing::debug!("image header search for {address} stops at unreadable 0x{at:x}");
                    return None;
                }
            }
            at = at.checked_sub(alignment)?;
        }
        None
    }
}

impl Session
{
    /// Load a frame's image: its unwind tables, and its source debug information when it
    /// has any. Returns whether the image was newly loaded, even without debug
    /// information, since its unwind tables alone can reveal further callers. A failure
    /// leaves the frame without a symbol and is logged, since a stack trace still returns
    /// raw frames.
    fn load_symbols_for_frame(&mut self, pc: Address) -> bool
    {
        let loaded = self.load_executable_for_address(pc).unwrap_or_else(|error| {
            tracing::debug!("stack trace continues without unwind tables at {pc}: {error}");
            false
        });
        if let Err(error) = self.load_symbols_for_address(pc) {
            tracing::debug!("stack trace continues without source symbols at {pc}: {error}");
        }
        loaded
    }

    /// Map `address` to function names and source locations.
    ///
    /// Returns `Ok(None)` when no loaded image contains the address or it has no symbol.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, the backend's enumeration error, [`DebuggerError::NoDebugInfo`]
    /// when the owning image has no usable DWARF, or [`DebuggerError::SymbolLoad`] with
    /// the original failure when the owning image's symbols could not be loaded for
    /// another reason.
    ///
    /// # Failed loads
    ///
    /// A load failure is kept with a stamp (size and timestamps) of the image and its
    /// companion inputs. Later calls, including [`stack_trace`](Self::stack_trace), retry
    /// when one of those inputs appears, disappears or changes. If only the companion
    /// inputs changed and the executable was loaded, discovery can retry over the cached
    /// unwind information. A failure to open the executable can also be retried when the
    /// mapped build id becomes known. A file rewritten with the same size and timestamps
    /// is not noticed.
    ///
    /// Like [`stack_trace`](Self::stack_trace), each call refreshes the image list once.
    pub fn symbolicate(&mut self, address: Address) -> Result<Option<Symbolication>>
    {
        self.require_stopped()?;
        self.load_images()?;
        self.begin_symbol_request();
        self.load_symbols_for_address(address)?;
        Ok(self.symbols.symbolicate(address))
    }

    /// The name of the function whose first instruction is `address`, from a mapped
    /// symbol table. When no listed image has code at `address`, search for a mapped
    /// header as in a backtrace. An address past a function's entry has no name.
    ///
    /// Unlike a backtrace, this searches even when the backend lists no images: a pointer
    /// value has no unwinder to fall back on, and the probes are cached per stop.
    ///
    /// Each formatting request refreshes the image list. Names, misses and unlisted
    /// header probes are kept until the stop or the image list changes ([`EntryNames`]).
    /// Header read failures for listed images are kept per image for the rest of the stop.
    pub(super) fn symbol_table_entry_name(&mut self, address: Address) -> Option<SymbolName>
    {
        let generation = self.stop_generation;
        if self.entry_names.generation != generation {
            self.entry_names = EntryNames {
                generation,
                ..EntryNames::default()
            };
        }
        if let Some(name) = self.entry_names.names.get(&address) {
            return name.clone();
        }
        let name = self
            .listed_symbol_table_name(address, SymbolMatch::Entry)
            .0
            .unwrap_or_else(|| {
                self.entry_names.unlisted.symbol_table_name(
                    self.format.as_ref(),
                    self.backend.as_mut(),
                    address,
                    SymbolMatch::Entry,
                    self.symbol_request,
                )
            });
        self.entry_names.names.insert(address, name.clone());
        name
    }

    /// Look up a symbol in the listed image whose code contains `address`.
    /// `Some(None)` means an image matched but it had no usable name.
    /// The boolean reports whether reading the table or name failed for that image.
    ///
    /// The image is found by its mapped header rather than by [`ImageMapping`], which does
    /// not map shared-cache images; each image's table is read once and its names as
    /// needed.
    ///
    /// [`ImageMapping`]: crate::objfile::ImageMapping
    fn listed_symbol_table_name(&mut self, address: Address, matching: SymbolMatch) -> (Option<Option<SymbolName>>, bool)
    {
        let request = self.symbol_request;
        let mut failed = false;
        for index in 0..self.loaded_images.len() {
            let image = &self.loaded_images[index];
            let load_address = Address::new(image.descriptor_load_address());
            let failed_in_stop =
                matching == SymbolMatch::Entry && image.symtab_entry_failed_in_stop == Some(self.stop_generation);
            if image.symtab.is_none() && image.symtab_failed_in_request != Some(request) && !failed_in_stop {
                let symbols = self
                    .format
                    .mapped_symbols(&mut BackendTarget(self.backend.as_mut()), load_address);
                let image = &mut self.loaded_images[index];
                match symbols {
                    Ok(symbols) => {
                        image.symtab = Some(SessionSymtab::new(symbols));
                        image.symtab_failed_in_request = None;
                    }
                    Err(detail) => {
                        tracing::debug!("no symbol table for the image at {load_address}: {detail}");
                        image.symtab_failed_in_request = Some(request);
                        if matching == SymbolMatch::Entry {
                            image.symtab_entry_failed_in_stop = Some(self.stop_generation);
                        }
                    }
                }
            }
            let backend = self.backend.as_mut();
            let image = &mut self.loaded_images[index];
            let Some(entry) = &mut image.symtab else {
                if image.symtab_failed_in_request == Some(request) {
                    failed = true;
                }
                continue;
            };
            if entry.symbols.contains(address) {
                let (name, read_failed) = name_in(backend, entry, address, matching, request);
                return (Some(name), failed || read_failed);
            }
        }
        (None, failed)
    }
}

/// Which symbol names an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolMatch
{
    /// The function containing it ([`SymbolIndex::lookup`]), for a pc.
    ///
    /// [`SymbolIndex::lookup`]: crate::objfile::SymbolIndex::lookup
    Containing,
    /// The function starting at it ([`SymbolIndex::lookup_entry`]), for a function pointer.
    ///
    /// [`SymbolIndex::lookup_entry`]: crate::objfile::SymbolIndex::lookup_entry
    Entry,
}

/// Function pointer names and mapped-header search results in one stop
/// ([`Session::symbol_table_entry_name`]), misses included. Dropped when the stop changes
/// (`generation`) or the image list does
/// ([`Session::load_images`](super::Session::load_images)).
#[derive(Default)]
pub(super) struct EntryNames
{
    /// The stop generation the names were read in.
    generation: u64,
    names: HashMap<Address, Option<SymbolName>>,
    unlisted: UnlistedImages,
}

impl EntryNames
{
    /// Forget names and probes after an image list change.
    pub(super) fn clear(&mut self)
    {
        self.names.clear();
        self.unlisted = UnlistedImages::default();
    }
}

/// Mapped images found by header for a backtrace or function-pointer lookup.
#[derive(Default)]
struct UnlistedImages
{
    images: Vec<SessionSymtab>,
    /// What each address probed for a header held.
    probes: HashMap<u64, ImageProbe>,
    /// The executable regions, listed on the first search.
    regions: Option<Vec<MemoryRegion>>,
}

/// Steps searched back for an unlisted image's header, each one the format's
/// [`unlisted_image_alignment`](crate::objfile::ObjectFormat::unlisted_image_alignment)
/// (16 MiB of code at 4 KiB).
const MAX_HEADER_SEARCH_STEPS: usize = 4096;

/// [`TargetMemory`] over a backend, for the session's
/// [`ObjectFormat`]. Reads are the target's bytes as mapped:
/// an image's header and symbol table never hold a trap.
pub(super) struct BackendTarget<'a>(pub(super) &'a mut dyn Backend);

impl TargetMemory for BackendTarget<'_>
{
    fn read(&mut self, at: Address, len: usize) -> std::result::Result<Vec<u8>, String>
    {
        self.0.read_memory(at, len).map_err(|error| error.to_string())
    }
}

/// The symbol table name `address` matches in the image of `entry`, reading the table and
/// the name from the target as needed. Read failures are logged and not kept, except that
/// the table is not read again within `request`.
fn name_in(
    backend: &mut dyn Backend,
    entry: &mut SessionSymtab,
    address: Address,
    matching: SymbolMatch,
    request: u64,
) -> (Option<SymbolName>, bool)
{
    let mut memory = BackendTarget(backend);
    if entry.index.is_none() {
        if entry.index_failed_in_request == Some(request) {
            return (None, true);
        }
        match entry.symbols.load(&mut memory) {
            Ok(index) => {
                entry.index = Some(index);
                entry.index_failed_in_request = None;
            }
            Err(detail) => {
                tracing::debug!("no symbol table name for {address}: {detail}");
                entry.index_failed_in_request = Some(request);
                return (None, true);
            }
        }
    }
    let Some(index) = entry.index.as_ref() else {
        return (None, false);
    };
    let Some(key) = (match matching {
        SymbolMatch::Containing => index.lookup(address),
        SymbolMatch::Entry => index.lookup_entry(&mut memory, address),
    }) else {
        return (None, false);
    };
    let mut read_failed = false;
    let raw = if let Some(raw) = entry.names.get(&key) {
        raw.clone()
    } else {
        match index.read_name(&mut memory, key) {
            Ok(raw) => {
                entry.names.insert(key, raw.clone());
                raw
            }
            Err(detail) => {
                tracing::debug!("no symbol table name for {address}: {detail}");
                read_failed = true;
                None
            }
        }
    };
    let Some(raw) = raw else {
        return (None, read_failed);
    };
    let name = entry.symbols.function_name(&raw).to_owned();
    (Some(make_symbol_name(name, SymbolSource::SymbolTable)), false)
}
