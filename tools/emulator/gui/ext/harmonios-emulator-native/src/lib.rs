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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceRecord {
    id: String,
    #[serde(default)]
    udid: String,
    name: String,
    model: String,
    profile: String,
    os_version: String,
    os_name: String,
    duo_unfolded: bool,
    available: bool,
    data_dir: String,
    created_at: u64,
}

fn make_udid(seed: &str, ts: u64) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ ts;
    let mut h2: u64 = 0x1000_0000_01b3 ^ (ts.rotate_left(17));
    for &b in seed.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= (b as u64).rotate_left(5);
        h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    format!(
        "{:08X}-{:04X}-4{:03X}-{:04X}-{:012X}",
        (h1 >> 32) as u32,
        (h1 >> 16) as u16,
        (h1 as u16) & 0x0fff,
        (((h2 >> 48) as u16) & 0x3fff) | 0x8000,
        h2 & 0x0000_ffff_ffff_ffff
    )
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStoreData {
    selected_id: String,
    devices: Vec<DeviceRecord>,
}

fn emulator_data_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".harmonios")
        .join("emulator")
}

fn devices_json_path() -> PathBuf {
    emulator_data_root().join("devices.json")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_device_store() -> DeviceStoreData {
    let root = emulator_data_root().join("devices");
    let now = now_unix_secs();
    let has_273 = detect_ios273_boot_assets().is_some();
    DeviceStoreData {
        selected_id: "sim-iphone-duo-273".into(),
        devices: vec![
            DeviceRecord {
                id: "sim-iphone-duo-273".into(),
                udid: make_udid("sim-iphone-duo-273", 1),
                name: "iPhone Duo".into(),
                model: "Simulator".into(),
                profile: "duo".into(),
                os_version: "27.3".into(),
                os_name: "iOS".into(),
                duo_unfolded: true,
                available: has_273,
                data_dir: root.join("sim-iphone-duo-273").to_string_lossy().into_owned(),
                created_at: now,
            },
            DeviceRecord {
                id: "sim-iphone-16-pro-273".into(),
                udid: make_udid("sim-iphone-16-pro-273", 2),
                name: "iPhone 18 Pro".into(),
                model: "iPhone 18 Pro".into(),
                profile: "iphone".into(),
                os_version: "27.3".into(),
                os_name: "iOS".into(),
                duo_unfolded: false,
                available: has_273,
                data_dir: root.join("sim-iphone-16-pro-273").to_string_lossy().into_owned(),
                created_at: now,
            },
            DeviceRecord {
                id: "sim-apple-watch-273".into(),
                udid: make_udid("sim-apple-watch-273", 3),
                name: "Apple Watch".into(),
                model: "Apple Watch Series 10".into(),
                profile: "watch".into(),
                os_version: "27.3".into(),
                os_name: "watchOS".into(),
                duo_unfolded: false,
                available: has_273,
                data_dir: root.join("sim-apple-watch-273").to_string_lossy().into_owned(),
                created_at: now,
            },
        ],
    }
}

fn save_device_store(store: &DeviceStoreData) {
    let path = devices_json_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(store) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn load_device_store() -> DeviceStoreData {
    let path = devices_json_path();
    let has_273 = detect_ios273_boot_assets().is_some();
    let mut store = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DeviceStoreData>(&raw).ok())
        .filter(|s| !s.devices.is_empty())
        .unwrap_or_else(|| {
            let seeded = default_device_store();
            save_device_store(&seeded);
            seeded
        });
    // Refresh live availability and backfill UDID if missing from older devices.json.
    let mut dirty = false;
    for dev in &mut store.devices {
        if dev.udid.is_empty() {
            dev.udid = make_udid(&dev.id, dev.created_at);
            dirty = true;
        }
        if dev.os_version.starts_with("27.3") && !has_273 {
            dev.available = false;
        }
    }
    if dirty {
        save_device_store(&store);
    }
    if !store.devices.iter().any(|d| d.id == store.selected_id) {
        if let Some(first) = store.devices.first() {
            store.selected_id = first.id.clone();
        }
    }
    store
}

fn device_store() -> &'static Mutex<DeviceStoreData> {
    static STORE: OnceLock<Mutex<DeviceStoreData>> = OnceLock::new();
    STORE.get_or_init(|| {
        let data = load_device_store();
        if let Some(sel) = data.devices.iter().find(|d| d.id == data.selected_id) {
            let target = DeviceProfile::parse(&sel.profile).unwrap_or(DeviceProfile::Iphone);
            session().set_profile(target);
            if target == DeviceProfile::Duo {
                session().set_duo_unfolded(sel.duo_unfolded);
            }
        }
        Mutex::new(data)
    })
}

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
    /// `true` = inner `2853x2007`) and persist to `devices.json`.
    pub fn set_duo_unfolded(unfolded: bool) -> String {
        session().set_duo_unfolded(unfolded);
        if let Ok(mut store) = device_store().lock() {
            let sel_id = store.selected_id.clone();
            if let Some(dev) = store.devices.iter_mut().find(|d| d.id == sel_id) {
                dev.duo_unfolded = unfolded;
                save_device_store(&store);
            }
        }
        serde_json::to_string(&session().snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// Return the persisted device list and selected device ID from
    /// `~/.harmonios/emulator/devices.json`.
    pub fn list_devices() -> String {
        let store = device_store().lock().map(|s| s.clone()).unwrap_or_else(|_| default_device_store());
        serde_json::to_string(&store).unwrap_or_else(|_| "{}".into())
    }

    /// Select a persisted device by ID, sync `EmulatorSession` geometry/posture,
    /// and persist the selection to `devices.json`.
    pub fn select_device(id: String) -> String {
        if let Ok(mut store) = device_store().lock() {
            if let Some(dev) = store.devices.iter().find(|d| d.id == id).cloned() {
                store.selected_id = dev.id.clone();
                save_device_store(&store);
                let target = DeviceProfile::parse(&dev.profile).unwrap_or(DeviceProfile::Iphone);
                session().set_profile(target);
                if target == DeviceProfile::Duo {
                    session().set_duo_unfolded(dev.duo_unfolded);
                }
            }
            return serde_json::to_string(&*store).unwrap_or_else(|_| "{}".into());
        }
        "{}".into()
    }

    /// Create and persist a new simulator device in `~/.harmonios/emulator/devices.json`.
    pub fn create_device(
        name: String,
        profile: String,
        model: String,
        os_version: String,
    ) -> String {
        let clean_name = name.trim();
        let norm_profile = match profile.trim().to_ascii_lowercase().as_str() {
            "duo" | "iphone-duo" | "iphone_duo" => "duo",
            "watch" | "watchos" | "apple-watch" => "watch",
            _ => "iphone",
        };
        let os_name = if norm_profile == "watch" { "watchOS" } else { "iOS" };
        let clean_ver = if os_version.trim().is_empty() {
            "27.3".to_string()
        } else {
            os_version.trim().to_string()
        };
        let clean_model = if model.trim().is_empty() {
            match norm_profile {
                "duo" => "Simulator".to_string(),
                "watch" => "Apple Watch Series 10".to_string(),
                _ => "iPhone 16 Pro".to_string(),
            }
        } else {
            model.trim().to_string()
        };
        let final_name = if clean_name.is_empty() {
            match norm_profile {
                "duo" => "iPhone Duo".to_string(),
                "watch" => "Apple Watch".to_string(),
                _ => "iPhone".to_string(),
            }
        } else {
            clean_name.to_string()
        };
        let now = now_unix_secs();
        let id = format!("sim-{norm_profile}-{now}");
        let data_dir = emulator_data_root().join("devices").join(&id);
        let _ = std::fs::create_dir_all(&data_dir);
        let available = clean_ver.starts_with("27.3") && detect_ios273_boot_assets().is_some();
        let record = DeviceRecord {
            id: id.clone(),
            udid: make_udid(&id, now),
            name: final_name,
            model: clean_model,
            profile: norm_profile.to_string(),
            os_version: clean_ver,
            os_name: os_name.to_string(),
            duo_unfolded: norm_profile == "duo",
            available,
            data_dir: data_dir.to_string_lossy().into_owned(),
            created_at: now,
        };
        if let Ok(mut store) = device_store().lock() {
            store.devices.push(record.clone());
            store.selected_id = id;
            save_device_store(&store);
            let target = DeviceProfile::parse(&record.profile).unwrap_or(DeviceProfile::Iphone);
            session().set_profile(target);
            if target == DeviceProfile::Duo {
                session().set_duo_unfolded(record.duo_unfolded);
            }
            return serde_json::to_string(&*store).unwrap_or_else(|_| "{}".into());
        }
        "{}".into()
    }

    /// Delete a persisted device from `~/.harmonios/emulator/devices.json`.
    pub fn delete_device(id: String) -> String {
        if let Ok(mut store) = device_store().lock() {
            if store.devices.len() > 1 {
                store.devices.retain(|d| d.id != id);
                if store.selected_id == id {
                    if let Some(first) = store.devices.first().cloned() {
                        store.selected_id = first.id.clone();
                        let target = DeviceProfile::parse(&first.profile).unwrap_or(DeviceProfile::Iphone);
                        session().set_profile(target);
                        if target == DeviceProfile::Duo {
                            session().set_duo_unfolded(first.duo_unfolded);
                        }
                    }
                }
                save_device_store(&store);
            }
            return serde_json::to_string(&*store).unwrap_or_else(|_| "{}".into());
        }
        "{}".into()
    }

    /// Rename a persisted device in `~/.harmonios/emulator/devices.json`.
    pub fn rename_device(id: String, name: String) -> String {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            if let Ok(mut store) = device_store().lock() {
                if let Some(dev) = store.devices.iter_mut().find(|d| d.id == id) {
                    dev.name = trimmed.to_string();
                    save_device_store(&store);
                }
                return serde_json::to_string(&*store).unwrap_or_else(|_| "{}".into());
            }
        }
        Self::list_devices()
    }

    /// Toggle whether a persisted device appears under Available vs Unavailable.
    pub fn set_device_available(id: String, available: bool) -> String {
        if let Ok(mut store) = device_store().lock() {
            if let Some(dev) = store.devices.iter_mut().find(|d| d.id == id) {
                dev.available = available;
                save_device_store(&store);
            }
            return serde_json::to_string(&*store).unwrap_or_else(|_| "{}".into());
        }
        Self::list_devices()
    }

    /// Reveal the device's persistent `dataDir` in macOS Finder.
    pub fn show_in_finder(id: String) -> String {
        if let Ok(store) = device_store().lock() {
            if let Some(dev) = store.devices.iter().find(|d| d.id == id) {
                let dir = PathBuf::from(&dev.data_dir);
                let _ = std::fs::create_dir_all(&dir);
                let _ = Command::new("open").arg(&dir).spawn();
                session().append_log(format!("Opened {} in Finder", dir.display()));
            }
        }
        Self::list_devices()
    }

    /// Reset a simulator's persistent content and settings (`dataDir`).
    pub fn reset_device(id: String) -> String {
        stop_live_vm_inner(true);
        if let Ok(store) = device_store().lock() {
            if let Some(dev) = store.devices.iter().find(|d| d.id == id) {
                let dir = PathBuf::from(&dev.data_dir);
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::create_dir_all(&dir);
                session().append_log(format!("Reset content & settings for {}", dev.name));
            }
        }
        Self::list_devices()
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
