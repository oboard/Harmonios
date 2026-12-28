//! Guest Metal -> macOS MoltenVK bridge wiring for `hm-emulator`.
//!
//! Resolves ObjC runtime & dyld symbols dynamically from the mapped iOS
//! `dyld_shared_cache` export tries (zero hardcoded offsets, works across
//! iOS versions) and triggers `hm_ca_renderer_register_default_metal_device()`
//! via a 1-shot `LC_MAIN` entry hook after `dyld` finishes library initializers.

use harmonios_runtime::host::LoadedSharedCache;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// `brk #0x484f` — 1-shot hook patched at `LC_MAIN` of graphics daemons
/// (`backboardd`, `SpringBoard`) to register the Vulkan-backed `MTLDevice`
/// after `dyld` completes all framework initializers.
pub const BRK_MAIN_ENTRY: u32 = 0xd429_09e0;

extern "C" {
    fn hm_ca_renderer_register_default_metal_device() -> bool;
    fn hm_metal_objc_device_create() -> u64;
    fn hm_metal_objc_last_error() -> *const c_char;
    fn hm_metal_objc_gpu_hud_totals(
        out_commits: *mut u64,
        out_passes: *mut u64,
        out_draws: *mut u64,
        out_work_us: *mut u64,
    );
    fn hm_iokit_on_vsync_tick(timestamp_ns: u64, period_ns: u64, seq: u64, hardware_backed: bool);
    fn hm_iokit_front_surface_id() -> u32;
    fn hm_emulator_set_metal_process_info(pid: u32, argv0: *const c_char);
    pub fn hm_main_entry_trampoline();
}

static VSYNC_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn start_vsync_thread() {
    if VSYNC_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let pid = CURRENT_PID.load(Ordering::Acquire);
    let _ = std::thread::Builder::new()
        .name("hm-vsync-60hz".into())
        .spawn(move || {
            let mut seq = 1u64;
            let period_ns = 16_666_667u64;
            let mut last_log = std::time::Instant::now();
            loop {
                let mut ts = libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
                unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut ts) };
                let now_ns = (ts.tv_sec as u64)
                    .saturating_mul(1_000_000_000)
                    .saturating_add(ts.tv_nsec as u64);
                unsafe { hm_iokit_on_vsync_tick(now_ns, period_ns, seq, false) };
                seq = seq.wrapping_add(1);
                if last_log.elapsed() >= std::time::Duration::from_secs(5) {
                    last_log = std::time::Instant::now();
                    let (mut c, mut p, mut d, mut w) = (0u64, 0u64, 0u64, 0u64);
                    unsafe { hm_metal_objc_gpu_hud_totals(&mut c, &mut p, &mut d, &mut w) };
                    let front = unsafe { hm_iokit_front_surface_id() };
                    if std::env::var("HM_TRACE_METAL_HUD").as_deref() == Ok("1") {
                        eprintln!(
                            "[metal_hud] pid={pid} commits={c} passes={p} draws={d} work_us={w} front_sid={front} vsync_seq={seq}"
                        );
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        });
}

static CACHE_BASE: AtomicU64 = AtomicU64::new(0);
static CACHE_SLIDE: AtomicU64 = AtomicU64::new(0);
static CURRENT_PID: AtomicU32 = AtomicU32::new(0);

static MAIN_HOOK_PC: AtomicU64 = AtomicU64::new(0);
static MAIN_HOOK_ORIG_INSN: AtomicU32 = AtomicU32::new(0);

static SYMBOL_CACHE: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

pub fn init_for_process(cache: &LoadedSharedCache, pid: u32, guest_exe_path: &str) {
    CACHE_BASE.store(cache.base, Ordering::Release);
    CACHE_SLIDE.store(cache.base.wrapping_sub(cache.preferred_base), Ordering::Release);
    CURRENT_PID.store(pid, Ordering::Release);
    if let Ok(c_path) = CString::new(guest_exe_path) {
        unsafe { hm_emulator_set_metal_process_info(pid, c_path.as_ptr()) };
    }
    if should_register_metal(guest_exe_path) {
        // Pre-warm the MoltenVK VkDevice + command shaders on the clean host
        // stack before guest dyld runs (avoids MTLLibraryErrorCompileFailure
        // when SpringBoard invokes MoltenVK from the guest stack at LC_MAIN).
        let dev = unsafe { hm_metal_objc_device_create() };
        if dev == 0 {
            let err_ptr = unsafe { hm_metal_objc_last_error() };
            let err = if !err_ptr.is_null() {
                unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy()
            } else {
                std::borrow::Cow::Borrowed("")
            };
            eprintln!("[metal_bridge] pid={pid} prewarm device_create failed: {err:?}");
        }
    }
}

/// Returns true if `guest_exe_path` should receive a Vulkan-backed `MTLDevice`
/// at `LC_MAIN` entry.
pub fn should_register_metal(guest_exe_path: &str) -> bool {
    if std::env::var_os("HM_DISABLE_METAL").is_some() {
        return false;
    }
    let name = guest_exe_path.rsplit('/').next().unwrap_or(guest_exe_path);
    matches!(
        name,
        "backboardd"
            | "SpringBoard"
            | "Carousel"
            | "PineBoard"
            | "mediaserverd"
            | "PosterBoard"
            | "ChronoCore"
    )
}

/// Patch a 1-shot `BRK_MAIN_ENTRY` at `main_pc` so `signals.rs` intercepts
/// `main()` entry right after `dyld` finishes all initializers.
pub fn install_main_entry_hook(main_pc: u64) -> Result<(), String> {
    if main_pc == 0 || (main_pc & 3) != 0 {
        return Err(format!("invalid main_pc {main_pc:#x}"));
    }
    let page = main_pc & !0x3fff;
    let orig = unsafe { (main_pc as *const u32).read_volatile() };
    unsafe {
        if libc::mprotect(
            page as *mut libc::c_void,
            0x4000,
            libc::PROT_READ | libc::PROT_WRITE,
        ) != 0
        {
            return Err(format!("mprotect RW failed at {page:#x}"));
        }
        (main_pc as *mut u32).write_volatile(BRK_MAIN_ENTRY);
        extern "C" {
            fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
        }
        sys_icache_invalidate(main_pc as *mut libc::c_void, 4);
        if libc::mprotect(
            page as *mut libc::c_void,
            0x4000,
            libc::PROT_READ | libc::PROT_EXEC,
        ) != 0
        {
            return Err(format!("mprotect RX failed at {page:#x}"));
        }
    }
    MAIN_HOOK_ORIG_INSN.store(orig, Ordering::Release);
    MAIN_HOOK_PC.store(main_pc, Ordering::Release);
    Ok(())
}

/// Called from `signals.rs` when `BRK_MAIN_ENTRY` fires. Restores the original
/// instruction at `main_pc` and returns `true` if this was our hook.
pub fn consume_main_entry_hook(pc: u64) -> bool {
    let hook_pc = MAIN_HOOK_PC.load(Ordering::Acquire);
    if hook_pc == 0 || hook_pc != pc {
        return false;
    }
    if MAIN_HOOK_PC
        .compare_exchange(hook_pc, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let orig = MAIN_HOOK_ORIG_INSN.load(Ordering::Acquire);
    let page = hook_pc & !0x3fff;
    unsafe {
        if libc::mprotect(
            page as *mut libc::c_void,
            0x4000,
            libc::PROT_READ | libc::PROT_WRITE,
        ) == 0
        {
            (hook_pc as *mut u32).write_volatile(orig);
            extern "C" {
                fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
            }
            sys_icache_invalidate(hook_pc as *mut libc::c_void, 4);
            let _ = libc::mprotect(
                page as *mut libc::c_void,
                0x4000,
                libc::PROT_READ | libc::PROT_EXEC,
            );
        }
    }
    true
}

/// Called from `_hm_main_entry_trampoline` in normal (non-signal) context.
#[no_mangle]
pub extern "C" fn hm_emulator_on_main_entry() {
    let pid = CURRENT_PID.load(Ordering::Acquire);
    let ok = unsafe { hm_ca_renderer_register_default_metal_device() };
    if ok {
        eprintln!(
            "[metal_bridge] pid={pid} os_pid={} register_default_metal_device -> true",
            std::process::id()
        );
        start_vsync_thread();
    } else {
        let err_ptr = unsafe { hm_metal_objc_last_error() };
        let err = if !err_ptr.is_null() {
            unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy()
        } else {
            std::borrow::Cow::Borrowed("")
        };
        eprintln!("[metal_bridge] pid={pid} register_default_metal_device -> false err={err:?}");
    }
}

#[no_mangle]
pub extern "C" fn hm_emulator_current_pid() -> u32 {
    CURRENT_PID.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "C" fn hm_emulator_resolve_guest_symbol(name: *const c_char) -> u64 {
    if name.is_null() {
        return 0;
    }
    let Ok(sym_name) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return 0;
    };
    let map = SYMBOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock() {
        if let Some(&addr) = guard.get(sym_name) {
            return addr;
        }
    }
    let base = CACHE_BASE.load(Ordering::Acquire);
    let slide = CACHE_SLIDE.load(Ordering::Acquire) as i64;
    if base == 0 {
        return 0;
    }
    let mut addr = resolve_in_shared_cache(base, slide, sym_name);
    // Fallback to guest `_dlsym(RTLD_DEFAULT, name)` for symbols that use
    // export-trie re-exports, resolvers, or live outside libobjc/libdyld.
    if addr == 0 && sym_name != "_dlsym" {
        let dlsym_addr = resolve_in_shared_cache(base, slide, "_dlsym");
        if dlsym_addr != 0 {
            let trimmed = sym_name.strip_prefix('_').unwrap_or(sym_name);
            if let Ok(c_trimmed) = CString::new(trimmed) {
                type DlsymFn = unsafe extern "C" fn(*mut libc::c_void, *const c_char) -> *mut libc::c_void;
                let dlsym_fn: DlsymFn = unsafe { std::mem::transmute(dlsym_addr as usize) };
                let found = unsafe { dlsym_fn((-2isize) as *mut libc::c_void, c_trimmed.as_ptr()) };
                addr = found as usize as u64;
            }
        }
    }
    if addr != 0 {
        if let Ok(mut guard) = map.lock() {
            guard.insert(sym_name.to_string(), addr);
        }
    } else {
        eprintln!("[metal_bridge] UNRESOLVED guest symbol: {sym_name}");
    }
    addr
}

/// Dynamically resolve a symbol from `/usr/lib/libobjc.A.dylib` or
/// `/usr/lib/system/libdyld.dylib` inside the mapped `dyld_shared_cache`.
fn resolve_in_shared_cache(cache_base: u64, slide: i64, sym_name: &str) -> u64 {
    const TARGET_IMAGES: &[&str] = &[
        "/usr/lib/libobjc.A.dylib",
        "/usr/lib/system/libdyld.dylib",
    ];
    unsafe {
        let hdr = cache_base as *const u8;
        let mapping_offset = (hdr.add(0x10) as *const u32).read_unaligned();
        let (images_off, images_cnt) = if mapping_offset >= 0x1c8 {
            let off = (hdr.add(0x1c0) as *const u32).read_unaligned();
            let cnt = (hdr.add(0x1c4) as *const u32).read_unaligned();
            if cnt > 0 && off > 0 {
                (off, cnt)
            } else {
                (
                    (hdr.add(0x18) as *const u32).read_unaligned(),
                    (hdr.add(0x1c) as *const u32).read_unaligned(),
                )
            }
        } else {
            (
                (hdr.add(0x18) as *const u32).read_unaligned(),
                (hdr.add(0x1c) as *const u32).read_unaligned(),
            )
        };
        if images_cnt == 0 || images_cnt > 100_000 {
            return 0;
        }
        for i in 0..images_cnt as usize {
            let info = hdr.add(images_off as usize + i * 32);
            let raw_addr = (info as *const u64).read_unaligned();
            let path_off = (info.add(24) as *const u32).read_unaligned();
            if path_off == 0 {
                continue;
            }
            let path_ptr = hdr.add(path_off as usize) as *const c_char;
            let Ok(path) = CStr::from_ptr(path_ptr).to_str() else {
                continue;
            };
            if !TARGET_IMAGES.contains(&path) {
                continue;
            }
            let img_addr = raw_addr.wrapping_add_signed(slide);
            if let Some(found) = lookup_macho_export(img_addr, slide, sym_name) {
                return found;
            }
        }
    }
    0
}

unsafe fn lookup_macho_export(img_addr: u64, slide: i64, sym_name: &str) -> Option<u64> {
    let hdr = img_addr as *const u8;
    let magic = (hdr as *const u32).read_unaligned();
    if magic != 0xfeed_facf {
        return None;
    }
    let ncmds = (hdr.add(16) as *const u32).read_unaligned();
    let mut cmd_ptr = hdr.add(32);

    let mut linkedit_vmaddr = 0u64;
    let mut linkedit_fileoff = 0u64;
    let mut export_off = 0u32;
    let mut export_size = 0u32;

    for _ in 0..ncmds {
        let cmd = (cmd_ptr as *const u32).read_unaligned();
        let cmdsize = (cmd_ptr.add(4) as *const u32).read_unaligned();
        if cmdsize < 8 {
            break;
        }
        match cmd {
            0x19 => {
                // LC_SEGMENT_64
                let segname = std::slice::from_raw_parts(cmd_ptr.add(8), 16);
                if segname.starts_with(b"__LINKEDIT\0") {
                    linkedit_vmaddr = (cmd_ptr.add(24) as *const u64).read_unaligned();
                    linkedit_fileoff = (cmd_ptr.add(40) as *const u64).read_unaligned();
                }
            }
            0x8000_0033 => {
                // LC_DYLD_EXPORTS_TRIE
                export_off = (cmd_ptr.add(8) as *const u32).read_unaligned();
                export_size = (cmd_ptr.add(12) as *const u32).read_unaligned();
            }
            0x22 | 0x8000_0022 => {
                // LC_DYLD_INFO / LC_DYLD_INFO_ONLY
                let off = (cmd_ptr.add(40) as *const u32).read_unaligned();
                let sz = (cmd_ptr.add(44) as *const u32).read_unaligned();
                if sz > 0 && export_size == 0 {
                    export_off = off;
                    export_size = sz;
                }
            }
            _ => {}
        }
        cmd_ptr = cmd_ptr.add(cmdsize as usize);
    }
    if export_size == 0 || linkedit_vmaddr == 0 || (export_off as u64) < linkedit_fileoff {
        return None;
    }
    let trie_addr = linkedit_vmaddr
        .wrapping_add_signed(slide)
        .wrapping_add((export_off as u64) - linkedit_fileoff);
    let trie = std::slice::from_raw_parts(trie_addr as *const u8, export_size as usize);
    walk_export_trie(trie, sym_name.as_bytes()).map(|off| img_addr.wrapping_add(off))
}

fn read_uleb128(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() {
        let byte = buf[*pos];
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if (byte & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn walk_export_trie(trie: &[u8], target: &[u8]) -> Option<u64> {
    let mut node = 0usize;
    let mut matched = 0usize;
    for _ in 0..256 {
        if node >= trie.len() {
            return None;
        }
        let mut pos = node;
        let terminal_size = read_uleb128(trie, &mut pos)? as usize;
        if matched == target.len() {
            if terminal_size == 0 {
                return None;
            }
            let flags = read_uleb128(trie, &mut pos)?;
            // Re-export (0x08) or stub-and-resolver (0x10): skip unsupported for now.
            if (flags & 0x08) != 0 {
                return None;
            }
            let offset = read_uleb128(trie, &mut pos)?;
            return Some(offset);
        }
        let children_pos = pos.checked_add(terminal_size)?;
        if children_pos >= trie.len() {
            return None;
        }
        let mut cpos = children_pos;
        let child_count = trie[cpos];
        cpos += 1;
        let mut next_node = None;
        for _ in 0..child_count {
            let edge_start = cpos;
            while cpos < trie.len() && trie[cpos] != 0 {
                cpos += 1;
            }
            if cpos >= trie.len() {
                return None;
            }
            let edge = &trie[edge_start..cpos];
            cpos += 1; // skip NUL
            let child_off = read_uleb128(trie, &mut cpos)? as usize;
            if target[matched..].starts_with(edge) {
                matched += edge.len();
                next_node = Some(child_off);
                break;
            }
        }
        node = next_node?;
    }
    None
}
