//! Guest memory region tracking and POSIX virtual memory primitives.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

/// Guest virtual page size (16 KiB, matching Apple Silicon / iOS).
pub const PAGE_SIZE: u64 = 0x4000;

const MAX_REGIONS: usize = 16384;
/// Preserve the initial dyld_shared_cache / Mach-O image regions when the
/// dynamic tail wraps around after heavy `map_file` / OOL churn.
const STATIC_REGION_RESERVE: usize = 256;
/// Lock-free direct-mapped hot cache (1 MiB buckets) so stack/heap/dyld_shared_cache
/// accesses remain O(1) even when `count` reaches `MAX_REGIONS`.
const HOT_SLOTS: usize = 64;

/// Lock-free, async-signal-safe table of published guest memory regions.
///
/// Mirrors the device's `hm_guest_copy_in` / `hm_guest_copy_out` boundary:
/// addresses outside a published region are rejected with `EFAULT` (14), and
/// writes into a read-only region are rejected with `EACCES` (13).
pub struct RegionTable {
    starts: [AtomicU64; MAX_REGIONS],
    ends: [AtomicU64; MAX_REGIONS],
    flags: [AtomicU64; MAX_REGIONS],
    count: AtomicU64,
    hot_starts: [AtomicU64; HOT_SLOTS],
    hot_ends: [AtomicU64; HOT_SLOTS],
    hot_flags: [AtomicU64; HOT_SLOTS],
    /// Seqlock per hot slot: 0 = empty/invalid, odd = writer active, even > 0 = valid.
    hot_seq: [AtomicU64; HOT_SLOTS],
}

impl Default for RegionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionTable {
    pub const fn new() -> Self {
        Self {
            starts: [const { AtomicU64::new(0) }; MAX_REGIONS],
            ends: [const { AtomicU64::new(0) }; MAX_REGIONS],
            flags: [const { AtomicU64::new(0) }; MAX_REGIONS],
            count: AtomicU64::new(0),
            hot_starts: [const { AtomicU64::new(0) }; HOT_SLOTS],
            hot_ends: [const { AtomicU64::new(0) }; HOT_SLOTS],
            hot_flags: [const { AtomicU64::new(0) }; HOT_SLOTS],
            hot_seq: [const { AtomicU64::new(0) }; HOT_SLOTS],
        }
    }

    pub fn reset(&self) {
        self.count.store(0, Ordering::Release);
        for slot in &self.hot_seq {
            slot.store(0, Ordering::Release);
        }
    }

    /// Publish one guest memory region. Intended to be called during setup or
    /// sequentially from the guest thread.
    pub fn register(&self, start: u64, end: u64, writable: bool) {
        if end <= start {
            return;
        }
        // Always append to the newest slot so `check()`'s newest-first scan
        // never hits a newer overlapping stale region before an updated older slot.
        let raw = self.count.fetch_add(1, Ordering::AcqRel) as usize;
        let index = if raw < MAX_REGIONS {
            raw
        } else {
            let dyn_cap = MAX_REGIONS - STATIC_REGION_RESERVE;
            STATIC_REGION_RESERVE + ((raw - MAX_REGIONS) % dyn_cap)
        };
        // Temporarily zero `ends` before mutating `starts`/`flags` when reusing a slot.
        if raw >= MAX_REGIONS {
            self.ends[index].store(0, Ordering::Release);
        }
        self.starts[index].store(start, Ordering::Relaxed);
        self.flags[index].store(u64::from(writable), Ordering::Relaxed);
        // Publish `ends` last with Release so readers seeing non-zero `ends`
        // observe initialized `starts` and `flags`.
        self.ends[index].store(end, Ordering::Release);
        // Invalidate only hot cache slots that overlap `[start, end)` so
        // unrelated hot regions (stack, heap, dyld_shared_cache) stay O(1).
        for s in 0..HOT_SLOTS {
            let seq = self.hot_seq[s].load(Ordering::Acquire);
            if seq == 0 {
                continue;
            }
            let hs = self.hot_starts[s].load(Ordering::Relaxed);
            let he = self.hot_ends[s].load(Ordering::Relaxed);
            if (seq & 1) != 0 || (hs < end && start < he) {
                self.hot_seq[s].store(0, Ordering::Release);
            }
        }
    }

    /// Validate a guest memory range and return the host pointer on success.
    ///
    /// # Safety
    /// Callers must only register mappings that remain live for the duration of
    /// the guest run.
    pub unsafe fn check(&self, address: u64, size: u64, write: bool) -> Result<*mut u8, u32> {
        if size == 0 {
            return Ok(address as *mut u8);
        }
        let Some(end) = address.checked_add(size) else {
            return Err(14); // EFAULT
        };
        let slot = ((address >> 20) as usize) & (HOT_SLOTS - 1);
        let seq1 = self.hot_seq[slot].load(Ordering::Acquire);
        if seq1 != 0 && (seq1 & 1) == 0 {
            let hs = self.hot_starts[slot].load(Ordering::Relaxed);
            let he = self.hot_ends[slot].load(Ordering::Relaxed);
            let hf = self.hot_flags[slot].load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            let seq2 = self.hot_seq[slot].load(Ordering::Relaxed);
            if seq1 == seq2 && address >= hs && end <= he {
                if write && hf == 0 {
                    return Err(13); // EACCES
                }
                return Ok(address as *mut u8);
            }
        }
        let count = self.count.load(Ordering::Acquire).min(MAX_REGIONS as u64) as usize;
        // Scan newest-first so remapped/reprotected regions shadow stale entries.
        for index in (0..count).rev() {
            let region_end = self.ends[index].load(Ordering::Acquire);
            if region_end == 0 {
                continue;
            }
            let start = self.starts[index].load(Ordering::Relaxed);
            if address >= start && end <= region_end {
                let flag = self.flags[index].load(Ordering::Relaxed);
                // Best-effort lock-free install into the hot cache slot.
                let cur = self.hot_seq[slot].load(Ordering::Relaxed);
                if (cur & 1) == 0 {
                    let writing = cur.wrapping_add(1);
                    if self.hot_seq[slot]
                        .compare_exchange(cur, writing, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
                    {
                        self.hot_starts[slot].store(start, Ordering::Relaxed);
                        self.hot_ends[slot].store(region_end, Ordering::Relaxed);
                        self.hot_flags[slot].store(flag, Ordering::Relaxed);
                        let done = writing.wrapping_add(1);
                        self.hot_seq[slot].store(if done == 0 { 2 } else { done }, Ordering::Release);
                    }
                }
                if write && flag == 0 {
                    return Err(13); // EACCES
                }
                return Ok(address as *mut u8);
            }
        }
        Err(14)
    }
}

pub fn round_up_page(value: u64) -> u64 {
    (value + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

/// Reserve an anonymous `PROT_NONE` range of `span` bytes.
pub fn reserve(span: u64) -> Result<u64, String> {
    unsafe {
        let address = libc::mmap(
            std::ptr::null_mut(),
            span as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        if address == libc::MAP_FAILED {
            return Err(format!(
                "reserve {span:#x} bytes: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(address as u64)
    }
}

/// Map `size` bytes at `address`, page-aligning both the address and length.
pub fn map_fixed(address: u64, size: u64, writable: bool) -> Result<*mut c_void, String> {
    let down = address & !(PAGE_SIZE - 1);
    let lead = address - down;
    let mapped = round_up_page(lead + size);
    unsafe {
        let memory = libc::mmap(
            down as *mut c_void,
            mapped as usize,
            if writable {
                libc::PROT_READ | libc::PROT_WRITE
            } else {
                libc::PROT_READ
            },
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
            -1,
            0,
        );
        if memory == libc::MAP_FAILED {
            return Err(format!(
                "map {size:#x} at {address:#x}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(memory)
    }
}

/// Apply final page protections to a mapped range.
///
/// # Safety
/// The caller must own the mapping covering `[address, address + size)`.
pub unsafe fn protect(
    address: *mut c_void,
    size: u64,
    executable: bool,
    writable: bool,
) -> Result<(), String> {
    let mut protection = libc::PROT_READ;
    if writable {
        protection |= libc::PROT_WRITE;
    }
    if executable {
        protection |= libc::PROT_EXEC;
    }
    let down = (address as u64) & !(PAGE_SIZE - 1);
    let mapped = round_up_page(address as u64 - down + size);
    if unsafe { libc::mprotect(down as *mut c_void, mapped as usize, protection) } != 0 {
        return Err(format!(
            "mprotect {size:#x} at {address:p}: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Flush the instruction cache after rewriting executable guest pages.
pub fn flush_instruction_cache(start: u64, end: u64) {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn sys_icache_invalidate(start: *mut c_void, len: usize);
        }
        if end > start {
            unsafe {
                sys_icache_invalidate(start as *mut c_void, (end - start) as usize);
            }
        }
    }
    #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
    {
        let mut address = start;
        while address < end {
            unsafe {
                std::arch::asm!(
                    "ic ivau, {address}",
                    address = in(reg) address as usize,
                    options(nostack, preserves_flags)
                );
            }
            address += 64;
        }
        unsafe {
            std::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_arch = "aarch64")))]
    {
        let _ = (start, end);
    }
}
