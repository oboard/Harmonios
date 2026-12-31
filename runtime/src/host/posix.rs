//! Reusable POSIX host callbacks for `harmonios_runtime::darwin::Process`.
//!
//! Desktop backends and any future Rust-side HarmonyOS host can install these
//! callbacks directly instead of re-implementing file I/O, stat translation,
//! VM mapping, clocks, and errno mapping per host.

use crate::darwin::{
    hm_process_set_aot_map_file, hm_process_set_clock, hm_process_set_directory_reader,
    hm_process_set_file_io, hm_process_set_file_mutation, hm_process_set_file_read_into,
    hm_process_set_file_readlink, hm_process_set_file_stat, hm_process_set_file_truncate,
    hm_process_set_files, hm_process_set_map_file, hm_process_set_vm_deallocate,
    hm_process_set_vm_map, hm_process_set_vm_reallocate, hm_process_set_vm_remap, Process,
};
use crate::host::{darwin_errno, darwin_error, fill_darwin_stat, host_protection};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};

static ROOTFS_OVERLAYS: OnceLock<RwLock<Vec<PathBuf>>> = OnceLock::new();

/// Optional auto-removable wallpaper proxy apps pruned on HarmonyOS so
/// PosterBoard does not spawn a 7-extension boot burst while keeping
/// `CollectionsPoster` and `MercuryPoster` for the default iOS 27 wallpaper.
const PRUNED_POSTER_APPS: &[&str] = &[
    "AegirProxyApp.app",
    "EmojiPoster.app",
    "GradientPoster.app",
    "KaleidoscopePosterApp.app",
    "PridePosterApp.app",
    "UnityPosterApp.app",
    "WeatherPosterApp.app",
];

/// Mirror HarmonyOS's `vpm_seed.rs` (Section 7d) background-widget pruning for
/// virtual `/Applications/*.app/PlugIns` and `System/Applications/*.app/PlugIns`
/// so `chronod` does not trigger a 46-widget launch storm against `runningboardd`
/// during boot while keeping Home Screen widgets (`WeatherWidget`,
/// `CalendarWidgetExtension`), Control Center controls, and Poster extensions.
fn is_pruned_bg_widget(plugin_name: &str) -> bool {
    if !plugin_name.ends_with(".appex") {
        return false;
    }
    const KEPT_APP_PLUGINS: &[&str] = &[
        "WeatherWidget.appex",
        "CalendarWidgetExtension.appex",
        "BarcodeScannerWidgetExtension.appex",
    ];
    if KEPT_APP_PLUGINS.contains(&plugin_name)
        || plugin_name.contains("Poster")
        || (plugin_name.contains("Control")
            && !plugin_name.contains("AdaptiveMusic")
            && !plugin_name.contains("LauncherControl"))
        || plugin_name.contains("Toggle")
    {
        return false;
    }
    let lower = plugin_name.to_ascii_lowercase();
    lower.contains("widget")
        || lower.contains("launchercontrol")
        || lower.contains("tipsswift")
        || lower.contains("newstag")
        || lower.contains("newstoday")
        || lower.contains("adaptivemusic")
        || lower.contains("incallactivities")
        || lower.contains("findmy")
}

fn is_pruned_app_plugin_rel(rel: &str) -> bool {
    let rest = rel
        .strip_prefix("Applications/")
        .or_else(|| rel.strip_prefix("System/Applications/"));
    let Some(rest) = rest else {
        return false;
    };
    let mut parts = rest.split('/');
    let Some(app) = parts.next() else {
        return false;
    };
    if !app.ends_with(".app") {
        return false;
    }
    if parts.next() != Some("PlugIns") {
        return false;
    }
    let Some(plugin) = parts.next() else {
        return false;
    };
    is_pruned_bg_widget(plugin)
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
struct VirtualDir {
    /// `(d_ino, d_type, name_bytes)`
    entries: Vec<(u64, u8, Vec<u8>)>,
    cursor: usize,
}

#[cfg(target_os = "macos")]
static VIRTUAL_DIRS: OnceLock<Mutex<HashMap<i32, VirtualDir>>> = OnceLock::new();

#[cfg(target_os = "macos")]
fn virtual_dirs() -> &'static Mutex<HashMap<i32, VirtualDir>> {
    VIRTUAL_DIRS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn overlays() -> &'static RwLock<Vec<PathBuf>> {
    ROOTFS_OVERLAYS.get_or_init(|| RwLock::new(Vec::new()))
}

/// Add a host directory to the guest root filesystem overlay search order.
/// Directories added earlier take precedence. Paths under `/dev/` pass through
/// directly to the host so `/dev/null` and `/dev/urandom` continue to work.
pub fn set_rootfs(path: impl Into<PathBuf>) {
    if let Ok(mut list) = overlays().write() {
        list.push(path.into());
    }
}

fn normalize_guest_rel(guest: &str) -> String {
    let mut parts = Vec::new();
    for seg in guest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg);
    }
    if let Some(&first) = parts.first() {
        if matches!(first, "var" | "etc" | "tmp") {
            parts.insert(0, "private");
        }
    }
    parts.join("/")
}

/// Resolve a guest path into the writable upper overlay (`overlays[0]`),
/// creating missing parent directories in the upper overlay when the parent
/// exists in any lower read-only overlay (unionfs copy-up).
fn resolve_writable_guest_path(guest: &str, copy_existing_file: bool) -> PathBuf {
    if !guest.starts_with('/') || guest.starts_with("/dev/") {
        return PathBuf::from(guest);
    }
    let Ok(list) = overlays().read() else {
        return PathBuf::from(guest);
    };
    let Some(upper) = list.first() else {
        return PathBuf::from(guest);
    };
    let rel = normalize_guest_rel(guest);
    let upper_path = upper.join(&rel);
    if upper_path.symlink_metadata().is_ok() {
        return upper_path;
    }
    if let Some(parent_rel) = std::path::Path::new(&rel).parent() {
        if !parent_rel.as_os_str().is_empty() {
            let parent_exists_in_any = list.iter().any(|r| r.join(parent_rel).is_dir());
            if parent_exists_in_any {
                let _ = std::fs::create_dir_all(upper.join(parent_rel));
            }
        }
    }
    if copy_existing_file {
        for lower in list.iter().skip(1) {
            let lower_path = lower.join(&rel);
            if lower_path.is_file() {
                if let Some(p) = upper_path.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::copy(&lower_path, &upper_path);
                break;
            }
        }
    }
    upper_path
}

/// Resolve a guest path against the configured `rootfs` overlays when present.
/// For paths that do not yet exist in any overlay (e.g. `mkdir` or
/// `open(O_CREAT)` under `/var` or `/tmp`), fall back to the first overlay so
/// guest writes never escape onto the macOS host filesystem.
///
/// Preinstalled removable apps inside read-only OS images live under
/// `private/var/staged_system_apps/*.app`; remap lookups under
/// `/Applications/<App>.app/...` seamlessly to `private/var/staged_system_apps`
/// so `installd`, `lsd`, `iconservicesagent`, and `SpringBoard` see every
/// preinstalled app without duplicating gigabytes onto disk.
pub fn resolve_guest_path(guest: &str) -> PathBuf {
    if guest.starts_with('/') && !guest.starts_with("/dev/") {
        if let Ok(list) = overlays().read() {
            let rel = normalize_guest_rel(guest);
            // Hide pruned wallpaper proxy apps under `/Applications` and
            // pruned background widget `.appex` plugins under `PlugIns/`.
            if let Some(rest) = rel.strip_prefix("Applications/") {
                let first = rest.split('/').next().unwrap_or("");
                if PRUNED_POSTER_APPS.contains(&first) {
                    if let Some(upper) = list.first() {
                        return upper.join("__hm_pruned__").join(&rel);
                    }
                }
            }
            if is_pruned_app_plugin_rel(&rel) {
                if let Some(upper) = list.first() {
                    return upper.join("__hm_pruned__").join(&rel);
                }
            }
            for root in list.iter() {
                let candidate = root.join(&rel);
                if candidate.symlink_metadata().is_ok() {
                    return candidate;
                }
            }
            // Remap `/Applications/<App>.app/...` -> `private/var/staged_system_apps/<App>.app/...`
            if let Some(rest) = rel.strip_prefix("Applications/") {
                let staged_rel = format!("private/var/staged_system_apps/{rest}");
                for root in list.iter() {
                    let candidate = root.join(&staged_rel);
                    if candidate.symlink_metadata().is_ok() {
                        return candidate;
                    }
                }
            }
            if let Some(first) = list.first() {
                return first.join(&rel);
            }
        }
    }
    PathBuf::from(guest)
}

#[cfg(target_os = "macos")]
fn build_virtual_dir(guest: &str) -> Option<VirtualDir> {
    if !guest.starts_with('/') || guest.starts_with("/dev/") {
        return None;
    }
    let list = overlays().read().ok()?;
    if list.is_empty() {
        return None;
    }
    let rel = normalize_guest_rel(guest);
    let is_apps = rel == "Applications";
    let is_staged = rel == "private/var/staged_system_apps" || rel == "var/staged_system_apps";
    let is_app_plugins = (rel.starts_with("Applications/") || rel.starts_with("System/Applications/"))
        && rel.ends_with("/PlugIns");

    let mut host_dirs: Vec<(PathBuf, bool)> = Vec::new();
    for root in list.iter() {
        let dir = if rel.is_empty() {
            root.clone()
        } else {
            root.join(&rel)
        };
        if dir.is_dir() {
            host_dirs.push((dir, false));
        }
    }
    if is_apps {
        for root in list.iter() {
            let staged = root.join("private/var/staged_system_apps");
            if staged.is_dir() {
                host_dirs.push((staged, true));
            }
        }
    } else if is_app_plugins {
        if let Some(rest) = rel.strip_prefix("Applications/") {
            let staged_rel = format!("private/var/staged_system_apps/{rest}");
            for root in list.iter() {
                let staged = root.join(&staged_rel);
                if staged.is_dir() {
                    host_dirs.push((staged, true));
                }
            }
        }
    }
    // Only create a virtual merged directory when there are multiple overlay
    // directories to union, or when special filtering applies (`Applications`,
    // `staged_system_apps`, or app `PlugIns`).
    if host_dirs.len() < 2 && !is_apps && !is_staged && !is_app_plugins {
        return None;
    }
    if host_dirs.is_empty() {
        return None;
    }

    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut entries: Vec<(u64, u8, Vec<u8>)> = Vec::new();
    seen.insert(b".".to_vec());
    seen.insert(b"..".to_vec());
    entries.push((1, libc::DT_DIR, b".".to_vec()));
    entries.push((2, libc::DT_DIR, b"..".to_vec()));

    let mut synth_ino: u64 = 100;
    for (dir, from_staged) in host_dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let name_os = ent.file_name();
            let name = name_os.to_string_lossy();
            if is_apps {
                if PRUNED_POSTER_APPS.contains(&name.as_ref()) || name.starts_with(".pruned") {
                    continue;
                }
                if from_staged && !name.ends_with(".app") {
                    continue;
                }
            } else if is_staged && name.ends_with(".app") && !PRUNED_POSTER_APPS.contains(&name.as_ref()) {
                // Non-pruned staged system apps are virtually mounted under `/Applications`,
                // so hide them from `staged_system_apps` to prevent `installd` from trying
                // to `rename()` them out of the read-only OS image.
                continue;
            } else if is_app_plugins && is_pruned_bg_widget(&name) {
                continue;
            }
            let name_bytes = name.as_bytes().to_vec();
            if !seen.insert(name_bytes.clone()) {
                continue;
            }
            let (ino, dtype) = match ent.metadata() {
                Ok(meta) => {
                    use std::os::unix::fs::MetadataExt;
                    let dt = if meta.is_dir() {
                        libc::DT_DIR
                    } else if meta.is_symlink() {
                        libc::DT_LNK
                    } else if meta.is_file() {
                        libc::DT_REG
                    } else {
                        libc::DT_UNKNOWN
                    };
                    (meta.ino().max(synth_ino), dt)
                }
                Err(_) => (synth_ino, libc::DT_UNKNOWN),
            };
            synth_ino += 1;
            entries.push((ino, dtype, name_bytes));
        }
    }
    Some(VirtualDir { entries, cursor: 0 })
}

/// Install the standard POSIX host callbacks (clock, files, file I/O,
/// mutations, readlink, truncate, directory reading, lstat/fstat, anonymous
/// `vm_map` / `vm_reallocate` / `vm_deallocate`, and `map_file`).
///
/// # Safety
/// `process` must be a valid live pointer from `hm_process_create`.
pub unsafe fn install_posix_callbacks(process: *mut Process) {
    unsafe {
        hm_process_set_clock(process, Some(clock));
        hm_process_set_files(process, Some(open), Some(close), Some(duplicate));
        hm_process_set_file_io(process, Some(read), Some(seek));
        hm_process_set_file_read_into(process, Some(read_into));
        hm_process_set_file_mutation(process, Some(write), Some(mutate), Some(sync));
        hm_process_set_file_readlink(process, Some(readlink));
        hm_process_set_file_truncate(process, Some(truncate));
        hm_process_set_directory_reader(process, Some(read_directory));
        hm_process_set_file_stat(process, Some(stat));
        hm_process_set_vm_map(process, Some(vm_map));
        hm_process_set_map_file(process, Some(map_file));
        hm_process_set_aot_map_file(process, Some(aot_map_file));
        hm_process_set_vm_reallocate(process, Some(vm_reallocate));
        hm_process_set_vm_remap(process, Some(vm_remap));
        hm_process_set_vm_deallocate(process, Some(vm_deallocate));
    }
}

/// Fill `target` with cryptographically secure random bytes.
///
/// # Safety
/// `target` must be valid for writes of `size` bytes.
pub unsafe fn fill_entropy(target: *mut u8, size: usize) -> u32 {
    if size == 0 {
        return 0;
    }
    #[cfg(target_vendor = "apple")]
    {
        unsafe { libc::arc4random_buf(target as *mut c_void, size) };
        0
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let mut written = 0usize;
        while written < size {
            let result =
                unsafe { libc::getrandom(target.add(written) as *mut c_void, size - written, 0) };
            if result < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return darwin_error(&err);
            }
            written += result as usize;
        }
        0
    }
}

pub unsafe extern "C" fn clock(_context: *const c_void, kind: u32, out: *mut u64) -> u32 {
    if out.is_null() {
        return 14;
    }
    let id = if kind == 2 {
        libc::CLOCK_REALTIME
    } else {
        #[cfg(target_os = "macos")]
        {
            // Match `mach_absolute_time()` / `cntvct_el0` on macOS: `CLOCK_MONOTONIC`
            // drifts ahead across sleep, making every `mk_timer_arm` / `CFRunLoop`
            // deadline look immediately expired.
            libc::CLOCK_UPTIME_RAW
        }
        #[cfg(not(target_os = "macos"))]
        {
            libc::CLOCK_MONOTONIC
        }
    };
    let mut value: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(id, &mut value) } != 0 {
        return 5;
    }
    unsafe { out.write(value.tv_sec as u64 * 1_000_000_000 + value.tv_nsec as u64) };
    0
}

pub unsafe extern "C" fn open(
    _context: *const c_void,
    parent: i32,
    path: *const u8,
    length: usize,
    flags: u32,
    mode: u32,
    descriptor: *mut i32,
) -> u32 {
    if path.is_null() || descriptor.is_null() || length == 0 || length >= 1024 {
        return 22;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path, length) };
    if bytes.contains(&0) {
        return 22;
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    let mut options = OpenOptions::new();
    match flags & 3 {
        0 => {
            options.read(true);
        }
        1 => {
            options.write(true);
        }
        2 => {
            options.read(true).write(true);
        }
        _ => return 22,
    }
    if flags & 0x0008 != 0 {
        options.append(true);
    }
    if flags & 0x0200 != 0 {
        if flags & 0x0800 != 0 {
            options.create_new(true);
        } else {
            options.create(true);
        }
    }
    if flags & 0x0400 != 0 {
        options.truncate(true);
    }
    let mut custom = 0i32;
    if flags & 0x0004 != 0 {
        custom |= libc::O_NONBLOCK;
    }
    if flags & 0x0100 != 0 {
        custom |= libc::O_NOFOLLOW;
    }
    if custom != 0 {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(custom);
    }
    let _ = (parent, mode);
    let wants_write = (flags & 3) != 0 || (flags & (0x0008 | 0x0200 | 0x0400)) != 0;
    let resolved = if wants_write {
        resolve_writable_guest_path(&text, true)
    } else {
        resolve_guest_path(&text)
    };
    let result = options.open(&resolved);
    if std::env::var_os("HM_TRACE_OPEN").is_some() {
        let tag = match &result {
            Ok(f) => format!("fd={}", f.as_raw_fd()),
            Err(e) => format!("err={}", darwin_error(e)),
        };
        eprintln!("[open] {text} -> {} ({tag})", resolved.display());
    }
    match result {
        Ok(file) => {
            let fd = file.as_raw_fd();
            std::mem::forget(file);
            #[cfg(target_os = "macos")]
            {
                let mut info: libc::stat = unsafe { std::mem::zeroed() };
                if unsafe { libc::fstat(fd, &mut info) } == 0
                    && (info.st_mode & libc::S_IFMT) == libc::S_IFDIR
                {
                    if let Some(vdir) = build_virtual_dir(&text) {
                        if let Ok(mut map) = virtual_dirs().lock() {
                            map.insert(fd, vdir);
                        }
                    }
                }
            }
            unsafe { descriptor.write(fd) };
            0
        }
        Err(error) => darwin_error(&error),
    }
}

pub unsafe extern "C" fn close(_context: *const c_void, descriptor: i32) -> u32 {
    #[cfg(target_os = "macos")]
    if let Ok(mut map) = virtual_dirs().lock() {
        map.remove(&descriptor);
    }
    if unsafe { libc::close(descriptor) } == 0 {
        0
    } else {
        darwin_errno()
    }
}

pub unsafe extern "C" fn duplicate(
    _context: *const c_void,
    descriptor: i32,
    output: *mut i32,
) -> u32 {
    if output.is_null() {
        return 22;
    }
    let copy = unsafe { libc::dup(descriptor) };
    if copy < 0 {
        return darwin_errno();
    }
    #[cfg(target_os = "macos")]
    if let Ok(mut map) = virtual_dirs().lock() {
        if let Some(existing) = map.get(&descriptor).cloned() {
            map.insert(copy, existing);
        }
    }
    unsafe { output.write(copy) };
    0
}

pub unsafe extern "C" fn read(
    _context: *const c_void,
    descriptor: i32,
    output: *mut u8,
    size: usize,
    offset: i64,
    count: *mut usize,
) -> u32 {
    if count.is_null() || (output.is_null() && size != 0) {
        return 22;
    }
    let result = unsafe {
        if offset < 0 {
            libc::read(descriptor, output as *mut c_void, size)
        } else {
            libc::pread(descriptor, output as *mut c_void, size, offset)
        }
    };
    if result < 0 {
        return darwin_errno();
    }
    unsafe { count.write(result as usize) };
    0
}

pub unsafe extern "C" fn read_into(
    context: *const c_void,
    descriptor: i32,
    guest_address: u64,
    size: usize,
    offset: i64,
    count: *mut usize,
) -> u32 {
    unsafe { read(context, descriptor, guest_address as *mut u8, size, offset, count) }
}

pub unsafe extern "C" fn write(
    _context: *const c_void,
    descriptor: i32,
    input: *const u8,
    size: usize,
    offset: i64,
    count: *mut usize,
) -> u32 {
    if count.is_null() || (input.is_null() && size != 0) {
        return 22;
    }
    let result = unsafe {
        if offset < 0 {
            libc::write(descriptor, input as *const c_void, size)
        } else {
            libc::pwrite(descriptor, input as *const c_void, size, offset)
        }
    };
    if result < 0 {
        return darwin_errno();
    }
    unsafe { count.write(result as usize) };
    0
}

pub unsafe extern "C" fn seek(
    _context: *const c_void,
    descriptor: i32,
    offset: i64,
    whence: u32,
    out: *mut i64,
) -> u32 {
    if out.is_null() {
        return 22;
    }
    #[cfg(target_os = "macos")]
    if whence == 0 {
        if let Ok(mut map) = virtual_dirs().lock() {
            if let Some(vdir) = map.get_mut(&descriptor) {
                vdir.cursor = (offset.max(0) as usize).min(vdir.entries.len());
                unsafe { out.write(vdir.cursor as i64) };
                return 0;
            }
        }
    }
    let result = unsafe { libc::lseek(descriptor, offset, whence as i32) };
    if result < 0 {
        return darwin_errno();
    }
    unsafe { out.write(result) };
    0
}

pub unsafe extern "C" fn sync(_context: *const c_void, descriptor: i32) -> u32 {
    if unsafe { libc::fsync(descriptor) } == 0 {
        0
    } else {
        darwin_errno()
    }
}

pub unsafe extern "C" fn truncate(
    _context: *const c_void,
    descriptor: i32,
    length: u64,
) -> u32 {
    if unsafe { libc::ftruncate(descriptor, length as libc::off_t) } == 0 {
        0
    } else {
        darwin_errno()
    }
}

pub unsafe extern "C" fn readlink(
    _context: *const c_void,
    path: *const u8,
    length: usize,
    output: *mut u8,
    output_size: usize,
    count: *mut usize,
) -> u32 {
    if path.is_null() || count.is_null() || (output.is_null() && output_size != 0) {
        return 14;
    }
    if length == 0 || length >= 1024 {
        return 22;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path, length) };
    if bytes.contains(&0) {
        return 22;
    }
    let resolved = resolve_guest_path(&String::from_utf8_lossy(bytes));
    let Ok(c_path) = std::ffi::CString::new(resolved.to_string_lossy().as_bytes()) else {
        return 22;
    };
    let result = unsafe { libc::readlink(c_path.as_ptr(), output as *mut libc::c_char, output_size) };
    if result < 0 {
        return darwin_errno();
    }
    unsafe { count.write(result as usize) };
    0
}

#[cfg(target_os = "macos")]
extern "C" {
    fn __getdirentries64(
        fd: libc::c_int,
        buf: *mut libc::c_char,
        nbytes: libc::size_t,
        basep: *mut libc::off_t,
    ) -> libc::ssize_t;
}

pub unsafe extern "C" fn read_directory(
    _context: *const c_void,
    descriptor: i32,
    output: *mut u8,
    size: usize,
    count: *mut usize,
    position: *mut i64,
) -> u32 {
    if count.is_null() || position.is_null() || (output.is_null() && size != 0) {
        return 14;
    }
    if size < 32 {
        return 22;
    }
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(descriptor, &mut info) } != 0 {
        return darwin_errno();
    }
    if (info.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return 20; // ENOTDIR
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(mut map) = virtual_dirs().lock() {
            if let Some(vdir) = map.get_mut(&descriptor) {
                let mut written = 0usize;
                while vdir.cursor < vdir.entries.len() {
                    let (ino, dtype, ref name) = vdir.entries[vdir.cursor];
                    let namlen = name.len().min(1023);
                    // macOS 64-bit `struct dirent` layout:
                    //   0..8:   d_ino (u64)
                    //   8..16:  d_seekoff (u64)
                    //   16..18: d_reclen (u16)
                    //   18..20: d_namlen (u16)
                    //   20:     d_type (u8)
                    //   21..:   d_name (NUL-terminated, padded to 8-byte boundary)
                    let raw_len = 21 + namlen + 1;
                    let reclen = (raw_len + 7) & !7;
                    if written + reclen > size {
                        break;
                    }
                    let next_off = (vdir.cursor + 1) as u64;
                    unsafe {
                        let dst = output.add(written);
                        std::ptr::write_bytes(dst, 0, reclen);
                        std::ptr::copy_nonoverlapping(ino.to_le_bytes().as_ptr(), dst, 8);
                        std::ptr::copy_nonoverlapping(
                            next_off.to_le_bytes().as_ptr(),
                            dst.add(8),
                            8,
                        );
                        std::ptr::copy_nonoverlapping(
                            (reclen as u16).to_le_bytes().as_ptr(),
                            dst.add(16),
                            2,
                        );
                        std::ptr::copy_nonoverlapping(
                            (namlen as u16).to_le_bytes().as_ptr(),
                            dst.add(18),
                            2,
                        );
                        *dst.add(20) = dtype;
                        std::ptr::copy_nonoverlapping(name.as_ptr(), dst.add(21), namlen);
                    }
                    written += reclen;
                    vdir.cursor += 1;
                }
                unsafe {
                    count.write(written);
                    position.write(vdir.cursor as i64);
                }
                return 0;
            }
        }
        let mut base: libc::off_t = 0;
        let result = unsafe {
            __getdirentries64(descriptor, output as *mut libc::c_char, size, &mut base)
        };
        if result < 0 {
            return darwin_errno();
        }
        unsafe {
            count.write(result as usize);
            position.write(base as i64);
        }
        0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (descriptor, output, size, count, position);
        45 // ENOTSUP
    }
}

pub unsafe extern "C" fn mutate(
    _context: *const c_void,
    operation: u32,
    from: *const u8,
    from_size: usize,
    to: *const u8,
    to_size: usize,
    argument: u32,
) -> u32 {
    let path = |pointer: *const u8, size: usize| -> Option<PathBuf> {
        if size == 0 || size >= 1024 || pointer.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(pointer, size) };
        if bytes.contains(&0) {
            return None;
        }
        Some(resolve_guest_path(&String::from_utf8_lossy(bytes)))
    };
    let raw_str = |pointer: *const u8, size: usize| -> Option<String> {
        if size == 0 || size >= 1024 || pointer.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(pointer, size) };
        if bytes.contains(&0) {
            return None;
        }
        Some(String::from_utf8_lossy(bytes).into_owned())
    };
    let Some(source) = path(from, from_size) else {
        return 22;
    };
    match operation {
        9 => {
            // link / linkat: `to` is existing target, `from` is new link path
            let Some(existing) = path(to, to_size) else {
                return 22;
            };
            std::fs::hard_link(&existing, &source).map_or_else(|e| darwin_error(&e), |()| 0)
        }
        10 => {
            if (argument & 0x80) != 0 {
                std::fs::remove_dir(&source).map_or_else(|e| darwin_error(&e), |()| 0)
            } else {
                std::fs::remove_file(&source).map_or_else(|e| darwin_error(&e), |()| 0)
            }
        }
        33 => {
            // access(path, W_OK)
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let Ok(c_path) = std::ffi::CString::new(source.as_os_str().as_bytes()) else {
                    return 22;
                };
                if unsafe { libc::access(c_path.as_ptr(), libc::W_OK) } == 0 {
                    0
                } else {
                    darwin_error(&std::io::Error::last_os_error())
                }
            }
            #[cfg(not(unix))]
            {
                0
            }
        }
        57 => {
            // symlink / symlinkat: `to` is raw target string, `from` is link path
            let Some(target_str) = raw_str(to, to_size) else {
                return 22;
            };
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&target_str, &source)
                    .map_or_else(|e| darwin_error(&e), |()| 0)
            }
            #[cfg(not(unix))]
            {
                let _ = target_str;
                45
            }
        }
        128 => {
            let Some(dst_str) = raw_str(to, to_size) else {
                return 22;
            };
            let destination = resolve_writable_guest_path(&dst_str, false);
            #[cfg(target_os = "macos")]
            if (argument & 2) != 0 {
                // RENAME_SWAP (renameatx_np / renamex_np / exchangedata)
                use std::os::unix::ffi::OsStrExt;
                let Ok(c_src) = std::ffi::CString::new(source.as_os_str().as_bytes()) else {
                    return 22;
                };
                let Ok(c_dst) = std::ffi::CString::new(destination.as_os_str().as_bytes()) else {
                    return 22;
                };
                unsafe extern "C" {
                    fn renamex_np(
                        from: *const libc::c_char,
                        to: *const libc::c_char,
                        flags: libc::c_uint,
                    ) -> libc::c_int;
                }
                if unsafe { renamex_np(c_src.as_ptr(), c_dst.as_ptr(), argument) } == 0 {
                    return 0;
                }
                return darwin_error(&std::io::Error::last_os_error());
            }
            if (argument & 4) != 0 && destination.symlink_metadata().is_ok() {
                return 17; // EEXIST (RENAME_EXCL)
            }
            std::fs::rename(&source, &destination).map_or_else(|e| darwin_error(&e), |()| 0)
        }
        136 => {
            let Some(src_str) = raw_str(from, from_size) else {
                return 22;
            };
            let target = resolve_writable_guest_path(&src_str, false);
            std::fs::create_dir(&target).map_or_else(|e| darwin_error(&e), |()| 0)
        }
        _ => 45,
    }
}

pub unsafe extern "C" fn stat(
    _context: *const c_void,
    parent: i32,
    path: *const u8,
    length: usize,
    flags: u32,
    output: *mut u8,
    output_size: usize,
) -> u32 {
    if output.is_null() || output_size < 144 {
        return 14;
    }
    if flags > 1 {
        return 22;
    }
    if length == 0 || path.is_null() {
        if parent < 0 {
            return 9;
        }
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(parent, &mut info) } != 0 {
            return darwin_errno();
        }
        info.st_uid = 0;
        info.st_gid = 0;
        unsafe { fill_darwin_stat(&info, output) };
        return 0;
    }
    if length >= 1024 {
        return 63;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path, length) };
    if bytes.contains(&0) {
        return 22;
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    let resolved = resolve_guest_path(&text);
    let Ok(c_path) = std::ffi::CString::new(resolved.to_string_lossy().as_bytes()) else {
        return 22;
    };
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    let rc = if flags == 1 {
        unsafe { libc::lstat(c_path.as_ptr(), &mut info) }
    } else {
        unsafe { libc::stat(c_path.as_ptr(), &mut info) }
    };
    if rc != 0 {
        return darwin_errno();
    }
    info.st_uid = 0;
    info.st_gid = 0;
    unsafe { fill_darwin_stat(&info, output) };
    0
}

pub unsafe extern "C" fn vm_map(
    _context: *const c_void,
    address: *mut u64,
    size: u64,
    mask: u64,
    flags: u32,
    protection: u32,
) -> u32 {
    if address.is_null() || size == 0 {
        return 22;
    }
    let requested = unsafe { *address };
    let anywhere = (flags & 1) != 0;
    let prot = host_protection(protection);
    // Darwin vm_flags: VM_FLAGS_FIXED = 0, VM_FLAGS_ANYWHERE = 1.
    // Only apply MAP_FIXED when the caller explicitly requested a fixed address.
    if requested != 0 && !anywhere {
        let result = unsafe {
            libc::mmap(
                requested as *mut c_void,
                size as usize,
                prot,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if result == libc::MAP_FAILED {
            return darwin_errno();
        }
        unsafe { address.write(result as u64) };
        return 0;
    }
    let page = crate::host::memory::PAGE_SIZE;
    let align = if mask > page - 1 {
        mask.saturating_add(1).next_power_of_two()
    } else {
        page
    };
    if align <= page || !anywhere {
        let result = unsafe {
            libc::mmap(
                requested as *mut c_void,
                size as usize,
                prot,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if result == libc::MAP_FAILED {
            return darwin_errno();
        }
        unsafe { address.write(result as u64) };
        return 0;
    }
    // Honor Darwin's alignment mask (required by iOS 27.3 xzm_malloc segments).
    let Some(total) = size.checked_add(align) else {
        return 12; // ENOMEM
    };
    let raw = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            total as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if raw == libc::MAP_FAILED {
        return darwin_errno();
    }
    let base = raw as u64;
    let aligned = (base + align - 1) & !(align - 1);
    let lead = aligned - base;
    let tail = (base + total).saturating_sub(aligned + size);
    if lead > 0 {
        let _ = unsafe { libc::munmap(base as *mut c_void, lead as usize) };
    }
    if tail > 0 {
        let _ = unsafe { libc::munmap((aligned + size) as *mut c_void, tail as usize) };
    }
    if prot != libc::PROT_NONE
        && unsafe { libc::mprotect(aligned as *mut c_void, size as usize, prot) } != 0
    {
        let err = darwin_errno();
        let _ = unsafe { libc::munmap(aligned as *mut c_void, size as usize) };
        return err;
    }
    unsafe { address.write(aligned) };
    0
}

pub unsafe extern "C" fn map_file(
    _context: *const c_void,
    address: *mut u64,
    size: u64,
    protection: u32,
    flags: u32,
    fd: i32,
    offset: u64,
) -> u32 {
    if address.is_null() || size == 0 || fd < 0 {
        return 22;
    }
    let mut options = if flags & 0x0001 != 0 {
        libc::MAP_SHARED
    } else {
        libc::MAP_PRIVATE
    };
    if unsafe { *address } != 0 && flags & 0x0010 != 0 {
        options |= libc::MAP_FIXED;
    }
    let result = unsafe {
        libc::mmap(
            *address as *mut c_void,
            size as usize,
            host_protection(protection),
            options,
            fd,
            offset as libc::off_t,
        )
    };
    if result == libc::MAP_FAILED {
        return darwin_errno();
    }
    unsafe { address.write(result as u64) };
    0
}

pub unsafe extern "C" fn aot_map_file(
    context: *const c_void,
    address: *mut u64,
    size: u64,
    protection: u32,
    flags: u32,
    fd: i32,
    offset: u64,
) -> u32 {
    let err = unsafe { map_file(context, address, size, protection, flags, fd, offset) };
    if err == 0 || protection & 4 == 0 {
        return err;
    }
    if address.is_null() || size == 0 || fd < 0 {
        return 22;
    }
    let mut options = libc::MAP_PRIVATE | libc::MAP_ANON;
    if unsafe { *address } != 0 && flags & 0x0010 != 0 {
        options |= libc::MAP_FIXED;
    }
    let mapped = unsafe {
        libc::mmap(
            *address as *mut c_void,
            size as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            options,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return darwin_errno();
    }
    let mut filled = 0usize;
    let total = size as usize;
    while filled < total {
        let got = unsafe {
            libc::pread(
                fd,
                (mapped as *mut u8).add(filled) as *mut c_void,
                total - filled,
                (offset + filled as u64) as libc::off_t,
            )
        };
        if got <= 0 {
            break;
        }
        filled += got as usize;
    }
    if unsafe { libc::mprotect(mapped, total, host_protection(protection)) } != 0 {
        let mprot_err = darwin_errno();
        unsafe { libc::munmap(mapped, total) };
        return mprot_err;
    }
    unsafe { address.write(mapped as u64) };
    0
}

pub unsafe extern "C" fn vm_remap(
    _context: *const c_void,
    target_address: *mut u64,
    size: u64,
    mask: u64,
    flags: u32,
    src_address: u64,
    copy: u32,
    cur_protection: *mut u32,
    max_protection: *mut u32,
    inheritance: u32,
) -> u32 {
    if target_address.is_null() || size == 0 {
        return 4; // KERN_INVALID_ARGUMENT
    }
    #[cfg(target_vendor = "apple")]
    {
        extern "C" {
            fn mach_vm_remap(
                target_task: libc::mach_port_t,
                target_address: *mut u64,
                size: u64,
                mask: u64,
                flags: libc::c_int,
                src_task: libc::mach_port_t,
                src_address: u64,
                copy: libc::boolean_t,
                cur_protection: *mut libc::vm_prot_t,
                max_protection: *mut libc::vm_prot_t,
                inheritance: libc::vm_inherit_t,
            ) -> libc::kern_return_t;
        }
        let mut target = unsafe { *target_address };
        let mut cur: libc::vm_prot_t = 0;
        let mut max: libc::vm_prot_t = 0;
        #[allow(deprecated)]
        let self_task = unsafe { libc::mach_task_self() };
        let kr = unsafe {
            mach_vm_remap(
                self_task,
                &mut target,
                size,
                mask,
                flags as libc::c_int,
                self_task,
                src_address,
                copy as libc::boolean_t,
                &mut cur,
                &mut max,
                inheritance as libc::vm_inherit_t,
            )
        };
        if kr == 0 {
            unsafe { target_address.write(target) };
            if !cur_protection.is_null() {
                unsafe { cur_protection.write(cur as u32) };
            }
            if !max_protection.is_null() {
                unsafe { max_protection.write(max as u32) };
            }
        }
        kr as u32
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = (mask, flags, src_address, copy, cur_protection, max_protection, inheritance);
        46 // KERN_NOT_SUPPORTED
    }
}

pub unsafe extern "C" fn vm_reallocate(
    _context: *const c_void,
    old_address: u64,
    old_size: u64,
    new_address: *mut u64,
    new_size: u64,
    _mask: u64,
    flags: u32,
    protection: u32,
) -> u32 {
    if new_address.is_null() || new_size == 0 {
        return 22;
    }
    let mut target = unsafe { *new_address };
    let err = unsafe { vm_map(std::ptr::null(), &mut target, new_size, 0, flags, protection) };
    if err != 0 {
        return err;
    }
    let copy_len = old_size.min(new_size) as usize;
    if old_address != 0 && copy_len > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(old_address as *const u8, target as *mut u8, copy_len);
        }
    }
    if old_address != 0 && old_size > 0 {
        let _ = unsafe { libc::munmap(old_address as *mut c_void, old_size as usize) };
    }
    unsafe { new_address.write(target) };
    0
}

pub unsafe extern "C" fn vm_deallocate(_context: *const c_void, address: u64, size: u64) -> u32 {
    if unsafe { libc::munmap(address as *mut c_void, size as usize) } == 0 {
        0
    } else {
        darwin_errno()
    }
}
