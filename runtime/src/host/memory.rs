//! Guest memory region tracking and POSIX virtual memory primitives.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

/// Guest virtual page size (16 KiB, matching Apple Silicon / iOS).
pub const PAGE_SIZE: u64 = 0x4000;

const MAX_REGIONS: usize = 512;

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
        }
    }

    pub fn reset(&self) {
        self.count.store(0, Ordering::Release);
    }

    /// Publish one guest memory region. Intended to be called during setup or
    /// sequentially from the guest thread.
    pub fn register(&self, start: u64, end: u64, writable: bool) {
        if end <= start {
            return;
        }
        let Ok(index) = self.count.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            let i = c as usize;
            (i < MAX_REGIONS).then_some(c + 1)
        }) else {
            return;
        };
        let index = index as usize;
        self.starts[index].store(start, Ordering::Relaxed);
        self.flags[index].store(u64::from(writable), Ordering::Relaxed);
        // Publish `ends` last with Release so readers seeing non-zero `ends`
        // observe initialized `starts` and `flags`.
        self.ends[index].store(end, Ordering::Release);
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
        let count = self.count.load(Ordering::Acquire).min(MAX_REGIONS as u64) as usize;
        // Scan newest-first so remapped/reprotected regions shadow stale entries.
        for index in (0..count).rev() {
            let region_end = self.ends[index].load(Ordering::Acquire);
            if region_end == 0 {
                continue;
            }
            let start = self.starts[index].load(Ordering::Relaxed);
            if address >= start && end <= region_end {
                if write && self.flags[index].load(Ordering::Relaxed) == 0 {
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
