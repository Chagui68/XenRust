use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER,
    MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile3,
    PAGE_NOACCESS, PAGE_READWRITE, SEC_RESERVE, UnmapViewOfFile, VirtualAlloc, VirtualAlloc2,
    VirtualFree,
};

/// Total guest 32-bit virtual address space size (4 GiB).
pub const GUEST_SPACE_SIZE: usize = 0x1_0000_0000;
/// Granularity at which guest pages are committed in Windows virtual memory (64 KiB).
pub const COMMIT_GRANULE: u32 = 0x1_0000;
/// GPU MMIO register aperture start (`0x7FC8_0000..=0x7FFF_FFFF`).
pub const MMIO_START: u32 = 0x7FC8_0000;
pub const MMIO_END: u32 = 0x8000_0000;
/// How long a freed physical range waits before reuse: the GPU command processor and the XMA
/// contexts run behind the game and can still read a block it just freed.
/// shortcut: a fixed delay, not GPU/XMA progress; tie it to a GPU fence if 2 s ever falls short.
const PHYS_REUSE_DELAY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryError {
    ReserveFailed,
    CommitFailed { addr: u32, size: u32 },
    OutOfMemory,
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReserveFailed => write!(f, "failed to reserve 4 GiB guest address space"),
            Self::CommitFailed { addr, size } => {
                write!(
                    f,
                    "failed to commit guest memory at 0x{addr:08X} (size 0x{size:X})"
                )
            }
            Self::OutOfMemory => write!(f, "guest memory allocator exhausted"),
        }
    }
}

impl std::error::Error for MemoryError {}

/// Tracks virtual/physical heap bump allocations and committed 64 KiB granules inside
/// the reserved 4 GiB Xbox 360 address space.
struct MemoryBookkeeping {
    /// Next free address for system/user 4 KiB heap (`0x0001_0000..0x3FFF_FFFF`).
    next_virt_4k: u32,
    /// Next free address for user 64 KiB heap (`0x4000_0000..0x6FFF_FFFF`).
    next_virt_64k: u32,
    /// Next stack top (`0x7EFF_0000` downward to `0x7000_0000`).
    next_stack_top: u32,
    /// Next physical allocation offset (`0x0100_0000..0x1FE0_0000`, leaving low 16 MiB for GPU writeback).
    next_phys: u32,
    /// Allocation sizes by guest virtual base address (for `MmQueryAllocationSize` / `NtFreeVirtualMemory`).
    allocations: BTreeMap<u32, u32>,
    /// Live regions of the 64 KiB heap (`address -> size`): what a game gives back is a whole one.
    regions: BTreeMap<u32, u32>,
    /// Released regions of the 64 KiB heap (`address -> size`, merged with their neighbours).
    virt_free: BTreeMap<u32, u32>,
    /// Freed physical ranges below `next_phys` (`offset -> size`, merged with their neighbours).
    phys_free: BTreeMap<u32, u32>,
    /// Freed physical ranges not yet reusable (`freed at, offset, size`), oldest first.
    phys_quarantine: VecDeque<(Instant, u32, u32)>,
    phys_reuse_delay: Duration,
}

impl MemoryBookkeeping {
    /// Moves quarantined physical ranges that `ready` accepts (by free time, oldest first) to
    /// `phys_free`, merged with their free neighbours.
    fn release_quarantined(&mut self, ready: impl Fn(Instant) -> bool) {
        while let Some(&(freed, start, len)) = self.phys_quarantine.front() {
            if !ready(freed) {
                break;
            }
            self.phys_quarantine.pop_front();
            give_back(&mut self.phys_free, start, len);
        }
    }
}

/// Adds a range to `free`, merged with its free neighbours.
fn give_back(free: &mut BTreeMap<u32, u32>, mut start: u32, mut len: u32) {
    if let Some((&prev, &plen)) = free.range(..start).next_back()
        && prev + plen == start
    {
        free.remove(&prev);
        (start, len) = (prev, plen + len);
    }
    if let Some(nlen) = free.remove(&(start + len)) {
        len += nlen;
    }
    free.insert(start, len);
}

/// Takes `size` bytes out of the first range of `free` they fit in.
fn take_first_fit(free: &mut BTreeMap<u32, u32>, size: u32, align: u32) -> Option<u32> {
    let at = free.iter().find_map(|(&start, &len)| {
        let at = align_up(start, align);
        (at.checked_add(size)? <= start + len).then_some(at)
    })?;
    take(free, at, size);
    Some(at)
}

/// Takes `at..at + size` out of `free`, as far as it is in there.
fn take(free: &mut BTreeMap<u32, u32>, at: u32, size: u32) {
    let end = at.saturating_add(size);
    while let Some((&start, &len)) = free.range(..end).next_back()
        && start + len > at
    {
        free.remove(&start);
        if start < at {
            free.insert(start, at - start);
        }
        if start + len > end {
            free.insert(end, start + len - end);
        }
    }
}

/// Reserved contiguous 4 GiB guest virtual address space for Xbox 360 execution.
///
/// Big-endian loads/stores from recompiled code access `base.add(guest_addr as usize)` directly.
pub struct GuestMemory {
    base: *mut u8,
    /// The physical RAM section mapped at every `PHYSICAL_VIEWS` address (0 when borrowed).
    section: usize,
    /// Whether each 64 KiB granule is committed; outside `book` so `is_committed` and the
    /// already-committed fast path in `commit` never take a lock.
    /// Empty for a borrowed view, which treats everything as committed.
    committed: Vec<AtomicBool>,
    /// Lock-free 4 KiB physical page index (`pa >> 12`, `0..0x20000`) -> virtual base address
    /// (`0xA000_0000`, `0xC000_0000`, or `0xE000_0000`), so GPU `physical_to_virtual` never locks.
    phys_to_va: Vec<AtomicU32>,
    book: Mutex<MemoryBookkeeping>,
}

// SAFETY: GuestMemory owns a process-wide VirtualAlloc reservation and guards metadata with Mutex.
// Guest threads share memory coherently just like Xbox 360 hardware threads.
unsafe impl Send for GuestMemory {}
unsafe impl Sync for GuestMemory {}

impl GuestMemory {
    /// Reserves a contiguous 4 GiB guest virtual address space (`PAGE_NOACCESS`, 0 physical RAM until committed).
    pub fn new() -> Result<Self, MemoryError> {
        let (base, section) = reserve_4gib()?;
        let granules = GUEST_SPACE_SIZE / (COMMIT_GRANULE as usize);
        Ok(Self {
            base,
            section,
            committed: (0..granules).map(|_| AtomicBool::new(false)).collect(),
            phys_to_va: (0..0x2_0000).map(|_| AtomicU32::new(0)).collect(),
            book: Mutex::new(MemoryBookkeeping {
                next_virt_4k: 0x0002_0000,
                next_virt_64k: 0x4000_0000,
                next_stack_top: 0x7EF0_0000,
                next_phys: 0x0100_0000,
                allocations: BTreeMap::new(),
                regions: BTreeMap::new(),
                virt_free: BTreeMap::new(),
                phys_free: BTreeMap::new(),
                phys_quarantine: VecDeque::new(),
                phys_reuse_delay: PHYS_REUSE_DELAY,
            }),
        })
    }

    /// Creates a non-owning `GuestMemory` view over an existing 4 GiB `base` pointer.
    /// MUST be wrapped in `ManuallyDrop` so `Drop` does not free the borrowed reservation.
    pub(crate) fn from_borrowed_base(base: *mut u8) -> Self {
        Self {
            base,
            section: 0,
            committed: Vec::new(),
            phys_to_va: Vec::new(),
            book: Mutex::new(MemoryBookkeeping {
                next_virt_4k: 0,
                next_virt_64k: 0,
                next_stack_top: 0,
                next_phys: 0,
                allocations: BTreeMap::new(),
                regions: BTreeMap::new(),
                virt_free: BTreeMap::new(),
                phys_free: BTreeMap::new(),
                phys_quarantine: VecDeque::new(),
                phys_reuse_delay: PHYS_REUSE_DELAY,
            }),
        }
    }

    /// Raw base pointer of the 4 GiB guest virtual address space.
    #[inline]
    pub const fn base_ptr(&self) -> *mut u8 {
        self.base
    }

    /// Returns `true` if the 64 KiB granule containing `guest_addr` has been committed.
    pub fn is_committed(&self, guest_addr: u32) -> bool {
        let g = (guest_addr / COMMIT_GRANULE) as usize;
        if self.committed.is_empty() {
            return true;
        }
        self.committed
            .get(g)
            .is_some_and(|c| c.load(Ordering::Acquire))
    }

    /// Commits `[guest_addr, guest_addr + size)` as readable and writable guest memory.
    pub fn commit(&self, guest_addr: u32, size: u32) -> Result<(), MemoryError> {
        if size == 0 || self.committed.is_empty() {
            return Ok(());
        }
        let start_g = (guest_addr / COMMIT_GRANULE) as usize;
        let end_addr = u64::from(guest_addr) + u64::from(size);
        let end_g = end_addr.div_ceil(u64::from(COMMIT_GRANULE)).min(0x1_0000) as usize;

        // Lock-free fast path: the overwhelming majority of reads/writes hit committed granules.
        if (start_g..end_g).all(|g| self.committed[g].load(Ordering::Acquire)) {
            return Ok(());
        }

        // Held so two commits of one granule do not both map it.
        let _book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        if self.committed.is_empty() {
            return Ok(());
        }
        let done = |g: usize| self.committed[g].load(Ordering::Acquire);
        let mut g = start_g;
        while g < end_g {
            if !done(g) {
                let run_start = g;
                while g < end_g && !done(g) {
                    g += 1;
                }
                let run_off = run_start * (COMMIT_GRANULE as usize);
                let run_len = (g - run_start) * (COMMIT_GRANULE as usize);
                commit_range(self.base, run_off, run_len)?;
                for slot in &self.committed[run_start..g] {
                    slot.store(true, Ordering::Release);
                }
            } else {
                g += 1;
            }
        }
        Ok(())
    }

    /// Allocates zeroed memory from the system/4 KiB virtual heap (`0x0002_0000..0x3FFF_FFFF`).
    /// Small blocks share a page: a game makes thousands of 32-byte events, and none is freed.
    pub fn alloc_system(&self, size: u32, align: u32) -> Result<u32, MemoryError> {
        let align = align.max(0x10).next_power_of_two();
        let size = size.max(1);
        let addr = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            let aligned = align_up(book.next_virt_4k, align);
            let next = aligned
                .checked_add(align_up(size, 0x10))
                .ok_or(MemoryError::OutOfMemory)?;
            if next >= 0x3FFF_0000 {
                return Err(MemoryError::OutOfMemory);
            }
            book.next_virt_4k = next;
            book.allocations.insert(aligned, size);
            aligned
        };
        self.commit(addr, size)?;
        Ok(addr)
    }

    /// A block of the kernel's or XAM's pool: from 4 KiB up it starts on a page.
    pub fn alloc_pool(&self, size: u32) -> Result<u32, MemoryError> {
        self.alloc_system(size.max(16), if size < 0x1000 { 16 } else { 0x1000 })
    }

    /// Allocates zeroed memory from the user virtual heap (`0x4000_0000..0x6FFF_FFFF` for 64 KiB,
    /// or `0x0002_0000..0x3FFF_FFFF` for 4 KiB).
    pub fn alloc_virtual(
        &self,
        requested: u32,
        size: u32,
        large_pages: bool,
    ) -> Result<u32, MemoryError> {
        let size = align_up(
            size.max(0x1000),
            if large_pages { 0x1_0000 } else { 0x1000 },
        );
        if requested != 0 {
            self.commit(requested, size)?;
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            book.allocations.insert(requested, size);
            take(&mut book.virt_free, requested, size);
            return Ok(requested);
        }
        if !large_pages {
            return self.alloc_system(size, 0x1000);
        }
        let (addr, reused) = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            let reuse = take_first_fit(&mut book.virt_free, size, 0x1_0000);
            let addr = if let Some(addr) = reuse {
                addr
            } else {
                let aligned = align_up(book.next_virt_64k, 0x1_0000);
                let next = aligned.checked_add(size).ok_or(MemoryError::OutOfMemory)?;
                if next >= 0x6FFF_0000 {
                    return Err(MemoryError::OutOfMemory);
                }
                book.next_virt_64k = next;
                aligned
            };
            book.allocations.insert(addr, size);
            book.regions.insert(addr, size);
            (addr, reuse.is_some())
        };
        self.commit(addr, size)?;
        if reused {
            // As fresh pages.
            let _ = self.write_bytes(addr, &vec![0u8; size as usize]);
        }
        Ok(addr)
    }

    /// Gives a region of the 64 KiB heap back for reuse, with all that was committed in it (it
    /// stays committed on the PC). False if `addr` is not the start of a live one.
    pub fn free_virtual(&self, addr: u32) -> bool {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let Some(size) = book.regions.remove(&addr) else {
            return false;
        };
        let region = addr..addr + size;
        book.allocations.retain(|at, _| !region.contains(at));
        give_back(&mut book.virt_free, addr, size);
        true
    }

    /// Allocates a thread stack in `0x7000_0000..0x7EF0_0000`, returning `(stack_limit, stack_base)`.
    pub fn alloc_stack(&self, stack_size: u32) -> Result<(u32, u32), MemoryError> {
        let size = align_up(stack_size.max(0x1_0000), 0x1_0000);
        let (limit, base) = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            // Leave a 64 KiB guard gap above and below.
            let base = book.next_stack_top;
            let limit = base.checked_sub(size).ok_or(MemoryError::OutOfMemory)?;
            if limit < 0x7001_0000 {
                return Err(MemoryError::OutOfMemory);
            }
            book.next_stack_top = limit - 0x1_0000;
            book.allocations.insert(limit, size);
            (limit, base)
        };
        self.commit(limit, size)?;
        Ok((limit, base))
    }

    /// Allocates physical memory mapped into `0xA000_0000..0xBFFF_FFFF` (or `0xE000_0000` for 4 KiB),
    /// returning the guest virtual address.
    pub fn alloc_physical(&self, size: u32, align: u32) -> Result<u32, MemoryError> {
        let align = align.max(0x1000).next_power_of_two();
        let size = align_up(size.max(0x1000), 0x1000);
        let (va, phys, reused) = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let delay = book.phys_reuse_delay;
            book.release_quarantined(|freed| now.duration_since(freed) >= delay);
            // First fit in a freed range, else past everything handed out so far; when that runs
            // out, ranges still in quarantine beat failing the allocation.
            let mut reuse = take_first_fit(&mut book.phys_free, size, align);
            if reuse.is_none()
                && align_up(book.next_phys, align).saturating_add(size) >= 0x1FE0_0000
            {
                book.release_quarantined(|_| true);
                reuse = take_first_fit(&mut book.phys_free, size, align);
            }
            let reused = reuse.is_some();
            let phys = match reuse {
                Some(phys) => phys,
                None => {
                    let phys = align_up(book.next_phys, align);
                    let next = phys.checked_add(size).ok_or(MemoryError::OutOfMemory)?;
                    if next >= 0x1FE0_0000 {
                        return Err(MemoryError::OutOfMemory);
                    }
                    book.next_phys = next;
                    phys
                }
            };
            let va = 0xA000_0000u32 + phys;
            let first_page = (phys >> 12) as usize;
            let page_count = (size >> 12) as usize;
            let end_page = (first_page + page_count).min(self.phys_to_va.len());
            for (offset, slot) in self.phys_to_va[first_page..end_page].iter().enumerate() {
                let p = first_page + offset;
                slot.store(0xA000_0000 + ((p as u32) << 12), Ordering::Release);
            }
            book.allocations.insert(va, size);
            (va, phys, reused)
        };
        self.commit(va, size)?;
        if reused {
            // As fresh pages: titles rely on zeroed physical memory.
            let _ = self.write_bytes(va, &vec![0u8; size as usize]);
        }
        // Also commit low 0xC000_0000 mirror if needed later; GPU reads resolve through `phys_to_va`.
        let _ = phys;
        Ok(va)
    }

    /// `MmFreePhysicalMemory`: gives a physical allocation's range back for reuse (it stays
    /// committed). False if `va` is not the start of a live physical allocation.
    pub fn free_physical(&self, va: u32) -> bool {
        if !(0xA000_0000..0xC000_0000).contains(&va) {
            return false;
        }
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let Some(size) = book.allocations.remove(&va) else {
            return false;
        };
        book.phys_quarantine
            .push_back((Instant::now(), va - 0xA000_0000, size));
        true
    }

    #[cfg(test)]
    fn set_phys_reuse_delay(&self, delay: Duration) {
        self.book.lock().unwrap().phys_reuse_delay = delay;
    }

    /// Queries the size of a prior allocation (`MmQueryAllocationSize`).
    pub fn query_allocation_size(&self, guest_addr: u32) -> Option<u32> {
        let book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        book.allocations.get(&guest_addr).copied()
    }

    /// Converts a guest virtual address to a 29-bit Xbox 360 physical address (`MmGetPhysicalAddress`).
    #[inline]
    pub const fn virtual_to_physical(guest_addr: u32) -> u32 {
        guest_addr & 0x1FFF_FFFF
    }

    /// Resolves a 29-bit physical address back to the mapped guest virtual address (lock-free).
    #[inline]
    pub fn physical_to_virtual(&self, phys_addr: u32) -> u32 {
        let pa = phys_addr & 0x1FFF_FFFF;
        let page = (pa >> 12) as usize;
        let off = pa & 0xFFF;
        if let Some(slot) = self.phys_to_va.get(page) {
            let va_page = slot.load(Ordering::Acquire);
            if va_page != 0 {
                return va_page + off;
            }
        }
        0xA000_0000 + pa
    }

    /// [`Self::hash_bytes_at`] of 64 bytes out of every 2048: enough to tell that a whole buffer
    /// has been written again, reading little of it.
    pub fn hash_sample_at(&self, guest_addr: u32, len: usize) -> u64 {
        (0..len).step_by(2048).fold(len as u64, |h, at| {
            let part = self.hash_bytes_at(guest_addr + at as u32, (len - at).min(64));
            (h ^ part)
                .wrapping_mul(0x9E37_79B1_85EB_CA87)
                .rotate_left(27)
        })
    }

    /// Zero-copy 4-lane striped 64-bit hash over `[guest_addr, guest_addr + len)` directly in
    /// guest memory, avoiding heap copies when checking whether cached GPU textures changed.
    pub fn hash_bytes_at(&self, guest_addr: u32, len: usize) -> u64 {
        const P1: u64 = 0x9E37_79B1_85EB_CA87;
        const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
        const P3: u64 = 0x1656_67B1_9E37_79F9;
        const P4: u64 = 0x85EB_CA77_C2B2_AE63;
        if len == 0 {
            return 0xCBF2_9CE4_8422_2325;
        }
        let max_len = (GUEST_SPACE_SIZE - guest_addr as usize).min(len);
        let _ = self.commit(guest_addr, max_len.min(u32::MAX as usize) as u32);
        let mut h0 = 0xCBF2_9CE4_8422_2325u64 ^ (max_len as u64);
        let mut h1 = h0.wrapping_mul(P1);
        let mut h2 = h1.wrapping_mul(P2);
        let mut h3 = h2.wrapping_mul(P3);
        // SAFETY: `commit` ensures `[guest_addr, guest_addr + max_len)` is mapped and readable.
        // Using `read_unaligned` via raw pointer avoids forming a shared `&[u8]` slice.
        unsafe {
            let mut p = self.base.add(guest_addr as usize).cast_const();
            let mut rem = max_len;
            while rem >= 32 {
                let w0 = p.cast::<u64>().read_unaligned();
                let w1 = p.add(8).cast::<u64>().read_unaligned();
                let w2 = p.add(16).cast::<u64>().read_unaligned();
                let w3 = p.add(24).cast::<u64>().read_unaligned();
                h0 = (h0 ^ w0).wrapping_mul(P1).rotate_left(27);
                h1 = (h1 ^ w1).wrapping_mul(P2).rotate_left(31);
                h2 = (h2 ^ w2).wrapping_mul(P3).rotate_left(23);
                h3 = (h3 ^ w3).wrapping_mul(P4).rotate_left(29);
                p = p.add(32);
                rem -= 32;
            }
            while rem >= 8 {
                let w = p.cast::<u64>().read_unaligned();
                h0 = (h0 ^ w).wrapping_mul(P1).rotate_left(27);
                p = p.add(8);
                rem -= 8;
            }
            while rem > 0 {
                h1 = (h1 ^ u64::from(*p)).wrapping_mul(P2).rotate_left(13);
                p = p.add(1);
                rem -= 1;
            }
        }
        let mut h = h0 ^ h1.rotate_left(17) ^ h2.rotate_left(33) ^ h3.rotate_left(49);
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h
    }

    /// Copies a byte slice into guest virtual memory, committing pages as needed.
    pub fn write_bytes(&self, guest_addr: u32, data: &[u8]) -> Result<(), MemoryError> {
        if data.is_empty() {
            return Ok(());
        }
        let len = u32::try_from(data.len()).map_err(|_| MemoryError::OutOfMemory)?;
        self.commit(guest_addr, len)?;
        // SAFETY: `[guest_addr, guest_addr + data.len())` was just committed inside our 4 GiB reservation.
        unsafe {
            let dst = self.base.add(guest_addr as usize);
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        }
        Ok(())
    }

    /// Reads `len` bytes out of guest virtual memory into a `Vec<u8>`.
    pub fn read_bytes(&self, guest_addr: u32, len: usize) -> Vec<u8> {
        if len == 0 {
            return Vec::new();
        }
        let mut out = vec![0u8; len];
        self.read_bytes_into(guest_addr, &mut out);
        out
    }

    /// Reads `out.len()` bytes out of guest virtual memory into `out` without allocating.
    pub fn read_bytes_into(&self, guest_addr: u32, out: &mut [u8]) {
        let len = out.len();
        if len == 0 {
            return;
        }
        let _ = self.commit(guest_addr, len as u32);
        // SAFETY: `commit` ensures the pages inside our 4 GiB reservation are readable.
        unsafe {
            let src = self.base.add(guest_addr as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), len);
        }
    }

    /// Reads a null-terminated ASCII/UTF-8 C string from guest memory (capped at `max_len`).
    pub fn read_c_string(&self, guest_addr: u32, max_len: usize) -> String {
        if guest_addr == 0 || max_len == 0 {
            return String::new();
        }
        let mut bytes = Vec::new();
        for i in 0..max_len {
            let b = self.read_u8(guest_addr.wrapping_add(i as u32));
            if b == 0 {
                break;
            }
            bytes.push(b);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[inline]
    pub fn read_u8(&self, addr: u32) -> u8 {
        // SAFETY: caller accesses committed guest memory within the 4 GiB reservation.
        unsafe { *self.base.add(addr as usize) }
    }

    #[inline]
    pub fn write_u8(&self, addr: u32, val: u8) {
        // SAFETY: caller accesses committed guest memory within the 4 GiB reservation.
        unsafe {
            *self.base.add(addr as usize) = val;
        }
    }

    #[inline]
    pub fn read_be_u16(&self, addr: u32) -> u16 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u16>()).to_be() }
    }

    #[inline]
    pub fn write_be_u16(&self, addr: u32, val: u16) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u16>(), val.to_be());
        }
    }

    /// Hardware-atomic 32-bit big-endian load (for PowerPC `lwarx`).
    #[inline]
    pub fn atomic_load_be_u32(&self, aligned_addr: u32) -> u32 {
        use std::sync::atomic::{AtomicU32, Ordering};
        // SAFETY: `aligned_addr` is 4-byte aligned inside the 4 GiB guest reservation.
        let atom = unsafe {
            &*(self
                .base
                .add((aligned_addr & !3) as usize)
                .cast::<AtomicU32>())
        };
        u32::from_be(atom.load(Ordering::Acquire))
    }

    /// Hardware-atomic 32-bit big-endian compare-exchange (for PowerPC `stwcx.`).
    #[inline]
    pub fn atomic_cas_be_u32(&self, aligned_addr: u32, expected: u32, new_val: u32) -> bool {
        use std::sync::atomic::{AtomicU32, Ordering};
        // SAFETY: `aligned_addr` is 4-byte aligned inside the 4 GiB guest reservation.
        let atom = unsafe {
            &*(self
                .base
                .add((aligned_addr & !3) as usize)
                .cast::<AtomicU32>())
        };
        atom.compare_exchange(
            expected.to_be(),
            new_val.to_be(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
    }

    /// Hardware-atomic 64-bit big-endian load (for PowerPC `ldarx`).
    #[inline]
    pub fn atomic_load_be_u64(&self, aligned_addr: u32) -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        // SAFETY: `aligned_addr` is 8-byte aligned inside the 4 GiB guest reservation.
        let atom = unsafe {
            &*(self
                .base
                .add((aligned_addr & !7) as usize)
                .cast::<AtomicU64>())
        };
        u64::from_be(atom.load(Ordering::Acquire))
    }

    /// Hardware-atomic 64-bit big-endian compare-exchange (for PowerPC `stdcx.`).
    #[inline]
    pub fn atomic_cas_be_u64(&self, aligned_addr: u32, expected: u64, new_val: u64) -> bool {
        use std::sync::atomic::{AtomicU64, Ordering};
        // SAFETY: `aligned_addr` is 8-byte aligned inside the 4 GiB guest reservation.
        let atom = unsafe {
            &*(self
                .base
                .add((aligned_addr & !7) as usize)
                .cast::<AtomicU64>())
        };
        atom.compare_exchange(
            expected.to_be(),
            new_val.to_be(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
    }

    #[inline]
    pub fn read_be_u32(&self, addr: u32) -> u32 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u32>()).to_be() }
    }

    #[inline]
    pub fn write_be_u32(&self, addr: u32, val: u32) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u32>(), val.to_be());
        }
    }

    #[inline]
    pub fn read_be_u64(&self, addr: u32) -> u64 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u64>()).to_be() }
    }

    #[inline]
    pub fn write_be_u64(&self, addr: u32, val: u64) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u64>(), val.to_be());
        }
    }

    #[inline]
    pub fn read_le_u16(&self, addr: u32) -> u16 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u16>()).to_le() }
    }

    #[inline]
    pub fn write_le_u16(&self, addr: u32, val: u16) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u16>(), val.to_le());
        }
    }

    #[inline]
    pub fn read_le_u32(&self, addr: u32) -> u32 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u32>()).to_le() }
    }

    #[inline]
    pub fn write_le_u32(&self, addr: u32, val: u32) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u32>(), val.to_le());
        }
    }

    #[inline]
    pub fn read_le_u64(&self, addr: u32) -> u64 {
        // SAFETY: unaligned read inside the 4 GiB guest reservation.
        unsafe { std::ptr::read_unaligned(self.base.add(addr as usize).cast::<u64>()).to_le() }
    }

    #[inline]
    pub fn write_le_u64(&self, addr: u32, val: u64) {
        // SAFETY: unaligned write inside the 4 GiB guest reservation.
        unsafe {
            std::ptr::write_unaligned(self.base.add(addr as usize).cast::<u64>(), val.to_le());
        }
    }

    /// Reads 16 big-endian bytes into 4 host-endian `u32` lanes.
    #[inline]
    pub fn read_be_u128_lanes(&self, addr: u32) -> [u32; 4] {
        [
            self.read_be_u32(addr),
            self.read_be_u32(addr.wrapping_add(4)),
            self.read_be_u32(addr.wrapping_add(8)),
            self.read_be_u32(addr.wrapping_add(12)),
        ]
    }

    /// Writes 4 host-endian `u32` lanes as 16 big-endian bytes.
    #[inline]
    pub fn write_be_u128_lanes(&self, addr: u32, lanes: [u32; 4]) {
        self.write_be_u32(addr, lanes[0]);
        self.write_be_u32(addr.wrapping_add(4), lanes[1]);
        self.write_be_u32(addr.wrapping_add(8), lanes[2]);
        self.write_be_u32(addr.wrapping_add(12), lanes[3]);
    }
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        release_4gib(self.base, self.section);
    }
}

#[inline]
const fn align_up(val: u32, align: u32) -> u32 {
    (val + align - 1) & !(align - 1)
}

/// Xbox 360 physical RAM. Every guest view of it (`PHYSICAL_VIEWS`) shares the same bytes, as on
/// the console: D3D allocates textures through 0xA0000000 and `LockRect` returns 0xC0000000 pointers.
const PHYSICAL_SIZE: usize = 0x2000_0000;
// shortcut: 0xE0000000 (4 KiB pages) stays unaliased; the console maps it 0x1000 bytes off, which a
// 64 KiB-granular Windows view cannot express. Alias it once a title reads physical memory there.
const PHYSICAL_VIEWS: [usize; 2] = [0xA000_0000, 0xC000_0000];
/// Ordinary reserved ranges around the physical views, committed on demand.
const PLAIN_RANGES: [(usize, usize); 2] = [(0, 0xA000_0000), (0xE000_0000, 0x2000_0000)];

#[cfg(windows)]
fn reserve_4gib() -> Result<(*mut u8, usize), MemoryError> {
    let process: HANDLE = INVALID_HANDLE_VALUE; // GetCurrentProcess() pseudo handle
    // SAFETY: a 4 GiB placeholder reservation commits no RAM; it is split and each part replaced by
    // either a view of the physical section or an ordinary reservation, all inside the placeholder.
    unsafe {
        let base = VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            GUEST_SPACE_SIZE,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        )
        .cast::<u8>();
        if base.is_null() {
            return Err(MemoryError::ReserveFailed);
        }
        // SEC_RESERVE: pages are committed on demand like the rest; a commit through one view
        // commits the section page for every view.
        let section = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE | SEC_RESERVE,
            0,
            PHYSICAL_SIZE as u32,
            std::ptr::null(),
        );
        if section.is_null() {
            return Err(MemoryError::ReserveFailed);
        }
        for va in PHYSICAL_VIEWS {
            let at = base.add(va).cast();
            let split = VirtualFree(at, PHYSICAL_SIZE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
            let view = MapViewOfFile3(
                section,
                process,
                at,
                0,
                PHYSICAL_SIZE,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            );
            if split == 0 || view.Value.is_null() {
                return Err(MemoryError::ReserveFailed);
            }
        }
        for (start, len) in PLAIN_RANGES {
            let r = VirtualAlloc2(
                std::ptr::null_mut(),
                base.add(start).cast(),
                len,
                MEM_RESERVE | MEM_REPLACE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            );
            if r.is_null() {
                return Err(MemoryError::ReserveFailed);
            }
        }
        Ok((base, section as usize))
    }
}

#[cfg(windows)]
fn commit_range(base: *mut u8, offset: usize, len: usize) -> Result<(), MemoryError> {
    // SAFETY: `[offset, offset + len)` lies inside the 4 GiB VirtualAlloc reservation owned by GuestMemory.
    let ptr = unsafe { VirtualAlloc(base.add(offset).cast(), len, MEM_COMMIT, PAGE_READWRITE) };
    if ptr.is_null() {
        Err(MemoryError::CommitFailed {
            addr: offset as u32,
            size: len as u32,
        })
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn release_4gib(base: *mut u8, section: usize) {
    if !base.is_null() {
        // SAFETY: `base` and `section` come from `reserve_4gib`, which mapped these views and ranges.
        unsafe {
            for va in PHYSICAL_VIEWS {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: base.add(va).cast(),
                });
            }
            for (start, _) in PLAIN_RANGES {
                VirtualFree(base.add(start).cast(), 0, MEM_RELEASE);
            }
            CloseHandle(section as HANDLE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_committed_does_not_wait_for_the_bookkeeping_lock() {
        let mem = std::sync::Arc::new(GuestMemory::new().unwrap());
        mem.commit(0x4000_0000, 0x1_0000).unwrap();
        let held = mem.book.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let m = std::sync::Arc::clone(&mem);
        std::thread::spawn(move || {
            let _ = tx.send((m.is_committed(0x4000_0000), m.is_committed(0x5000_0000)));
        });
        let answer = rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(held);
        assert_eq!(answer, Ok((true, false)));
    }

    #[test]
    fn physical_memory_reads_the_same_through_its_a_and_c_views() {
        // D3D's LockRect hands titles 0xC0000000-view pointers to textures allocated in 0xA0000000.
        let mem = GuestMemory::new().unwrap();
        let a = mem.alloc_physical(0x2000, 0x1000).unwrap();
        assert!((0xA000_0000..0xC000_0000).contains(&a));
        let c = a + 0x2000_0000;
        mem.write_be_u32(a + 4, 0x1234_5678);
        assert_eq!(mem.read_be_u32(c + 4), 0x1234_5678);
        mem.write_be_u32(c + 0x1000, 0xCAFE_F00D);
        assert_eq!(mem.read_be_u32(a + 0x1000), 0xCAFE_F00D);
        // Ordinary virtual memory still commits on demand.
        let v = mem.alloc_virtual(0, 0x1_0000, true).unwrap();
        mem.write_be_u32(v, 7);
        assert_eq!(mem.read_be_u32(v), 7);
    }

    #[test]
    fn small_system_blocks_share_a_page() {
        let mem = GuestMemory::new().expect("reserve");
        let blocks: Vec<u32> = (0..1000)
            .map(|_| mem.alloc_system(0x20, 16).expect("block"))
            .collect();
        for pair in blocks.windows(2) {
            assert!(pair[1] - pair[0] >= 0x20, "{pair:08X?} overlap");
        }
        assert!(blocks[999] - blocks[0] <= 1000 * 0x20);
        // Pages still start on a page, and nothing small lands in them.
        let pages = mem.alloc_virtual(0, 0x1800, false).expect("pages");
        assert_eq!(pages % 0x1000, 0);
        assert!(mem.alloc_system(4, 4).expect("block") >= pages + 0x2000);
    }

    #[test]
    fn released_virtual_memory_is_reused() {
        let mem = GuestMemory::new().expect("reserve");
        let a = mem.alloc_virtual(0, 0x3_0000, true).unwrap();
        let b = mem.alloc_virtual(0, 0x1_0000, true).unwrap();
        // A game reserves a region, then commits parts of it.
        assert_eq!(mem.alloc_virtual(a, 0x1000, true).unwrap(), a);
        mem.write_be_u32(a + 0x2_0000, 7);
        assert!(!mem.free_virtual(a + 0x1_0000), "not the start of one");
        assert!(mem.free_virtual(a));
        assert!(!mem.free_virtual(a), "already free");
        assert_eq!(mem.query_allocation_size(a), None);
        // The middle of it is asked for by its address: that part is not handed out again.
        mem.alloc_virtual(a + 0x1_0000, 0x1_0000, true).unwrap();
        assert_eq!(mem.alloc_virtual(0, 0x1_0000, true).unwrap(), a);
        assert_eq!(mem.alloc_virtual(0, 0x1_0000, true).unwrap(), a + 0x2_0000);
        assert_eq!(mem.read_be_u32(a + 0x2_0000), 0, "zeroed");
        // The neighbours are one range again.
        for region in [a + 0x2_0000, b] {
            assert!(mem.free_virtual(region));
        }
        assert_eq!(mem.alloc_virtual(0, 0x2_0000, true).unwrap(), a + 0x2_0000);
    }

    #[test]
    fn freed_physical_memory_is_reused() {
        let mem = GuestMemory::new().expect("reserve");
        mem.set_phys_reuse_delay(Duration::ZERO);
        let a = mem.alloc_physical(0x3000, 0x1000).unwrap();
        let b = mem.alloc_physical(0x1000, 0x1000).unwrap();
        assert!(mem.free_physical(a));
        assert!(!mem.free_physical(a), "already free");
        assert_eq!(mem.alloc_physical(0x2000, 0x1000).unwrap(), a, "first fit");
        assert_eq!(mem.alloc_physical(0x1000, 0x1000).unwrap(), a + 0x2000);
        assert!(mem.free_physical(b));
        // Kinect Sports allocates and frees far more than 512 MiB over a run.
        for _ in 0..2000 {
            let p = mem
                .alloc_physical(0x10_0000, 0x1000)
                .expect("reuses freed memory");
            assert!(mem.free_physical(p));
        }
    }

    #[test]
    fn freed_physical_memory_is_aligned_as_asked() {
        let mem = GuestMemory::new().expect("reserve");
        mem.set_phys_reuse_delay(Duration::ZERO);
        let a = mem.alloc_physical(0x1000, 0x4000).unwrap();
        let b = mem.alloc_physical(0x7000, 0x1000).unwrap();
        assert_eq!(b, a + 0x1000);
        assert!(mem.free_physical(b));
        // The range starts at `a + 0x1000` and ends at `a + 0x8000`.
        let past = mem.alloc_physical(0x5000, 0x4000).unwrap();
        assert!(past >= a + 0x8000, "too big once aligned");
        assert_eq!(mem.alloc_physical(0x4000, 0x4000).unwrap(), a + 0x4000);
        assert_eq!(mem.alloc_physical(0x3000, 0x1000).unwrap(), b, "the gap");
    }

    #[test]
    fn freed_physical_memory_waits_before_reuse() {
        let mem = GuestMemory::new().expect("reserve");
        let a = mem.alloc_physical(0x1000, 0x1000).unwrap();
        assert!(mem.free_physical(a));
        assert_ne!(
            mem.alloc_physical(0x1000, 0x1000).unwrap(),
            a,
            "still in quarantine"
        );
        mem.set_phys_reuse_delay(Duration::ZERO);
        assert_eq!(mem.alloc_physical(0x1000, 0x1000).unwrap(), a);
        // Running out takes quarantined ranges too (JD2015 frees and reallocates all session).
        mem.set_phys_reuse_delay(Duration::from_secs(3600));
        for _ in 0..2000 {
            let p = mem
                .alloc_physical(0x10_0000, 0x1000)
                .expect("reuses quarantined memory");
            assert!(mem.free_physical(p));
        }
    }

    #[test]
    fn read_bytes_into_matches_read_bytes() {
        let mem = GuestMemory::new().unwrap();
        let addr = mem.alloc_virtual(0, 0x1000, true).unwrap();
        let src: Vec<u8> = (0u8..=255).collect();
        mem.write_bytes(addr, &src).unwrap();
        let mut dst = vec![0u8; src.len()];
        mem.read_bytes_into(addr, &mut dst);
        assert_eq!(dst, mem.read_bytes(addr, src.len()));
    }
}
