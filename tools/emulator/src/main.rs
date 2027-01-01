//! `hm-emulator` — run an ARM64 / ARM64E iOS 27.3 Mach-O image on the macOS host.
//!
//! Uses the shared `harmonios_runtime::host` kernel layer and the exact same
//! `harmonios_runtime::darwin` syscall / Mach trap dispatcher as the device.

use harmonios_emulator::backend::{self, Backend};
use harmonios_emulator::guest::{self, Outcome, Status};
use harmonios_emulator::image::Image;
use harmonios_runtime::host::{
    CacheInfo, ExecutionMode, LoadedSharedCache, MultiProcessConfig, ProcessHost, ServiceSpec,
    SubprocessHost,
};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
hm-emulator — run an ARM64 / ARM64E iOS 27.3 Mach-O image on the macOS host

USAGE:
    hm-emulator <image> [options]

OPTIONS:
    --mode <single|multi|vpm> Execution mode (default: single; vpm uses fork COW).
    --cache <path>        Primary dyld_shared_cache_arm64e path (enables dyld boot).
    --cache-info <path>   cache-info.json matching --cache.
    --rootfs <dir>        Guest rootfs overlay directory (repeatable).
    --ipc-dir <dir>       Shared IPC directory for multi-process mode.
    --run-ms <ms>         Keep dispatch_main() workers alive for ms before exit.
    --timeout-ms <ms>     Supervisor timeout in multi-process mode (default: 60000).
    --exe-path <path>     Guest virtual executable path (default: /sbin/launchd).
    --log <path>          Write the run report and console output here.
    --max-traps <n>       Stop after n Darwin traps (default: 2000000).
    --exit-code <n>       Expect this guest return value; non-zero fails the run.
    --json                Print the run report as JSON on stdout.
    --quiet               Do not echo guest console output to stderr.
";

#[cfg(target_os = "macos")]
extern "C" {
    fn hm_macos_native_metal_vgpu_ops() -> *const harmonios_runtime::vgpu::NativeMetalVgpuOps;
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    {
        let kind = harmonios_runtime::vgpu::register_macos_metal_vgpu(unsafe {
            hm_macos_native_metal_vgpu_ops()
        });
        if std::env::var_os("HM_VGPU_LOG").is_some() {
            eprintln!("[vgpu] active backend: {}", kind.as_str());
        }
    }
    let mut args = std::env::args().skip(1);
    let mut options = Options::default();
    let mut path = None;
    while let Some(arg) = args.next() {
        let mut value = |name: &str| -> Result<String, String> {
            args.next().ok_or_else(|| format!("{name} needs a value"))
        };
        let result = match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--json" => {
                options.json = true;
                Ok(())
            }
            "--quiet" => {
                options.quiet = true;
                Ok(())
            }
            "--mode" => value("--mode").and_then(|v| {
                if v.eq_ignore_ascii_case("inproc") {
                    options.inproc = true;
                    options.mode = ExecutionMode::SingleProcess;
                    Ok(())
                } else if v.eq_ignore_ascii_case("vpm") || v.eq_ignore_ascii_case("in-process") {
                    options.vpm = true;
                    options.mode = ExecutionMode::SingleProcess;
                    Ok(())
                } else {
                    ExecutionMode::parse(&v)
                        .map(|m| options.mode = m)
                        .ok_or_else(|| {
                            format!("--mode: expected single, multi, vpm, or inproc, got {v}")
                        })
                }
            }),
            "--ipc-dir" => value("--ipc-dir").map(|v| options.ipc_dir = Some(PathBuf::from(v))),
            "--vpm-worker" => value("--vpm-worker").map(|v| options.vpm_worker = Some(v)),
            "--job-file" => value("--job-file").map(|v| options.job_file = Some(PathBuf::from(v))),
            "--timeout-ms" => value("--timeout-ms").and_then(|v| {
                v.parse()
                    .map(|n| options.timeout_ms = n)
                    .map_err(|e| format!("--timeout-ms: {e}"))
            }),
            "--dump-preview" => {
                value("--dump-preview").map(|v| options.dump_preview = Some(PathBuf::from(v)))
            }
            "--cache" => value("--cache").map(|v| options.cache = Some(PathBuf::from(v))),
            "--cache-info" => {
                value("--cache-info").map(|v| options.cache_info = Some(PathBuf::from(v)))
            }
            "--rootfs" => value("--rootfs").map(|v| options.rootfs.push(PathBuf::from(v))),
            "--run-ms" => value("--run-ms").and_then(|v| {
                v.parse()
                    .map(|n| options.run_ms = n)
                    .map_err(|e| format!("--run-ms: {e}"))
            }),
            "--exe-path" => value("--exe-path").map(|v| options.exe_path = v),
            "--log" => value("--log").map(|v| options.log = Some(PathBuf::from(v))),
            "--max-traps" => value("--max-traps").and_then(|v| {
                v.parse()
                    .map(|n| options.max_traps = n)
                    .map_err(|e| format!("--max-traps: {e}"))
            }),
            "--exit-code" => value("--exit-code").and_then(|v| {
                v.parse()
                    .map(|n| options.expect_exit = Some(n))
                    .map_err(|e| format!("--exit-code: {e}"))
            }),
            other if other.starts_with('-') => Err(format!("unknown option {other}")),
            other if path.is_none() => {
                path = Some(PathBuf::from(other));
                Ok(())
            }
            other => Err(format!("unexpected argument {other}")),
        };
        if let Err(error) = result {
            eprintln!("error: {error}\n");
            print!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    let res = if let Some(out_path) = &options.dump_preview {
        dump_preview(out_path, options.mode)
    } else if let Some(worker) = options.vpm_worker.clone() {
        run_vpm_worker(&worker, &options)
    } else if options.inproc {
        run_inproc(&options)
    } else if options.vpm {
        run_vpm(&options)
    } else if options.mode == ExecutionMode::MultiProcess {
        run_multi(&options)
    } else if let Some(path) = &path {
        if let Some(cache_path) = &options.cache {
            run_with_cache(path, cache_path, &options)
        } else {
            run(path, &options)
        }
    } else {
        eprintln!("error: an image path is required\n");
        print!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match res {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Options {
    mode: ExecutionMode,
    vpm: bool,
    vpm_worker: Option<String>,
    job_file: Option<PathBuf>,
    inproc: bool,
    ipc_dir: Option<PathBuf>,
    timeout_ms: u64,
    dump_preview: Option<PathBuf>,
    cache: Option<PathBuf>,
    cache_info: Option<PathBuf>,
    rootfs: Vec<PathBuf>,
    run_ms: u64,
    exe_path: String,
    log: Option<PathBuf>,
    max_traps: u64,
    expect_exit: Option<i32>,
    json: bool,
    quiet: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::SingleProcess,
            vpm: false,
            vpm_worker: None,
            job_file: None,
            inproc: false,
            ipc_dir: None,
            timeout_ms: 60_000,
            dump_preview: None,
            cache: None,
            cache_info: None,
            rootfs: Vec::new(),
            run_ms: 0,
            exe_path: "/sbin/launchd".into(),
            log: None,
            max_traps: 2_000_000,
            expect_exit: None,
            json: false,
            quiet: false,
        }
    }
}

fn run(path: &PathBuf, options: &Options) -> Result<bool, String> {
    let image = Image::load(path)?;
    let backend = Backend::new(backend::Config {
        log: options.log.clone(),
        max_traps: options.max_traps,
        echo_console: !options.quiet,
        pid: 0,
    })?;
    let outcome = guest::run(&image, &backend, options.max_traps)?;

    let report = outcome.report(&image, &backend);
    backend.flush_report(&report);
    if options.json {
        println!("{report}");
    } else {
        print_human(&outcome, &image, &backend);
    }
    Ok(match options.expect_exit {
        Some(expected) => outcome.returned == Some(expected as i64),
        None => outcome.status == Status::Returned,
    })
}

fn run_with_cache(
    image_path: &PathBuf,
    cache_path: &PathBuf,
    options: &Options,
) -> Result<bool, String> {
    for rootfs in &options.rootfs {
        harmonios_runtime::host::posix::set_rootfs(rootfs);
        eprintln!("rootfs overlay mounted at {}", rootfs.display());
    }
    if let Some(primary) = options.rootfs.first() {
        harmonios_runtime::darwin::iokit_sim::configure_root_and_panel(
            Some(primary.as_path()),
            1272,
            2860,
            460,
            target_refresh_hz(),
        );
        harmonios_runtime::darwin::vpm_proc::reset_for_boot();
    }
    for rootfs in &options.rootfs {
        if rootfs
            .join("System/Library/Caches/harmonios/identity")
            .exists()
            || rootfs
                .join("System/Library/CoreServices/SystemVersion.plist")
                .exists()
        {
            harmonios_runtime::darwin::sysctl::load_identity_from_ios_root(rootfs);
        }
    }
    let info_path = options
        .cache_info
        .as_ref()
        .ok_or("--cache-info is required with --cache")?;
    let info = CacheInfo::load(info_path)?;
    harmonios_emulator::signals::configure_dyld_probe(
        info.primary_uuid()
            .filter(|_| info.matches_primary(cache_path)),
    );
    eprintln!(
        "loading iOS {} dyld_shared_cache from {}...",
        info.os_version_string(),
        cache_path.display()
    );
    let cache = LoadedSharedCache::load(cache_path, &info)?;
    eprintln!(
        "cache mapped base={:#x} size={:#x} subcaches={} maps={} bridged={} pac={} rebased={}",
        cache.base,
        cache.region_size,
        cache.subcache_count,
        cache.mapping_count,
        cache.bridged_instructions,
        cache.pac_stripped,
        cache.rebased_pointers
    );
    if let Some(ipc_dir) = options
        .ipc_dir
        .clone()
        .or_else(|| std::env::var_os("HM_IPC_DIR").map(PathBuf::from))
    {
        let surfaces = ipc_dir.join("surfaces");
        let _ = std::fs::create_dir_all(&surfaces);
        harmonios_runtime::iosurface::set_shared_fd_dir(&surfaces.to_string_lossy());
    }
    let pid = std::env::var("HM_GUEST_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or_else(|| if options.exe_path == "/sbin/launchd" { 1 } else { 0 });
    if let Some(hub_sock) = std::env::var_os("HM_HUB_SOCK") {
        let name = std::env::var("HM_SERVICE_NAME").unwrap_or_else(|_| options.exe_path.clone());
        let sock_path = PathBuf::from(&hub_sock);
        harmonios_runtime::mach_hub::set_hub_sock_path(Some(sock_path.clone()));
        let client = harmonios_runtime::host::HubRelayClient::new(sock_path);
        let _ = client.register_process(pid, name);
    }
    let backend = Backend::new(backend::Config {
        log: options.log.clone(),
        max_traps: options.max_traps,
        echo_console: !options.quiet,
        pid,
    })?;
    let outcome = guest::run_dyld(
        image_path,
        &options.exe_path,
        &cache,
        &backend,
        options.max_traps,
        options.run_ms,
    )?;
    let report = serde_json::json!({
        "schemaVersion": 1,
        "mode": "dyld",
        "osVersion": info.os_version_string(),
        "status": outcome.status_label(),
        "stop": harmonios_emulator::signals::stop_label(),
        "stopSignal": harmonios_emulator::signals::stop_signal(),
        "stopDetail": format!("{:#x}", harmonios_emulator::signals::stop_detail()),
        "returned": outcome.returned,
        "detail": outcome.detail,
        "elapsedMs": outcome.elapsed.as_millis() as u64,
        "traps": backend.trap_count(),
        "tlsTraps": harmonios_emulator::signals::tls_trap_count(),
        "cacheBase": format!("{:#x}", cache.base),
        "dyldEntry": format!("{:#x}", cache.dyld_entry),
        "bridged": cache.bridged_instructions,
        "pacStripped": cache.pac_stripped,
        "rebased": cache.rebased_pointers,
        "trapSites": harmonios_emulator::signals::sites().into_iter().map(|s| serde_json::json!({
            "offset": format!("{:#x}", s.guest_pc),
            "insn": format!("{:#010x}", s.instruction),
            "class": s.class,
            "count": s.count,
        })).collect::<Vec<_>>(),
        "console": backend.console_text(),
    });
    backend.flush_report(&report);
    if options.json {
        println!("{report}");
    } else {
        println!("mode       dyld (iOS {})", info.os_version_string());
        println!("status     {}", outcome.status_label());
        println!("traps      {}", backend.trap_count());
        println!("detail     {}", outcome.detail);
    }
    if options.run_ms > 0 {
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let _ = std::io::Write::flush(&mut std::io::stderr());
        std::process::exit(if outcome.status == Status::Returned { 0 } else { 1 });
    }
    Ok(outcome.status == Status::Returned)
}

fn dump_preview(out_path: &PathBuf, mode: ExecutionMode) -> Result<bool, String> {
    let session = harmonios_runtime::host::EmulatorSession::new(
        harmonios_runtime::host::DeviceProfile::Iphone,
    )?;
    session.set_execution_mode(mode);
    session.record_run_result(
        "/System/Library/CoreServices/SpringBoard.app/SpringBoard".into(),
        "running".into(),
        7382,
        6897,
        50_605_641,
        1523,
        Some(0),
        "launchd pid=1 dispatch_main OK\nbackboardd pid=2 alive (23.7k+ traps)\nSpringBoard pid=3 alive (45.4k+ traps)",
    );
    let url = format!("{}/frame.bmp?seq=999", session.base_url());
    let status = std::process::Command::new("curl")
        .args(["-sf", "-o"])
        .arg(out_path)
        .arg(&url)
        .status()
        .map_err(|e| format!("curl {url}: {e}"))?;
    Ok(status.success())
}

fn run_inproc(options: &Options) -> Result<bool, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    for rootfs in &options.rootfs {
        harmonios_runtime::host::posix::set_rootfs(rootfs);
        eprintln!("rootfs overlay mounted at {}", rootfs.display());
    }
    if let Some(primary) = options.rootfs.first() {
        harmonios_runtime::darwin::iokit_sim::configure_root_and_panel(
            Some(primary.as_path()),
            1272,
            2860,
            460,
            target_refresh_hz(),
        );
        harmonios_runtime::darwin::vpm_proc::reset_for_boot();
    }
    for rootfs in &options.rootfs {
        if rootfs
            .join("System/Library/Caches/harmonios/identity")
            .exists()
            || rootfs
                .join("System/Library/CoreServices/SystemVersion.plist")
                .exists()
        {
            harmonios_runtime::darwin::sysctl::load_identity_from_ios_root(rootfs);
        }
    }
    let cache_path = options
        .cache
        .as_ref()
        .ok_or("--cache is required with --mode inproc")?;
    let info_path = options
        .cache_info
        .as_ref()
        .ok_or("--cache-info is required with --mode inproc")?;
    let info = CacheInfo::load(info_path)?;
    let ipc_dir = options
        .ipc_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("/tmp/hm_ios273_ipc"));
    let _ = std::fs::create_dir_all(&ipc_dir);
    let _ = std::fs::remove_dir_all(ipc_dir.join("mem_entries"));
    let _ = std::fs::remove_dir_all(ipc_dir.join("posix_shm"));
    let surfaces_dir = ipc_dir.join("surfaces");
    let _ = std::fs::remove_dir_all(surfaces_dir.join("posix_shm"));
    let _ = std::fs::create_dir_all(&surfaces_dir);
    // Desktop multi-process VPM runs real Apple `containermanagerd` /
    // `containermanagerd_system`; HarmonyOS's in-process Rust stub is not
    // compatible with desktop cross-process Mach/XPC routing.
    if std::env::var_os("HM_NATIVE_CONTAINERMANAGERD").is_none() {
        unsafe { std::env::set_var("HM_NATIVE_CONTAINERMANAGERD", "0") };
    }
    unsafe { std::env::set_var("HM_IPC_DIR", &ipc_dir) };
    harmonios_runtime::iosurface::set_shared_fd_dir(&surfaces_dir.to_string_lossy());
    if let Some(writable_root) = options.rootfs.first() {
        // Mirror SystemVersion.plist into the writable overlay before seeding
        // so `load_identity_from_ios_root(writable_root)` sees the real build
        // (e.g. 24C69) alongside `features.json` instead of falling back to
        // DeviceIdentity::default() (24A335) and triggering purplebuddy.
        let dst_sysver = writable_root.join("System/Library/CoreServices/SystemVersion.plist");
        if !dst_sysver.exists() {
            if let Some(src_sysver) = options
                .rootfs
                .iter()
                .skip(1)
                .map(|r| r.join("System/Library/CoreServices/SystemVersion.plist"))
                .find(|p| p.is_file())
            {
                if let Some(parent) = dst_sysver.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&src_sysver, &dst_sysver);
            }
        }
        ensure_desktop_features_json(writable_root);
        harmonios_runtime::darwin::vpm_proc::seed_simulator_boot_preferences(writable_root);
        seed_mobileactivation_data_ark(writable_root);
    }
    configure_display(options, info_path, &info, cache_path);

    eprintln!(
        "loading iOS {} dyld_shared_cache once (single-process VPM)...",
        info.os_version_string()
    );
    let cache = Arc::new(LoadedSharedCache::load(cache_path, &info)?);
    eprintln!(
        "cache mapped base={:#x} size={:#x} subcaches={} maps={} bridged={} pac={} rebased={}",
        cache.base,
        cache.region_size,
        cache.subcache_count,
        cache.mapping_count,
        cache.bridged_instructions,
        cache.pac_stripped,
        cache.rebased_pointers
    );
    // Keep MachHub in pure single-process mode (no hub.sock relay).
    harmonios_runtime::mach_hub::set_hub_sock_path(None);
    if std::env::var("HM_NATIVE_TIER1").as_deref() != Ok("0") {
        harmonios_runtime::mach_hub::set_native_tier1_interception(true);
    }

    let roots = options.rootfs.clone();
    let find_in_overlays = Arc::new(move |rel: &str| -> Option<PathBuf> {
        for root in &roots {
            let candidate = root.join(rel.trim_start_matches('/'));
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    });
    let launchd_bin = find_in_overlays("/sbin/launchd")
        .ok_or("/sbin/launchd not found in --rootfs overlays")?;

    let launchd_backend = Backend::new(backend::Config {
        log: options.log.clone(),
        max_traps: options.max_traps,
        echo_console: !options.quiet,
        pid: 1,
    })?;

    // Install shared-address-space thread spawner mirroring HarmonyOS vpm_simulator.cpp.
    let spawned = Arc::new(AtomicUsize::new(0));
    let spawned_cb = spawned.clone();
    let cache_cb = cache.clone();
    let find_cb = find_in_overlays.clone();
    let run_ms = options.run_ms.max(500);
    let max_traps = options.max_traps;
    let is_boot_noop = |path: &str| -> bool {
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
        )
    };
    let spawner = Arc::new(
        move |spec: &harmonios_runtime::darwin::vpm_proc::VpmSpawnSpec| -> Result<u32, u32> {
            if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
                eprintln!(
                    "[inproc_spawner] pid={} ppid={} setexec={} exec={} argv={:?}",
                    spec.pid, spec.ppid, spec.setexec, spec.executable, spec.argv
                );
            }
            if is_boot_noop(&spec.executable) || spec.argv.iter().any(|a| a == "--init") {
                let vpid = spec.pid;
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(vpid, 0);
                });
                return Ok(vpid);
            }
            let Some(host_bin) = find_cb(&spec.executable) else {
                return Err(2); // ENOENT
            };
            let is_setexec = spec.setexec;
            let vpid = spec.pid;
            let exe = spec.executable.clone();
            let argv = spec.argv.clone();
            let envp = spec.envp.clone();
            let cache_t = cache_cb.clone();
            spawned_cb.fetch_add(1, Ordering::Relaxed);
            let _ = std::thread::Builder::new()
                .name(format!("hm-vproc-{vpid}"))
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    harmonios_emulator::signals::reset_thread_stop();
                    let child_backend = match Backend::new(backend::Config {
                        log: None,
                        max_traps,
                        echo_console: false,
                        pid: vpid,
                    }) {
                        Ok(b) => b,
                        Err(e) => {
                            eprintln!("[inproc] Backend::new pid={vpid} exec={exe} failed: {e}");
                            return;
                        }
                    };
                    if exe == "/usr/libexec/xpcproxy" {
                        harmonios_runtime::darwin::vpm_proc::register_process(
                            vpid,
                            1,
                            0,
                            0,
                            "/usr/libexec/xpcproxy",
                        );
                    }
                    let res = guest::run_dyld_in_process_with_args(
                        &host_bin,
                        &exe,
                        &argv,
                        &envp,
                        &cache_t,
                        &child_backend,
                        max_traps,
                        run_ms,
                    );
                    if let Err(e) = res {
                        eprintln!("[inproc] pid={vpid} exec={exe} err={e}");
                    }
                });
            if is_setexec {
                harmonios_emulator::signals::PENDING_SETEXEC_UNWIND_TLS.with(|c| c.set(true));
            }
            Ok(vpid)
        },
    );
    harmonios_runtime::darwin::vpm_proc::set_full_spawner(Some(spawner));

    harmonios_emulator::signals::set_inproc_mode(true);
    harmonios_emulator::signals::reset_range(cache.base, cache.base + cache.region_size, max_traps);
    harmonios_emulator::signals::install()?;
    let max_traps = if options.max_traps == 2_000_000 {
        // Multi-process iOS boot (runningboardd, lsd, SpringBoard) exceeds 2M
        // traps within ~20s; treat the single-binary default as unlimited in VPM.
        0
    } else {
        options.max_traps
    };
    let started = std::time::Instant::now();
    let launchd_argv = vec!["/sbin/launchd".to_string()];
    let outcome = guest::run_dyld_in_process_with_args(
        &launchd_bin,
        "/sbin/launchd",
        &launchd_argv,
        &[],
        &cache,
        &launchd_backend,
        max_traps,
        run_ms,
    )?;
    println!(
        "{}",
        serde_json::json!({
            "schemaVersion": 1,
            "mode": "inproc-vpm",
            "osVersion": info.os_version_string(),
            "elapsedMs": started.elapsed().as_millis() as u64,
            "launchdStatus": outcome.status_label(),
            "spawnedVirtualProcs": spawned.load(Ordering::Relaxed),
        })
    );
    Ok(true)
}

fn run_vpm(options: &Options) -> Result<bool, String> {
    for rootfs in &options.rootfs {
        harmonios_runtime::host::posix::set_rootfs(rootfs);
        eprintln!("rootfs overlay mounted at {}", rootfs.display());
    }
    if let Some(primary) = options.rootfs.first() {
        harmonios_runtime::darwin::iokit_sim::configure_root_and_panel(
            Some(primary.as_path()),
            1272,
            2860,
            460,
            target_refresh_hz(),
        );
        harmonios_runtime::darwin::vpm_proc::reset_for_boot();
    }
    for rootfs in &options.rootfs {
        if rootfs
            .join("System/Library/Caches/harmonios/identity")
            .exists()
            || rootfs
                .join("System/Library/CoreServices/SystemVersion.plist")
                .exists()
        {
            harmonios_runtime::darwin::sysctl::load_identity_from_ios_root(rootfs);
        }
    }
    let cache_path = options
        .cache
        .as_ref()
        .ok_or("--cache is required with --mode vpm")?;
    let info_path = options
        .cache_info
        .as_ref()
        .ok_or("--cache-info is required with --mode vpm")?;
    let info = CacheInfo::load(info_path)?;
    let ipc_dir = options
        .ipc_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("/tmp/hm_ios273_ipc"));
    let _ = std::fs::create_dir_all(&ipc_dir);
    let _ = std::fs::remove_dir_all(ipc_dir.join("mem_entries"));
    let _ = std::fs::remove_dir_all(ipc_dir.join("posix_shm"));
    let surfaces_dir = ipc_dir.join("surfaces");
    let _ = std::fs::remove_dir_all(surfaces_dir.join("posix_shm"));
    let _ = std::fs::create_dir_all(&surfaces_dir);
    // Desktop multi-process VPM runs real Apple `containermanagerd` /
    // `containermanagerd_system`; HarmonyOS's in-process Rust stub is not
    // compatible with desktop cross-process Mach/XPC routing.
    if std::env::var_os("HM_NATIVE_CONTAINERMANAGERD").is_none() {
        unsafe { std::env::set_var("HM_NATIVE_CONTAINERMANAGERD", "0") };
    }
    unsafe { std::env::set_var("HM_IPC_DIR", &ipc_dir) };
    let hub_sock = ipc_dir.join("hub.sock");
    let _ = std::fs::remove_file(&hub_sock);
    if let Some(writable_root) = options.rootfs.first() {
        // Mirror SystemVersion.plist into the writable overlay before seeding
        // so `load_identity_from_ios_root(writable_root)` sees the real build
        // (e.g. 24C69) alongside `features.json` instead of falling back to
        // DeviceIdentity::default() (24A335) and triggering purplebuddy.
        let dst_sysver = writable_root.join("System/Library/CoreServices/SystemVersion.plist");
        if !dst_sysver.exists() {
            if let Some(src_sysver) = options
                .rootfs
                .iter()
                .skip(1)
                .map(|r| r.join("System/Library/CoreServices/SystemVersion.plist"))
                .find(|p| p.is_file())
            {
                if let Some(parent) = dst_sysver.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&src_sysver, &dst_sysver);
            }
        }
        ensure_desktop_features_json(writable_root);
        harmonios_runtime::darwin::vpm_proc::seed_simulator_boot_preferences(writable_root);
        seed_mobileactivation_data_ark(writable_root);
    }
    configure_display(options, info_path, &info, cache_path);

    eprintln!(
        "loading iOS {} dyld_shared_cache once (fork COW)...",
        info.os_version_string()
    );
    let cache = LoadedSharedCache::load(cache_path, &info)?;
    eprintln!(
        "cache mapped base={:#x} size={:#x} subcaches={} maps={} bridged={} pac={} rebased={}",
        cache.base,
        cache.region_size,
        cache.subcache_count,
        cache.mapping_count,
        cache.bridged_instructions,
        cache.pac_stripped,
        cache.rebased_pointers
    );

    let find_in_overlays = |rel: &str| -> Option<PathBuf> {
        for root in &options.rootfs {
            let candidate = root.join(rel.trim_start_matches('/'));
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    };
    if let Some(var_root) = options.rootfs.first() {
        let xpc_dir = var_root.join("System/Library/xpc");
        let dst_plist = xpc_dir.join("launchd.plist");
        if let Some(src_plist) = options
            .rootfs
            .iter()
            .skip(1)
            .map(|r| r.join("System/Library/xpc/launchd.plist"))
            .find(|p| p.is_file())
        {
            let _ = std::fs::create_dir_all(&xpc_dir);
            let _ = std::fs::copy(&src_plist, &dst_plist);
        }
        let caches_dir = var_root.join("System/Library/Caches/harmonios");
        let _ = std::fs::create_dir_all(&caches_dir);
        // Mirror PlugInKitDaemon into the writable overlay so
        // `hm_vpm_prune_uncompiled_launchd_jobs` sees `pkd_daemon_ready = true`
        // and keeps `com.apple.pluginkit.pkd` for Widget & Poster `.appex` plugins.
        let pkd_rel = "System/Library/PrivateFrameworks/PlugInKitDaemon.framework/PlugInKitDaemon";
        let dst_pkd = var_root.join(pkd_rel);
        if !dst_pkd.is_file() {
            if let Some(src_pkd) = options
                .rootfs
                .iter()
                .skip(1)
                .map(|r| r.join(pkd_rel))
                .find(|p| p.is_file())
            {
                if let Some(parent) = dst_pkd.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&src_pkd, &dst_pkd);
            }
        }
        let targets = collect_desktop_system_targets(&options.rootfs);
        let targets_json = serde_json::json!({ "targets": targets });
        let _ = std::fs::write(
            caches_dir.join("ios-system-targets.json"),
            targets_json.to_string(),
        );
        if let Ok(c_root) = std::ffi::CString::new(var_root.to_string_lossy().as_bytes()) {
            let pruned = unsafe {
                harmonios_runtime::darwin::vpm_proc::hm_vpm_prune_uncompiled_launchd_jobs(
                    c_root.as_ptr(),
                )
            };
            eprintln!(
                "[vpm] collected {} system targets, pruned {pruned} uncompiled/disabled launchd jobs in {}",
                targets.len(),
                var_root.display()
            );
        }
    }

    let launchd_bin = find_in_overlays("/sbin/launchd")
        .ok_or("no /sbin/launchd found in --rootfs overlays")?;
    let jobs_dir = ipc_dir.join("jobs");
    let _ = std::fs::remove_dir_all(&jobs_dir);
    let _ = std::fs::create_dir_all(&jobs_dir);

    // Fork ONLY launchd (pid=1) while the parent is strictly single-threaded so
    // it inherits the mapped dyld_shared_cache via COW. Every subsequent daemon,
    // wallpaper host (PosterBoard), widget host (chronod / WidgetRenderer), and
    // preinstalled app is spawned dynamically on demand via `--vpm-worker`
    // (which hits the prepatched shared-cache in 0-1ms and gets its own macOS
    // MTLCompilerService XPC domain for native Metal GPU rendering).
    let max_traps = if options.max_traps == 2_000_000 {
        // Multi-process iOS boot (runningboardd, lsd, SpringBoard) exceeds 2M
        // traps within ~20s; treat the single-binary default as unlimited in VPM.
        0
    } else {
        options.max_traps
    };
    let started = std::time::Instant::now();
    let launchd_os_pid = unsafe { libc::fork() };
    if launchd_os_pid < 0 {
        return Err("fork launchd failed".into());
    }
    if launchd_os_pid == 0 {
        let wait_start = std::time::Instant::now();
        while !hub_sock.exists() && wait_start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if hub_sock.exists() {
            harmonios_runtime::mach_hub::set_hub_sock_path(Some(hub_sock.clone()));
            let client = harmonios_runtime::host::HubRelayClient::new(hub_sock.clone());
            let _ = client.register_process(1, "launchd");
            let exit_sock = hub_sock.clone();
            let _ = std::thread::Builder::new()
                .name("hm-launchd-reaper".into())
                .spawn(move || {
                    let c = harmonios_runtime::host::HubRelayClient::new(exit_sock);
                    loop {
                        if let Ok(exits) = c.poll_exits() {
                            for (vpid, code) in exits {
                                harmonios_runtime::darwin::vpm_proc::hm_vpm_mark_process_exited(
                                    vpid, code,
                                );
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                });
        }
        if std::env::var("HM_NATIVE_TIER1").as_deref() == Ok("1") {
            harmonios_runtime::mach_hub::set_native_tier1_interception(true);
        }
        harmonios_runtime::iosurface::set_shared_fd_dir(&surfaces_dir.to_string_lossy());
        let run_ms = options.run_ms.max(500);
        let backend = match Backend::new(backend::Config {
            log: None,
            max_traps,
            echo_console: !options.quiet,
            pid: 1,
        }) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("[fork launchd] backend error: {e}");
                unsafe { libc::_exit(2) };
            }
        };
        let run_envp = vec![
            "PATH=/usr/sbin:/sbin:/usr/bin:/bin".to_string(),
            "HOME=/var/root".to_string(),
            "USER=root".to_string(),
            "LOGNAME=root".to_string(),
            format!("CA_HEARTBEAT_RATE={}", target_refresh_hz()),
        ];
        eprintln!(
            "[fork launchd] launching pid=1 os_pid={} exec=/sbin/launchd",
            std::process::id()
        );
        match guest::run_dyld_with_args(
            &launchd_bin,
            "/sbin/launchd",
            &[],
            &run_envp,
            &cache,
            &backend,
            max_traps,
            run_ms,
        ) {
            Ok(outcome) => {
                eprintln!(
                    "[fork launchd] pid=1 exec=/sbin/launchd status={} traps={} tls={} elapsed={}ms {}",
                    outcome.status_label(),
                    backend.trap_count(),
                    harmonios_emulator::signals::tls_trap_count(),
                    outcome.elapsed.as_millis(),
                    outcome.detail
                );
                let _ = std::io::Write::flush(&mut std::io::stderr());
                unsafe {
                    libc::_exit(if outcome.status == Status::Returned { 0 } else { 1 });
                }
            }
            Err(e) => {
                eprintln!("[fork launchd] run_dyld error: {e}");
                let _ = std::io::Write::flush(&mut std::io::stderr());
                unsafe { libc::_exit(3) };
            }
        }
    }

    // Parent starts HubRelayServer after forking so no threads are active across fork().
    let hub_server = harmonios_runtime::host::HubRelayServer::start(&hub_sock)?;
    let exe_path = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let effective_timeout_ms = options.timeout_ms.max(options.run_ms.saturating_add(10_000)).max(5000);
    let deadline = started + std::time::Duration::from_millis(effective_timeout_ms);
    let mut active_children: Vec<(String, u32, bool, libc::pid_t)> =
        vec![("launchd".to_string(), 1, false, launchd_os_pid)];
    let mut results = Vec::new();
    let mut job_seq: u64 = 0;
    const MAX_CONCURRENT_WORKERS: usize = 96;

    loop {
        // 1. Reap any exited children without blocking.
        loop {
            let mut status: libc::c_int = 0;
            let got = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if got <= 0 {
                break;
            }
            let exit_code = if libc::WIFEXITED(status) {
                Some(libc::WEXITSTATUS(status))
            } else if libc::WIFSIGNALED(status) {
                Some(128 + libc::WTERMSIG(status))
            } else {
                Some(-1)
            };
            if let Some(idx) = active_children.iter().position(|(_, _, _, p)| *p == got) {
                let (name, pid, is_xpcproxy, os_pid) = active_children.remove(idx);
                if !is_xpcproxy && pid != 1 {
                    hub_server.report_exit(pid, exit_code.unwrap_or(0));
                }
                results.push(serde_json::json!({
                    "name": name,
                    "pid": pid,
                    "osPid": os_pid,
                    "exitCode": exit_code,
                }));
            }
        }

        // 2. Drain any queued launchd/xpcproxy/runningboardd spawn requests and
        //    launch a fresh `--vpm-worker` for each.
        let mut spawned_any = false;
        while active_children.len() < MAX_CONCURRENT_WORKERS {
            let Some(job) = hub_server.take_any_spawn() else {
                break;
            };
            spawned_any = true;
            job_seq += 1;
            let worker_label = if !job.label.is_empty() {
                job.label.clone()
            } else {
                std::path::Path::new(&job.executable)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("worker")
                    .to_string()
            };
            let job_path = jobs_dir.join(format!("job_{job_seq}_{}.json", job.pid));
            if let Ok(raw) = serde_json::to_vec(&job) {
                if std::fs::write(&job_path, raw).is_ok() {
                    let mut cmd = std::process::Command::new(&exe_path);
                    cmd.args(["--vpm-worker", &worker_label]);
                    cmd.arg("--job-file").arg(&job_path);
                    if let Some(ref c) = options.cache {
                        cmd.arg("--cache").arg(c);
                    }
                    if let Some(ref ci) = options.cache_info {
                        cmd.arg("--cache-info").arg(ci);
                    }
                    for dir in &options.rootfs {
                        cmd.arg("--rootfs").arg(dir);
                    }
                    cmd.arg("--ipc-dir").arg(&ipc_dir);
                    cmd.arg("--max-traps").arg(max_traps.to_string());
                    cmd.arg("--run-ms").arg(options.run_ms.to_string());
                    if options.quiet {
                        cmd.arg("--quiet");
                    }
                    let is_xpcproxy = job.executable == "/usr/libexec/xpcproxy";
                    match cmd.spawn() {
                        Ok(child) => {
                            let child_os_pid = child.id() as libc::pid_t;
                            std::mem::forget(child);
                            active_children.push((worker_label, job.pid, is_xpcproxy, child_os_pid));
                        }
                        Err(e) => {
                            eprintln!(
                                "[vpm] spawn worker {worker_label} (pid={}) failed: {e}",
                                job.pid
                            );
                            let _ = std::fs::remove_file(&job_path);
                        }
                    }
                }
            }
        }

        // 3. Stop when launchd exited or timeout reached.
        let launchd_alive = active_children.iter().any(|(_, pid, _, _)| *pid == 1);
        if !launchd_alive || std::time::Instant::now() >= deadline {
            for (name, pid, _, os_pid) in active_children.drain(..) {
                let mut status: libc::c_int = 0;
                unsafe {
                    libc::kill(os_pid, libc::SIGKILL);
                    libc::waitpid(os_pid, &mut status, 0);
                }
                results.push(serde_json::json!({
                    "name": name,
                    "pid": pid,
                    "osPid": os_pid,
                    "exitCode": serde_json::Value::Null,
                }));
            }
            break;
        }
        if !spawned_any {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let out = serde_json::json!({
        "schemaVersion": 1,
        "mode": "dynamic-vpm",
        "osVersion": info.os_version_string(),
        "elapsedMs": started.elapsed().as_millis() as u64,
        "hubProcesses": hub_server.process_count(),
        "hubServices": hub_server.service_count(),
        "hubMachMsgs": hub_server.mach_msg_count(),
        "services": results,
    });
    println!("{out}");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let _ = std::io::Write::flush(&mut std::io::stderr());
    std::process::exit(0);
}

fn run_multi(options: &Options) -> Result<bool, String> {
    let cache = options
        .cache
        .clone()
        .ok_or("--cache is required with --mode multi")?;
    let cache_info = options
        .cache_info
        .clone()
        .ok_or("--cache-info is required with --mode multi")?;
    let emulator_bin = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let find_in_overlays = |rel: &str| -> Option<PathBuf> {
        for root in &options.rootfs {
            let candidate = root.join(rel.trim_start_matches('/'));
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    };
    let mut services = Vec::new();
    let specs = [
        ("launchd", "/sbin/launchd", 1u32, options.run_ms.max(500)),
        ("backboardd", "/usr/libexec/backboardd", 2u32, options.run_ms.max(500)),
        (
            "SpringBoard",
            "/System/Library/CoreServices/SpringBoard.app/SpringBoard",
            3u32,
            options.run_ms.max(500),
        ),
    ];
    for (name, guest_path, pid, run_ms) in specs {
        if let Some(host_binary) = find_in_overlays(guest_path) {
            services.push(ServiceSpec {
                name: name.into(),
                host_binary,
                guest_exe_path: guest_path.into(),
                pid,
                max_traps: options.max_traps,
                run_ms,
            });
        }
    }
    if services.is_empty() {
        return Err(
            "no iOS services found in --rootfs overlays (expected launchd/backboardd/SpringBoard)"
                .into(),
        );
    }
    let config = MultiProcessConfig {
        emulator_bin,
        cache,
        cache_info,
        rootfs: options.rootfs.clone(),
        ipc_dir: options
            .ipc_dir
            .clone()
            .or_else(|| Some(PathBuf::from("/tmp/hm_ios273_ipc"))),
        probe_4cc664: std::env::var_os("HM_PROBE_4CC664").is_some(),
        timeout_ms: options.timeout_ms,
        services,
    };
    let host = SubprocessHost::new(config);
    let report = host.run_services(&host.config().services)?;
    let json = serde_json::to_string(&report).map_err(|e| format!("serialize report: {e}"))?;
    if options.json {
        println!("{json}");
    } else {
        println!(
            "mode       {} ({} services, {}ms, totalTraps={}, totalTlsTraps={}, hubProcs={}, hubSvcs={}, hubMsgs={})",
            report.mode.label(),
            report.services.len(),
            report.elapsed_ms,
            report.total_traps,
            report.total_tls_traps,
            report.hub_processes,
            report.hub_services,
            report.hub_mach_msgs
        );
        for svc in &report.services {
            println!(
                "  {:<12} pid={} status={} traps={} tls={} elapsed={}ms {}",
                svc.name,
                svc.pid,
                svc.status,
                svc.traps,
                svc.tls_traps,
                svc.elapsed_ms,
                svc.detail
            );
        }
    }
    Ok(report
        .services
        .iter()
        .any(|s| s.status == "returned" || s.traps > 0))
}

fn print_human(outcome: &Outcome, image: &Image, backend: &Backend) {
    println!("image      {}", image.path.display());
    println!("entry      {:#x} ({})", image.entry_address, image.entry_command);
    println!("status     {}", outcome.status_label());
    if let Some(value) = outcome.returned {
        println!("returned   {value}");
    }
    println!("fixups     {}", image.fixups);
    println!("rewrites   {}", image.rewrites.len());
    if image.arm64e {
        println!(
            "pac        {} instructions stripped (arm64e)",
            image.pac_stripped
        );
    }
    println!("traps      {}", backend.trap_count());
    if !outcome.detail.is_empty() {
        println!("detail     {}", outcome.detail);
    }
}

fn seed_mobileactivation_data_ark(var_root: &std::path::Path) {
    let sys_dir = var_root.join("private/var/containers/Data/System");
    let Ok(entries) = std::fs::read_dir(&sys_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let meta = dir.join(".com.apple.mobile_container_manager.metadata.plist");
        if !meta.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&meta) else {
            continue;
        };
        if !bytes
            .windows(b"com.apple.mobileactivationd".len())
            .any(|w| w == b"com.apple.mobileactivationd")
        {
            continue;
        }
        let ark = dir.join("Library/internal/data_ark.plist");
        let _ = std::fs::create_dir_all(ark.parent().unwrap());
        for (key, typ, val) in [
            ("-PreSydroDataMigrationCompleted", "bool", "true"),
            ("-DataMigrationCompleted", "bool", "true"),
            ("-ActivationState", "string", "Activated"),
        ] {
            let _ = std::process::Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", &format!("Delete :{key}")])
                .arg(&ark)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            let _ = std::process::Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", &format!("Add :{key} {typ} {val}")])
                .arg(&ark)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        eprintln!("[vpm] seeded mobileactivationd data_ark.plist at {}", ark.display());
    }
}

fn configure_display(
    options: &Options,
    info_path: &std::path::Path,
    info: &CacheInfo,
    cache_path: &std::path::Path,
) {
    let verified = info.matches_primary(cache_path);
    harmonios_emulator::signals::configure_dyld_probe(info.primary_uuid().filter(|_| verified));
    let registry = "System/Library/Caches/harmonios/registry.bin";
    let sys_root = options
        .rootfs
        .iter()
        .map(PathBuf::as_path)
        .find(|r| r.join(registry).is_file())
        // A prepared sysroot can accompany cache-info.json while the mounted
        // OS / SystemOS volumes contain only Apple's unmodified files. Use
        // just its matching hardware metadata, never its guest executables.
        .or_else(|| {
            info_path.parent().filter(|root| {
                verified && root.join(registry).is_file() && read_identity_panel(root).is_some()
            })
        })
        .or_else(|| {
            options.rootfs.iter().map(PathBuf::as_path).find(|r| {
                r.join("System/Library/CoreServices/SystemVersion.plist")
                    .exists()
            })
        })
        .or_else(|| options.rootfs.last().map(PathBuf::as_path));
    if let Some(root) = sys_root {
        harmonios_runtime::darwin::sysctl::load_identity_from_ios_root(root);
        let (pw, ph, ppi) = read_identity_panel(root).unwrap_or((1284, 2778, 458));
        // Always point `iokit_sim` / `vpm_proc::ios_root()` at the writable
        // overlay (`options.rootfs.first()`) so native `cfprefsd` reads
        // `com.apple.purplebuddy.plist`, `com.apple.migration.plist`, and
        // SpringBoard/PosterBoard/chronod preferences from the active device
        // data directory rather than the read-only `artifacts/ios273-sysroot`.
        let effective_root = if let Some(writable) = options.rootfs.first() {
            let dst_reg = writable.join(registry);
            let src_reg = root.join(registry);
            if !dst_reg.is_file() && src_reg.is_file() {
                if let Some(parent) = dst_reg.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&src_reg, &dst_reg);
            }
            writable.as_path()
        } else {
            root
        };
        harmonios_runtime::darwin::iokit_sim::configure_root_and_panel(
            Some(effective_root),
            pw,
            ph,
            ppi,
            target_refresh_hz(),
        );
        harmonios_runtime::darwin::iokit_sim::hm_sim_set_display_render_scale(1.0);
    }
}

fn target_refresh_hz() -> u32 {
    std::env::var("HM_VSYNC_HZ")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(120)
        .clamp(30, 240)
}

fn read_identity_panel(root: &std::path::Path) -> Option<(u32, u32, u32)> {
    let text = std::fs::read_to_string(root.join("System/Library/Caches/harmonios/identity")).ok()?;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut ppi = 0u32;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("panel_width=") {
            w = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("panel_height=") {
            h = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("panel_ppi=") {
            ppi = v.trim().parse().unwrap_or(0);
        }
    }
    (w > 0 && h > 0).then_some((w, h, if ppi > 0 { ppi } else { 458 }))
}

/// Ensure `System/Library/Caches/harmonios/features.json` enables wallpaper
/// (`PosterBoard`) and widgets (`chronod` / `WidgetRenderer`) on desktop,
/// preserving any existing keys such as `deviceModel`.
fn ensure_desktop_features_json(writable_root: &std::path::Path) {
    let dir = writable_root.join("System/Library/Caches/harmonios");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("features.json");
    let want_wp = std::env::var("HM_WALLPAPER").map(|v| v != "0").unwrap_or(true);
    let want_wg = std::env::var("HM_WIDGETS").map(|v| v != "0").unwrap_or(true);
    let mut obj = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok())
        .unwrap_or_default();
    let changed = obj.get("wallpaperEnabled").and_then(|v| v.as_bool()) != Some(want_wp)
        || obj.get("widgetsEnabled").and_then(|v| v.as_bool()) != Some(want_wg);
    if changed || !path.exists() {
        obj.insert("wallpaperEnabled".into(), serde_json::Value::Bool(want_wp));
        obj.insert("widgetsEnabled".into(), serde_json::Value::Bool(want_wg));
        if let Ok(raw) = serde_json::to_string_pretty(&serde_json::Value::Object(obj)) {
            let _ = std::fs::write(&path, raw);
        }
    }
}

/// Build `ios-system-targets.json` with the proven boot-critical iOS daemons
/// plus wallpaper (`PosterBoard`, `MercuryPosterExtension`), widgets
/// (`chronod`, `WidgetRenderer_*`), and all `/Applications/*.app` & their
/// `.appex` plugins (which `hm_vpm_prune_uncompiled_launchd_jobs` keeps),
/// while excluding noisy/stalling background daemons (`dasd`, `biomed`,
/// `cloudd`, `nanoregistryd`, `dmd`, `UserEventAgent`, `duetexpertd`, etc.).
fn collect_desktop_system_targets(rootfs: &[PathBuf]) -> Vec<serde_json::Value> {
    let mut seen = std::collections::BTreeSet::<String>::new();
    const CURATED_TARGETS: &[&str] = &[
        "/sbin/launchd",
        "/usr/libexec/xpcproxy",
        "/usr/libexec/diagnosticd",
        "/usr/sbin/notifyd",
        "/usr/sbin/cfprefsd",
        "/usr/sbin/distnoted",
        "/usr/libexec/keybagd",
        "/usr/libexec/usermanagerd",
        "/usr/libexec/containermanagerd",
        "/usr/libexec/containermanagerd_system",
        "/usr/libexec/runningboardd",
        "/System/Library/CoreServices/coreservicesd",
        "/usr/libexec/lsd",
        "/usr/libexec/installd",
        "/usr/libexec/configd",
        "/usr/libexec/securityd",
        "/usr/libexec/pkd",
        "/usr/libexec/nehelper",
        "/System/Library/PrivateFrameworks/SystemStatusServer.framework/Support/systemstatusd",
        "/System/Library/CoreServices/iconservicesagent",
        "/System/Library/PrivateFrameworks/TCC.framework/Support/tccd",
        "/System/Library/PrivateFrameworks/IntlPreferences.framework/Support/localizationswitcherd",
        "/System/Library/PrivateFrameworks/UserNotificationsCore.framework/Support/usernotificationsd",
        "/usr/libexec/profiled",
        "/usr/libexec/MobileGestaltHelper",
        "/usr/libexec/mobileactivationd",
        "/usr/libexec/splashboardd",
        "/usr/libexec/backboardd",
        "/System/Library/CoreServices/SpringBoard.app/SpringBoard",
        // Wallpaper (dasd + biomed + nanoregistryd/nanoregistrylaunchd + contextstored
        // unblock com.apple.duetactivityscheduler so PosterBoard initializes & renders
        // the default iOS 27 Celosia wallpaper via MercuryPosterExtension)
        "/usr/libexec/dasd",
        "/System/Library/PrivateFrameworks/BiomeStreams.framework/Support/biomed",
        "/System/Library/PrivateFrameworks/CoreDuetContext.framework/Resources/contextstored",
        "/usr/libexec/nanoregistryd",
        "/usr/libexec/nanoregistrylaunchd",
        "/usr/libexec/mobileassetd",
        "/Applications/PosterBoard.app/PosterBoard",
        "/Applications/PosterBoard.app/XPCServices/PosterPlatformSupportBundleService.xpc/PosterPlatformSupportBundleService",
        "/System/Library/PrivateFrameworks/PaperBoardUI.framework/XPCServices/SBRendererService.xpc/SBRendererService",
        "/System/Library/ExtensionKit/Extensions/MercuryPosterExtension.appex/MercuryPosterExtension",
        // Widgets (chronod + WidgetRenderer + ExtensionKit + linkd + calendar/weather daemons)
        "/System/Library/Frameworks/ExtensionFoundation.framework/XPCServices/extensionkitservice.xpc/extensionkitservice",
        "/System/Library/PrivateFrameworks/ChronoCore.framework/Support/chronod",
        "/System/Library/PrivateFrameworks/SessionCore.framework/Support/liveactivitiesd",
        "/usr/libexec/linkd",
        "/System/Library/PrivateFrameworks/CalendarDaemon.framework/Support/calaccessd",
        "/System/Library/PrivateFrameworks/ReminderKit.framework/Support/remindd",
        "/System/Library/PrivateFrameworks/WeatherDaemon.framework/weatherd",
        "/usr/libexec/locationd",
        "/Applications/WidgetRenderer_Default.app/WidgetRenderer_Default",
        "/Applications/WidgetRenderer_Snapshots.app/WidgetRenderer_Snapshots",
        "/Applications/Weather.app/PlugIns/WeatherWidget.appex/WeatherWidget",
        "/Applications/MobileCal.app/PlugIns/CalendarWidgetExtension.appex/CalendarWidgetExtension",
        "/System/Library/PrivateFrameworks/FontServices.framework/Support/fontservicesd",
        "/Applications/InputUI.app/InputUI",
    ];
    for &gp in CURATED_TARGETS {
        if (gp.ends_with("/dasd")
            || gp.ends_with("/biomed")
            || gp.ends_with("/nanoregistryd")
            || gp.ends_with("/nanoregistrylaunchd"))
            && std::env::var("HM_WALLPAPER").as_deref() == Ok("0")
        {
            continue;
        }
        seen.insert(gp.to_string());
    }
    // Also include any `.appex` under System/Library/ExtensionKit/Extensions matching
    // Poster or Widget so PosterBoard/chronod can discover them.
    for root in rootfs {
        let ext_dir = root.join("System/Library/ExtensionKit/Extensions");
        if let Ok(rd) = std::fs::read_dir(&ext_dir) {
            for ent in rd.flatten() {
                let bname = ent.file_name().to_string_lossy().into_owned();
                if (bname.contains("Poster") || bname.contains("Widget")) && bname.ends_with(".appex") {
                    if let Some(stem) = bname.strip_suffix(".appex") {
                        if ent.path().join(stem).is_file() {
                            seen.insert(format!(
                                "/System/Library/ExtensionKit/Extensions/{bname}/{stem}"
                            ));
                        }
                    }
                }
            }
        }
    }
    seen.into_iter()
        .map(|gp| serde_json::json!({ "guestPath": gp }))
        .collect()
}

/// Standalone `execve()`'d VPM worker process (used for all dynamic workers on
/// macOS so each process gets its own XPC domain for `MTLCompilerService` /
/// native Metal GPU rendering while hitting the prepatched shared cache in 0-1ms).
fn run_vpm_worker(worker_name: &str, options: &Options) -> Result<bool, String> {
    let cache_path = options
        .cache
        .as_ref()
        .ok_or("--vpm-worker requires --cache")?;
    let info_path = options
        .cache_info
        .as_ref()
        .ok_or("--vpm-worker requires --cache-info")?;
    for dir in &options.rootfs {
        harmonios_runtime::host::posix::set_rootfs(dir);
        if dir
            .join("System/Library/CoreServices/SystemVersion.plist")
            .exists()
        {
            harmonios_runtime::darwin::sysctl::load_identity_from_ios_root(dir);
        }
    }
    let info = CacheInfo::load(info_path)?;
    configure_display(options, info_path, &info, cache_path);
    let cache = LoadedSharedCache::load(cache_path, &info)?;
    let ipc_dir = options
        .ipc_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("/tmp/hm_emulator_ipc"));
    let surfaces_dir = ipc_dir.join("surfaces");
    let _ = std::fs::create_dir_all(&surfaces_dir);
    let hub_sock = ipc_dir.join("hub.sock");

    let wait_start = std::time::Instant::now();
    while !hub_sock.exists() && wait_start.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !hub_sock.exists() {
        return Err(format!("[worker {worker_name}] hub.sock never appeared"));
    }
    harmonios_runtime::mach_hub::set_hub_sock_path(Some(hub_sock.clone()));
    let client = harmonios_runtime::host::HubRelayClient::new(hub_sock.clone());

    let job: harmonios_runtime::host::hub_relay::SpawnJob = if let Some(ref jf) = options.job_file {
        let raw = std::fs::read(jf)
            .map_err(|e| format!("[worker {worker_name}] read job file {}: {e}", jf.display()))?;
        let _ = std::fs::remove_file(jf);
        serde_json::from_slice(&raw)
            .map_err(|e| format!("[worker {worker_name}] parse job file: {e}"))?
    } else {
        // Legacy fallback when invoked without `--job-file`.
        let is_backboardd = worker_name == "backboardd-exec";
        let label = if is_backboardd {
            "com.apple.backboardd.exec".to_string()
        } else {
            format!("com.apple.{worker_name}")
        };
        let bs_wait = std::time::Instant::now();
        while bs_wait.elapsed() < std::time::Duration::from_secs(15) {
            if let Ok(Some(_)) = client.lookup_service("com.apple.xpc.launchd.bootstrap") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let sp_wait = std::time::Instant::now();
        let mut claimed = None;
        while sp_wait.elapsed() < std::time::Duration::from_secs(300) {
            if let Ok(Some(j)) = client.poll_spawn(&label) {
                claimed = Some(j);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        match claimed {
            Some(j) => j,
            None => return Ok(true),
        }
    };

    let run_pid = job.pid;
    let run_guest_path = job.executable;
    let run_argv = job.argv;
    let mut run_envp = job.envp;
    let run_bootstrap_target = job.bootstrap_target;
    let was_xpcproxy = run_guest_path == "/usr/libexec/xpcproxy";
    let is_exec = job.label.ends_with(".exec");
    let is_backboardd = run_guest_path == "/usr/libexec/backboardd";
    let is_springboard = run_guest_path.ends_with("/SpringBoard");

    if is_exec {
        // Let xpcproxy finish unwinding PENDING_SETEXEC_UNWIND before we replace
        // its hub.sock process registration and start polling.
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if run_guest_path == "/usr/libexec/containermanagerd"
        || run_guest_path == "/usr/libexec/containermanagerd_system"
    {
        let um_wait = std::time::Instant::now();
        while um_wait.elapsed() < std::time::Duration::from_secs(5) {
            if client
                .lookup_service("svc_owner:com.apple.mobile.usermanagerd.xpc")
                .ok()
                .flatten()
                .is_some()
            {
                std::thread::sleep(std::time::Duration::from_millis(200));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if is_backboardd
        && !harmonios_runtime::services::profile::is_launchd_label_replaced(
            "com.apple.containermanagerd",
        )
    {
        let cm_wait = std::time::Instant::now();
        while cm_wait.elapsed() < std::time::Duration::from_secs(8) {
            if client
                .lookup_service("svc_owner:com.apple.containermanagerd")
                .ok()
                .flatten()
                .is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if run_guest_path == "/usr/libexec/lsd"
        && !harmonios_runtime::services::profile::is_launchd_label_replaced(
            "com.apple.containermanagerd",
        )
    {
        let cm_wait = std::time::Instant::now();
        while cm_wait.elapsed() < std::time::Duration::from_secs(12) {
            let cm_ok = client
                .lookup_service("svc_owner:com.apple.containermanagerd")
                .ok()
                .flatten()
                .is_some();
            let um_ok = client
                .lookup_service("svc_owner:com.apple.mobile.usermanagerd.xpc")
                .ok()
                .flatten()
                .is_some();
            if cm_ok && um_ok {
                std::thread::sleep(std::time::Duration::from_millis(300));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    let reg_name = if !was_xpcproxy {
        run_guest_path.as_str()
    } else {
        worker_name
    };
    let _ = client.register_process(run_pid, reg_name);
    eprintln!(
        "[exec {worker_name}] claimed pid={run_pid} exec={run_guest_path} argv={run_argv:?}"
    );

    if is_springboard
        && info.matches_primary(cache_path)
        && info.primary_uuid() == Some("3530c0a00a3e381199eee499e34f2e4c")
    {
        if let Ok(addr) = std::env::var("HM_THROW") {
            let addr = cache.base + u64::from_str_radix(&addr, 16).unwrap() - info.preferred_base;
            harmonios_emulator::signals::watch_throw(addr);
        }
    }

    if is_springboard {
        let ws_wait = std::time::Instant::now();
        while ws_wait.elapsed() < std::time::Duration::from_secs(60) {
            let bb_ok = client
                .lookup_service("svc_owner:com.apple.backboard.watchdog")
                .ok()
                .flatten()
                .is_some();
            let rb_ok = client
                .lookup_service("svc_owner:com.apple.runningboard")
                .ok()
                .flatten()
                .is_some();
            let lsd_ok = ws_wait.elapsed() >= std::time::Duration::from_secs(20)
                || client
                    .lookup_service("svc_owner:com.apple.lsd.mapdb")
                    .ok()
                    .flatten()
                    .is_some();
            if bb_ok && rb_ok && lsd_ok {
                eprintln!(
                    "[exec {worker_name}] backboard.watchdog + runningboard + lsd.mapdb ready after {}ms",
                    ws_wait.elapsed().as_millis()
                );
                std::thread::sleep(std::time::Duration::from_millis(200));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    if is_backboardd {
        let hid_sock = ipc_dir.join("hid.sock");
        let _ = std::fs::remove_file(&hid_sock);
        if let Ok(sock) = std::os::unix::net::UnixDatagram::bind(&hid_sock) {
            let _ = std::thread::Builder::new()
                .name("hm-hid-ipc".into())
                .spawn(move || {
                    let mut buf = [0u8; 2048];
                    while let Ok(n) = sock.recv(&mut buf) {
                        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else {
                            continue;
                        };
                        if let Some(arr) = val.get("tap").and_then(|v| v.as_array()) {
                            if arr.len() >= 2 {
                                let x = arr[0].as_f64().unwrap_or(0.5) as f32;
                                let y = arr[1].as_f64().unwrap_or(0.5) as f32;
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 0, x, y, 0);
                                std::thread::sleep(std::time::Duration::from_millis(35));
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 2, x, y, 0);
                            }
                        } else if let Some(arr) = val.get("longPress").and_then(|v| v.as_array()) {
                            if arr.len() >= 2 {
                                let x = arr[0].as_f64().unwrap_or(0.5) as f32;
                                let y = arr[1].as_f64().unwrap_or(0.5) as f32;
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 0, x, y, 0);
                                std::thread::sleep(std::time::Duration::from_millis(550));
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 2, x, y, 0);
                            }
                        } else if let Some(arr) = val.get("swipe").and_then(|v| v.as_array()) {
                            if arr.len() >= 4 {
                                let x1 = arr[0].as_f64().unwrap_or(0.5) as f32;
                                let y1 = arr[1].as_f64().unwrap_or(0.5) as f32;
                                let x2 = arr[2].as_f64().unwrap_or(0.5) as f32;
                                let y2 = arr[3].as_f64().unwrap_or(0.5) as f32;
                                let dur = arr.get(4).and_then(|v| v.as_u64()).unwrap_or(240).clamp(60, 1200);
                                let steps = (dur / 8).clamp(4, 150);
                                let step_us = (dur * 1000 / steps).max(2000);
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 0, x1, y1, 0);
                                for s in 1..steps {
                                    std::thread::sleep(std::time::Duration::from_micros(step_us));
                                    let t = s as f32 / steps as f32;
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_touch(
                                        0,
                                        1,
                                        x1 + (x2 - x1) * t,
                                        y1 + (y2 - y1) * t,
                                        0,
                                    );
                                }
                                std::thread::sleep(std::time::Duration::from_micros(step_us));
                                harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 2, x2, y2, 0);
                            }
                        } else if let Some(key) = val.get("key").and_then(|v| v.as_str()) {
                            match key.to_ascii_uppercase().as_str() {
                                "HOME" => {
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0x40, true, 0);
                                    std::thread::sleep(std::time::Duration::from_millis(40));
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0x40, false, 0);
                                }
                                "POWER" => {
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0x30, true, 0);
                                    std::thread::sleep(std::time::Duration::from_millis(40));
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0x30, false, 0);
                                }
                                "VOLUME_UP" => {
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0xE9, true, 0);
                                    std::thread::sleep(std::time::Duration::from_millis(40));
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0xE9, false, 0);
                                }
                                "VOLUME_DOWN" => {
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0xEA, true, 0);
                                    std::thread::sleep(std::time::Duration::from_millis(40));
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_button(0x0C, 0xEA, false, 0);
                                }
                                "APP_SWITCH" => {
                                    // Swipe up from bottom and pause briefly.
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 0, 0.5, 0.99, 0);
                                    for s in 1..=12 {
                                        std::thread::sleep(std::time::Duration::from_millis(12));
                                        let t = s as f32 / 12.0;
                                        harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 1, 0.5, 0.99 - 0.35 * t, 0);
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(220));
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 2, 0.5, 0.64, 0);
                                }
                                "SPOTLIGHT" => {
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 0, 0.5, 0.35, 0);
                                    for s in 1..=10 {
                                        std::thread::sleep(std::time::Duration::from_millis(12));
                                        let t = s as f32 / 10.0;
                                        harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 1, 0.5, 0.35 + 0.25 * t, 0);
                                    }
                                    harmonios_runtime::darwin::iokit_sim::inject_hid_touch(0, 2, 0.5, 0.60, 0);
                                }
                                _ => {}
                            }
                        }
                    }
                });
        }
    }

    if std::env::var("HM_NATIVE_TIER1").as_deref() == Ok("1") {
        harmonios_runtime::mach_hub::set_native_tier1_interception(true);
    }
    harmonios_runtime::iosurface::set_shared_fd_dir(&surfaces_dir.to_string_lossy());
    let run_host_binary = harmonios_runtime::host::posix::resolve_guest_path(&run_guest_path);
    if !run_host_binary.is_file() {
        return Err(format!(
            "[exec {worker_name}] binary not found: {run_guest_path} (resolved {})",
            run_host_binary.display()
        ));
    }

    let backend = Backend::new(backend::Config {
        log: None,
        max_traps: options.max_traps,
        echo_console: !options.quiet,
        pid: run_pid,
    })?;
    if let Some((target_pid, ref svc)) = run_bootstrap_target {
        unsafe {
            let proc_ref = &*backend.process();
            let _ = harmonios_runtime::mach_hub::MachHub::global()
                .bind_remote_bootstrap_port(proc_ref, target_pid, svc);
        }
    }
    if !run_envp.iter().any(|e| e.starts_with("CA_HEARTBEAT_RATE=")) {
        run_envp.push(format!("CA_HEARTBEAT_RATE={}", target_refresh_hz()));
    }
    // Only pass `FEATUREFLAGS_DISABLED=...:SwiftUI/Solarium` to
    // `iconservicesagent` (matching HarmonyOS `vpm_simulator_launch.cpp:1077`),
    // NOT `SpringBoard` (disabling `SwiftUI/Solarium` on SpringBoard turns the
    // Dock opaque white and drops app labels; SpringBoard aligns ISDefaults via
    // `disable_iconservices_glass_in_guest()` in `metal_bridge.rs`).
    if run_guest_path.ends_with("/iconservicesagent")
        && !run_envp.iter().any(|e| e.starts_with("FEATUREFLAGS_DISABLED="))
    {
        run_envp.push(
            "FEATUREFLAGS_DISABLED=IconServices/EnhancedGlass:IconServices/OverrideSolarium:IconServices/SolariumCornerRadius:IconServices/dark_icon_segmentation:IconServices/dark_icon_segmentation_color_enhancement:IconServices/dim_dark_icons:IconServices/dim_dedicated_dark_assets:IconServices/icon_segmentation_analytics_for_all_icons:SwiftUI/Solarium".to_string(),
        );
    }
    let dt_mode = std::env::var("HM_OS_ACTIVITY_DT_MODE").unwrap_or_default();
    let want_dt = dt_mode == "1"
        || (dt_mode == "sb"
            && (run_guest_path.contains("SpringBoard")
                || run_guest_path.contains("PosterBoard")
                || run_guest_path.contains("WidgetRenderer")
                || run_guest_path.contains("chronod")
                || run_guest_path.ends_with("/runningboardd")))
        || (!dt_mode.is_empty()
            && dt_mode != "0"
            && dt_mode != "sb"
            && dt_mode
                .split(',')
                .any(|tok| !tok.is_empty() && run_guest_path.contains(tok)));
    if want_dt && !run_envp.iter().any(|e| e.starts_with("OS_ACTIVITY_DT_MODE=")) {
        run_envp.push("OS_ACTIVITY_DT_MODE=1".to_string());
    }
    let is_mobile = run_guest_path.contains("SpringBoard")
        || run_guest_path.contains("PosterBoard")
        || run_guest_path.contains("WidgetRenderer")
        || run_guest_path.contains("chronod")
        || run_guest_path.contains("iconservicesagent")
        || run_guest_path.starts_with("/Applications/")
        || run_guest_path.contains(".appex/")
        || (run_guest_path == "/usr/libexec/lsd" && !run_argv.iter().any(|a| a == "runAsRoot"));
    let (uid, gid) = if is_mobile { (501, 501) } else { (0, 0) };
    harmonios_runtime::darwin::vpm_proc::register_process(run_pid, 1, uid, gid, &run_guest_path);
    eprintln!(
        "[exec {worker_name}] launching pid={run_pid} os_pid={} uid={uid} exec={run_guest_path}",
        std::process::id()
    );
    let run_ms = if was_xpcproxy {
        0
    } else {
        options.run_ms.max(500)
    };
    let outcome = guest::run_dyld_with_args(
        &run_host_binary,
        &run_guest_path,
        &run_argv,
        &run_envp,
        &cache,
        &backend,
        options.max_traps,
        run_ms,
    )?;
    eprintln!(
        "[exec {worker_name}] pid={run_pid} exec={run_guest_path} status={} traps={} tls={} elapsed={}ms {}",
        outcome.status_label(),
        backend.trap_count(),
        harmonios_emulator::signals::tls_trap_count(),
        outcome.elapsed.as_millis(),
        outcome.detail
    );
    let _ = std::io::Write::flush(&mut std::io::stderr());
    let code = if harmonios_emulator::signals::guest_exited() {
        harmonios_emulator::signals::guest_exit_code()
    } else if outcome.status == Status::Returned {
        0
    } else {
        1
    };
    // Exit directly without dropping `Backend` while detached workqueue /
    // dynamic threads may still be parked inside `hm_process_wait_*`.
    unsafe { libc::_exit(code) };
}
