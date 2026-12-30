//! Stable Tokio 1.23+ tasks, read from target memory with the program's DWARF types.
//!
//! Every task of a Tokio runtime is on one intrusive list its scheduler owns: an
//! `OwnedTasks` (multi-thread and current-thread schedulers) or a `LocalOwnedTasks` (a
//! `LocalSet`). From Tokio 1.35 an `OwnedTasks` is sharded into several lists; before, it
//! is one list, as a `LocalOwnedTasks` still is. Which of the two a program has is decided
//! by the fields its debug information names, never by a version. Each list links task headers
//! (`tokio::runtime::task::core::Header`) through pointers in the task's trailer, which
//! sits `Vtable::trailer_offset` bytes after the header. The header holds the state word
//! and the vtable; the vtable also gives where the task id is (`id_offset`) and the
//! function that polls the task (`raw::poll<T, S>`), whose DWARF type parameters name the
//! future type `T` and the scheduler `S`. The task's memory is a `Cell<T, S>`, and its
//! `Stage<T>` holds the future while it runs.
//!
//! No list is reachable from a static, so discovery starts at the stack: the arguments
//! and locals of each `tokio::runtime::` frame (a worker's `Arc<Worker>`, `block_on`'s
//! handle, a `LocalSet`) are searched breadth-first, through fields and pointers, for the
//! lists. A thread is polling a task when one of its frames is `raw::poll` for that
//! task's header.
//!
//! Only names and offsets from DWARF are used, never Tokio's source layout, so the reader
//! follows any Tokio from [`OLDEST_TOKIO`] whose types it can find; nothing here needs
//! `tokio_unstable`. A task before it has no id in its memory (`Vtable::id_offset`), so
//! such a program gets a diagnostic naming that version, and no tasks.
//! When Tokio was built with it, each task also gets where it was spawned
//! (`super::tokio_unstable`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gimli::RunTimeEndian;

use super::tokio_unstable::SpawnLayout;
use super::{AsyncRuntime, AsyncTask, AsyncTaskState, AsyncTasks, Target, TaskFuture, TaskTarget};
use crate::symbols::BinaryImage;
use crate::types::{Address, ThreadId};
use crate::values::format::ValueFormatter;
use crate::values::path::{Path, Place, Storage, evaluate};
use crate::values::pretty::coroutine_function;
use crate::values::tree::{self, ChildKind, MAX_PAGE};
use crate::values::types::{TypeId, TypeKind, TypeTable};

/// Stable Tokio 1.23 and newer 1.x: multi-thread and current-thread runtimes and `LocalSet`s.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tokio;

/// The oldest Tokio whose tasks are read: the first whose task vtable says where the task
/// id is (`Vtable::id_offset`).
const OLDEST_TOKIO: &str = "1.23";

const HEADER: &str = "tokio::runtime::task::core::Header";
const VTABLE: &str = "tokio::runtime::task::raw::Vtable";
const TRAILER: &str = "tokio::runtime::task::core::Trailer";
const OWNED_TASKS: &str = "tokio::runtime::task::list::OwnedTasks<";
const LOCAL_OWNED_TASKS: &str = "tokio::runtime::task::list::LocalOwnedTasks<";
const CELL: &str = "tokio::runtime::task::core::Cell";
const STAGE: &str = "tokio::runtime::task::core::Stage<";
/// The function that polls a task: `tokio::runtime::task::raw::poll::<T, S>`.
const RAW_POLL: &str = "tokio::runtime::task::raw::poll";
/// Frames whose variables can hold a runtime's handle.
const RUNTIME_FRAME: &str = "tokio::runtime::";

/// Task state bits (`tokio::runtime::task::state`).
const RUNNING: u64 = 0b0001;
const COMPLETE: u64 = 0b0010;
const NOTIFIED: u64 = 0b0100;

/// The most frames of one thread searched for runtimes.
const MAX_FRAMES: usize = 256;
/// The most values the search for task lists visits per image.
const MAX_VISITS: usize = 20_000;
/// How many fields and pointers deep the search follows a frame's variables.
const MAX_DEPTH: u8 = 12;
/// The most tasks read from one list: a bound on a corrupt or cyclic list.
const MAX_TASKS: usize = 1 << 20;
/// The most shards of an `OwnedTasks`.
const MAX_SHARDS: u64 = 1 << 16;
/// How many structs deep a member is looked for by name. The deepest is the `head` of the one
/// list of Tokio 1.29 to 1.34, seven down: `OwnedTasks`, a `Mutex` in two wrappers and an
/// `UnsafeCell`, the counted list in it, and the list in that.
const MEMBER_DEPTH: usize = 8;

/// Type prefixes the search for task lists does not enter: they hold no list, and some
/// (drivers, the blocking pool, synchronization primitives) are large.
static PRUNED: [&str; 14] = [
    "tokio::runtime::task::",
    "tokio::runtime::io::",
    "tokio::runtime::time::",
    "tokio::runtime::driver::",
    "tokio::runtime::blocking::",
    "tokio::runtime::signal::",
    "tokio::runtime::process::",
    "tokio::runtime::metrics::",
    "tokio::sync::",
    "tokio::util::",
    "core::fmt::",
    "core::task::wake::",
    "std::thread::",
    "alloc::string::String",
];

impl AsyncRuntime for Tokio
{
    fn name(&self) -> &'static str
    {
        "tokio"
    }

    fn discover(&self, target: &mut TaskTarget<'_>) -> Option<AsyncTasks>
    {
        let target = target.target();
        let linked: Vec<Arc<BinaryImage>> = target
            .images()
            .into_iter()
            .filter(|image| image.types().is_ok_and(|types| types.type_named(HEADER).is_some()))
            .collect();
        if linked.is_empty() {
            return None;
        }
        let stacks = read_stacks(target, &linked);
        let mut tasks = Vec::new();
        let mut unreadable = 0usize;
        let mut lists = 0usize;
        let mut too_old = false;
        for image in &linked {
            let Ok(types) = image.types() else {
                continue;
            };
            if predates_oldest(types) {
                too_old = true;
                continue;
            }
            let roots: Vec<Place> = stacks
                .roots
                .iter()
                .filter(|(id, _)| *id == image.id())
                .map(|(_, place)| place.clone())
                .collect();
            if roots.is_empty() {
                continue;
            }
            let found = find_task_lists(target, image, roots);
            lists += found.len();
            let Some(layout) = Layout::read(types) else {
                unreadable += found.len();
                continue;
            };
            let mut reader = TaskReader {
                target: &mut *target,
                image,
                types,
                layout,
                endian: image.endian(),
                pointer: usize::from(image.pointer_size()),
                futures: HashMap::new(),
                running: &stacks.running,
            };
            for list in found {
                let Some(heads) = reader.list_heads(&list) else {
                    unreadable += 1;
                    continue;
                };
                let mut whole = true;
                for head in heads {
                    whole &= reader.walk(head, &mut tasks);
                }
                if !whole {
                    unreadable += 1;
                }
            }
        }
        let mut seen = HashSet::new();
        tasks.retain(|task: &AsyncTask| seen.insert(task.address));
        let diagnostic = if too_old {
            Some(format!(
                "the program links a Tokio older than {OLDEST_TOKIO}, the oldest version whose tasks Ferros can read"
            ))
        } else if lists == 0 {
            Some("Tokio is linked into the program, but no thread's stack holds a running Tokio runtime".to_owned())
        } else if unreadable > 0 {
            Some(format!("{unreadable} Tokio task list(s) could not be read in full"))
        } else {
            None
        };
        Some(AsyncTasks {
            runtime: Some(self.name()),
            tasks,
            diagnostic,
        })
    }
}

// ---- Stacks ----
/// What the threads' stacks say about Tokio.
struct Stacks
{
    /// Variables of runtime frames, by the image that types them.
    roots: Vec<(crate::symbols::ImageId, Place)>,
    /// Which thread polls the task at each header address.
    running: HashMap<u64, ThreadId>,
}

fn read_stacks(target: &mut dyn Target, linked: &[Arc<BinaryImage>]) -> Stacks
{
    let mut stacks = Stacks {
        roots: Vec::new(),
        running: HashMap::new(),
    };
    for thread in target.threads() {
        let functions = target.frame_functions(thread);
        for (index, function) in functions.iter().enumerate().take(MAX_FRAMES) {
            let Some(function) = function.as_deref() else {
                continue;
            };
            if !function.contains(RUNTIME_FRAME) {
                continue;
            }
            let polls = function.contains(RAW_POLL);
            for value in target.frame_values(thread, index) {
                if !linked.iter().any(|image| image.id() == value.image.id()) {
                    continue;
                }
                if polls && value.name == "ptr" {
                    // `raw::poll(ptr: NonNull<Header>)`: the innermost poll of a header wins.
                    if let Some(header) = place_word(&value.place, &value.image) {
                        stacks.running.entry(header).or_insert(thread);
                    }
                }
                stacks.roots.push((value.image.id(), value.place));
            }
        }
    }
    stacks
}

/// The pointer-sized word a place's bytes start with.
fn place_word(place: &Place, image: &BinaryImage) -> Option<u64>
{
    match &place.storage {
        Storage::Bytes(bytes, _) => word(bytes, 0, usize::from(image.pointer_size()), image.endian()),
        Storage::Memory(_) => None,
    }
}

// ---- Finding task lists ----
/// A task list in target memory: an `OwnedTasks` or a `LocalOwnedTasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TaskList
{
    address: Address,
    ty: TypeId,
}

/// The task lists reachable from `roots` through fields and pointers, each once.
fn find_task_lists(target: &mut dyn Target, image: &Arc<BinaryImage>, roots: Vec<Place>) -> Vec<TaskList>
{
    let mut lists = Vec::new();
    target.with_formatter(image, &mut |formatter| {
        lists = search(roots.clone(), formatter);
    });
    lists
}

fn search(roots: Vec<Place>, formatter: &mut ValueFormatter<'_>) -> Vec<TaskList>
{
    let mut lists: Vec<TaskList> = Vec::new();
    let mut queue: VecDeque<(Place, u8)> = roots.into_iter().map(|place| (place, 0)).collect();
    let mut seen: HashSet<(Address, TypeId)> = HashSet::new();
    let mut visits = 0;
    while let Some((place, depth)) = queue.pop_front() {
        visits += 1;
        if visits > MAX_VISITS {
            tracing::debug!(visits, "stopped searching for Tokio task lists");
            break;
        }
        let id = formatter.types().strip_aliases(place.ty);
        let Some(ty) = formatter.types().get(id) else {
            continue;
        };
        let address = tree::address(&place);
        if let Some(address) = address
            && !seen.insert((address, id))
        {
            continue;
        }
        let name = ty.name.as_deref().unwrap_or_default();
        if name.starts_with(OWNED_TASKS) || name.starts_with(LOCAL_OWNED_TASKS) {
            if let Some(address) = address
                && !lists.iter().any(|list| list.address == address)
            {
                lists.push(TaskList { address, ty: id });
            }
            continue;
        }
        let leaf = matches!(
            ty.kind,
            TypeKind::Base(_) | TypeKind::Enumeration(_) | TypeKind::Array(_) | TypeKind::Function(_)
        );
        if leaf || depth >= MAX_DEPTH || PRUNED.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let Some(children) = tree::children(&place, formatter) else {
            continue;
        };
        if !matches!(children.kind(), ChildKind::Fields | ChildKind::Pointee) {
            continue;
        }
        for child in tree::page(children, 0, MAX_PAGE, formatter).unwrap_or_default() {
            queue.push_back((child.place, depth + 1));
        }
    }
    lists
}

// ---- Layout ----
/// Whether the image's Tokio is older than [`OLDEST_TOKIO`], from what only such a Tokio has
/// in its task layout: up to 1.20 a task's `Header` holds its owned-list links (`owned`), and
/// 1.9 to 1.22 abort a task through `Vtable::remote_abort`. A layout that only lacks the task
/// id's offset may be a newer one that keeps the id elsewhere, so it is not called old: it is
/// a layout that cannot be read.
fn predates_oldest(types: &TypeTable) -> bool
{
    let has = |ty, name| types.type_named(ty).is_some_and(|ty| member(types, ty, name).is_some());
    !has(VTABLE, "id_offset") && (has(HEADER, "owned") || has(VTABLE, "remote_abort"))
}

/// Offsets of the task fields discovery reads, from the image's DWARF.
#[derive(Debug, Clone, Copy)]
struct Layout
{
    /// `Header::state` and `Header::vtable`, from the header.
    state: u64,
    vtable: u64,
    /// `Vtable::poll`, `Vtable::trailer_offset` and `Vtable::id_offset`.
    poll: u64,
    trailer_offset: u64,
    id_offset: u64,
    /// The owned list's next pointer, from the trailer.
    next: u64,
    /// Where a task's spawn location is, when Tokio was built with `tokio_unstable`.
    spawn: Option<SpawnLayout>,
}

impl Layout
{
    fn read(types: &TypeTable) -> Option<Self>
    {
        let header = types.type_named(HEADER)?;
        let vtable = types.type_named(VTABLE)?;
        let trailer = types.type_named(TRAILER)?;
        let (owned, owned_ty) = member(types, trailer, "owned")?;
        let (next, _) = member(types, owned_ty, "next")?;
        Some(Self {
            state: member(types, header, "state")?.0,
            vtable: member(types, header, "vtable")?.0,
            poll: member(types, vtable, "poll")?.0,
            trailer_offset: member(types, vtable, "trailer_offset")?.0,
            id_offset: member(types, vtable, "id_offset")?.0,
            next: owned.checked_add(next)?,
            spawn: SpawnLayout::read(types),
        })
    }
}

/// The offset and type of the member named `name` of `ty`, or of a struct `ty` holds
/// inline (`UnsafeCell`, `Mutex`, newtypes), nearest first, at most [`MEMBER_DEPTH`]
/// structs deep.
pub(super) fn member(types: &TypeTable, ty: TypeId, name: &str) -> Option<(u64, TypeId)>
{
    member_where(types, ty, &|member_name, _| member_name == Some(name))
}

/// As [`member`], for the first member `matches` accepts by name and type.
fn member_where(
    types: &TypeTable,
    ty: TypeId,
    matches: &dyn Fn(Option<&str>, &crate::values::types::Type) -> bool,
) -> Option<(u64, TypeId)>
{
    let mut level = vec![(0u64, ty)];
    for _ in 0..MEMBER_DEPTH {
        let mut next = Vec::new();
        for (base, ty) in level {
            let Some(found) = types.get(types.strip_aliases(ty)) else {
                continue;
            };
            let (TypeKind::Struct(layout) | TypeKind::Tuple(layout)) = &found.kind else {
                continue;
            };
            for field in &layout.members {
                let (Some(field_ty), Some(offset)) = (field.ty, field.offset) else {
                    continue;
                };
                let Some(at) = base.checked_add(offset) else {
                    continue;
                };
                let Some(resolved) = types.get(types.strip_aliases(field_ty)) else {
                    continue;
                };
                if matches(field.name.as_deref(), &resolved) {
                    return Some((at, field_ty));
                }
                next.push((at, field_ty));
            }
        }
        if next.is_empty() {
            return None;
        }
        level = next;
    }
    None
}

/// The unsigned `size`-byte word at `offset` of `bytes`.
pub(super) fn word(bytes: &[u8], offset: usize, size: usize, endian: RunTimeEndian) -> Option<u64>
{
    let bytes = bytes.get(offset..offset.checked_add(size)?)?;
    let mut value = [0u8; 8];
    match endian {
        RunTimeEndian::Little => {
            value.get_mut(..size)?.copy_from_slice(bytes);
            Some(u64::from_le_bytes(value))
        }
        RunTimeEndian::Big => {
            value.get_mut(8usize.checked_sub(size)?..)?.copy_from_slice(bytes);
            Some(u64::from_be_bytes(value))
        }
    }
}

// ---- Reading tasks ----
/// Where a task's future is, for one vtable (one future and scheduler type).
#[derive(Debug, Clone, Copy)]
struct FutureLayout
{
    /// The future type `T`.
    future: TypeId,
    /// `Stage<T>`, and its offset from the header.
    stage: TypeId,
    stage_offset: u64,
}

struct TaskReader<'a>
{
    target: &'a mut dyn Target,
    image: &'a Arc<BinaryImage>,
    types: &'a TypeTable,
    layout: Layout,
    endian: RunTimeEndian,
    pointer: usize,
    /// Future layouts by vtable address.
    futures: HashMap<u64, Option<FutureLayout>>,
    running: &'a HashMap<u64, ThreadId>,
}

impl TaskReader<'_>
{
    fn read_word(&mut self, address: u64) -> Option<u64>
    {
        let bytes = self.target.read(Address::new(address), self.pointer).ok()?;
        word(&bytes, 0, self.pointer, self.endian)
    }

    /// The first task header of each of `list`'s lists (`0` for an empty one).
    fn list_heads(&mut self, list: &TaskList) -> Option<Vec<u64>>
    {
        let base = list.address.value();
        // Every shard has a `head` of its own, so shards are looked for first: the one
        // `head` of a sharded list would be one shard's.
        let Some((lists, lists_ty)) = member(self.types, list.ty, "lists") else {
            let (head, _) = member(self.types, list.ty, "head")?;
            return Some(vec![self.read_word(base.checked_add(head)?)?]);
        };
        // `Box<[Mutex<LinkedList>]>`: a fat pointer `{ data_ptr, length }`.
        let (data, data_ty) = member(self.types, lists_ty, "data_ptr")?;
        let (length, _) = member(self.types, lists_ty, "length")?;
        let TypeKind::Pointer(pointer) = &self.types.get(self.types.strip_aliases(data_ty))?.kind else {
            return None;
        };
        let shard = pointer.pointee?;
        let stride = self.types.get(shard)?.size?;
        let (head, _) = member(self.types, shard, "head")?;
        let start = base.checked_add(lists)?;
        let data = self.read_word(start.checked_add(data)?)?;
        let length = self.read_word(start.checked_add(length)?)?;
        if length > MAX_SHARDS {
            return None;
        }
        (0..length)
            .map(|index| {
                let shard = data.checked_add(index.checked_mul(stride)?)?;
                self.read_word(shard.checked_add(head)?)
            })
            .collect()
    }

    /// Append the tasks on the list starting at `head` to `tasks`, in list order; `false`
    /// when a task could not be read, which ends the walk early.
    fn walk(&mut self, head: u64, tasks: &mut Vec<AsyncTask>) -> bool
    {
        let mut seen = HashSet::new();
        let mut header = head;
        while header != 0 && seen.len() < MAX_TASKS && seen.insert(header) {
            let Some((task, next)) = self.task(header) else {
                return false;
            };
            tasks.push(task);
            header = next;
        }
        true
    }

    /// The task whose header is at `header`, and the next header on its list.
    fn task(&mut self, header: u64) -> Option<(AsyncTask, u64)>
    {
        let layout = self.layout;
        let state = self.read_word(header.checked_add(layout.state)?)?;
        let vtable = self.read_word(header.checked_add(layout.vtable)?)?;
        let trailer = self.read_word(vtable.checked_add(layout.trailer_offset)?)?;
        let id_offset = self.read_word(vtable.checked_add(layout.id_offset)?)?;
        let id = self.read_word(header.checked_add(id_offset)?)?;
        let next = self.read_word(header.checked_add(trailer)?.checked_add(layout.next)?)?;
        let state = if state & COMPLETE != 0 {
            AsyncTaskState::Complete
        } else if state & RUNNING != 0 {
            AsyncTaskState::Running
        } else if state & NOTIFIED != 0 {
            AsyncTaskState::Scheduled
        } else {
            AsyncTaskState::Idle
        };
        let future = self.future(header, vtable);
        let spawn_location = layout.spawn.and_then(|spawn| {
            let target = &mut *self.target;
            let mut read = |address, len| target.read(Address::new(address), len).ok();
            spawn.spawn_location(header, vtable, self.pointer, self.endian, &mut read)
        });
        Some((
            AsyncTask {
                id,
                state,
                thread: self.running.get(&header).copied(),
                address: Address::new(header),
                future,
                name: None,
                spawn_location,
            },
            next,
        ))
    }

    /// The future of the task at `header`, whose vtable is at `vtable`, while its stage
    /// is `Running`.
    fn future(&mut self, header: u64, vtable: u64) -> Option<TaskFuture>
    {
        let layout = match self.futures.get(&vtable) {
            Some(layout) => *layout,
            None => {
                let layout = self.future_layout(vtable);
                self.futures.insert(vtable, layout);
                layout
            }
        }?;
        let stage = Place {
            ty: layout.stage,
            storage: Storage::Memory(Address::new(header.checked_add(layout.stage_offset)?)),
        };
        let path = Path::parse("stage.0").ok()?;
        let target = &mut *self.target;
        let mut read = |address, len| target.read(address, len);
        let running = evaluate(&path, stage, self.types, self.endian, &mut read).ok()?;
        // rustc repeats a type in each unit that uses it, so the `Running` payload and the
        // type parameter can be two entries for one type: compare names.
        let type_name = self.types.get(layout.future)?.name.clone()?;
        let payload = self.types.get(self.types.strip_aliases(running.ty))?;
        if payload.name.as_deref() != Some(type_name.as_str()) {
            return None;
        }
        Some(TaskFuture {
            function: coroutine_function(&type_name),
            type_name,
            address: tree::address(&running)?,
            image: self.image.id(),
            ty: layout.future,
        })
    }

    /// Where the future is in tasks whose vtable is at `vtable`: `T` and `S` from the
    /// DWARF of the vtable's `poll::<T, S>`, then `Stage<T>` in `Cell<T, S>`.
    fn future_layout(&mut self, vtable: u64) -> Option<FutureLayout>
    {
        let poll = self.read_word(vtable.checked_add(self.layout.poll)?)?;
        let params = self.target.function_type_params(self.image, Address::new(poll));
        let param = |name: &str| params.iter().find(|(param, _)| param == name).map(|(_, ty)| *ty);
        let (future, scheduler) = (param("T")?, param("S")?);
        let name = |ty| self.types.get(ty).and_then(|ty| ty.name.clone());
        let cell = format!("{CELL}<{}, {}>", name(future)?, name(scheduler)?);
        // Two versions of a crate can have futures of one name: take the cell of this one.
        let cell = self.types.types_named(&cell).find(|&cell| {
            let held = self.types.get(cell).and_then(|cell| match &cell.kind {
                TypeKind::Struct(cell) => cell.template_params.first()?.ty,
                _ => None,
            });
            held.is_some_and(|held| self.types.same_type(held, future))
        })?;
        let (stage_offset, stage) = member_where(self.types, cell, &|_, ty| {
            ty.name.as_deref().is_some_and(|name| name.starts_with(STAGE))
        })?;
        Some(FutureLayout {
            future,
            stage,
            stage_offset,
        })
    }
}

#[cfg(test)]
mod tests
{
    use gimli::constants::{
        DW_AT_byte_size, DW_AT_data_member_location, DW_AT_encoding, DW_AT_name, DW_AT_type, DW_ATE_unsigned,
        DW_TAG_base_type, DW_TAG_member, DW_TAG_structure_type,
    };
    use gimli::write::{AttributeValue, DwarfUnit};

    use super::*;
    use crate::values::location::tests::{encoding, synthetic_dwarf};

    /// The types of a program whose task `Header` and `Vtable` have these members, a word each.
    fn task_types(header: &[&str], vtable: &[&str]) -> TypeTable
    {
        let mut unit = DwarfUnit::new(encoding(4));
        let root = unit.unit.root();
        let word = unit.unit.add(root, DW_TAG_base_type);
        let entry = unit.unit.get_mut(word);
        entry.set(DW_AT_name, AttributeValue::String(b"usize".to_vec()));
        entry.set(DW_AT_encoding, AttributeValue::Encoding(DW_ATE_unsigned));
        entry.set(DW_AT_byte_size, AttributeValue::Data1(8));
        for (name, members) in [(HEADER, header), (VTABLE, vtable)] {
            let ty = unit.unit.add(root, DW_TAG_structure_type);
            let entry = unit.unit.get_mut(ty);
            entry.set(DW_AT_name, AttributeValue::String(name.as_bytes().to_vec()));
            entry.set(DW_AT_byte_size, AttributeValue::Udata(8 * members.len() as u64));
            for (index, member) in (0u64..).zip(members) {
                let field = unit.unit.add(ty, DW_TAG_member);
                let entry = unit.unit.get_mut(field);
                entry.set(DW_AT_name, AttributeValue::String(member.as_bytes().to_vec()));
                entry.set(DW_AT_type, AttributeValue::UnitRef(word));
                entry.set(DW_AT_data_member_location, AttributeValue::Udata(8 * index));
            }
        }
        TypeTable::build(synthetic_dwarf(unit, RunTimeEndian::Little), RunTimeEndian::Little)
    }

    #[test]
    fn a_task_layout_of_tokio_before_1_23_is_called_too_old()
    {
        // 1.0 to 1.8: the owned list's links are in the header.
        let header = ["state", "owned", "queue_next", "stack_next", "vtable"];
        assert!(predates_oldest(&task_types(&header, &["poll", "dealloc", "shutdown"])));
        // 1.21 and 1.22: they moved to the trailer.
        let header = ["state", "queue_next", "vtable", "owner_id"];
        let vtable = ["poll", "dealloc", "remote_abort", "shutdown", "trailer_offset"];
        assert!(predates_oldest(&task_types(&header, &vtable)));
    }

    #[test]
    fn a_task_layout_that_is_merely_unknown_is_not_called_too_old()
    {
        let header = ["state", "queue_next", "vtable", "owner_id"];
        // The newest one, which is read.
        let vtable = ["poll", "schedule", "trailer_offset", "scheduler_offset", "id_offset"];
        assert!(!predates_oldest(&task_types(&header, &vtable)));
        // A later one that keeps the task id elsewhere.
        let vtable = [
            "poll",
            "schedule",
            "trailer_offset",
            "scheduler_offset",
            "spawn_location_offset",
        ];
        assert!(!predates_oldest(&task_types(&header, &vtable)));
        // One that shares no offset with any known Tokio.
        assert!(!predates_oldest(&task_types(&["state", "vtable"], &["poll", "dealloc"])));
        // The id's offset settles it, whatever else the layout has.
        let header = ["state", "owned", "vtable"];
        assert!(!predates_oldest(&task_types(&header, &["poll", "id_offset"])));
    }
}
