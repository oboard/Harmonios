//! Thin macOS backend wiring `harmonios_runtime::host::posix` plus console
//! capture and log output.

use crate::signals;
use harmonios_runtime::darwin::{
    hm_process_create, hm_process_destroy, hm_process_set_console, hm_process_set_display,
    hm_process_set_display_refresh_rate, hm_process_set_getentropy, hm_process_set_memory,
    hm_process_set_vm_protect, Process,
};
use harmonios_runtime::host::posix;
use harmonios_runtime::host::HubRelayClient;

extern "C" {
    fn hm_iokit_set_present_callback(
        cb: Option<
            extern "C" fn(
                swap_id: u32,
                surface_id: u32,
                width: u32,
                height: u32,
                bytes_per_row: u32,
                pixel_format: u32,
                pixels: *const u8,
                byte_len: usize,
            ),
        >,
    );
}
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Guest display geometry (iPhone 14 Plus / iOS 27.3 default; overridden by
/// `configure_root_and_panel` from `identity` when available).
const DISPLAY_WIDTH: u32 = 1284;
const DISPLAY_HEIGHT: u32 = 2778;
const DISPLAY_SCALE: f32 = 3.0;

pub static PENDING_SETEXEC_UNWIND: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub struct Config {
    pub log: Option<PathBuf>,
    pub max_traps: u64,
    pub echo_console: bool,
    pub pid: u32,
}

struct Globals {
    console: Mutex<Vec<u8>>,
    log: Mutex<Option<File>>,
    echo_console: bool,
    console_bytes: AtomicU64,
}

static GLOBALS: OnceLock<Globals> = OnceLock::new();

pub struct Backend {
    process: *mut Process,
    pid: u32,
    trap_count: AtomicU64,
}

impl Backend {
    pub fn new(config: Config) -> Result<Self, String> {
        let log = match &config.log {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("create log dir: {e}"))?;
                    }
                }
                Some(
                    File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?,
                )
            }
            None => None,
        };
        GLOBALS.get_or_init(|| Globals {
            console: Mutex::new(Vec::new()),
            log: Mutex::new(None),
            echo_console: config.echo_console,
            console_bytes: AtomicU64::new(0),
        });
        {
            let globals = GLOBALS.get().expect("globals initialised");
            if let Ok(mut slot) = globals.log.lock() {
                if slot.is_none() {
                    *slot = log;
                }
            }
            if let Ok(mut console) = globals.console.lock() {
                console.clear();
            }
            globals.console_bytes.store(0, Ordering::Relaxed);
        }

        let pid = if config.pid != 0 {
            config.pid
        } else {
            std::process::id()
        };
        if pid == 1 {
            harmonios_runtime::darwin::vpm_proc::register_process(1, 0, 0, 0, "/sbin/launchd");
        }
        let process = hm_process_create(pid, 1, 1);
        if process.is_null() {
            return Err("hm_process_create returned null".into());
        }
        unsafe {
            hm_process_set_memory(process, Some(copy_in), Some(copy_out), 0);
            hm_process_set_vm_protect(process, None, std::ptr::null());
            hm_process_set_console(process, Some(console));
            hm_process_set_getentropy(process, Some(entropy));
            hm_process_set_display(
                process,
                DISPLAY_WIDTH,
                DISPLAY_HEIGHT,
                DISPLAY_SCALE,
                DISPLAY_SCALE,
            );
            hm_process_set_display_refresh_rate(process, 60);
            posix::install_posix_callbacks(process);
            hm_iokit_set_present_callback(Some(on_present_surface));
        }
        {
            static NEXT_BOOT_PID: AtomicU64 = AtomicU64::new(100);
            let is_boot_noop = |path: &str| {
                matches!(
                    path,
                    "/sbin/fsck"
                        | "/sbin/fsck_apfs"
                        | "/sbin/mount"
                        | "/sbin/mount_apfs"
                        | "/sbin/umount"
                        | "/sbin/pfctl"
                        | "/usr/libexec/cc_fips_test"
                        | "/usr/libexec/dirs_cleaner"
                        | "/usr/libexec/dirhelper"
                        | "/usr/libexec/mobile_obliterator"
                        | "/usr/libexec/launchd_cache_loader"
                        | "/usr/libexec/init_data_protection"
                        | "/usr/libexec/MSUEarlyBootTask"
                        | "/usr/libexec/MobileAssetEarlyBootTask"
                        | "/usr/libexec/seputil"
                        | "/usr/libexec/tzinit"
                        | "/usr/libexec/keybagd_init"
                )
            };
            let owner_pid = config.pid;
            harmonios_runtime::darwin::vpm_proc::set_full_spawner(Some(std::sync::Arc::new(
                move |spec: &harmonios_runtime::darwin::vpm_proc::VpmSpawnSpec| {
                    if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
                        eprintln!(
                            "[vpm_spawner] pid={} ppid={} exec={} argv={:?} bootstrap={:?} reg={:?}",
                            spec.pid,
                            spec.ppid,
                            spec.executable,
                            spec.argv,
                            spec.bootstrap_port,
                            spec.registered_ports
                        );
                    }
                    if is_boot_noop(&spec.executable) {
                        if spec.executable == "/usr/libexec/launchd_cache_loader" {
                            if let Some(gid) = spec.registered_ports[0] {
                                let plist = harmonios_runtime::host::posix::resolve_guest_path(
                                    "/System/Library/xpc/launchd.plist",
                                );
                                match harmonios_runtime::mach_hub::MachHub::global()
                                    .write_memory_entry_from_file(gid, &plist)
                                {
                                    Ok(n) => {
                                        if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
                                            eprintln!(
                                                "[vpm_spawner] launchd_cache_loader wrote {n} bytes to {gid:?}"
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        eprintln!("[vpm_spawner] launchd_cache_loader failed: {e}");
                                    }
                                }
                            }
                        }
                        let vpid = spec.pid;
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(
                                vpid, 0,
                            );
                        });
                        return Ok(vpid);
                    }
                    if spec.executable == "/usr/libexec/xpcproxy" {
                        if let Some(label) = spec.argv.get(1) {
                            if matches!(
                                label.as_str(),
                                "com.apple.datamigrator"
                                    | "com.apple.datamigratorhelper"
                                    | "com.apple.MobileInstallationHelperService"
                                    | "com.apple.ACCHWComponentAuthService"
                            ) {
                                // Fail on-demand XPCServices that HarmonyOS prunes so
                                // backboardd/installd/SpringBoard do not hang waiting for
                                // a reply on a parked port.
                                return Err(2); // ENOENT
                            }
                            if let Some(sock) = harmonios_runtime::mach_hub::hub_sock_path() {
                                let client = harmonios_runtime::host::HubRelayClient::new(sock);
                                let bootstrap_target = spec.bootstrap_port.and_then(|gid| {
                                    harmonios_runtime::mach_hub::MachHub::global()
                                        .remote_target_for_global_id(gid)
                                });
                                let job = harmonios_runtime::host::hub_relay::SpawnJob {
                                    pid: spec.pid,
                                    ppid: spec.ppid,
                                    label: label.clone(),
                                    executable: spec.executable.clone(),
                                    argv: spec.argv.clone(),
                                    envp: spec.envp.clone(),
                                    bootstrap_target,
                                };
                                match client.queue_spawn(job) {
                                    Ok(()) => {
                                        if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
                                            eprintln!(
                                                "[vpm_spawner] queued xpcproxy label={label} pid={}",
                                                spec.pid
                                            );
                                        }
                                        return Ok(spec.pid);
                                    }
                                    Err(e) => {
                                        eprintln!(
                                            "[vpm_spawner] queue_spawn {label} failed: {e}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if posix::resolve_guest_path(&spec.executable).is_file() {
                        let is_init = spec.argv.iter().any(|a| a == "--init");
                        if is_init && spec.executable != "/usr/libexec/usermanagerd" {
                            let vpid = spec.pid;
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                                harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(
                                    vpid, 0,
                                );
                            });
                            return Ok(vpid);
                        }
                        let base_name = std::path::Path::new(&spec.executable)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("guest");
                        let is_from_xpcproxy = owner_pid != 1 && owner_pid != 0;
                        let label = if is_init {
                            format!("{base_name}.init")
                        } else if is_from_xpcproxy {
                            format!("{base_name}.exec")
                        } else {
                            base_name.to_string()
                        };
                        if let Some(sock) = harmonios_runtime::mach_hub::hub_sock_path() {
                            let client = harmonios_runtime::host::HubRelayClient::new(sock);
                            let bootstrap_target = spec.bootstrap_port.and_then(|gid| {
                                harmonios_runtime::mach_hub::MachHub::global()
                                    .remote_target_for_global_id(gid)
                            });
                            let job = harmonios_runtime::host::hub_relay::SpawnJob {
                                pid: spec.pid,
                                ppid: spec.ppid,
                                label: label.clone(),
                                executable: spec.executable.clone(),
                                argv: spec.argv.clone(),
                                envp: spec.envp.clone(),
                                bootstrap_target,
                            };
                            match client.queue_spawn(job) {
                                Ok(()) => {
                                    if is_init {
                                        let vpid = spec.pid;
                                        std::thread::spawn(move || {
                                            std::thread::sleep(std::time::Duration::from_millis(1500));
                                            harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(
                                                vpid, 0,
                                            );
                                        });
                                    }
                                    if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
                                        eprintln!(
                                            "[vpm_spawner] queued direct exec label={label} pid={} exec={}",
                                            spec.pid, spec.executable
                                        );
                                    }
                                    if is_from_xpcproxy {
                                        PENDING_SETEXEC_UNWIND
                                            .store(true, std::sync::atomic::Ordering::Release);
                                    }
                                    return Ok(spec.pid);
                                }
                                Err(e) => {
                                    eprintln!("[vpm_spawner] queue_spawn {label} failed: {e}");
                                }
                            }
                        }
                    }
                    Err(2) // ENOENT until guest runner is wired
                },
            )));
            harmonios_runtime::mach_hub::MachHub::global().set_exec_spawner(Some(
                std::sync::Arc::new(move |path: &str| {
                    if std::env::var_os("HM_TRACE_LAUNCHD_LOG").is_some() {
                        eprintln!("[exec_spawner] path={path}");
                    }
                    if is_boot_noop(path) {
                        let vpid = NEXT_BOOT_PID.fetch_add(1, Ordering::Relaxed) as u32;
                        harmonios_runtime::darwin::vpm_proc::register_process(vpid, 1, 0, 0, path);
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(
                                vpid, 0,
                            );
                        });
                        return vpid as u64;
                    }
                    0
                }),
            ));
        }
        Ok(Self {
            process,
            pid,
            trap_count: AtomicU64::new(0),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn process(&self) -> *mut Process {
        self.process
    }

    pub fn trap_count(&self) -> u64 {
        self.trap_count.load(Ordering::Relaxed)
    }

    pub fn note_traps(&self, count: u64) {
        self.trap_count.store(count, Ordering::Relaxed);
    }

    pub fn write_log(&self, line: &str) {
        let Some(globals) = GLOBALS.get() else { return };
        let Ok(mut slot) = globals.log.lock() else { return };
        if let Some(file) = slot.as_mut() {
            let _ = writeln!(file, "{line}");
        }
    }

    pub fn console_text(&self) -> String {
        let Some(globals) = GLOBALS.get() else {
            return String::new();
        };
        let bytes = globals
            .console
            .lock()
            .map(|console| console.clone())
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn console_bytes(&self) -> u64 {
        GLOBALS
            .get()
            .map_or(0, |globals| globals.console_bytes.load(Ordering::Relaxed))
    }

    pub fn flush_report(&self, report: &serde_json::Value) {
        self.write_log(&report.to_string());
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        unsafe { hm_process_destroy(self.process) };
        if let Some(globals) = GLOBALS.get() {
            if let Ok(mut slot) = globals.log.lock() {
                *slot = None;
            }
        }
    }
}

pub unsafe extern "C" fn copy_in(
    _context: *const c_void,
    address: u64,
    output: *mut u8,
    size: usize,
) -> u32 {
    if size == 0 {
        return 0;
    }
    match unsafe { signals::check(address, size as u64, false) } {
        Ok(_source) => {
            // Always use Darwin `mach_vm_read_overwrite` so touching a
            // `PROT_NONE` guard page or unmapped/deallocated page inside a
            // registered region (including single-page 16 KiB reads from
            // `create_memory_entry_full`) cleanly returns EFAULT (14) instead
            // of raising SIGSEGV and killing the guest process.
            extern "C" {
                fn mach_vm_read_overwrite(
                    target_task: u32,
                    address: u64,
                    size: u64,
                    data: u64,
                    outsize: *mut u64,
                ) -> i32;
            }
            #[allow(deprecated)]
            let task = unsafe { libc::mach_task_self() };
            let mut outsize = 0u64;
            let kr = unsafe {
                mach_vm_read_overwrite(task, address, size as u64, output as u64, &mut outsize)
            };
            if kr == 0 && outsize == size as u64 {
                0
            } else {
                14 // EFAULT
            }
        }
        Err(error) => error,
    }
}

pub unsafe extern "C" fn copy_out(
    _context: *const c_void,
    address: u64,
    input: *const u8,
    size: usize,
) -> u32 {
    match unsafe { signals::check(address, size as u64, true) } {
        Ok(target) => {
            unsafe { std::ptr::copy_nonoverlapping(input, target, size) };
            0
        }
        Err(error) => error,
    }
}

struct PendingPresent {
    swap_id: u32,
    surface_id: u32,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    pixels_addr: usize,
    byte_len: usize,
}

struct PresentWorker {
    slot: std::sync::Mutex<Option<PendingPresent>>,
    cv: std::sync::Condvar,
}

struct MappedSurfaceFile {
    ptr: *mut u8,
    len: usize,
    path: PathBuf,
}

unsafe impl Send for MappedSurfaceFile {}

impl Drop for MappedSurfaceFile {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr as *mut libc::c_void, self.len);
            }
        }
    }
}

fn ensure_mapped_surface<'a>(
    cache: &'a mut std::collections::HashMap<u32, MappedSurfaceFile>,
    surfaces: &std::path::Path,
    surface_id: u32,
    byte_len: usize,
) -> Option<&'a MappedSurfaceFile> {
    let needs_open = cache
        .get(&surface_id)
        .map_or(true, |m| m.len < byte_len);
    if needs_open {
        let final_path = surfaces.join(format!("surface_{surface_id}.bgra"));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&final_path)
            .ok()?;
        if file.set_len(byte_len as u64).is_err() {
            return None;
        }
        use std::os::unix::io::AsRawFd;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                byte_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return None;
        }
        cache.insert(
            surface_id,
            MappedSurfaceFile {
                ptr: ptr as *mut u8,
                len: byte_len,
                path: final_path,
            },
        );
    }
    cache.get(&surface_id)
}

fn present_worker() -> &'static PresentWorker {
    static WORKER: OnceLock<PresentWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let w = PresentWorker {
            slot: std::sync::Mutex::new(None),
            cv: std::sync::Condvar::new(),
        };
        // Spawn the background presenter thread once on first frame.
        // We leak a static reference via OnceLock below after initialization;
        // see `start_present_worker_thread`.
        w
    })
}

fn start_present_worker_thread() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("hm-present-io".into())
        .spawn(move || {
            let worker = present_worker();
            let ipc_dir = std::env::var_os("HM_IPC_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/hm_ios273_ipc"));
            let surfaces = ipc_dir.join("surfaces");
            let _ = std::fs::create_dir_all(&surfaces);
            let meta_tmp = surfaces.join("surface_latest.json.tmp");
            let meta_final = surfaces.join("surface_latest.json");
            let hub_sock = std::env::var_os("HM_HUB_SOCK")
                .map(PathBuf::from)
                .or_else(harmonios_runtime::mach_hub::hub_sock_path);
            let pid = std::env::var("HM_GUEST_PID")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let trace_present = std::env::var_os("HM_TRACE_PRESENT").is_some();
            let mut mapped: std::collections::HashMap<u32, MappedSurfaceFile> =
                std::collections::HashMap::new();
            let mut last_hub_post = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now);

            loop {
                let job = {
                    let mut guard = worker.slot.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.is_none() {
                        guard = worker.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    guard.take().unwrap()
                };

                let synced = {
                    #[cfg(target_os = "macos")]
                    {
                        harmonios_runtime::iosurface::table()
                            .sync_gpu_to_cpu_now(job.surface_id)
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        false
                    }
                };

                let Some(dst) =
                    ensure_mapped_surface(&mut mapped, &surfaces, job.surface_id, job.byte_len)
                else {
                    continue;
                };
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        job.pixels_addr as *const u8,
                        dst.ptr,
                        job.byte_len,
                    );
                }

                let meta_json = serde_json::json!({
                    "swapId": job.swap_id,
                    "surfaceId": job.surface_id,
                    "width": job.width,
                    "height": job.height,
                    "bytesPerRow": job.bytes_per_row,
                    "byteLen": job.byte_len,
                    "path": dst.path.to_string_lossy(),
                });
                if let Ok(raw) = serde_json::to_vec(&meta_json) {
                    if std::fs::write(&meta_tmp, raw).is_ok() {
                        let _ = std::fs::rename(&meta_tmp, &meta_final);
                    }
                }
                if trace_present {
                    let slice = unsafe {
                        std::slice::from_raw_parts(job.pixels_addr as *const u8, job.byte_len)
                    };
                    let non_zero = slice.iter().step_by(64).filter(|&&b| b != 0).count();
                    eprintln!(
                        "[present] swap={} surface={} {}x{} bpr={} bytes={} synced={synced} nz64={non_zero} -> {}",
                        job.swap_id,
                        job.surface_id,
                        job.width,
                        job.height,
                        job.bytes_per_row,
                        job.byte_len,
                        dst.path.display()
                    );
                }
                // `surface_latest.json` is the primary GUI transport; throttle
                // legacy `hub.sock` `post_surface` notifications to <=30Hz so
                // socket connects never slow down 120Hz presentation.
                if let Some(ref sock) = hub_sock {
                    if last_hub_post.elapsed() >= std::time::Duration::from_millis(33) {
                        last_hub_post = std::time::Instant::now();
                        let client = HubRelayClient::new(sock.clone());
                        let _ = client.post_surface(
                            pid,
                            job.surface_id,
                            job.width,
                            job.height,
                            job.bytes_per_row,
                            dst.path.to_string_lossy().into_owned(),
                        );
                    }
                }
            }
        });
}

struct FpsTracker {
    window_start: std::time::Instant,
    last_frame: Option<std::time::Instant>,
    frames: u32,
    dts_us: Vec<u32>,
}

fn record_swap_fps() {
    static TRACKER: OnceLock<std::sync::Mutex<FpsTracker>> = OnceLock::new();
    let mu = TRACKER.get_or_init(|| {
        std::sync::Mutex::new(FpsTracker {
            window_start: std::time::Instant::now(),
            last_frame: None,
            frames: 0,
            dts_us: Vec::with_capacity(256),
        })
    });
    let now = std::time::Instant::now();
    let Ok(mut st) = mu.try_lock() else { return };
    if let Some(prev) = st.last_frame {
        let dt = now.duration_since(prev).as_micros() as u32;
        if dt < 100_000 {
            st.dts_us.push(dt);
        }
    }
    st.last_frame = Some(now);
    st.frames += 1;
    let elapsed = now.duration_since(st.window_start);
    if elapsed >= std::time::Duration::from_secs(1) {
        let trace_fps = std::env::var_os("HM_TRACE_FPS").is_some();
        if trace_fps && st.frames >= 2 {
            let secs = elapsed.as_secs_f64();
            let fps = st.frames as f64 / secs;
            let (min_dt, p10, p50, p95, anim_fps) = if !st.dts_us.is_empty() {
                st.dts_us.sort_unstable();
                let min_dt = st.dts_us[0];
                let p10 = st.dts_us[st.dts_us.len() / 10];
                let p50 = st.dts_us[st.dts_us.len() / 2];
                let p95 = st.dts_us[(st.dts_us.len() * 95) / 100];
                let avg: f64 =
                    st.dts_us.iter().map(|&d| d as f64).sum::<f64>() / st.dts_us.len() as f64;
                (min_dt, p10, p50, p95, 1_000_000.0 / avg.max(1.0))
            } else {
                (0, 0, 0, 0, fps)
            };
            eprintln!(
                "[SimFps1s] frames={} fps={:.1} anim={:.1} dtUs(min={} p10={} p50={} p95={})",
                st.frames, fps, anim_fps, min_dt, p10, p50, p95
            );
        }
        st.window_start = now;
        st.frames = 0;
        st.dts_us.clear();
    }
}

extern "C" fn on_present_surface(
    swap_id: u32,
    surface_id: u32,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    _pixel_format: u32,
    pixels: *const u8,
    byte_len: usize,
) {
    if pixels.is_null() || byte_len == 0 || width == 0 || height == 0 {
        return;
    }
    record_swap_fps();
    start_present_worker_thread();
    let worker = present_worker();
    if let Ok(mut guard) = worker.slot.lock() {
        *guard = Some(PendingPresent {
            swap_id,
            surface_id,
            width,
            height,
            bytes_per_row,
            pixels_addr: pixels as usize,
            byte_len,
        });
        worker.cv.notify_one();
    }
}

extern "C" fn console(
    _context: *const c_void,
    _descriptor: u32,
    bytes: *const u8,
    size: usize,
) {
    if bytes.is_null() || size == 0 {
        return;
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes, size) };
    let Some(globals) = GLOBALS.get() else { return };
    if let Ok(mut buffer) = globals.console.lock() {
        if buffer.len() < 8 * 1024 * 1024 {
            buffer.extend_from_slice(slice);
        }
    }
    globals
        .console_bytes
        .fetch_add(size as u64, Ordering::Relaxed);
    if globals.echo_console {
        let _ = std::io::stderr().write_all(slice);
    }
}

unsafe extern "C" fn entropy(_context: *const c_void, address: u64, size: u64) -> u32 {
    if size == 0 {
        return 0;
    }
    let Ok(target) = (unsafe { signals::check(address, size, true) }) else {
        return 14;
    };
    unsafe { posix::fill_entropy(target, size as usize) }
}
