//! Process, thread, and memory region types.

use std::fmt;

use super::Address;

/// Process identifier (PID)
///
/// A PID is a unique number assigned to each running process by the operating
/// system. On Unix-like systems (macOS, Linux), PIDs are typically 32-bit
/// unsigned integers.
///
/// ## Why wrap it in a struct?
///
/// Using a newtype pattern (`struct ProcessId(u32)`) instead of a raw `u32`
/// provides:
/// - **Type safety**: Prevents accidentally passing a random number where a PID is expected
/// - **Self-documenting code**: Makes it clear what the value represents
/// - **Future extensibility**: Can add methods or validation later
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_core::Session;
/// use ferros_core::types::ProcessId;
/// # fn example(session: &mut Session) -> ferros_core::Result<()> {
///
/// let pid = ProcessId::from(12345);
/// session.attach(pid)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessId(u32);

impl ProcessId
{
    /// Create a process identifier from a raw `u32`.
    #[must_use]
    pub const fn new(raw: u32) -> Self
    {
        Self(raw)
    }

    /// Get the raw `u32` process identifier.
    #[must_use]
    pub const fn raw(self) -> u32
    {
        self.0
    }
}

impl fmt::Display for ProcessId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

impl From<u32> for ProcessId
{
    fn from(pid: u32) -> Self
    {
        Self::new(pid)
    }
}

impl From<ProcessId> for u32
{
    fn from(pid: ProcessId) -> Self
    {
        pid.raw()
    }
}

/// Thread identifier
///
/// A thread identifier uniquely identifies a thread within a process. The exact
/// representation is platform-specific:
///
/// - **macOS**: Mach thread port (`thread_act_t`), which is a `mach_port_t`
/// - **Linux**: Thread ID (TID) from the kernel
/// - **Windows**: Thread handle or thread ID
///
/// We store it as a `u64` to provide a platform-agnostic interface. Platform-specific
/// implementations convert between their native types and `ThreadId`.
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_core::Session;
/// use ferros_core::types::ThreadId;
/// # fn example(session: &mut Session) -> ferros_core::Result<()> {
///
/// # session.attach(ferros_core::types::ProcessId::from(12345))?;
/// let threads = session.threads()?;
/// if let Some(thread) = threads.first() {
///     session.select_thread(*thread)?;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadId(u64);

impl ThreadId
{
    /// Create a thread identifier from a raw `u64`.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// Get the raw `u64` representation of the thread identifier
    ///
    /// This returns the underlying platform-specific thread identifier as a `u64`.
    /// The exact meaning depends on the platform:
    ///
    /// - **macOS**: Mach thread port value
    /// - **Linux**: Thread ID (TID)
    /// - **Windows**: Thread handle or thread ID
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::ThreadId;
    ///
    /// let thread = ThreadId::new(12345);
    /// assert_eq!(thread.raw(), 12345);
    /// ```
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

impl fmt::Display for ThreadId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for ThreadId
{
    fn from(value: u64) -> Self
    {
        Self::new(value)
    }
}

impl From<ThreadId> for u64
{
    fn from(thread: ThreadId) -> Self
    {
        thread.raw()
    }
}

/// Identifier for memory regions
///
/// This is a stable identifier for a memory region within a process. It's used
/// to track and reference memory regions across operations. The ID is assigned
/// sequentially when regions are enumerated (0, 1, 2, ...).
///
/// ## Stability
///
/// Memory region IDs are stable within a single enumeration session, but may
/// change if the process's memory layout changes (e.g., after `malloc()` or `mmap()`).
/// You should refresh the memory region list if you need up-to-date information.
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_core::Session;
/// use ferros_core::types::MemoryRegionId;
/// # fn example(session: &mut Session) -> ferros_core::Result<()> {
///
/// # session.attach(ferros_core::types::ProcessId::from(12345))?;
/// let regions = session.memory_regions()?;
/// for region in regions {
///     println!(
///         "Region {}: {}-{}",
///         region.id.raw(),
///         region.start,
///         region.end
///     );
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemoryRegionId(usize);

impl MemoryRegionId
{
    /// Create a memory region identifier from a raw `usize`.
    #[must_use]
    pub const fn new(raw: usize) -> Self
    {
        Self(raw)
    }

    /// Get the raw `usize` value of this memory region identifier
    ///
    /// This returns the underlying ID value. Use this when you need to compare
    /// or store the ID as a number.
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::MemoryRegionId;
    ///
    /// let id = MemoryRegionId::new(42);
    /// assert_eq!(id.raw(), 42);
    /// ```
    #[must_use]
    pub const fn raw(self) -> usize
    {
        self.0
    }
}

impl fmt::Display for MemoryRegionId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

impl From<usize> for MemoryRegionId
{
    fn from(value: usize) -> Self
    {
        Self::new(value)
    }
}

impl From<MemoryRegionId> for usize
{
    fn from(id: MemoryRegionId) -> Self
    {
        id.raw()
    }
}

/// Access permissions for a [`MemoryRegion`].
///
/// Formats in `"rwx"` style using `'-'` for any missing permission (for example `"r-x"`).
///
/// ## Example
///
/// ```rust
/// use ferros_core::types::MemoryPermissions;
///
/// let perms = MemoryPermissions::new(true, false, true);
/// assert!(perms.read());
/// assert!(!perms.write());
/// assert!(perms.execute());
/// assert_eq!(perms.to_string(), "r-x");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MemoryPermissions
{
    read: bool,
    write: bool,
    execute: bool,
}

impl MemoryPermissions
{
    /// No permissions (`---`).
    pub const NONE: Self = Self::new(false, false, false);

    /// Create memory permissions from read, write, and execute flags.
    #[must_use]
    pub const fn new(read: bool, write: bool, execute: bool) -> Self
    {
        Self { read, write, execute }
    }

    /// Whether the region allows reads (`r`).
    #[must_use]
    pub const fn read(self) -> bool
    {
        self.read
    }

    /// Whether the region allows writes (`w`).
    #[must_use]
    pub const fn write(self) -> bool
    {
        self.write
    }

    /// Whether the region allows execution (`x`).
    #[must_use]
    pub const fn execute(self) -> bool
    {
        self.execute
    }
}

impl fmt::Display for MemoryPermissions
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let r = if self.read { 'r' } else { '-' };
        let w = if self.write { 'w' } else { '-' };
        let x = if self.execute { 'x' } else { '-' };
        write!(f, "{r}{w}{x}")
    }
}

impl std::str::FromStr for MemoryPermissions
{
    type Err = String;

    /// Parses the canonical three-character form (`"r-x"`), or the unpadded form older
    /// traces recorded (`"rx"`, `""`): each of `r`, `w`, `x` at most once, in that order.
    fn from_str(s: &str) -> Result<Self, Self::Err>
    {
        if let [r, w, x] = s.as_bytes()
            && matches!(r, b'r' | b'-')
            && matches!(w, b'w' | b'-')
            && matches!(x, b'x' | b'-')
        {
            return Ok(Self::new(*r == b'r', *w == b'w', *x == b'x'));
        }
        let mut rest = s;
        let mut flag = |c: char| rest.strip_prefix(c).inspect(|tail| rest = tail).is_some();
        let (read, write, execute) = (flag('r'), flag('w'), flag('x'));
        if rest.is_empty() {
            Ok(Self::new(read, write, execute))
        } else {
            Err(format!(
                "invalid memory permissions {s:?}: expected \"r-x\" style or a subset of \"rwx\""
            ))
        }
    }
}

/// Memory region in a process
///
/// Represents a contiguous region of memory in the target process,
/// such as the stack, heap, or code segments. Each region has a start
/// address, end address, and permission flags that determine what
/// operations are allowed on that memory.
///
/// ## Examples
///
/// ```
/// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
///
/// // A readable and executable code segment
/// let code_segment = MemoryRegion::new(
///     MemoryRegionId::new(0),
///     Address::from(0x1000),
///     Address::from(0x2000),
///     MemoryPermissions::new(true, false, true),
///     Some("/usr/bin/example".to_string()),
/// );
///
/// // A readable and writable heap region
/// let heap = MemoryRegion::new(
///     MemoryRegionId::new(1),
///     Address::from(0x2000),
///     Address::from(0x3000),
///     MemoryPermissions::new(true, true, false),
///     Some("[heap]".to_string()),
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRegion
{
    /// Stable identifier for the region.
    pub id: MemoryRegionId,
    /// Start address of the memory region (inclusive)
    ///
    /// This is the virtual address where the region begins in the
    /// target process's address space.
    pub start: Address,

    /// End address of the memory region (exclusive)
    ///
    /// This is the virtual address where the region ends. The region
    /// includes addresses from `start` (inclusive) to `end` (exclusive).
    /// The size of the region is `end - start`.
    pub end: Address,

    /// Memory access permissions (`rwx` flags).
    pub permissions: MemoryPermissions,

    /// Optional name/description of the region
    ///
    /// On Linux, this might be `"[heap]"`, `"[stack]"`, or a file path
    /// like `"/usr/bin/example"`. On macOS, this is typically `None`
    /// as `mach_vm_region()` doesn't easily provide region names.
    pub name: Option<String>,
}

impl MemoryRegion
{
    /// Create a new memory region
    ///
    /// ## Parameters
    ///
    /// - `start`: Start address of the region (inclusive)
    /// - `end`: End address of the region (exclusive)
    /// - `permissions`: Access permissions (read/write/execute)
    /// - `name`: Optional name/description of the region
    ///
    /// ## Panics
    ///
    /// This function does not validate that `end > start`. If `end <= start`,
    /// `size()` will return 0.
    pub fn new(
        id: MemoryRegionId,
        start: Address,
        end: Address,
        permissions: MemoryPermissions,
        name: Option<String>,
    ) -> Self
    {
        Self {
            id,
            start,
            end,
            permissions,
            name,
        }
    }

    /// Get the size of the memory region in bytes
    ///
    /// Returns `end - start`, or 0 if `end <= start` (using saturating subtraction
    /// to prevent underflow).
    ///
    /// ## Example
    ///
    /// ```
    /// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
    ///
    /// let region = MemoryRegion::new(
    ///     MemoryRegionId::new(0),
    ///     Address::from(0x1000),
    ///     Address::from(0x2000),
    ///     MemoryPermissions::new(true, true, true),
    ///     None,
    /// );
    /// assert_eq!(region.size(), 0x1000); // 4096 bytes
    /// ```
    pub fn size(&self) -> u64
    {
        self.end.value().saturating_sub(self.start.value())
    }

    /// Check if the region is readable
    ///
    /// ## Example
    ///
    /// ```
    /// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
    ///
    /// let region = MemoryRegion::new(
    ///     MemoryRegionId::new(0),
    ///     Address::from(0x1000),
    ///     Address::from(0x2000),
    ///     MemoryPermissions::new(true, false, true),
    ///     None,
    /// );
    /// assert!(region.is_readable());
    /// ```
    pub fn is_readable(&self) -> bool
    {
        self.permissions.read()
    }

    /// Check if the region is writable
    ///
    /// ## Example
    ///
    /// ```
    /// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
    ///
    /// let region = MemoryRegion::new(
    ///     MemoryRegionId::new(0),
    ///     Address::from(0x1000),
    ///     Address::from(0x2000),
    ///     MemoryPermissions::new(true, true, false),
    ///     None,
    /// );
    /// assert!(region.is_writable());
    /// ```
    pub fn is_writable(&self) -> bool
    {
        self.permissions.write()
    }

    /// Check if the region is executable
    ///
    /// ## Example
    ///
    /// ```
    /// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
    ///
    /// let region = MemoryRegion::new(
    ///     MemoryRegionId::new(0),
    ///     Address::from(0x1000),
    ///     Address::from(0x2000),
    ///     MemoryPermissions::new(true, false, true),
    ///     None,
    /// );
    /// assert!(region.is_executable());
    /// ```
    pub fn is_executable(&self) -> bool
    {
        self.permissions.execute()
    }

    /// Check if an address lies within this memory region
    ///
    /// Returns `true` if the address is greater than or equal to `start` and
    /// less than `end` (i.e., within the region's address range).
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::{Address, MemoryPermissions, MemoryRegion, MemoryRegionId};
    ///
    /// let region = MemoryRegion::new(
    ///     MemoryRegionId::new(0),
    ///     Address::from(0x1000),
    ///     Address::from(0x2000),
    ///     MemoryPermissions::new(true, true, true),
    ///     None,
    /// );
    ///
    /// assert!(region.contains(Address::from(0x1000))); // Start (inclusive)
    /// assert!(region.contains(Address::from(0x1500))); // Middle
    /// assert!(!region.contains(Address::from(0x2000))); // End (exclusive)
    /// assert!(!region.contains(Address::from(0x500))); // Before start
    /// ```
    pub fn contains(&self, address: Address) -> bool
    {
        address >= self.start && address < self.end
    }
}

/// CPU architecture of the debug target
///
/// This enum represents the CPU architecture of the process being debugged.
/// Different architectures have different register layouts, instruction sets,
/// and debugging APIs.
///
/// ## Supported Architectures
///
/// - **Arm64**: 64-bit ARM (Apple Silicon M1, M2, M3, M4, etc.)
/// - **X86_64**: 64-bit x86 (Intel/AMD processors)
/// - **Unknown**: Other architectures (not yet supported)
///
/// ## Architecture Detection
///
/// The architecture is typically detected when attaching to a process. On macOS,
/// we use the architecture of the currently running debugger binary as a hint,
/// but the actual architecture may differ if debugging a cross-architecture process.
///
/// ## Example
///
/// ```rust,no_run
/// use ferros_core::Session;
/// use ferros_core::types::Architecture;
/// # fn example(session: &mut Session) -> ferros_core::Result<()> {
///
/// # session.attach(ferros_core::types::ProcessId::from(12345))?;
/// match session.architecture() {
///     Architecture::Arm64 => println!("Debugging ARM64 process"),
///     Architecture::X86_64 => println!("Debugging x86-64 process"),
///     Architecture::Unknown(name) => println!("Unknown architecture: {}", name),
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Architecture
{
    /// 64-bit ARM (Apple Silicon)
    ///
    /// This architecture is used by Apple Silicon Macs (M1, M2, M3, M4, etc.).
    /// ARM64 has 31 general-purpose registers (X0-X30) plus special registers
    /// like SP (stack pointer) and PC (program counter).
    ///
    /// See: [ARM64 Architecture Reference Manual](https://developer.arm.com/documentation/ddi0487/latest)
    Arm64,
    /// 64-bit x86 (Intel/AMD)
    ///
    /// This architecture is used by Intel and AMD processors. x86-64 has 16
    /// general-purpose registers (RAX, RBX, RCX, RDX, RSI, RDI, R8-R15) plus
    /// special registers like RSP (stack pointer) and RIP (instruction pointer).
    ///
    /// See: [Intel 64 and IA-32 Architectures Software Developer's Manual](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html)
    X86_64,
    /// Any other architecture (or unknown)
    ///
    /// The `&'static str` contains the architecture name (e.g., "riscv64", "powerpc64").
    /// These architectures are not yet supported by the debugger.
    Unknown(&'static str),
}

impl Architecture
{
    /// Get the architecture of the currently running debugger binary
    ///
    /// This uses Rust's `#[cfg(target_arch = "...")]` to determine the architecture
    /// at compile time. It's useful as a default when creating a debugger instance,
    /// though the actual target process may have a different architecture.
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::Architecture;
    ///
    /// let arch = Architecture::current();
    /// // On Apple Silicon: Architecture::Arm64
    /// // On Intel Mac: Architecture::X86_64
    /// ```
    pub const fn current() -> Self
    {
        #[cfg(target_arch = "aarch64")]
        {
            Architecture::Arm64
        }

        #[cfg(target_arch = "x86_64")]
        {
            Architecture::X86_64
        }

        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        {
            Architecture::Unknown(std::env::consts::ARCH)
        }
    }

    /// Size of a pointer in bytes for this architecture.
    #[must_use]
    pub const fn pointer_size_bytes(self) -> u8
    {
        match self {
            Architecture::Arm64 | Architecture::X86_64 => 8,
            Architecture::Unknown(_) => 8,
        }
    }
}

impl fmt::Display for Architecture
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Architecture::Arm64 => write!(f, "arm64"),
            Architecture::X86_64 => write!(f, "x86_64"),
            Architecture::Unknown(name) => write!(f, "{name}"),
        }
    }
}
