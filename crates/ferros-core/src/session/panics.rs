//! Break on panic: opt-in software traps on the target runtime's panic entry, plus
//! best-effort decoding of the panic payload and user-frame origin.
//!
//! The platform's [`TargetRuntime::is_panic_entry`] identifies which raw symbol table
//! names are panic entries. When break-on-panic is enabled, the session scans the mapped
//! symbol tables of loaded executable images, caches the discovered entries per image
//! (using [`same_image`]), and arms software breakpoints through [`Session::take_site`].
//!
//! When a thread hits an armed panic trap, [`Session::handle_stop`] reports
//! [`StopEvent::Panic`] with the decoded message (if any). Because Rust's standard library
//! is normally compiled without DWARF, the concrete payload type is identified from the
//! trait-object vtable's symbol table entries, and its bytes are decoded through the
//! debuggee's own DWARF types (`Option<String>`, `String`, `Vec<u8>`, `&str`) via the
//! value layer. Any failure falls back cleanly to `message: None`.

use std::sync::Arc;

use gimli::RunTimeEndian;

use super::exits::SiteOwner;
use super::stack::BackendTarget;
use super::{Session, SessionState, SourcePosition};
use crate::backend::ImageRole;
use crate::breakpoints::{BreakpointId, BreakpointKind};
use crate::error::{DebuggerError, Result};
use crate::runtime::TargetRuntime;
use crate::symbols::BinaryImage;
use crate::symbols::functions::{find_top, group_end};
use crate::symbols::lines::normalize_path;
use crate::types::{Address, Architecture, BuildIdentity, StackFrame, ThreadId, same_build};
use crate::values::pretty::decode_string;

/// Maximum frames unwound when locating the user frame that triggered a panic.
const MAX_PANIC_FRAMES: usize = 64;

/// Maximum concrete payload size accepted when inspecting a panic payload vtable.
const MAX_PAYLOAD_SIZE: u64 = 256;

/// Number of vtable method slots inspected after the 3-word header `(drop, size, align)`.
const VTABLE_METHOD_SLOTS: usize = 5;

/// One armed panic trap site.
struct PanicHook
{
    address: Address,
    image_load_address: u64,
    id: BreakpointId,
    owner: SiteOwner,
}

/// Cached panic entry scan result for one mapped image (empty on no entries or scan error).
struct ScannedImage
{
    load_address: u64,
    build_id: BuildIdentity,
    entries: Vec<Address>,
}

/// Session state for break-on-panic.
#[derive(Default)]
pub(super) struct PanicHooks
{
    enabled: bool,
    hooks: Vec<PanicHook>,
    scanned: Vec<ScannedImage>,
}

impl PanicHooks
{
    pub(super) fn is_armed_at(&self, address: Address) -> bool
    {
        self.enabled && self.hooks.iter().any(|hook| hook.address == address)
    }

    pub(super) fn claim_site(&mut self, id: BreakpointId)
    {
        for hook in self.hooks.iter_mut().filter(|hook| hook.id == id) {
            hook.owner = SiteOwner::User;
        }
    }

    /// A user logical breakpoint sharing `address` was deleted or disabled while
    /// break-on-panic stays armed: keep the trap armed and record the remaining owner.
    pub(super) fn demote_owner(&mut self, address: Address, shared_disabled: bool)
    {
        for hook in self.hooks.iter_mut().filter(|hook| hook.address == address) {
            if matches!(hook.owner, SiteOwner::User | SiteOwner::Disabled) {
                hook.owner = if shared_disabled {
                    SiteOwner::Disabled
                } else {
                    SiteOwner::Private
                };
            }
        }
    }

    /// Forget process-specific traps and image scan cache while keeping the user's
    /// enabled setting across launches.
    pub(super) fn clear_process(&mut self)
    {
        self.hooks.clear();
        self.scanned.clear();
    }

    /// Drop cached scan results when the runtime or object format changes.
    pub(super) fn clear_cache(&mut self)
    {
        self.scanned.clear();
    }
}

/// Concrete kind of a Rust panic payload, inferred from its vtable symbols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanicPayloadKind
{
    /// `FormatStringPayload`: holds an `Option<String>` (filled before the panic entry
    /// runs) plus a reference to `fmt::Arguments`.
    FormatString,
    /// `StaticStrPayload`: newtype around `&'static str`.
    StaticStr,
    /// `Payload<&str>` (or direct `&str`): `Option<&str>` / `&str`.
    Str,
    /// `Payload<String>` (or direct `String`): `Option<String>` / `String`.
    OwnedString,
    /// A non-string payload (for example `panic_any(42u64)`).
    Other,
}

impl Session
{
    /// Whether the session stops when the debuggee panics.
    ///
    /// Defaults to `false`. The setting persists across launches and attaches until
    /// changed with [`set_break_on_panic`](Self::set_break_on_panic).
    #[must_use]
    pub fn break_on_panic(&self) -> bool
    {
        self.panic_hooks.enabled
    }

    /// Enable or disable stopping when the debuggee panics.
    ///
    /// When enabled with a stopped process, traps are planted immediately on every panic
    /// entry named by the session's [`TargetRuntime`]. When enabled before a process
    /// starts, traps are planted on launch or attach. Disabling restores any traps not
    /// shared with a user breakpoint.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while the process is running, or an error inserting
    /// or restoring a software trap. On a failed enable, traps added during the call are
    /// rolled back and break-on-panic remains disabled.
    pub fn set_break_on_panic(&mut self, enabled: bool) -> Result<()>
    {
        if self.state == SessionState::Running {
            return Err(DebuggerError::NotStopped);
        }
        if enabled == self.panic_hooks.enabled {
            if enabled && self.state == SessionState::Stopped {
                self.arm_panic_hooks()?;
            }
            return Ok(());
        }
        if enabled {
            self.panic_hooks.enabled = true;
            if self.state == SessionState::Stopped
                && let Err(error) = self.arm_panic_hooks()
            {
                let _ = self.disarm_panic_hooks();
                self.panic_hooks.enabled = false;
                return Err(error);
            }
        } else {
            if self.state == SessionState::Stopped {
                self.disarm_panic_hooks()?;
            }
            self.panic_hooks.enabled = false;
        }
        Ok(())
    }

    /// Whether `address` is currently armed as a panic-entry trap.
    pub(super) fn is_panic_trap(&self, address: Address) -> bool
    {
        self.panic_hooks.is_armed_at(address)
    }

    /// Best-effort refresh of panic traps after launch, attach, or a stop.
    pub(super) fn sync_panic_hooks(&mut self)
    {
        if !self.panic_hooks.enabled || self.state != SessionState::Stopped {
            return;
        }
        if let Err(error) = self.arm_panic_hooks() {
            tracing::debug!("could not arm panic hooks: {error}");
        }
    }

    /// Scan mapped images for panic entries, drop stale hooks from unloaded images, and
    /// arm traps at every discovered entry.
    fn arm_panic_hooks(&mut self) -> Result<()>
    {
        if !self.runtime.has_panic_entries() {
            return Ok(());
        }
        // A failed image listing is no evidence that any image was unloaded: keep every
        // hook and try again at the next stop.
        let Some(entries) = self.panic_entry_addresses() else {
            return Ok(());
        };
        self.prune_stale_panic_hooks();
        for (image_load_address, address) in entries {
            if let Some(pos) = self.panic_hooks.hooks.iter().position(|hook| hook.address == address) {
                let id = self.panic_hooks.hooks[pos].id;
                self.panic_hooks.hooks[pos].image_load_address = image_load_address;
                match self.breakpoints.get(id) {
                    Some(entry) if entry.info.enabled => {}
                    Some(_) => {
                        // Re-enable if a failed detach disabled traps without clearing the
                        // process, recomputing owner from current logical breakpoints so
                        // disarm never leaves a trap armed for a disabled user breakpoint.
                        let was_private = matches!(self.panic_hooks.hooks[pos].owner, SiteOwner::Private);
                        self.enable_address_breakpoint(id)?;
                        let has_enabled_logical = self.breakpoint_at(address).is_some();
                        let has_any_logical = self.logical.iter().any(|bp| bp.site_at(address).is_some());
                        let owner = &mut self.panic_hooks.hooks[pos].owner;
                        if has_enabled_logical {
                            *owner = SiteOwner::User;
                        } else if has_any_logical || !was_private {
                            *owner = SiteOwner::Disabled;
                        } else {
                            *owner = SiteOwner::Private;
                        }
                    }
                    None => {
                        // The address entry was removed; re-take the site and record its
                        // new id and owner.
                        let (new_id, new_owner) = self.take_site(address)?;
                        let hook = &mut self.panic_hooks.hooks[pos];
                        hook.id = new_id;
                        hook.owner = new_owner;
                    }
                }
                continue;
            }
            let (id, owner) = self.take_site(address)?;
            self.panic_hooks.hooks.push(PanicHook {
                address,
                image_load_address,
                id,
                owner,
            });
        }
        Ok(())
    }

    /// Drop hooks whose image is no longer mapped (e.g. `dlclose`), without touching
    /// unmapped memory. Call only after a successful `load_images`. A hook whose image is
    /// still mapped stays even when a rescan of that image failed, so its trap is never
    /// orphaned in the debuggee's code.
    fn prune_stale_panic_hooks(&mut self)
    {
        let mapped: Vec<u64> = self.loaded_images.iter().map(|img| img.descriptor_load_address()).collect();
        let mut stale = Vec::new();
        self.panic_hooks.hooks.retain(|hook| {
            let keep = mapped.contains(&hook.image_load_address);
            if !keep {
                stale.push((hook.id, hook.address, matches!(hook.owner, SiteOwner::Private)));
            }
            keep
        });
        for (id, address, is_private) in stale {
            if is_private && self.logical.iter().all(|bp| bp.site_at(address).is_none()) {
                self.breakpoints.remove(id);
            }
        }
    }

    /// Release every armed panic trap, restoring original bytes when no user breakpoint
    /// shares the site. Hooks whose image is no longer mapped are dropped without writing
    /// to unmapped memory.
    fn disarm_panic_hooks(&mut self) -> Result<()>
    {
        let mapped_loads: Option<Vec<u64>> = self
            .load_images()
            .ok()
            .map(|()| self.loaded_images.iter().map(|img| img.descriptor_load_address()).collect());
        let hooks = std::mem::take(&mut self.panic_hooks.hooks);
        let mut remaining = Vec::new();
        let mut first_error = Ok(());
        for hook in hooks {
            if let Some(loads) = &mapped_loads
                && !loads.contains(&hook.image_load_address)
            {
                if matches!(hook.owner, SiteOwner::Private)
                    && self.logical.iter().all(|bp| bp.site_at(hook.address).is_none())
                {
                    self.breakpoints.remove(hook.id);
                }
                continue;
            }
            // `release_site` checks `is_panic_trap`; since `self.panic_hooks.hooks` is
            // empty here, `is_panic_trap` returns false and private traps are restored.
            if let Err(error) = self.release_site(hook.id, &hook.owner) {
                if first_error.is_ok() {
                    first_error = Err(error);
                }
                remaining.push(hook);
            }
        }
        self.panic_hooks.hooks = remaining;
        first_error
    }

    /// Discover panic entry `(image_load_address, entry_address)` pairs across the main
    /// executable and any mapped libraries. `None` when the image list could not be read.
    fn panic_entry_addresses(&mut self) -> Option<Vec<(u64, Address)>>
    {
        if !self.runtime.has_panic_entries() {
            return Some(Vec::new());
        }
        if let Err(error) = self.load_images() {
            tracing::debug!("no panic hooks: listing images: {error}");
            return None;
        }
        let candidates: Vec<(u64, BuildIdentity)> = self
            .loaded_images
            .iter()
            .filter(|image| image.role() == ImageRole::MainExecutable || image.has_mapping())
            .map(|image| (image.descriptor_load_address(), image.build_id()))
            .collect();

        let mut previous = std::mem::take(&mut self.panic_hooks.scanned);
        let mut kept = Vec::new();
        let mut addresses = Vec::new();
        let runtime = Arc::clone(&self.runtime);

        for (load_address, build_id) in candidates {
            if let Some(index) = previous
                .iter()
                .position(|cached| cached.load_address == load_address && same_scanned_image(cached.build_id, build_id))
            {
                let mut cached = previous.swap_remove(index);
                cached.build_id = cached.build_id.or_later(build_id);
                for &address in &cached.entries {
                    if !addresses.iter().any(|&(_, existing)| existing == address) {
                        addresses.push((load_address, address));
                    }
                }
                kept.push(cached);
                continue;
            }
            let entries = match self.scan_panic_entries(runtime.as_ref(), load_address) {
                Ok(entries) => entries,
                Err(detail) => {
                    tracing::debug!("no panic hooks in image at 0x{load_address:x}: {detail}");
                    Vec::new()
                }
            };
            for &address in &entries {
                if !addresses.iter().any(|&(_, existing)| existing == address) {
                    addresses.push((load_address, address));
                }
            }
            // Cache empty and failed scans too so `sync_panic_hooks` does not rescan on
            // every stop while the same image stays loaded.
            kept.push(ScannedImage {
                load_address,
                build_id,
                entries,
            });
        }

        self.panic_hooks.scanned = kept;
        Some(addresses)
    }

    fn scan_panic_entries(
        &mut self,
        runtime: &dyn TargetRuntime,
        load_address: u64,
    ) -> std::result::Result<Vec<Address>, String>
    {
        let mut memory = BackendTarget(self.backend.as_mut());
        let code = self.format.mapped_symbols(&mut memory, Address::new(load_address))?;
        let index = code.load(&mut memory)?;
        let mut entries = index.matching_symbols(&mut memory, &mut |name| runtime.is_panic_entry(name))?;
        entries.retain(|&address| code.contains(address));
        Ok(entries)
    }

    /// Find the first non-runtime, non-standard-library frame in `thread`'s backtrace that
    /// carries source location information: the user frame that triggered a panic.
    ///
    /// Returns `(frame_index, position)` where `frame_index` is the 0-based index into
    /// [`stack_trace_for`](Self::stack_trace_for), or `None` when no user frame with
    /// source location is found.
    ///
    /// # Errors
    ///
    /// As for [`stack_trace_for`](Self::stack_trace_for).
    pub fn panic_origin(&mut self, thread: ThreadId) -> Result<Option<(usize, SourcePosition)>>
    {
        let frames = self.stack_trace_for(thread, MAX_PANIC_FRAMES)?;
        Ok(first_user_frame(&frames, self.runtime.as_ref()))
    }

    /// Best-effort decode of the panic message from the stopped `thread`'s registers at
    /// the panic entry.
    pub(super) fn read_panic_message(&mut self, thread: ThreadId) -> Option<String>
    {
        let arch = self.arch().ok()?;
        let registers = self.backend.read_registers(thread).ok()?;
        let (data, vtable) = payload_registers(arch.architecture(), &registers)?;
        let data = arch.strip_pointer_auth(data);
        let vtable = arch.strip_pointer_auth(vtable);
        if data == Address::ZERO || vtable == Address::ZERO {
            return None;
        }

        let ptr_width = 8usize;
        let endian = RunTimeEndian::Little;
        let header = self.read_memory(vtable, 3 * ptr_width).ok()?;
        let drop_fn = arch.strip_pointer_auth(Address::new(read_u64_at(&header, 0, endian)?));
        let payload_size = read_u64_at(&header, ptr_width, endian)?;
        let payload_align = read_u64_at(&header, 2 * ptr_width, endian)?;
        if !payload_align.is_power_of_two() || payload_size == 0 || payload_size > MAX_PAYLOAD_SIZE {
            return None;
        }

        // Refresh images once so symbol-table entry lookups and DWARF type lookups see
        // every loaded image.
        let _ = self.load_images();
        self.begin_symbol_request();

        let kind = self.identify_panic_payload(vtable, drop_fn, ptr_width, endian, arch.as_ref())?;
        if kind == PanicPayloadKind::Other {
            return None;
        }

        self.decode_panic_payload(kind, data, payload_size, ptr_width, endian)
    }

    fn identify_panic_payload(
        &mut self,
        vtable: Address,
        drop_fn: Address,
        ptr_width: usize,
        endian: RunTimeEndian,
        arch: &dyn crate::arch::Arch,
    ) -> Option<PanicPayloadKind>
    {
        for slot in 0..VTABLE_METHOD_SLOTS {
            let offset = (3 + slot) as u64 * ptr_width as u64;
            let Some(address) = vtable.checked_add(offset) else {
                break;
            };
            let Ok(bytes) = self.read_memory(address, ptr_width) else {
                break;
            };
            let Some(raw_ptr) = read_u64_at(&bytes, 0, endian) else {
                break;
            };
            let method_addr = arch.strip_pointer_auth(Address::new(raw_ptr));
            if method_addr == Address::ZERO {
                continue;
            }
            if let Some(symbol) = self.symbol_table_entry_name(method_addr)
                && let Some(kind) = classify_panic_payload(symbol.display_name())
            {
                return Some(kind);
            }
        }
        // Fallback: check the drop glue symbol (slot 0) if no trait method matched.
        if drop_fn != Address::ZERO
            && let Some(symbol) = self.symbol_table_entry_name(drop_fn)
            && let Some(kind) = classify_drop_glue(symbol.display_name())
        {
            return Some(kind);
        }
        None
    }

    fn decode_panic_payload(
        &mut self,
        kind: PanicPayloadKind,
        data: Address,
        payload_size: u64,
        ptr_width: usize,
        endian: RunTimeEndian,
    ) -> Option<String>
    {
        let images = self.dwarf_images();
        match kind {
            PanicPayloadKind::StaticStr | PanicPayloadKind::Str => {
                let (types, ty, size) = find_type_in_images(&images, &["core::option::Option<&str>", "&str"])?;
                if payload_size < size {
                    return None;
                }
                let bytes = self.read_memory(data, usize::try_from(size).ok()?).ok()?;
                decode_string(&bytes, ty, &types, endian, &mut |addr, len| self.read_memory(addr, len).ok())
            }
            PanicPayloadKind::OwnedString => {
                let (types, ty, size) = find_type_in_images(
                    &images,
                    &[
                        "core::option::Option<alloc::string::String>",
                        "alloc::string::String",
                        "alloc::vec::Vec<u8, alloc::alloc::Global>",
                        "alloc::vec::Vec<u8>",
                    ],
                )?;
                if payload_size < size {
                    return None;
                }
                let bytes = self.read_memory(data, usize::try_from(size).ok()?).ok()?;
                decode_string(&bytes, ty, &types, endian, &mut |addr, len| self.read_memory(addr, len).ok())
            }
            PanicPayloadKind::FormatString => {
                let (types, ty, size) = find_type_in_images(
                    &images,
                    &[
                        "core::option::Option<alloc::string::String>",
                        "alloc::string::String",
                        "alloc::vec::Vec<u8, alloc::alloc::Global>",
                        "alloc::vec::Vec<u8>",
                    ],
                )?;
                if payload_size < size {
                    return None;
                }
                let raw_size = usize::try_from(size).ok()?;
                // `FormatStringPayload` holds `Option<String>` and `&fmt::Arguments`.
                // Probe offset 0 first (rustc's standard layout places `Option<String>`
                // before the reference), and offset `ptr_width` if a compiler orders the
                // reference first. Prefer a non-empty decoded string (whose buffer was
                // actually read and validated as UTF-8) over an empty-string candidate.
                let mut offsets = vec![0u64];
                if let Some(alt) = size.checked_add(ptr_width as u64)
                    && payload_size >= alt
                {
                    offsets.push(ptr_width as u64);
                }
                let mut empty_fallback = None;
                for offset in offsets {
                    let Some(at) = data.checked_add(offset) else {
                        continue;
                    };
                    let Ok(bytes) = self.read_memory(at, raw_size) else {
                        continue;
                    };
                    if let Some(message) =
                        decode_string(&bytes, ty, &types, endian, &mut |addr, len| self.read_memory(addr, len).ok())
                    {
                        if !message.is_empty() {
                            return Some(message);
                        }
                        if empty_fallback.is_none() {
                            empty_fallback = Some(message);
                        }
                    }
                }
                empty_fallback
            }
            PanicPayloadKind::Other => None,
        }
    }

    /// Loaded images with DWARF debug info: the main executable first, then libraries.
    fn dwarf_images(&mut self) -> Vec<Arc<BinaryImage>>
    {
        let mut images = Vec::new();
        if let Ok(main) = self.main_image() {
            images.push(main);
        }
        for (load_address, path) in self.library_images() {
            if let Some(symbols) = self.library_debug_info(load_address, &path) {
                images.push(symbols);
            }
        }
        images
    }

    /// Whether a trap at `address` belongs to an armed panic hook whose entry in
    /// `self.breakpoints` is still enabled.
    pub(super) fn panic_trap_enabled_at(&self, address: Address) -> bool
    {
        self.is_panic_trap(address)
            && self
                .breakpoints
                .id_for_kind(address, BreakpointKind::Software)
                .and_then(|id| self.breakpoints.get(id))
                .is_some_and(|entry| entry.info.enabled)
    }
}

/// Whether a cached panic-entry scan matches a currently listed image at the same load
/// address. Images with `Absent` build ids are keyed by load address across stops so
/// `sync_panic_hooks` does not rescan them on every stop.
fn same_scanned_image(cached: BuildIdentity, reported: BuildIdentity) -> bool
{
    same_build(cached, reported) || (cached == BuildIdentity::Absent && reported == BuildIdentity::Absent)
}

/// Find the first type matching one of `names` (in priority order) across `images`.
fn find_type_in_images(
    images: &[Arc<BinaryImage>],
    names: &[&str],
) -> Option<(Arc<crate::values::types::TypeTable>, crate::values::types::TypeId, u64)>
{
    for &name in names {
        for image in images {
            let Ok(types) = image.type_table() else {
                continue;
            };
            let Some(ty) = types.type_named(name) else {
                continue;
            };
            let Some(resolved) = types.get(ty) else {
                continue;
            };
            if let Some(size) = resolved.size
                && !resolved.declaration
            {
                return Some((Arc::clone(types), ty, size));
            }
        }
    }
    None
}

/// First two ABI argument registers holding `(data, vtable)` of `&mut dyn PanicPayload`.
fn payload_registers(arch: Architecture, registers: &crate::types::Registers) -> Option<(Address, Address)>
{
    match arch {
        Architecture::Arm64 => Some((
            Address::new(*registers.general.first()?),
            Address::new(*registers.general.get(1)?),
        )),
        Architecture::X86_64 | Architecture::Unknown(_) => None,
    }
}

fn read_u64_at(bytes: &[u8], offset: usize, endian: RunTimeEndian) -> Option<u64>
{
    let slice: [u8; 8] = bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
    Some(match endian {
        RunTimeEndian::Little => u64::from_le_bytes(slice),
        RunTimeEndian::Big => u64::from_be_bytes(slice),
    })
}

/// Classify the concrete payload type from a demangled `PanicPayload` trait method name,
/// such as `<std::panicking::panic_handler::FormatStringPayload as alloc::panicking::PanicPayload>::get`.
fn classify_panic_payload(demangled: &str) -> Option<PanicPayloadKind>
{
    if !demangled.starts_with('<') {
        return None;
    }
    let end = group_end(demangled)?;
    if !demangled.get(end + 1..)?.starts_with("::") {
        return None;
    }
    let qualifier = demangled.get(1..end)?;
    let separator = find_top(qualifier, " as ")?;
    let concrete = qualifier[..separator].trim();
    let trait_path = qualifier[separator + " as ".len()..].trim();
    if !trait_path.ends_with("::PanicPayload") && trait_path != "PanicPayload" {
        return None;
    }
    Some(classify_payload_type(concrete))
}

/// Classify the concrete payload type from a `drop_in_place<T>` symbol name.
fn classify_drop_glue(demangled: &str) -> Option<PanicPayloadKind>
{
    let start = demangled.find("drop_in_place<")? + "drop_in_place<".len();
    let concrete = demangled.get(start..)?.strip_suffix('>')?.trim();
    let kind = classify_payload_type(concrete);
    (kind != PanicPayloadKind::Other).then_some(kind)
}

fn classify_payload_type(concrete: &str) -> PanicPayloadKind
{
    if concrete.ends_with("::FormatStringPayload") || concrete == "FormatStringPayload" {
        return PanicPayloadKind::FormatString;
    }
    if concrete.ends_with("::StaticStrPayload") || concrete == "StaticStrPayload" {
        return PanicPayloadKind::StaticStr;
    }
    if concrete == "&str" || concrete == "&'static str" {
        return PanicPayloadKind::Str;
    }
    if concrete == "alloc::string::String" {
        return PanicPayloadKind::OwnedString;
    }
    if let Some(rest) = concrete
        .strip_suffix('>')
        .and_then(|s| s.rsplit_once("::Payload<").map(|(_, inner)| inner))
    {
        return match rest.trim() {
            "&str" | "&'static str" => PanicPayloadKind::Str,
            "alloc::string::String" => PanicPayloadKind::OwnedString,
            _ => PanicPayloadKind::Other,
        };
    }
    PanicPayloadKind::Other
}

/// The first non-runtime, non-standard-library frame in `frames` with a source file.
fn first_user_frame(frames: &[StackFrame], runtime: &dyn TargetRuntime) -> Option<(usize, SourcePosition)>
{
    frames.iter().find_map(|frame| {
        if is_runtime_or_std_frame(frame, runtime) {
            return None;
        }
        let location = frame.location.as_ref()?;
        Some((
            frame.index,
            SourcePosition {
                function: frame.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
                file: Some(normalize_path(&location.file)),
                line: location.line,
            },
        ))
    })
}

/// Whether `frame` belongs to the language runtime or Rust's standard library rather than
/// user code.
fn is_runtime_or_std_frame(frame: &StackFrame, runtime: &dyn TargetRuntime) -> bool
{
    if let Some(symbol) = &frame.symbol {
        if runtime.is_panic_entry(symbol.raw()) {
            return true;
        }
        if is_std_symbol(symbol.display_name()) {
            return true;
        }
    }
    if let Some(location) = &frame.location {
        let path = normalize_path(&location.file);
        if is_std_source_path(&path) {
            return true;
        }
    }
    false
}

fn is_std_symbol(name: &str) -> bool
{
    const PREFIXES: &[&str] = &["std::", "core::", "alloc::", "__rustc::", "panic_unwind::", "panic_abort::"];
    let inner = name.strip_prefix('<').unwrap_or(name);
    PREFIXES.iter().any(|prefix| inner.starts_with(prefix))
}

fn is_std_source_path(path: &str) -> bool
{
    path.starts_with("/rustc/")
        || path.starts_with("library/std/")
        || path.starts_with("library/core/")
        || path.starts_with("library/alloc/")
        || path.starts_with("library/panic_unwind/")
        || path.starts_with("library/panic_abort/")
        || path.contains("/library/std/src/")
        || path.contains("/library/core/src/")
        || path.contains("/library/alloc/src/")
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::runtime::mock::MockRuntime;
    use crate::types::{FrameId, FrameKind, FrameStatus, SourceLocation, SymbolLanguage, SymbolName};

    #[test]
    fn classifies_std_panic_payload_methods()
    {
        assert_eq!(
            classify_panic_payload(
                "<std::panicking::panic_handler::FormatStringPayload as alloc::panicking::PanicPayload>::get"
            ),
            Some(PanicPayloadKind::FormatString)
        );
        assert_eq!(
            classify_panic_payload(
                "<std::panicking::begin_panic_handler::FormatStringPayload as core::panic::PanicPayload>::take_box"
            ),
            Some(PanicPayloadKind::FormatString)
        );
        assert_eq!(
            classify_panic_payload(
                "<std::panicking::panic_handler::StaticStrPayload as alloc::panicking::PanicPayload>::take_box"
            ),
            Some(PanicPayloadKind::StaticStr)
        );
        assert_eq!(
            classify_panic_payload("<std::panicking::begin_panic::Payload<&str> as alloc::panicking::PanicPayload>::get"),
            Some(PanicPayloadKind::Str)
        );
        assert_eq!(
            classify_panic_payload(
                "<std::panicking::begin_panic::Payload<alloc::string::String> as alloc::panicking::PanicPayload>::get"
            ),
            Some(PanicPayloadKind::OwnedString)
        );
        assert_eq!(
            classify_panic_payload("<std::panicking::begin_panic::Payload<u64> as alloc::panicking::PanicPayload>::get"),
            Some(PanicPayloadKind::Other)
        );
        assert_eq!(
            classify_panic_payload("<&str as PanicPayload>::get"),
            Some(PanicPayloadKind::Str)
        );
        assert_eq!(
            classify_panic_payload("<alloc::string::String as PanicPayload>::get"),
            Some(PanicPayloadKind::OwnedString)
        );
        assert_eq!(
            classify_panic_payload("<std::panicking::panic_handler::FormatStringPayload as core::fmt::Display>::fmt"),
            None
        );
        assert_eq!(classify_panic_payload("plain_function"), None);
    }

    #[test]
    fn classifies_drop_glue_fallback()
    {
        assert_eq!(
            classify_drop_glue("core::ptr::drop_in_place<std::panicking::panic_handler::FormatStringPayload>"),
            Some(PanicPayloadKind::FormatString)
        );
        assert_eq!(
            classify_drop_glue("core::ptr::drop_in_place<std::panicking::panic_handler::StaticStrPayload>"),
            Some(PanicPayloadKind::StaticStr)
        );
        assert_eq!(
            classify_drop_glue("core::ptr::drop_in_place<std::panicking::begin_panic::Payload<u64>>"),
            None
        );
    }

    fn make_frame(index: usize, raw: &str, display: &str, location: Option<(&str, u32)>) -> StackFrame
    {
        let thread = ThreadId::new(1);
        StackFrame {
            id: FrameId::from_parts(
                thread,
                u32::try_from(index).unwrap_or(u32::MAX),
                0,
                Address::new(0x1000),
                Address::new(0x2000),
            ),
            thread,
            index,
            kind: FrameKind::Physical,
            pc: Address::new(0x1000),
            sp: Address::new(0x2000),
            fp: Address::new(0x2000),
            return_address: None,
            symbol: Some(SymbolName::from_debug_info(
                raw.to_owned(),
                Some(display.to_owned()),
                SymbolLanguage::Rust,
            )),
            location: location.map(|(file, line)| SourceLocation {
                file: file.to_owned(),
                line: Some(line),
                column: None,
            }),
            parameters: Vec::new(),
            status: FrameStatus::Complete,
        }
    }

    #[test]
    fn picks_first_non_std_user_frame()
    {
        let runtime = MockRuntime::new().with_panic_entry("mock_panic_entry");
        let frames = vec![
            make_frame(0, "mock_panic_entry", "mock_panic_entry", None),
            make_frame(1, "s1", "std::panicking::panic_with_hook", None),
            make_frame(
                2,
                "s2",
                "std::panicking::begin_panic<u64>",
                Some(("/rustc/abc/library/std/src/panicking.rs", 700)),
            ),
            make_frame(
                3,
                "s3",
                "<core::option::Option<i32>>::unwrap",
                Some(("library/core/src/option.rs", 100)),
            ),
            make_frame(4, "u1", "app::boom", Some(("/work/src/main.rs", 14))),
            make_frame(5, "u2", "app::main", Some(("/work/src/main.rs", 30))),
        ];
        let (index, position) = first_user_frame(&frames, &runtime).expect("user frame");
        assert_eq!(index, 4);
        assert_eq!(position.function.as_deref(), Some("app::boom"));
        assert_eq!(position.file.as_deref(), Some("/work/src/main.rs"));
        assert_eq!(position.line, Some(14));
    }
}
