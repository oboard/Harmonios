//! Embedded Rust native module bridging the `nsh` Mirroring GUI to the
//! shared `harmonios_runtime::host::{DeviceProfile, EmulatorSession}` kernel
//! and live `hm-emulator --mode vpm` guest frame streaming.

use harmonios_runtime::host::{
    DeviceProfile, EmulatorSession, ExecutionMode, HubRelayClient, HubRequest, HubResponse,
};
use nsh_core::prelude::*;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::process::CommandExt;

const DEFAULT_IPC_DIR: &str = "/tmp/hm_ios273_ipc";

fn session() -> &'static EmulatorSession {
    static SESSION: OnceLock<EmulatorSession> = OnceLock::new();
    SESSION.get_or_init(|| {
        EmulatorSession::new(DeviceProfile::Iphone).expect("init EmulatorSession")
    })
}

struct LiveVm {
    child: Arc<Mutex<Option<Child>>>,
    stop_flag: Arc<AtomicBool>,
    watcher: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    stdout_reader: Option<JoinHandle<()>>,
}

fn live_vm() -> &'static Mutex<Option<LiveVm>> {
    static LIVE_VM: OnceLock<Mutex<Option<LiveVm>>> = OnceLock::new();
    LIVE_VM.get_or_init(|| Mutex::new(None))
}

fn find_hm_emulator_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("HM_EMULATOR_BIN") {
        let p = PathBuf::from(explicit);
        if p.exists() {
            return p;
        }
    }
    let candidates = [
        PathBuf::from("../target/release/hm-emulator"),
        PathBuf::from("tools/emulator/target/release/hm-emulator"),
        PathBuf::from("../target/debug/hm-emulator"),
        PathBuf::from("tools/emulator/target/debug/hm-emulator"),
    ];
    for candidate in candidates {
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("hm-emulator")
}

struct BootAssets {
    launchd: PathBuf,
    cache: PathBuf,
    cache_info: PathBuf,
    rootfs: Vec<PathBuf>,
}

fn detect_ios273_boot_assets() -> Option<BootAssets> {
    let os_root = std::env::var_os("HM_IOS_OS_ROOTFS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/hm_ios273_os"));
    let sysos = std::env::var_os("HM_IOS_ROOTFS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/hm_ios273_sysos"));
    let cache = std::env::var_os("HM_IOS_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            sysos.join("System/Library/Caches/com.apple.dyld/dyld_shared_cache_arm64e")
        });
    if !cache.exists() {
        return None;
    }

    let mut info_candidates = Vec::new();
    if let Some(explicit) = std::env::var_os("HM_IOS_CACHE_INFO") {
        info_candidates.push(PathBuf::from(explicit));
    }
    info_candidates.push(PathBuf::from("../../../artifacts/ios273-sysroot/cache-info.json"));
    info_candidates.push(PathBuf::from("../../../../artifacts/ios273-sysroot/cache-info.json"));
    info_candidates.push(PathBuf::from("artifacts/ios273-sysroot/cache-info.json"));
    if let Some(home) = std::env::var_os("HOME") {
        info_candidates.push(
            PathBuf::from(home).join("Development/Harmonios/artifacts/ios273-sysroot/cache-info.json"),
        );
    }
    let cache_info = info_candidates.into_iter().find(|p| p.exists())?;

    let mut rootfs = Vec::new();
    let var_overlay = PathBuf::from("/tmp/hm_ios273_var");
    if var_overlay.exists() {
        rootfs.push(var_overlay);
    }
    if os_root.exists() {
        rootfs.push(os_root.clone());
    }
    if sysos.exists() {
        rootfs.push(sysos.clone());
    }
    if rootfs.is_empty() {
        return None;
    }
    let launchd = [os_root.join("sbin/launchd"), sysos.join("sbin/launchd")]
        .into_iter()
        .find(|p| p.exists())?;

    Some(BootAssets {
        launchd,
        cache,
        cache_info,
        rootfs,
    })
}

fn kill_child_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(unix)]
    if pid > 0 {
        // `hm-emulator --mode vpm` runs in its own process group (`process_group(0)`),
        // so signalling `-pid` cleanly stops forked daemons (`launchd`/`backboardd`/`SpringBoard`).
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGTERM);
        }
        for _ in 0..8 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn stop_live_vm_inner(update_session: bool) {
    let prev = live_vm().lock().ok().and_then(|mut slot| slot.take());
    if let Some(mut vm) = prev {
        vm.stop_flag.store(true, Ordering::Release);
        if let Ok(mut guard) = vm.child.lock() {
            if let Some(mut child) = guard.take() {
                kill_child_tree(&mut child);
            }
        }
        if let Some(handle) = vm.watcher.take() {
            let _ = handle.join();
        }
        if let Some(handle) = vm.stderr_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = vm.stdout_reader.take() {
            let _ = handle.join();
        }
        if update_session {
            session().set_boot_state(false, "stopped", "iOS VM stopped");
            session().append_log("Stopped hm-emulator --mode vpm");
            session().render_frame();
        }
    } else if update_session {
        session().set_boot_state(false, "ready", "No running iOS VM");
        session().render_frame();
    }
}

/// Infer `(width, height, bytes_per_row)` for a raw BGRA8888 surface file when
/// `hub.sock` metadata is not available.
fn infer_bgra_dimensions(byte_len: usize, fallback_w: u32, fallback_h: u32) -> Option<(u32, u32, u32)> {
    if byte_len == 0 {
        return None;
    }
    let candidates: &[(u32, u32)] = &[
        (fallback_w, fallback_h),
        (1272, 2860),
        (848, 1906),
        (1398, 2034),
        (2853, 2007),
        (352, 430),
        (360, 810),
        (396, 576),
        (640, 450),
    ];
    for &(w, h) in candidates {
        if w == 0 || h == 0 {
            continue;
        }
        let min_stride = (w as usize) * 4;
        if byte_len == min_stride.saturating_mul(h as usize) {
            return Some((w, h, min_stride as u32));
        }
        if byte_len % (h as usize) == 0 {
            let stride = byte_len / (h as usize);
            if stride >= min_stride && stride <= min_stride + 256 {
                return Some((w, h, stride as u32));
            }
        }
    }
    None
}

fn spawn_surface_watcher(
    ipc_dir: PathBuf,
    stop: Arc<AtomicBool>,
    child_ref: Arc<Mutex<Option<Child>>>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("hm-surface-watcher".into())
        .spawn(move || {
            let surfaces_dir = ipc_dir.join("surfaces");
            let hub_sock = ipc_dir.join("hub.sock");
            let mut last_hub_seq = 0u64;
            let mut seen_files: HashMap<PathBuf, (Option<SystemTime>, u64)> = HashMap::new();

            while !stop.load(Ordering::Acquire) {
                let mut pushed_from_hub = false;

                // 1. Primary path: exact SurfaceDescriptor from `hub.sock`
                if hub_sock.exists() {
                    let client = HubRelayClient::new(&hub_sock);
                    if let Ok(HubResponse::Surface { descriptor }) =
                        client.call(&HubRequest::LatestSurface)
                    {
                        if descriptor.seq != last_hub_seq {
                            let backing = PathBuf::from(&descriptor.backing_path);
                            if let Ok(bytes) = std::fs::read(&backing) {
                                if session().push_bgra_frame(
                                    descriptor.width,
                                    descriptor.height,
                                    descriptor.bytes_per_row,
                                    &bytes,
                                ) {
                                    last_hub_seq = descriptor.seq;
                                    pushed_from_hub = true;
                                    if let Ok(meta) = std::fs::metadata(&backing) {
                                        seen_files.insert(
                                            backing,
                                            (meta.modified().ok(), meta.len()),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                // 2. Fallback path: watch `<ipc-dir>/surfaces/*.bgra` directly
                if !pushed_from_hub {
                    if let Ok(entries) = std::fs::read_dir(&surfaces_dir) {
                        let mut newest: Option<(PathBuf, Option<SystemTime>, u64)> = None;
                        for entry in entries.flatten() {
                            let path = entry.path();
                            if path.extension().and_then(|e| e.to_str()) != Some("bgra") {
                                continue;
                            }
                            let Ok(meta) = entry.metadata() else { continue };
                            let len = meta.len();
                            if len == 0 {
                                continue;
                            }
                            let mtime = meta.modified().ok();
                            let prev = seen_files.get(&path);
                            if prev == Some(&(mtime, len)) {
                                continue;
                            }
                            let replace = match &newest {
                                None => true,
                                Some((_, best_t, _)) => mtime >= *best_t,
                            };
                            if replace {
                                newest = Some((path, mtime, len));
                            }
                        }
                        if let Some((path, mtime, len)) = newest {
                            if let Ok(bytes) = std::fs::read(&path) {
                                let (profile, unfolded) = session().profile_and_posture();
                                let (fw, fh) = profile.logical_dimensions_with_posture(unfolded);
                                if let Some((w, h, stride)) =
                                    infer_bgra_dimensions(bytes.len(), fw, fh)
                                {
                                    if session().push_bgra_frame(w, h, stride, &bytes) {
                                        seen_files.insert(path, (mtime, len));
                                    }
                                }
                            }
                        }
                    }
                }

                // 3. Reap child if `hm-emulator` exited on its own
                if let Ok(mut guard) = child_ref.lock() {
                    if let Some(child) = guard.as_mut() {
                        if let Ok(Some(exit_status)) = child.try_wait() {
                            *guard = None;
                            session().set_boot_state(
                                false,
                                "exited",
                                format!("hm-emulator exited ({exit_status})"),
                            );
                            session().append_log(format!("hm-emulator exited: {exit_status}"));
                            session().render_frame();
                            break;
                        }
                    } else {
                        break;
                    }
                }

                thread::sleep(Duration::from_millis(33));
            }
        })
        .expect("spawn surface watcher thread")
}

fn spawn_log_pipe<R: std::io::Read + Send + 'static>(reader: R, prefix: &'static str) -> JoinHandle<()> {
    thread::Builder::new()
        .name(format!("hm-vpm-{prefix}"))
        .spawn(move || {
            let buf = BufReader::new(reader);
            for line in buf.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    session().append_log(trimmed.to_string());
                }
            }
        })
        .expect("spawn log pipe thread")
}

#[native_module("harmonios-emulator-native")]
fn native(registry: &mut Registry) {
    registry.module::<EmulatorNative>();
}

/// Embedded Rust simulator session backed by `harmonios_runtime::host`.
#[module]
pub struct EmulatorNative;

#[module]
impl EmulatorNative {
    /// Return the current session snapshot as JSON (including `baseUrl`, `seq`,
    /// `profile`, `duoUnfolded`, and `booting`).
    pub fn get_state() -> String {
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Switch display geometry between `"iphone"`, `"duo"`, and `"watch"`.
    pub fn set_profile(profile: String) -> String {
        let target = DeviceProfile::parse(&profile).unwrap_or(DeviceProfile::Iphone);
        session().set_profile(target);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Toggle `iPhone Duo` fold/unfold posture (`false` = outer `1398x2034`,
    /// `true` = inner `2853x2007`).
    pub fn set_duo_unfolded(unfolded: bool) -> String {
        session().set_duo_unfolded(unfolded);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Launch `hm-emulator --mode vpm` in the background with
    /// `--ipc-dir /tmp/hm_ios273_ipc` and stream live BGRA8888 frames from
    /// `/tmp/hm_ios273_ipc/surfaces/` into `MirrorServer`.
    pub fn boot_ios() -> String {
        stop_live_vm_inner(false);

        let ipc_dir = PathBuf::from(DEFAULT_IPC_DIR);
        let surfaces_dir = ipc_dir.join("surfaces");
        if let Err(err) = std::fs::create_dir_all(&surfaces_dir) {
            session().set_boot_state(false, "error", format!("create ipc dir: {err}"));
            session().append_log(format!("ERROR: create {}: {err}", surfaces_dir.display()));
            session().render_frame();
            return serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into());
        }

        let Some(assets) = detect_ios273_boot_assets() else {
            session().set_boot_state(false, "error", "iOS 27.3 cache/rootfs not found");
            session().append_log(
                "ERROR: missing /tmp/hm_ios273_sysos dyld_shared_cache_arm64e or cache-info.json",
            );
            session().render_frame();
            return serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into());
        };

        let bin = find_hm_emulator_bin();
        let mut cmd = Command::new(&bin);
        cmd.arg(&assets.launchd)
            .args(["--mode", "vpm"])
            .arg("--ipc-dir")
            .arg(&ipc_dir)
            .arg("--cache")
            .arg(&assets.cache)
            .arg("--cache-info")
            .arg(&assets.cache_info);
        for rootfs in &assets.rootfs {
            cmd.arg("--rootfs").arg(rootfs);
        }
        cmd.args([
            "--max-traps",
            "100000000",
            "--run-ms",
            "3600000",
            "--timeout-ms",
            "3600000",
        ])
        .env("OBJC_DISABLE_INITIALIZE_FORK_SAFETY", "YES")
        .env("HM_IPC_DIR", &ipc_dir)
        .env("HM_HUB_SOCK", ipc_dir.join("hub.sock"))
        .env("HM_NATIVE_TIER1", "1")
        .env("HM_NATIVE_CONTAINERMANAGERD", "0")
        .env("HM_NATIVE_MOBILEGESTALT", "1")
        .env("HM_TEST_REARM_MP", "1")
        .env("HM_PROBE_4CC664", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);

        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                let stdout_reader = child.stdout.take().map(|out| spawn_log_pipe(out, "stdout"));
                let stderr_reader = child.stderr.take().map(|err| spawn_log_pipe(err, "stderr"));
                let stop_flag = Arc::new(AtomicBool::new(false));
                let child_ref = Arc::new(Mutex::new(Some(child)));
                let watcher = spawn_surface_watcher(
                    ipc_dir.clone(),
                    Arc::clone(&stop_flag),
                    Arc::clone(&child_ref),
                );
                if let Ok(mut slot) = live_vm().lock() {
                    *slot = Some(LiveVm {
                        child: child_ref,
                        stop_flag,
                        watcher: Some(watcher),
                        stderr_reader,
                        stdout_reader,
                    });
                }
                session().set_boot_state(
                    true,
                    "booting",
                    format!("Booting iOS VPM (pid {pid})"),
                );
                session().append_log(format!(
                    "Spawned {} --mode vpm --ipc-dir {} (pid={pid})",
                    Path::new(&bin).display(),
                    ipc_dir.display()
                ));
                session().render_frame();
            }
            Err(err) => {
                session().set_boot_state(false, "error", format!("spawn failed: {err}"));
                session().append_log(format!("ERROR: spawn {}: {err}", bin.display()));
                session().render_frame();
            }
        }
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Cleanly stop the background `hm-emulator --mode vpm` process tree and
    /// surface watcher.
    pub fn stop_ios() -> String {
        stop_live_vm_inner(true);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Switch kernel execution mode between `"single"` and `"multi"`.
    pub fn set_mode(mode: String) -> String {
        if let Some(parsed) = ExecutionMode::parse(&mode) {
            session().set_execution_mode(parsed);
        }
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Deliver a tap gesture at logical guest pixel coordinates `(x, y)`.
    pub fn send_tap(x: i32, y: i32) -> String {
        session().handle_tap(x, y);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Deliver a long-press gesture at logical guest pixel coordinates `(x, y)`.
    pub fn send_long_press(x: i32, y: i32) -> String {
        session().handle_long_press(x, y);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Deliver a swipe gesture from `(x1, y1)` to `(x2, y2)` with duration in ms.
    pub fn send_swipe(x1: i32, y1: i32, x2: i32, y2: i32, duration_ms: i32) -> String {
        session().handle_swipe(x1, y1, x2, y2, duration_ms);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Deliver a virtual hardware key event (`home`, `power`, `app_switch`, `spotlight`).
    pub fn send_key(key: String) -> String {
        session().handle_key(&key);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Deliver text input to the guest session.
    pub fn send_text(text: String) -> String {
        session().handle_text(&text);
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Clear buffered guest console output.
    pub fn clear_logs() -> String {
        session().clear_logs();
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Execute an arm64/arm64e iOS Mach-O image in an isolated `hm-emulator`
    /// worker process and feed its JSON report back into the live session.
    pub fn run_image(image_path: String) -> String {
        let path = image_path.trim();
        if path.is_empty() {
            session().append_log("ERROR: empty image path");
            session().render_frame();
            return serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into());
        }
        let bin = find_hm_emulator_bin();
        let mut cmd = Command::new(&bin);
        cmd.args([path, "--json", "--quiet"]);
        if path.ends_with("/launchd") {
            if let Some(assets) = detect_ios273_boot_assets() {
                cmd.arg("--cache").arg(assets.cache);
                cmd.arg("--cache-info").arg(assets.cache_info);
                for rootfs in assets.rootfs {
                    cmd.arg("--rootfs").arg(rootfs);
                }
                cmd.args(["--exe-path", "/sbin/launchd", "--run-ms", "500", "--max-traps", "200000"]);
                cmd.env("HM_PROBE_4CC664", "1");
            }
        }
        match cmd.output() {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Ok(report) = serde_json::from_str::<serde_json::Value>(&stdout) {
                    let status = report
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("stopped")
                        .to_string();
                    let traps = report.get("traps").and_then(|v| v.as_u64()).unwrap_or(0);
                    let tls_traps =
                        report.get("tlsTraps").and_then(|v| v.as_u64()).unwrap_or(0);
                    let pac_stripped = report
                        .get("pacStripped")
                        .or_else(|| report.pointer("/image/pacStripped"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let elapsed_ms =
                        report.get("elapsedMs").and_then(|v| v.as_u64()).unwrap_or(0);
                    let returned = report.get("returned").and_then(|v| v.as_i64());
                    let console = report
                        .get("console")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    session().record_run_result(
                        path.to_string(),
                        status,
                        traps,
                        tls_traps,
                        pac_stripped,
                        elapsed_ms,
                        returned,
                        console,
                    );
                } else {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    session().record_run_result(
                        path.to_string(),
                        "error".into(),
                        0,
                        0,
                        0,
                        0,
                        None,
                        &format!("hm-emulator failed: {stderr}"),
                    );
                }
            }
            Err(err) => {
                session().record_run_result(
                    path.to_string(),
                    "error".into(),
                    0,
                    0,
                    0,
                    0,
                    None,
                    &format!("spawn {}: {err}", bin.display()),
                );
            }
        }
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }
}
