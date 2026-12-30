//! The forked copies of a process, found by what the kernel records of every process (#1470).
//!
//! Each process gets an id at its birth that is never used again, and keeps its parent's id
//! after that one has ended, unlike pids and `ppid`. A copy has the program of its parent, at
//! the same address, and has not called `exec`.

use std::collections::{HashMap, HashSet};
use std::mem::MaybeUninit;

use crate::processes::{PROC_FLAG_EXEC, PROC_FLAG_TRACED, short_info};

/// What the kernel records of a process's birth and program, for every user's processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcessIdentity
{
    pid: libc::pid_t,
    /// The build id of the program it runs.
    program: [u8; 16],
    /// Higher for every new process and never used again. An `exec` keeps it.
    unique_id: u64,
    /// The `unique_id` of the process that forked it, also after that one has ended.
    parent: u64,
}

impl ProcessIdentity
{
    /// The identity of `pid`, or `None` when there is no such process.
    fn of(pid: libc::pid_t) -> Option<Self>
    {
        /// `PROC_PIDUNIQIDENTIFIERINFO` and `struct proc_uniqidentifierinfo` of XNU's
        /// `bsd/sys/proc_info_private.h`.
        const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;
        #[repr(C)]
        struct UniqueIdentifierInfo
        {
            uuid: [u8; 16],
            unique_id: u64,
            parent_unique_id: u64,
            versions: [u32; 2],
            reserved: [u64; 2],
        }

        let mut info = MaybeUninit::<UniqueIdentifierInfo>::zeroed();
        let size = crate::conv::size_of_c_int::<UniqueIdentifierInfo>();
        // SAFETY: `info` is aligned and writable for `size` bytes.
        let written = unsafe { libc::proc_pidinfo(pid, PROC_PIDUNIQIDENTIFIERINFO, 0, info.as_mut_ptr().cast(), size) };
        if written != size {
            return None;
        }
        // SAFETY: the struct holds only integers, for which the zeroed bytes are valid too.
        let info = unsafe { info.assume_init() };
        Some(Self {
            pid,
            program: info.uuid,
            unique_id: info.unique_id,
            parent: info.parent_unique_id,
        })
    }

    /// Whether the process still has the memory it was forked with, and no other debugger has
    /// it: one that does has traps of its own there, which look the same.
    fn is_untouched_copy(&self) -> bool
    {
        short_info(self.pid.cast_unsigned()).is_some_and(|info| info.pbsi_flags & (PROC_FLAG_EXEC | PROC_FLAG_TRACED) == 0)
    }
}

/// Start and end of the first memory region of `pid` that ends after `address`, or `None` when
/// the kernel does not tell. Needs no right to the task, only the same user.
pub(crate) fn region_from(pid: libc::pid_t, address: u64) -> Option<(u64, u64)>
{
    /// `struct proc_regioninfo` of `<sys/proc_info.h>`, which ends with the address and size.
    #[repr(C)]
    struct RegionInfo
    {
        words: [u32; 20],
        address: u64,
        size: u64,
    }
    const PROC_PIDREGIONINFO: libc::c_int = 7;

    let mut info = MaybeUninit::<RegionInfo>::zeroed();
    let size = crate::conv::size_of_c_int::<RegionInfo>();
    // SAFETY: `info` is aligned and writable for `size` bytes.
    let written = unsafe { libc::proc_pidinfo(pid, PROC_PIDREGIONINFO, address, info.as_mut_ptr().cast(), size) };
    // SAFETY: the struct holds only integers, for which the zeroed bytes are valid too.
    let info = (written == size).then(|| unsafe { info.assume_init() })?;
    Some((info.address, info.address.checked_add(info.size)?))
}

/// The pids of all processes.
fn all_pids() -> Vec<libc::pid_t>
{
    let mut room = 2048;
    loop {
        let mut pids: Vec<libc::pid_t> = vec![0; room];
        let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(libc::c_int::MAX);
        // SAFETY: `pids` is writable for `size` bytes.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        let count = usize::try_from(count).unwrap_or(0);
        // A full list may be cut short.
        if count < room {
            pids.truncate(count);
            return pids;
        }
        room *= 2;
    }
}

/// The identities of all processes.
fn identities() -> impl Iterator<Item = ProcessIdentity>
{
    all_pids().into_iter().filter_map(ProcessIdentity::of)
}

/// What the children a process of the family forks are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forks
{
    /// Members: they copy what the debugger put into the process.
    Members,
    /// None from now on, as the process has been let go. Children made before can still turn
    /// up in the next look at all processes.
    Settling,
    /// None that is younger than this id.
    CleanAfter(u64),
}

/// The processes that descend from one process, by `fork`, since a point in time, and still
/// run its program: those that can have what a debugger put into its memory.
#[derive(Debug)]
pub(crate) struct ForkFamily
{
    program: [u8; 16],
    /// Where the program is loaded, if known. A fork has it at the same address, another run of
    /// the program at an address of its own.
    load_address: Option<u64>,
    /// No member is this old: the youngest process when the family was started.
    since: u64,
    /// The process everything descends from.
    root: u64,
    /// The root and the members noted already, which may have ended.
    known: HashMap<u64, Forks>,
    /// Processes that turned out not to be members. What they fork is none either, unless
    /// something else tells.
    strangers: HashSet<u64>,
}

/// A process that is, or can be, one of a [`ForkFamily`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct FamilyMember
{
    identity: ProcessIdentity,
    /// Its line of parents leads to the process. Otherwise a parent in between has ended, and
    /// only something else can tell.
    pub(crate) proven: bool,
}

impl FamilyMember
{
    pub(crate) fn pid(&self) -> libc::pid_t
    {
        self.identity.pid
    }

    /// Whether the pid still names this process, it still runs the copied program and no other
    /// debugger has it.
    pub(crate) fn is_unchanged(&self) -> bool
    {
        ProcessIdentity::of(self.identity.pid) == Some(self.identity) && self.identity.is_untouched_copy()
    }
}

impl ForkFamily
{
    /// Start with what `pid`, whose program is at `load_address`, forks from now on. `None`
    /// when there is no such process.
    pub(crate) fn start(pid: libc::pid_t, load_address: Option<u64>) -> Option<Self>
    {
        let identity = ProcessIdentity::of(pid)?;
        Some(Self {
            program: identity.program,
            load_address,
            since: identities().map(|process| process.unique_id).max()?,
            root: identity.unique_id,
            known: HashMap::from([(identity.unique_id, Forks::Members)]),
            strangers: HashSet::new(),
        })
    }

    /// The members there are now, and the processes that can be, which were not noted yet.
    pub(crate) fn members(&mut self) -> Vec<FamilyMember>
    {
        let processes: HashMap<u64, ProcessIdentity> = identities().map(|process| (process.unique_id, process)).collect();
        let members = processes
            .values()
            .filter(|process| {
                let id = &process.unique_id;
                process.program == self.program && !self.known.contains_key(id) && !self.strangers.contains(id)
            })
            .filter_map(|&identity| {
                let proven = self.descends(&identity, |id| processes.get(&id).map(|process| process.parent))?;
                let possible = identity.is_untouched_copy() && (proven || self.has_the_layout(identity.pid));
                possible.then_some(FamilyMember { identity, proven })
            })
            .collect();
        self.settle(processes.into_keys().max().unwrap_or(0));
        members
    }

    /// A look at all processes, up to `youngest`, has shown what the processes let go before it
    /// had forked until then.
    fn settle(&mut self, youngest: u64)
    {
        for forks in self.known.values_mut() {
            if *forks == Forks::Settling {
                *forks = Forks::CleanAfter(youngest);
            }
        }
    }

    /// Whether `pid` can be a copy of the process: `false` only if its program is elsewhere.
    fn has_the_layout(&self, pid: libc::pid_t) -> bool
    {
        self.load_address
            .is_none_or(|address| region_from(pid, address).is_none_or(|(start, _)| start == address))
    }

    /// Leave `member` out from now on, as it is let go or cannot be. It belongs to the family if
    /// it is proven, or `confirmed` by something else; then so does what it forked before.
    pub(crate) fn note(&mut self, member: &FamilyMember, confirmed: bool)
    {
        let id = member.identity.unique_id;
        if member.proven || confirmed {
            self.known.insert(id, Forks::Settling);
        } else {
            self.strangers.insert(id);
        }
    }

    /// The same for `pid`, a copy that was let go when it raised an exception.
    pub(crate) fn note_let_go(&mut self, pid: libc::pid_t)
    {
        if let Some(identity) = ProcessIdentity::of(pid)
            && identity.unique_id > self.since
            && identity.program == self.program
        {
            self.known.insert(identity.unique_id, Forks::Settling);
        }
    }

    /// The process itself is let go and runs on: what it forks from now on is no member.
    pub(crate) fn let_root_go(&mut self)
    {
        self.known.insert(self.root, Forks::Settling);
    }

    /// Whether `process` descends from the family: `Some(true)` if so, `None` if not, and
    /// `Some(false)` when an ancestor `parent_of` does not know hides it.
    fn descends(&self, process: &ProcessIdentity, parent_of: impl Fn(u64) -> Option<u64>) -> Option<bool>
    {
        if process.unique_id <= self.since {
            return None;
        }
        let (mut id, mut parent) = (process.unique_id, process.parent);
        loop {
            match self.known.get(&parent) {
                Some(&Forks::CleanAfter(youngest)) if id > youngest => return None,
                Some(_) => return Some(true),
                None => {}
            }
            // Forked by a process from before the family, or not a line of ever older ones.
            if parent <= self.since || parent >= id {
                return None;
            }
            id = parent;
            match parent_of(id) {
                Some(next) => parent = next,
                None => return Some(false),
            }
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// A family of process 10, started when 20 was the youngest process.
    fn family() -> ForkFamily
    {
        ForkFamily {
            program: [1; 16],
            load_address: None,
            since: 20,
            root: 10,
            known: HashMap::from([(10, Forks::Members)]),
            strangers: HashSet::new(),
        }
    }

    fn member(unique_id: u64, parent: u64, proven: bool) -> FamilyMember
    {
        let identity = ProcessIdentity {
            pid: 1,
            program: [1; 16],
            unique_id,
            parent,
        };
        FamilyMember { identity, proven }
    }

    /// What `family` says of a process whose line of `(id, parent)` pairs starts with itself.
    fn descends(family: &ForkFamily, line: &[(u64, u64)]) -> Option<bool>
    {
        let process = member(line[0].0, line[0].1, false).identity;
        family.descends(&process, |id| line.iter().find(|entry| entry.0 == id).map(|entry| entry.1))
    }

    #[test]
    fn a_fork_family_is_known_by_its_line_of_parents()
    {
        let family = family();
        assert_eq!(descends(&family, &[(21, 10)]), Some(true), "a child");
        assert_eq!(descends(&family, &[(23, 22), (22, 10)]), Some(true), "a grandchild");
        assert_eq!(descends(&family, &[(23, 22)]), Some(false), "its parent has ended");
        assert_eq!(
            descends(&family, &[(24, 23), (23, 22)]),
            Some(false),
            "a parent of its parent has"
        );
        assert_eq!(descends(&family, &[(19, 10)]), None, "forked before the start");
        assert_eq!(descends(&family, &[(21, 19)]), None, "its parent was");
        assert_eq!(descends(&family, &[(23, 22), (22, 5)]), None, "of another process");
        assert_eq!(descends(&family, &[(23, 23)]), None, "no line at all");
    }

    /// A member that was let go and has ended still proves the ones it forked. One that only
    /// looked like a member never does: its children can be another debugger's.
    #[test]
    fn only_a_noted_member_proves_its_children()
    {
        for (proven, confirmed, child) in [(true, false, true), (false, true, true), (false, false, false)] {
            let mut family = family();
            family.note(&member(22, 10, proven), confirmed);
            assert_eq!(descends(&family, &[(23, 22)]), Some(child), "{proven}, {confirmed}");
        }
    }

    /// A process that runs on without the debugger forks clean children. The search would never
    /// end if it followed them.
    #[test]
    fn what_a_process_forks_after_it_was_let_go_is_no_member()
    {
        let mut family = family();
        family.let_root_go();
        family.note(&member(22, 10, true), true);
        assert_eq!(descends(&family, &[(30, 10)]), Some(true), "made before, seen only now");
        family.settle(30);
        for parent in [10, 22] {
            assert_eq!(descends(&family, &[(30, parent)]), Some(true), "{parent}: up to the look");
            assert_eq!(descends(&family, &[(31, parent)]), None, "{parent}: after it");
            assert_eq!(
                descends(&family, &[(32, 31), (31, parent)]),
                None,
                "{parent}: a clean child's child"
            );
        }
        family.settle(40);
        assert_eq!(descends(&family, &[(31, 10)]), None, "a later look changes nothing");
    }

    /// This process was not forked into anything, and none of its own kind counts as a child.
    #[test]
    fn this_process_has_no_members_and_a_known_layout()
    {
        let pid = std::process::id().cast_signed();
        // SAFETY: returns this process's own task name.
        let task = unsafe { mach2::traps::mach_task_self() };
        let address = crate::images::executable_address(task, pid).expect("this program's load address");
        let mut family = ForkFamily::start(pid, Some(address)).expect("this process");
        assert!(all_pids().contains(&pid));
        assert!(family.has_the_layout(pid));
        assert!(family.members().is_empty());
        let elsewhere = ForkFamily::start(pid, Some(address + 0x4000)).expect("this process");
        assert!(!elsewhere.has_the_layout(pid));
    }
}
