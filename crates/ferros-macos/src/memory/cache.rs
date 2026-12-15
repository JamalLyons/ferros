//! [`MemoryCache`]: a read-through page cache over [`read_memory`].

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use ferros_core::error::Result;
use ferros_core::types::Address;
use libc::mach_port_t;

use super::{SYSTEM_PAGE_SIZE, page_align_down, range_end, read_memory};

/// Simple read-through memory cache that stores pages fetched from the target.
pub struct MemoryCache
{
    page_size: usize,
    pub(super) pages: RwLock<HashMap<u64, Arc<Vec<u8>>>>,
}

/// Reports the page size and how many pages are cached, never their bytes.
impl std::fmt::Debug for MemoryCache
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        let cached_pages = self.pages.read().map_or(0, |pages| pages.len());
        f.debug_struct("MemoryCache")
            .field("page_size", &self.page_size)
            .field("cached_pages", &cached_pages)
            .finish_non_exhaustive()
    }
}

impl Default for MemoryCache
{
    fn default() -> Self
    {
        Self::with_page_size(*SYSTEM_PAGE_SIZE)
    }
}

impl MemoryCache
{
    /// Create a cache using the system page size.
    pub fn new() -> Self
    {
        Self::default()
    }

    /// Create a cache with a custom page size (must be power of two).
    pub fn with_page_size(page_size: usize) -> Self
    {
        let size = page_size.max(1024).next_power_of_two();
        Self {
            page_size: size,
            pages: RwLock::new(HashMap::new()),
        }
    }

    /// Clears all cached pages.
    pub fn clear(&self)
    {
        self.pages.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Invalidates any cached pages overlapping the provided range.
    pub fn invalidate_range(&self, addr: Address, len: usize)
    {
        if len == 0 {
            return;
        }
        let start = addr.value();
        let end = start.saturating_add(len as u64);
        let mut pages = self.pages.write().unwrap_or_else(PoisonError::into_inner);
        let page_size = self.page_size as u64;
        let mut base = page_align_down(start, self.page_size);
        while base < end {
            pages.remove(&base);
            base = base.saturating_add(page_size);
        }
    }

    fn fetch_page(&self, task: mach_port_t, base: u64) -> Result<Arc<Vec<u8>>>
    {
        if let Some(existing) = self.pages.read().unwrap_or_else(PoisonError::into_inner).get(&base) {
            return Ok(existing.clone());
        }

        let mut pages = self.pages.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = pages.get(&base) {
            return Ok(existing.clone());
        }

        let data = read_memory(task, Address::from(base), self.page_size)?;
        let arc = Arc::new(data);
        pages.insert(base, arc.clone());
        Ok(arc)
    }

    /// Reads a range, using cached pages when available.
    /// On success, returns exactly `len` bytes.
    ///
    /// A cache page can be larger than a VM page (see [`with_page_size`](Self::with_page_size)),
    /// so the cache page around readable bytes can include an unmapped or unreadable VM
    /// page that the requested range does not touch. When a cache page cannot be read,
    /// the part of the range in it is read exactly instead, and nothing is cached for it;
    /// that exact read's error is the one reported.
    ///
    /// # Errors
    /// The errors of [`read_memory`] for the bytes of the range itself.
    pub fn read(&self, task: mach_port_t, addr: Address, len: usize) -> Result<Vec<u8>>
    {
        if len == 0 {
            return Ok(Vec::new());
        }
        range_end(addr, len)?;

        // Grown chunk by chunk rather than allocated up front: a length no mapping can
        // hold (`usize::MAX`) then fails at its first unreadable page without trying to
        // allocate it.
        let mut output = Vec::new();
        while output.len() < len {
            let absolute = addr.value() + output.len() as u64;
            let page_base = page_align_down(absolute, self.page_size);
            let page_offset = crate::conv::usize_from_u64(absolute - page_base);
            // Never zero: `page_offset < page_size` and `output.len() < len`.
            let chunk = (len - output.len()).min(self.page_size - page_offset);
            match self.fetch_page(task, page_base) {
                Ok(page) if page_offset + chunk <= page.len() => {
                    output.extend_from_slice(&page[page_offset..page_offset + chunk]);
                }
                // `read_memory` is all or nothing, so a page is never short; an exact read
                // of the chunk covers that case and a page that could not be read whole.
                Ok(_) | Err(_) => output.extend(read_memory(task, Address::from(absolute), chunk)?),
            }
        }

        Ok(output)
    }

    #[cfg(any(test, feature = "test-util"))]
    /// Reads a 64-bit little-endian value.
    pub fn read_u64(&self, task: mach_port_t, addr: Address) -> Result<u64>
    {
        let bytes = self.read(task, addr, 8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }
}
