//! Render Rust locks, atomics, lazily set cells, `UnsafeCell` and `Pin` as the value they
//! guard, with the state the standard library keeps beside it.
//!
//! Lock state comes from the standard library's own lock words. A `Mutex` or `RwLock`
//! built on a 32-bit wait word (`futex`), and an `RwLock` built on a tagged queue pointer,
//! show whether they are locked and how many readers are active when that can be decoded.
//! When the standard library keeps the operating system's mutex behind a lazily allocated
//! box (`pal`), the `Mutex` is `unlocked` while the box is unallocated. Once allocated,
//! its state is in the system's private layout, which the session's
//! [`TargetRuntime::system_mutex_state`] reads; without a runtime that knows the layout,
//! no lock state shows. Poisoning is the standard library's own flag and always shows.
//!
//! A lock guard shows the value it guards, reached through the guard's pointer to its
//! lock or to the value.

use gimli::RunTimeEndian;

use super::dyn_trait::{DynMetadata, is_trait_object};
use super::shared::unsized_payload_element;
use super::{
    PrettyPrinter, fat_pointer, field, manually_drop_value, raw_layout, thin_pointer, variant_for_tag, variant_payload, vec,
    word,
};
use crate::runtime::{LockState, TargetRuntime};
use crate::types::Address;
use crate::values::format::{ValueFormatter, ValueView, unsigned};
use crate::values::tree::{Children, children_of};
use crate::values::types::{BaseEncoding, Member, Type, TypeId, TypeKind, TypeTable};

const UNSAFE_CELL_NAME: &str = "core::cell::UnsafeCell<";
const ATOMIC_NAME: &str = "core::sync::atomic::Atomic";
const ATOMIC_BOOL_NAMES: &[&str] = &["core::sync::atomic::Atomic<bool>", "core::sync::atomic::AtomicBool"];
const ONCE_CELL_NAME: &str = "core::cell::once::OnceCell<";
const ONCE_LOCK_NAME: &str = "std::sync::once_lock::OnceLock<";
const PIN_NAME: &str = "core::pin::Pin<";
const MUTEX_NAMES: &[&str] = &[
    "std::sync::poison::mutex::Mutex<",
    "std::sync::nonpoison::mutex::Mutex<",
    "std::sync::mutex::Mutex<",
];
const RW_LOCK_NAMES: &[&str] = &[
    "std::sync::poison::rwlock::RwLock<",
    "std::sync::nonpoison::rwlock::RwLock<",
    "std::sync::rwlock::RwLock<",
];
const MUTEX_GUARD_NAMES: &[&str] = &[
    "std::sync::poison::mutex::MutexGuard<",
    "std::sync::nonpoison::mutex::MutexGuard<",
    "std::sync::mutex::MutexGuard<",
];
const READ_GUARD_NAMES: &[&str] = &[
    "std::sync::poison::rwlock::RwLockReadGuard<",
    "std::sync::nonpoison::rwlock::RwLockReadGuard<",
    "std::sync::rwlock::RwLockReadGuard<",
];
const WRITE_GUARD_NAMES: &[&str] = &[
    "std::sync::poison::rwlock::RwLockWriteGuard<",
    "std::sync::nonpoison::rwlock::RwLockWriteGuard<",
    "std::sync::rwlock::RwLockWriteGuard<",
];

// A `Once` keeps its state in the low two bits of its state word.
const ONCE_STATE_MASK: u64 = 0b11;
const ONCE_COMPLETE: u64 = 0;
const ONCE_RUNNING: u64 = 1;
const ONCE_POISONED: u64 = 2;

// A 32-bit wait-word `RwLock` counts readers in its low 30 bits; all ones is write-locked.
const FUTEX_RW_MASK: u64 = (1 << 30) - 1;
// A queue `RwLock` tags its state pointer. Without queued waiters the bits above the tags
// count readers in units of `QUEUE_SINGLE`.
const QUEUE_LOCKED: u64 = 1;
const QUEUE_QUEUED: u64 = 1 << 1;
const QUEUE_HELD_WITH_WAITERS: u64 = QUEUE_LOCKED | QUEUE_QUEUED;
const QUEUE_SINGLE: u64 = 1 << 4;
const QUEUE_TAGS: u64 = QUEUE_SINGLE - 1;
const QUEUE_RWLOCK_NAME: &str = "std::sys::sync::rwlock::queue::RwLock";
const QUEUE_NODE_NAME: &str = "std::sys::sync::rwlock::queue::Node";
const MAX_QUEUE_NODES: usize = 64;
const MAX_QUEUE_NODE_BYTES: u64 = 256;
// A writer taking over a queue may leave the previous tail's address in the
// current tail's next word. Keep pointer-sized values out of the reader count.
const MAX_QUEUED_READERS: u64 = u16::MAX as u64;
// Larger than any system mutex object, so a corrupt size cannot cause a large read.
const MAX_SYSTEM_MUTEX_BYTES: u64 = 256;

fn has_prefix(ty: &Type, prefix: &str) -> bool
{
    ty.name.as_deref().is_some_and(|name| name.starts_with(prefix))
}

fn has_any_prefix(ty: &Type, prefixes: &[&str]) -> bool
{
    prefixes.iter().any(|prefix| has_prefix(ty, prefix))
}

fn type_named(value: ValueView<'_>, types: &TypeTable, prefix: &str) -> bool
{
    types
        .get(types.strip_aliases(value.ty))
        .is_some_and(|ty| has_prefix(&ty, prefix))
}

/// The `value` an `UnsafeCell` wraps.
fn unsafe_cell_value<'a>(cell: ValueView<'a>, types: &TypeTable) -> Option<ValueView<'a>>
{
    let ty = types.get(types.strip_aliases(cell.ty))?;
    cell.member(unsafe_cell_member(&ty)?, types)
}

fn unsafe_cell_member(ty: &Type) -> Option<&Member>
{
    if !has_prefix(ty, UNSAFE_CELL_NAME) {
        return None;
    }
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    let [value] = layout.members.as_slice() else {
        return None;
    };
    (value.name.as_deref() == Some("value") && value.offset == Some(0) && value.bit_size.is_none()).then_some(value)
}

/// The stored primitive of an atomic: the sole field's `UnsafeCell`, without the
/// alignment newtype recent standard libraries wrap it in.
fn atomic_storage<'a>(atomic: ValueView<'a>, types: &TypeTable) -> Option<ValueView<'a>>
{
    let ty = types.get(types.strip_aliases(atomic.ty))?;
    if !has_prefix(&ty, ATOMIC_NAME) {
        return None;
    }
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    let [member] = layout.members.as_slice() else {
        return None;
    };
    let stored = unsafe_cell_value(atomic.member(member, types)?, types)?;
    let aligned = types.get(types.strip_aliases(stored.ty))?;
    if let TypeKind::Struct(newtype) = &aligned.kind
        && let [inner] = newtype.members.as_slice()
        && inner.name.as_deref() == Some("__0")
    {
        return stored.member(inner, types);
    }
    Some(stored)
}

fn atomic_word(atomic: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<u64>
{
    let storage = atomic_storage(atomic, types)?;
    let ty = types.get(types.strip_aliases(storage.ty))?;
    if !matches!(
        ty.kind,
        TypeKind::Base(BaseEncoding::Unsigned | BaseEncoding::UnsignedChar | BaseEncoding::Boolean) | TypeKind::Pointer(_)
    ) {
        return None;
    }
    word(storage.bytes, endian)
}

fn atomic_bool(atomic: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<bool>
{
    match atomic_word(atomic, types, endian)? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub(super) struct UnsafeCellPrinter;

impl PrettyPrinter for UnsafeCellPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_prefix(ty, UNSAFE_CELL_NAME)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        match unsafe_cell_value(value, formatter.types()) {
            Some(inner) => formatter.format(inner),
            None => raw_layout(value, formatter),
        }
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let inner = unsafe_cell_value(value, formatter.types())?;
        children_of(inner, formatter)
    }
}

pub(super) struct AtomicPrinter;

impl PrettyPrinter for AtomicPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_prefix(ty, ATOMIC_NAME)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let Some(storage) = atomic_storage(value, types) else {
            return raw_layout(value, formatter);
        };
        let is_bool = types
            .get(types.strip_aliases(value.ty))
            .is_some_and(|ty| ty.name.as_deref().is_some_and(|name| ATOMIC_BOOL_NAMES.contains(&name)));
        if !is_bool {
            return formatter.format(storage);
        }
        if storage.bytes.len() != 1 {
            return raw_layout(value, formatter);
        }
        match unsigned(storage.bytes, formatter.endian()) {
            Some(0) => "false".to_owned(),
            Some(1) => "true".to_owned(),
            _ => formatter.unavailable("invalid bool"),
        }
    }
}

pub(super) struct PinPrinter;

impl PrettyPrinter for PinPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_prefix(ty, PIN_NAME)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        match field(value, "pointer", formatter.types()) {
            Some(pointer) => formatter.format(pointer),
            None => raw_layout(value, formatter),
        }
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let pointer = field(value, "pointer", formatter.types())?;
        children_of(pointer, formatter)
    }
}

pub(super) struct OnceCellPrinter;

impl PrettyPrinter for OnceCellPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_prefix(ty, ONCE_CELL_NAME) || has_prefix(ty, ONCE_LOCK_NAME)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let state = if type_named(value, types, ONCE_CELL_NAME) {
            once_cell_state(value, types, formatter.endian()).map(|state| ("OnceCell", state))
        } else {
            once_lock_state(value, types, formatter.endian()).map(|state| ("OnceLock", state))
        };
        let Some((name, state)) = state else {
            return raw_layout(value, formatter);
        };
        let shown = match state {
            Once::Set(inner) => formatter.format(inner),
            Once::Uninit => "<uninit>".to_owned(),
            Once::Running => "<initializing>".to_owned(),
            Once::Poisoned => "<poisoned>".to_owned(),
        };
        format!("{name}({shown})")
    }

    // The value of a set cell, for a query; a tree shows the cell as a leaf.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let state = if type_named(value, types, ONCE_CELL_NAME) {
            once_cell_state(value, types, formatter.endian())
        } else {
            once_lock_state(value, types, formatter.endian())
        };
        match state? {
            Once::Set(inner) => Some(Children::inside(inner)),
            Once::Uninit | Once::Running | Once::Poisoned => None,
        }
    }
}

enum Once<'a>
{
    Set(ValueView<'a>),
    Uninit,
    Running,
    Poisoned,
}

/// `OnceCell { inner: UnsafeCell<Option<T>> }`.
fn once_cell_state<'a>(value: ValueView<'a>, types: &TypeTable, endian: RunTimeEndian) -> Option<Once<'a>>
{
    let option = unsafe_cell_value(field(value, "inner", types)?, types)?;
    Some(option_payload(option, types, endian)?.map_or(Once::Uninit, Once::Set))
}

/// `OnceLock { once: Once { inner: <state word> }, value: UnsafeCell<MaybeUninit<T>> }`.
fn once_lock_state<'a>(value: ValueView<'a>, types: &TypeTable, endian: RunTimeEndian) -> Option<Once<'a>>
{
    let once = field(field(value, "once", types)?, "inner", types)?;
    let state = field(once, "state_and_queue", types).or_else(|| field(once, "state_and_queued", types))?;
    Some(match atomic_word(state, types, endian)? & ONCE_STATE_MASK {
        ONCE_COMPLETE => {
            let uninit = unsafe_cell_value(field(value, "value", types)?, types)?;
            let manually_drop = union_field(uninit, "value", types)?;
            Once::Set(manually_drop_value(manually_drop, types)?)
        }
        ONCE_RUNNING => Once::Running,
        ONCE_POISONED => Once::Poisoned,
        _ => Once::Uninit,
    })
}

fn union_field<'a>(value: ValueView<'a>, name: &str, types: &TypeTable) -> Option<ValueView<'a>>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    let TypeKind::Union(layout) = &ty.kind else {
        return None;
    };
    value.member(layout.member(name)?, types)
}

/// `Some(payload)` or `None` of a `core::option::Option`; `None` when the value is not one
/// or its variant cannot be read.
fn option_payload<'a>(value: ValueView<'a>, types: &TypeTable, endian: RunTimeEndian) -> Option<Option<ValueView<'a>>>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    if !has_prefix(&ty, "core::option::Option<") {
        return None;
    }
    let TypeKind::Enum(layout) = &ty.kind else {
        return None;
    };
    let tag = layout
        .discriminant
        .as_ref()
        .and_then(|discriminant| value.member(discriminant, types))
        .map(|tag| tag.bytes);
    let variant = variant_for_tag(layout, tag, types, endian).ok()?;
    match variant.name.as_deref()? {
        "None" => Some(None),
        "Some" => {
            let payload = variant_payload(variant, ty.name.as_deref(), types)?;
            let [inner] = payload.fields() else {
                return None;
            };
            Some(Some(value.member(payload.member, types)?.member(inner, types)?))
        }
        _ => None,
    }
}

/// Renders `Mutex` and `RwLock`. The session's printer list holds one with its
/// [`TargetRuntime`]; the default registry's has none.
pub(crate) struct LockPrinter<'a>
{
    runtime: Option<&'a dyn TargetRuntime>,
}

impl<'a> LockPrinter<'a>
{
    pub(super) const WITHOUT_RUNTIME: LockPrinter<'static> = LockPrinter { runtime: None };

    /// A printer that asks `runtime` about system mutexes.
    pub(crate) fn with_runtime(runtime: &'a dyn TargetRuntime) -> Self
    {
        Self { runtime: Some(runtime) }
    }
}

impl PrettyPrinter for LockPrinter<'_>
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_any_prefix(ty, MUTEX_NAMES) || has_any_prefix(ty, RW_LOCK_NAMES)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let endian = formatter.endian();
        let is_mutex = types
            .get(types.strip_aliases(value.ty))
            .is_some_and(|ty| has_any_prefix(&ty, MUTEX_NAMES));
        let Some(LockLayout { inner, data, poisoned }) = lock_layout(value, types, endian) else {
            return raw_layout(value, formatter);
        };
        let lock = if is_mutex {
            self.mutex_state(inner, formatter)
        } else {
            rw_lock_state(inner, formatter)
        };
        // A poisoned lock is usually free again: its holder panicked and released it.
        let mut states: Vec<String> = lock.into_iter().filter(|state| !(poisoned && state == "unlocked")).collect();
        if poisoned {
            states.push("poisoned".to_owned());
        }
        let name = if is_mutex { "Mutex" } else { "RwLock" };
        let data = formatter.format(data);
        if states.is_empty() {
            format!("{name} {data}")
        } else {
            format!("{name}({}) {data}", states.join(", "))
        }
    }

    // The value a lock guards, for a query; a tree shows the lock as a leaf.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let layout = lock_layout(value, types, formatter.endian())?;
        unsafe_cell_value(layout.data, types).map(Children::inside)
    }
}

/// The parts of a `Mutex` or `RwLock`.
struct LockLayout<'a>
{
    /// The system's or the standard library's own lock.
    inner: ValueView<'a>,
    /// The `UnsafeCell` around the guarded value.
    data: ValueView<'a>,
    poisoned: bool,
}

fn lock_layout<'a>(value: ValueView<'a>, types: &TypeTable, endian: RunTimeEndian) -> Option<LockLayout<'a>>
{
    let data = field(value, "data", types)?;
    unsafe_cell_value(data, types)?;
    Some(LockLayout {
        inner: field(value, "inner", types)?,
        data,
        poisoned: poison_flag_set(field(value, "poison", types), types, endian)?,
    })
}

/// Whether a lock's `poison` flag is set; `None` when it cannot be read.
fn poison_flag_set(flag: Option<ValueView<'_>>, types: &TypeTable, endian: RunTimeEndian) -> Option<bool>
{
    // A lock without a poison flag (the `nonpoison` locks), or with a flag that has no
    // `failed` field (a standard library built to abort on panic), is never poisoned.
    let Some(flag) = flag else {
        return Some(false);
    };
    match field(flag, "failed", types) {
        None => Some(false),
        Some(failed) => atomic_bool(failed, types, endian),
    }
}

fn has_member(value: ValueView<'_>, name: &str, types: &TypeTable) -> bool
{
    types
        .get(types.strip_aliases(value.ty))
        .is_some_and(|ty| matches!(&ty.kind, TypeKind::Struct(layout) if layout.member(name).is_some()))
}

impl LockPrinter<'_>
{
    fn mutex_state(&self, inner: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<String>
    {
        let types = formatter.types();
        let endian = formatter.endian();
        if let Some(futex) = field(inner, "futex", types) {
            return match atomic_word(futex, types, endian)? {
                0 => Some("unlocked".to_owned()),
                1 | 2 => Some("locked".to_owned()),
                _ => None,
            };
        }
        // The boxed system mutex is allocated the first time the lock is taken.
        let boxed = field(field(inner, "pal", types)?, "ptr", types)?;
        let address = atomic_word(boxed, types, endian)?;
        if address == 0 {
            return Some("unlocked".to_owned());
        }
        let runtime = self.runtime?;
        let storage = atomic_storage(boxed, types)?;
        let TypeKind::Pointer(pointer) = &types.get(types.strip_aliases(storage.ty))?.kind else {
            return None;
        };
        let size = types.get(pointer.pointee?)?.size?;
        if size > MAX_SYSTEM_MUTEX_BYTES {
            return None;
        }
        let address = Address::new(address);
        let bytes = formatter.read_memory(address, usize::try_from(size).ok()?).ok()?;
        Some(
            match runtime.system_mutex_state(address, &bytes)? {
                LockState::Unlocked => "unlocked",
                LockState::Locked => "locked",
            }
            .to_owned(),
        )
    }
}

/// Renders the value held by a `MutexGuard`, `RwLockReadGuard` or `RwLockWriteGuard`.
/// A `MutexGuard` includes a poison marker when its mutex is poisoned.
pub(super) struct GuardPrinter;

impl PrettyPrinter for GuardPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        has_any_prefix(ty, MUTEX_GUARD_NAMES)
            || has_any_prefix(ty, READ_GUARD_NAMES)
            || has_any_prefix(ty, WRITE_GUARD_NAMES)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some((name, poisoned, data)) = guard_data(value, formatter) else {
            return raw_layout(value, formatter);
        };
        let data = data.format(formatter);
        if poisoned {
            format!("{name}(poisoned) {data}")
        } else {
            format!("{name} {data}")
        }
    }

    // The guarded value, for a query; a tree shows the guard as a leaf.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (_, _, data) = guard_data(value, formatter)?;
        let children = match data.metadata {
            PointerMetadata::Thin => Children::pointee(data.ty, data.address),
            PointerMetadata::Length(len) => Children::contiguous(data.address, len, data.ty, formatter.types()),
            PointerMetadata::Vtable(_) => None,
        };
        children.map(Children::for_query)
    }
}

/// The guard's name, whether its mutex is poisoned, and the value it guards.
fn guard_data(value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<(&'static str, bool, GuardPointer)>
{
    let ty = formatter.types().get(formatter.types().strip_aliases(value.ty))?;
    if has_any_prefix(&ty, READ_GUARD_NAMES) {
        let data = read_guard_data(value, formatter.types(), formatter.endian())?;
        return Some(("RwLockReadGuard", false, data));
    }
    let is_mutex = has_any_prefix(&ty, MUTEX_GUARD_NAMES);
    let name = if is_mutex { "MutexGuard" } else { "RwLockWriteGuard" };
    guarded_lock(value, is_mutex, formatter).map(|(poisoned, data)| (name, poisoned, data))
}

enum PointerMetadata
{
    Thin,
    Length(u64),
    Vtable(DynMetadata),
}

struct GuardPointer
{
    address: Address,
    ty: TypeId,
    metadata: PointerMetadata,
}

impl GuardPointer
{
    fn from_pointer(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<Self>
    {
        let (address, ty, metadata) = if let Some((address, ty)) = thin_pointer(value, types, endian) {
            (address, ty, PointerMetadata::Thin)
        } else if let Some((address, len, ty)) = fat_pointer(value, types, endian) {
            (address, ty, PointerMetadata::Length(len))
        } else {
            let (address, ty, metadata) = DynMetadata::from_pointer(value, types, endian)?;
            (address, ty, PointerMetadata::Vtable(metadata))
        };
        Some(Self { address, ty, metadata })
    }

    fn format(self, formatter: &mut ValueFormatter<'_>) -> String
    {
        match self.metadata {
            PointerMetadata::Thin => formatter.format_at(self.ty, self.address),
            PointerMetadata::Length(len) => vec::format_elements(self.address, len, self.ty, formatter),
            PointerMetadata::Vtable(metadata) => metadata.format_at(self.address, self.ty, formatter),
        }
    }
}

/// The value a read guard's `data: NonNull<T>` points at.
fn read_guard_data(guard: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<GuardPointer>
{
    let pointer = field(field(guard, "data", types)?, "pointer", types)?;
    let data = GuardPointer::from_pointer(pointer, types, endian)?;
    let is_supported = match data.metadata {
        PointerMetadata::Thin => true,
        PointerMetadata::Length(_) => type_named(pointer, types, "*const [") || type_named(pointer, types, "*mut ["),
        PointerMetadata::Vtable(_) => types.get(types.strip_aliases(data.ty)).is_some_and(|ty| is_trait_object(&ty)),
    };
    is_supported.then_some(data)
}

/// Follows a guard's `lock` reference to its data and checks for mutex poisoning.
fn guarded_lock(guard: ValueView<'_>, is_mutex: bool, formatter: &mut ValueFormatter<'_>) -> Option<(bool, GuardPointer)>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let mut pointer = GuardPointer::from_pointer(field(guard, "lock", types)?, types, endian)?;
    let lock_ty = types.get(types.strip_aliases(pointer.ty))?;
    let lock_names = if is_mutex { MUTEX_NAMES } else { RW_LOCK_NAMES };
    if !has_any_prefix(&lock_ty, lock_names) || pointer.address == Address::ZERO {
        return None;
    }
    let TypeKind::Struct(layout) = &lock_ty.kind else {
        return None;
    };
    let data = layout.member("data")?;
    if data.bit_size.is_some() {
        return None;
    }
    let cell = types.get(types.strip_aliases(data.ty?))?;
    pointer.ty = unsafe_cell_member(&cell)?.ty?;
    let mut offset = data.offset?;
    let payload = types.get(types.strip_aliases(pointer.ty))?;
    match &pointer.metadata {
        PointerMetadata::Thin => {}
        PointerMetadata::Length(_) => {
            // Only `[T]` payloads; `str` and wrapper structs show raw fields.
            let args = lock_names
                .iter()
                .find_map(|prefix| lock_ty.name.as_deref()?.strip_prefix(prefix))?;
            if !args.starts_with('[') {
                return None;
            }
            pointer.ty = unsized_payload_element(pointer.ty, args, types)?;
        }
        PointerMetadata::Vtable(metadata) => {
            if !is_trait_object(&payload) {
                return None;
            }
            // DWARF gives the tail offset at the trait object's minimum alignment.
            // Round it up to the alignment of the concrete type in this allocation.
            let mut read = |address, len| formatter.read_memory(address, len).map_err(|error| error.to_string());
            offset = offset.checked_next_multiple_of(metadata.alignment(endian, &mut read)?)?;
        }
    }
    let address = pointer.address;
    pointer.address = address.checked_add(offset)?;
    // Read the mutex flag separately so the data read stays subject to the formatter's limits.
    let poisoned = if is_mutex && let Some(flag) = layout.member("poison") {
        let flag_ty = flag.ty?;
        let flag_address = address.checked_add(flag.offset?)?;
        let size = usize::try_from(formatter.types().get(flag_ty)?.size?).ok()?;
        let bytes = formatter.read_memory(flag_address, size).ok()?;
        let view = ValueView {
            ty: flag_ty,
            bytes: &bytes,
            address: Some(flag_address),
        };
        poison_flag_set(Some(view), formatter.types(), endian)?
    } else {
        false
    };
    Some((poisoned, pointer))
}

fn rw_lock_state(inner: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<String>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let state = field(inner, "state", types)?;
    let raw = atomic_word(state, types, endian)?;
    if has_member(inner, "writer_notify", types) {
        return Some(futex_rw_lock_state(raw));
    }
    let storage = atomic_storage(state, types)?;
    if !matches!(types.get(types.strip_aliases(storage.ty))?.kind, TypeKind::Pointer(_)) {
        return None;
    }
    Some(queue_rw_lock_state(inner, raw, storage.bytes.len(), formatter))
}

fn futex_rw_lock_state(raw: u64) -> String
{
    match raw & FUTEX_RW_MASK {
        0 => "unlocked".to_owned(),
        FUTEX_RW_MASK => "write-locked".to_owned(),
        readers => format!("readers: {readers}"),
    }
}

fn queue_rw_lock_state(inner: ValueView<'_>, raw: u64, word_size: usize, formatter: &mut ValueFormatter<'_>) -> String
{
    let head = raw & !QUEUE_TAGS;
    let tags = raw & QUEUE_TAGS;
    match tags {
        0 if head == 0 => "unlocked".to_owned(),
        QUEUE_LOCKED if head == 0 => "write-locked".to_owned(),
        QUEUE_LOCKED => format!("readers: {}", head / QUEUE_SINGLE),
        QUEUE_QUEUED if head != 0 => "unlocked".to_owned(),
        QUEUE_HELD_WITH_WAITERS => match queued_readers(inner, formatter, head, word_size) {
            Some(0) => "write-locked".to_owned(),
            Some(readers) => format!("readers: {readers}"),
            None => "locked".to_owned(),
        },
        // QUEUE_LOCKED and DOWNGRADED mark transitions where links may be changing.
        _ => "locked".to_owned(),
    }
}

enum QueueNodeLayout
{
    Dwarf
    {
        ty: TypeId,
        size: usize,
    },
    PointerWords,
}

impl QueueNodeLayout
{
    fn find(inner: ValueView<'_>, word_size: usize, types: &TypeTable) -> Option<Self>
    {
        if types.get(types.strip_aliases(inner.ty))?.name.as_deref() != Some(QUEUE_RWLOCK_NAME) {
            return None;
        }
        if let Some(ty) = types.type_named(QUEUE_NODE_NAME) {
            let size = types.get(ty)?.size?;
            if size > MAX_QUEUE_NODE_BYTES {
                return None;
            }
            return Some(Self::Dwarf {
                ty,
                size: usize::try_from(size).ok()?,
            });
        }

        // Distribution builds can omit private std DWARF. The known 64-bit
        // queue layout starts with next, prev, and tail, each one pointer word.
        (word_size == 8).then_some(Self::PointerWords)
    }

    fn read_links(&self, address: u64, word_size: usize, formatter: &mut ValueFormatter<'_>) -> Option<(u64, u64)>
    {
        let address = Address::new(address);
        let endian = formatter.endian();
        match *self {
            Self::Dwarf { ty, size } => {
                let bytes = formatter.read_memory(address, size).ok()?;
                let node = ValueView {
                    ty,
                    bytes: &bytes,
                    address: Some(address),
                };
                let types = formatter.types();
                let link = |name| {
                    let link = field(node, name, types)?;
                    let atomic = field(link, "__0", types).unwrap_or(link);
                    let pointer = atomic_storage(atomic, types)?;
                    let (address, pointee) = thin_pointer(pointer, types, endian)?;
                    let pointee = types.get(types.strip_aliases(pointee))?;
                    (pointer.bytes.len() == word_size && pointee.name.as_deref() == Some(QUEUE_NODE_NAME))
                        .then_some(address.value())
                };
                Some((link("next")?, link("tail")?))
            }
            Self::PointerWords => {
                let bytes = formatter.read_memory(address, 24).ok()?;
                Some((word(&bytes[..8], endian)?, word(&bytes[16..], endian)?))
            }
        }
    }
}

fn queued_readers(inner: ValueView<'_>, formatter: &mut ValueFormatter<'_>, head: u64, word_size: usize) -> Option<u64>
{
    let layout = QueueNodeLayout::find(inner, word_size, formatter.types())?;
    let mut visited = [0; MAX_QUEUE_NODES];
    let mut address = head;
    let mut followed_cache = false;
    for index in 0..MAX_QUEUE_NODES {
        if address == 0 || address & QUEUE_TAGS != 0 || visited[..index].contains(&address) {
            return None;
        }
        visited[index] = address;
        let (next, tail) = layout.read_links(address, word_size, formatter)?;

        // The original tail caches itself. Its next word holds the encoded
        // reader count, or zero for a writer. A handoff may leave a stale link
        // in its place, so accept only counts in a plausible range.
        if tail == address {
            let readers = next / QUEUE_SINGLE;
            return (next & QUEUE_TAGS == 0 && readers <= MAX_QUEUED_READERS && !visited[..=index].contains(&next))
                .then_some(readers);
        }
        if followed_cache || next == 0 || next & QUEUE_TAGS != 0 || visited[..=index].contains(&next) {
            return None;
        }
        followed_cache = tail != 0;
        address = if followed_cache { tail } else { next };
    }
    None
}
