//! Darwin `sysctl` (202) and `sysctlbyname` (274) implementation.
use super::{vpm_proc, Process, TrapFrame};
use std::path::Path;
use std::sync::{Mutex, OnceLock, RwLock};

// Private sysctls use kernel-assigned OIDs. This namespace owns its number;
// callers discover it through NAME2OID rather than relying on an Apple number.
const CTL_SYSCTL: u32 = 0;
const CTL_SYSCTL_NAME2OID: u32 = 3;
const CTL_KERN: u32 = 1;
const CTL_NET: u32 = 4;
const CTL_HW: u32 = 6;

const KERN_OSTYPE: u32 = 1;
const KERN_OSRELEASE: u32 = 2;
const KERN_OSREVISION: u32 = 3;
const KERN_VERSION: u32 = 4;
const KERN_MAXVNODES: u32 = 5;
const KERN_MAXPROC: u32 = 6;
const KERN_MAXFILES: u32 = 7;
const KERN_ARGMAX: u32 = 8;
const KERN_SECURELEVEL: u32 = 9;
const KERN_HOSTNAME: u32 = 10;
const KERN_HOSTID: u32 = 11;
const KERN_BOOTTIME: u32 = 21;
const KERN_PROC: u32 = 14;
const KERN_PROC_ALL: u32 = 0;
const KERN_PROC_PID: u32 = 1;
const KINFO_PROC_SIZE: usize = 648;
const KINFO_PROC_PID_OFFSET: usize = 40;

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostMemoryPressureSnapshot {
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub vma_count: usize,
    pub memorystatus_level: i32,
    pub pressure_level: i32,
    pub page_free_count: i32,
}

pub(crate) fn host_memory_pressure_snapshot() -> HostMemoryPressureSnapshot {
    static CACHE: OnceLock<Mutex<(std::time::Instant, HostMemoryPressureSnapshot)>> =
        OnceLock::new();
    let now = std::time::Instant::now();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((
            now.checked_sub(std::time::Duration::from_secs(10))
                .unwrap_or(now),
            HostMemoryPressureSnapshot {
                mem_total_kb: 8 * 1024 * 1024,
                mem_avail_kb: 4 * 1024 * 1024,
                vma_count: 0,
                memorystatus_level: 80,
                pressure_level: 0,
                page_free_count: 100_000,
            },
        ))
    });
    if let Ok(guard) = lock.lock() {
        if now.duration_since(guard.0) < std::time::Duration::from_millis(500) {
            return guard.1;
        }
    }

    let mut mem_total_kb: u64 = 8 * 1024 * 1024;
    let mut mem_avail_kb: u64 = 4 * 1024 * 1024;
    if let Ok(info) = std::fs::read_to_string("/proc/meminfo") {
        for line in info.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    mem_total_kb = v.max(1);
                }
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    mem_avail_kb = v;
                }
            }
        }
    }
    let vma_count = std::fs::read_to_string("/proc/self/maps")
        .map(|m| m.lines().count())
        .unwrap_or(0);
    const LINUX_VMA_LIMIT: usize = 65530;
    let mem_free_pct = ((mem_avail_kb.saturating_mul(100)) / mem_total_kb.max(1)).clamp(5, 100) as i32;
    let vma_free_pct = if vma_count > 0 {
        let rem = LINUX_VMA_LIMIT.saturating_sub(vma_count);
        ((rem.saturating_mul(100)) / LINUX_VMA_LIMIT).clamp(1, 100) as i32
    } else {
        100
    };
    let memorystatus_level = mem_free_pct.min(vma_free_pct).clamp(1, 100);
    // Darwin vm.memory_pressure: 0 = NORMAL, 2 = WARN, 4 = CRITICAL
    let pressure_level = if memorystatus_level <= 12 {
        4
    } else if memorystatus_level <= 25 {
        2
    } else {
        0
    };
    let raw_free_pages = (mem_avail_kb / 16).min(i32::MAX as u64) as i32;
    let page_free_count = if vma_free_pct < mem_free_pct {
        ((raw_free_pages as i64 * vma_free_pct as i64) / mem_free_pct.max(1) as i64)
            .clamp(512, i32::MAX as i64) as i32
    } else {
        raw_free_pages.max(512)
    };
    let snap = HostMemoryPressureSnapshot {
        mem_total_kb,
        mem_avail_kb,
        vma_count,
        memorystatus_level,
        pressure_level,
        page_free_count,
    };
    if let Ok(mut guard) = lock.lock() {
        *guard = (now, snap);
    }
    snap
}
const KINFO_PROC_PPID_OFFSET: usize = 560;
const KERN_MAXFILESPERPROC: u32 = 29;
const KERN_MAXPROCPERUID: u32 = 30;
const KERN_USRSTACK64: u32 = 59;
const KERN_OSVERSION: u32 = 65;

const HW_MACHINE: u32 = 1;
const HW_MODEL: u32 = 2;
const HW_NCPU: u32 = 3;
const HW_BYTEORDER: u32 = 4;
const HW_PHYSMEM: u32 = 5;
const HW_USERMEM: u32 = 6;
const HW_PAGESIZE: u32 = 7;
const HW_MACHINE_ARCH: u32 = 12;
const HW_CACHELINE: u32 = 16;
const HW_L1ICACHESIZE: u32 = 17;
const HW_L1DCACHESIZE: u32 = 18;
const HW_L2CACHESIZE: u32 = 20;
const HW_TB_FREQ: u32 = 23;
const HW_MEMSIZE: u32 = 24;
const HW_AVAILCPU: u32 = 25;
const HW_TARGET: u32 = 26;
const HW_PRODUCT: u32 = 27;

// Private synthetic MIBs returned by NAME2OID for named queries without a fixed
// two-integer standard XNU MIB.
const PRIV_DOMAIN: u32 = 0x484d_0001;
const BOOTARGS: [u8; 8] = [1, 0, 0, 0, 1, 0, 77, 72];
const PRIV_OSPRODUCTVERSION: [u32; 2] = [PRIV_DOMAIN, 1];
const PRIV_SECURE_KERNEL: [u32; 2] = [PRIV_DOMAIN, 2];
const PRIV_CPUTYPE: [u32; 2] = [PRIV_DOMAIN, 3];
const PRIV_CPUSUBTYPE: [u32; 2] = [PRIV_DOMAIN, 4];
const PRIV_OPT_ONE: [u32; 2] = [PRIV_DOMAIN, 5];
const PRIV_OPT_ZERO: [u32; 2] = [PRIV_DOMAIN, 6];
const PRIV_NPERFLEVELS: [u32; 2] = [PRIV_DOMAIN, 7];
const PRIV_OSRELEASETYPE: [u32; 2] = [PRIV_DOMAIN, 8];
const PRIV_OSBUILDCONFIG: [u32; 2] = [PRIV_DOMAIN, 9];
const PRIV_UUID: [u32; 2] = [PRIV_DOMAIN, 10];
const PRIV_BOOTSESSIONUUID: [u32; 2] = [PRIV_DOMAIN, 11];
const PRIV_ZERO_U64: [u32; 2] = [PRIV_DOMAIN, 12];
const PRIV_EMPTY_STR: [u32; 2] = [PRIV_DOMAIN, 13];
const PRIV_NUM_TASKS: [u32; 2] = [PRIV_DOMAIN, 14];
const PRIV_NUM_THREADS: [u32; 2] = [PRIV_DOMAIN, 15];
const PRIV_MEMORYSTATUS_LEVEL: [u32; 2] = [PRIV_DOMAIN, 16];
const PRIV_EXCLAVES_STATUS: [u32; 2] = [PRIV_DOMAIN, 17];
const PRIV_MONOTONICCLOCK_USECS: [u32; 2] = [PRIV_DOMAIN, 18];
const PRIV_WAKETIME: [u32; 2] = [PRIV_DOMAIN, 19];
const PRIV_CPUFAMILY: [u32; 2] = [PRIV_DOMAIN, 20];
const PRIV_CPUSUBFAMILY: [u32; 2] = [PRIV_DOMAIN, 21];
const PRIV_TARGETTYPE: [u32; 2] = [PRIV_DOMAIN, 22];
const PRIV_PAGE_FREE_COUNT: [u32; 2] = [PRIV_DOMAIN, 23];
const PRIV_PAGE_FREE_TARGET: [u32; 2] = [PRIV_DOMAIN, 24];
const PRIV_WQ_MAX_THREADS: [u32; 2] = [PRIV_DOMAIN, 25];
const PRIV_SANDBOX_SENTINEL: [u32; 2] = [PRIV_DOMAIN, 26];
const PRIV_MEMORY_PRESSURE: [u32; 2] = [PRIV_DOMAIN, 27];
const DYN_DOMAIN: u32 = 0x484d_0002;
const MAX_DYN_SYSCTLS: usize = 64;

const HWCAP_FP: u64 = 1 << 0;
const HWCAP_ASIMD: u64 = 1 << 1;
const HWCAP_AES: u64 = 1 << 3;
const HWCAP_PMULL: u64 = 1 << 4;
const HWCAP_SHA1: u64 = 1 << 5;
const HWCAP_SHA2: u64 = 1 << 6;
const HWCAP_CRC32: u64 = 1 << 7;
const HWCAP_ATOMICS: u64 = 1 << 8;
const HWCAP_FPHP: u64 = 1 << 9;
const HWCAP_ASIMDHP: u64 = 1 << 10;
const HWCAP_ASIMDRDM: u64 = 1 << 12;
const HWCAP_JSCVT: u64 = 1 << 13;
const HWCAP_FCMA: u64 = 1 << 14;
const HWCAP_LRCPC: u64 = 1 << 15;
const HWCAP_DCPOP: u64 = 1 << 16;
const HWCAP_SHA3: u64 = 1 << 17;
const HWCAP_ASIMDDP: u64 = 1 << 20;
const HWCAP_SHA512: u64 = 1 << 21;
const HWCAP_ASIMDFHM: u64 = 1 << 23;
const HWCAP_DIT: u64 = 1 << 24;
const HWCAP_ILRCPC: u64 = 1 << 26;
const HWCAP_FLAGM: u64 = 1 << 27;
const HWCAP_SSBS: u64 = 1 << 28;
const HWCAP_SB: u64 = 1 << 29;

const HWCAP2_DCPODP: u64 = 1 << 0;
const HWCAP2_FLAGM2: u64 = 1 << 7;
const HWCAP2_FRINT: u64 = 1 << 8;
const HWCAP2_I8MM: u64 = 1 << 13;
const HWCAP2_BF16: u64 = 1 << 14;
const HWCAP2_ECV: u64 = 1 << 19;
const HWCAP2_AFP: u64 = 1 << 20;
const HWCAP2_RPRES: u64 = 1 << 21;
const HWCAP2_WFXT: u64 = 1 << 31;

fn host_arm64_hwcaps() -> (u64, u64) {
    static CAPS: OnceLock<(u64, u64)> = OnceLock::new();
    *CAPS.get_or_init(|| {
        #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
        {
            extern "C" {
                fn getauxval(kind: std::ffi::c_ulong) -> std::ffi::c_ulong;
            }
            const AT_HWCAP: std::ffi::c_ulong = 16;
            const AT_HWCAP2: std::ffi::c_ulong = 26;
            let hc = unsafe { getauxval(AT_HWCAP) } as u64;
            let hc2 = unsafe { getauxval(AT_HWCAP2) } as u64;
            (hc, hc2)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "linux")))]
        {
            // Conservative baseline for host unit tests on non-Linux/non-aarch64.
            (
                HWCAP_FP | HWCAP_ASIMD | HWCAP_CRC32 | HWCAP_ATOMICS | HWCAP_FPHP | HWCAP_ASIMDHP,
                0,
            )
        }
    })
}

/// Map Darwin `hw.optional.*` CPU feature sysctls to host `AT_HWCAP` / `AT_HWCAP2`
/// bits so Apple frameworks (`Accelerate`, `vImage`, `CoreML`, `WebKit`, `corecrypto`)
/// automatically unlock hardware extensions on newer SoCs (e.g. Kirin 9020/9030/9050 Pro)
/// without forking AOT binaries.
///
/// Features requiring kernel/ABI support we intentionally do not expose (`FEAT_BTI`,
/// `FEAT_SME*`, `FEAT_SVE*`, `FEAT_MTE*`) fall through to `None` (-> 0).
fn optional_arm_feature_supported(name: &[u8], hc: u64, hc2: u64) -> Option<bool> {
    let has = |bit: u64| (hc & bit) != 0;
    let has2 = |bit: u64| (hc2 & bit) != 0;
    match name {
        b"hw.optional.arm64" | b"hw.optional.arm.FEAT_PAuth" => Some(true),
        b"hw.optional.floatingpoint" | b"hw.optional.arm.FEAT_FP" => Some(has(HWCAP_FP)),
        b"hw.optional.neon" | b"hw.optional.AdvSIMD" | b"hw.optional.arm.FEAT_AdvSIMD" => {
            Some(has(HWCAP_ASIMD))
        }
        b"hw.optional.neon_fp16" | b"hw.optional.arm.FEAT_FP16" => {
            Some(has(HWCAP_FPHP) && has(HWCAP_ASIMDHP))
        }
        b"hw.optional.neon_hpfp" | b"hw.optional.AdvSIMD_HPFPCvt" => Some(has(HWCAP_ASIMDHP)),
        b"hw.optional.armv8_crc32" | b"hw.optional.arm.FEAT_CRC32" => Some(has(HWCAP_CRC32)),
        b"hw.optional.armv8_1_atomics" | b"hw.optional.arm.FEAT_LSE" => Some(has(HWCAP_ATOMICS)),
        b"hw.optional.arm.FEAT_AES" => Some(has(HWCAP_AES)),
        b"hw.optional.arm.FEAT_PMULL" => Some(has(HWCAP_PMULL)),
        b"hw.optional.arm.FEAT_SHA1" => Some(has(HWCAP_SHA1)),
        b"hw.optional.arm.FEAT_SHA256" => Some(has(HWCAP_SHA2)),
        b"hw.optional.arm.FEAT_SHA3" => Some(has(HWCAP_SHA3)),
        b"hw.optional.arm.FEAT_SHA512" => Some(has(HWCAP_SHA512)),
        b"hw.optional.arm.FEAT_RDM" => Some(has(HWCAP_ASIMDRDM)),
        b"hw.optional.arm.FEAT_JSCVT" => Some(has(HWCAP_JSCVT)),
        b"hw.optional.arm.FEAT_FCMA" => Some(has(HWCAP_FCMA)),
        b"hw.optional.arm.FEAT_LRCPC" => Some(has(HWCAP_LRCPC)),
        b"hw.optional.arm.FEAT_LRCPC2" => Some(has(HWCAP_ILRCPC)),
        b"hw.optional.arm.FEAT_DPB" => Some(has(HWCAP_DCPOP)),
        b"hw.optional.arm.FEAT_DPB2" => Some(has2(HWCAP2_DCPODP)),
        b"hw.optional.arm.FEAT_DotProd" => Some(has(HWCAP_ASIMDDP)),
        b"hw.optional.armv8_2_fhm" | b"hw.optional.arm.FEAT_FHM" => Some(has(HWCAP_ASIMDFHM)),
        b"hw.optional.arm.FEAT_DIT" => Some(has(HWCAP_DIT)),
        b"hw.optional.arm.FEAT_FlagM" => Some(has(HWCAP_FLAGM)),
        b"hw.optional.arm.FEAT_FlagM2" => Some(has2(HWCAP2_FLAGM2)),
        b"hw.optional.arm.FEAT_FRINTTS" => Some(has2(HWCAP2_FRINT)),
        b"hw.optional.arm.FEAT_I8MM" => Some(has2(HWCAP2_I8MM)),
        b"hw.optional.arm.FEAT_BF16" => Some(has2(HWCAP2_BF16)),
        b"hw.optional.arm.FEAT_ECV" => Some(has2(HWCAP2_ECV)),
        b"hw.optional.arm.FEAT_AFP" => Some(has2(HWCAP2_AFP)),
        b"hw.optional.arm.FEAT_RPRES" => Some(has2(HWCAP2_RPRES)),
        b"hw.optional.arm.FEAT_WFxT" => Some(has2(HWCAP2_WFXT)),
        b"hw.optional.arm.FEAT_SSBS" => Some(has(HWCAP_SSBS)),
        b"hw.optional.arm.FEAT_SB" => Some(has(HWCAP_SB)),
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct DeviceIdentity {
    machine: Vec<u8>,
    board: Vec<u8>,
    target_type: Vec<u8>,
    os_version: Vec<u8>,
    os_build: Vec<u8>,
}

impl Default for DeviceIdentity {
    fn default() -> Self {
        Self {
            machine: b"iPhone17,1\0".to_vec(),
            board: b"D93AP\0".to_vec(),
            target_type: b"D93\0".to_vec(),
            os_version: b"27.0\0".to_vec(),
            os_build: b"24A335\0".to_vec(),
        }
    }
}

fn identity_store() -> &'static RwLock<DeviceIdentity> {
    static STORE: OnceLock<RwLock<DeviceIdentity>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(DeviceIdentity::default()))
}

fn device_model_override_store() -> &'static RwLock<Option<String>> {
    static STORE: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(None))
}

pub fn set_device_model_override(model: &str) {
    let trimmed = model.trim();
    let mut ov = device_model_override_store()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if trimmed.is_empty() {
        *ov = None;
        return;
    }
    *ov = Some(trimmed.to_string());
    let mut id = identity_store()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    let (board, target) = device_board_for_model(trimmed);
    id.machine = cstr_bytes(trimmed);
    if !board.is_empty() {
        id.board = cstr_bytes(board);
    }
    if !target.is_empty() {
        id.target_type = cstr_bytes(target);
    }
}

#[no_mangle]
pub unsafe extern "C" fn hm_sysctl_set_device_model_override(model: *const std::ffi::c_char) {
    if model.is_null() {
        set_device_model_override("");
        return;
    }
    if let Ok(s) = std::ffi::CStr::from_ptr(model).to_str() {
        set_device_model_override(s);
    }
}

pub(crate) fn device_board_for_model(model: &str) -> (&'static str, &'static str) {
    match model {
        "iPhone19,4" => ("V68AP", "V68"),
        "iPhone18,2" => ("D94AP", "D94"),
        "iPhone18,1" => ("D93AP", "D93"),
        "iPhone17,2" => ("D94AP", "D94"),
        "iPhone17,1" => ("D93AP", "D93"),
        "iPhone17,4" => ("D48AP", "D48"),
        "iPhone17,3" => ("D47AP", "D47"),
        "iPhone16,2" => ("D84AP", "D84"),
        "iPhone16,1" => ("D83AP", "D83"),
        "iPhone15,5" => ("D38AP", "D38"),
        "iPhone15,4" => ("D37AP", "D37"),
        "iPhone15,3" => ("D74AP", "D74"),
        "iPhone15,2" => ("D73AP", "D73"),
        "iPhone14,8" => ("D28AP", "D28"),
        "iPhone14,7" => ("D27AP", "D27"),
        "iPhone14,3" => ("D64AP", "D64"),
        "iPhone14,2" => ("D63AP", "D63"),
        "iPhone14,5" => ("D17AP", "D17"),
        "iPhone14,4" => ("D16AP", "D16"),
        "iPhone14,6" => ("D49AP", "D49"),
        "iPhone13,4" => ("D54pAP", "D54p"),
        "iPhone13,2" => ("D53gAP", "D53g"),
        "iPhone12,5" => ("D431AP", "D431"),
        "iPhone12,1" => ("N104AP", "N104"),
        "iPad16,5" => ("J720AP", "J720"),
        "iPad16,3" => ("J717AP", "J717"),
        "iPad14,10" => ("J637AP", "J637"),
        "iPad14,8" => ("J607AP", "J607"),
        "iPad16,1" => ("J410AP", "J410"),
        "iPad13,18" => ("J271AP", "J271"),
        "AppleTV14,1" => ("J255AP", "J255"),
        "HomeAccessory17,1" => ("J490AP", "J490"),
        "Watch7,1" | "Watch7,3" => ("N207sAP", "N207s"),
        "Watch7,2" | "Watch7,4" => ("N208sAP", "N208s"),
        "Watch7,5" => ("N210AP", "N210"),
        _ => ("", ""),
    }
}

fn cstr_bytes(s: &str) -> Vec<u8> {
    let mut v = s.trim().as_bytes().to_vec();
    v.push(0);
    v
}

/// Populate Darwin `sysctl` device identity (`hw.machine`, `hw.product`,
/// `hw.model`, `hw.target`, `hw.targettype`, `kern.osversion`,
/// `kern.osproductversion`) from `<ios_root>/System/Library/Caches/harmonios/identity`
/// (with fallback to `SystemVersion.plist` for `os_build`/`os_version`) so
/// `MobileGestalt`, `ControlCenterServices`, and `WallpaperKit` (`CollectionsPoster`)
/// observe a consistent device & build identity matching `registry.bin`.
pub(crate) fn current_os_version() -> String {
    let guard = identity_store()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let v = String::from_utf8_lossy(&guard.os_version)
        .trim_end_matches('\0')
        .to_string();
    if v.is_empty() {
        "27.0".to_string()
    } else {
        v
    }
}

pub(crate) fn current_os_build() -> String {
    let guard = identity_store()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let b = String::from_utf8_lossy(&guard.os_build)
        .trim_end_matches('\0')
        .to_string();
    if b.is_empty() {
        "24A335".to_string()
    } else {
        b
    }
}

pub(crate) fn current_os_release() -> String {
    let ver = current_os_version();
    let dots = ver.bytes().filter(|&b| b == b'.').count();
    match dots {
        0 => format!("{ver}.0.0"),
        1 => format!("{ver}.0"),
        _ => ver,
    }
}

pub(crate) fn current_kernel_version() -> String {
    format!(
        "Darwin Kernel Version {}: root:xnu-11417.0.0/RELEASE_ARM64_T8130",
        current_os_release()
    )
}

pub(crate) fn current_machine() -> String {
    let guard = identity_store()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    String::from_utf8_lossy(&guard.machine)
        .trim_end_matches('\0')
        .to_string()
}

pub(crate) fn tv_guest() -> Option<harmonios_format::iokit_registry::TvGuest> {
    let guard = identity_store().read().unwrap_or_else(|e| e.into_inner());
    harmonios_format::iokit_registry::TvGuest::from_model(
        harmonios_format::iokit_registry::cstr_bytes(&guard.machine),
    )
}

pub(crate) fn is_watchos() -> bool {
    current_machine().starts_with("Watch")
}

#[no_mangle]
pub extern "C" fn hm_sysctl_is_watchos() -> bool {
    is_watchos()
}

pub(crate) fn is_iphone_duo() -> bool {
    current_machine() == "iPhone19,4"
}

pub(crate) fn current_board() -> String {
    let machine = current_machine();
    let (board, _) = device_board_for_model(&machine);
    if !board.is_empty() {
        return board.to_string();
    }
    let guard = identity_store()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let board = String::from_utf8_lossy(&guard.board)
        .trim_end_matches('\0')
        .to_string();
    if !board.is_empty() {
        board
    } else {
        "D28AP".to_string()
    }
}

pub fn load_identity_from_ios_root(ios_root: &Path) {
    let id_path = ios_root.join("System/Library/Caches/harmonios/identity");
    let feat_path = ios_root.join("System/Library/Caches/harmonios/features.json");
    let sys_ver_path = ios_root.join("System/Library/CoreServices/SystemVersion.plist");
    let has_override = device_model_override_store()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if !id_path.exists() && !feat_path.exists() && !sys_ver_path.exists() && !has_override {
        return;
    }
    let mut id = DeviceIdentity::default();
    let mut has_os_build = false;
    let mut has_os_version = false;

    if let Ok(text) = std::fs::read_to_string(&id_path) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("machine=").filter(|s| !s.is_empty()) {
                id.machine = cstr_bytes(v);
            } else if let Some(v) = line.strip_prefix("board=").filter(|s| !s.is_empty()) {
                id.board = cstr_bytes(v);
            } else if let Some(v) = line.strip_prefix("target_type=").filter(|s| !s.is_empty()) {
                id.target_type = cstr_bytes(v);
            } else if let Some(v) = line.strip_prefix("os_version=").filter(|s| !s.is_empty()) {
                id.os_version = cstr_bytes(v);
                has_os_version = true;
            } else if let Some(v) = line.strip_prefix("os_build=").filter(|s| !s.is_empty()) {
                id.os_build = cstr_bytes(v);
                has_os_build = true;
            }
        }
    }
    // Promote notch-only iPhone 14 Plus (iPhone14,8 / D28AP) identity to
    // iPhone 14 Pro Max (iPhone15,3 / D74AP) so MobileGestalt/SpringBoard's
    // native Dynamic Island (SBUIIsSystemApertureEnabled) activates cleanly.
    if id.machine == b"iPhone14,8\0" {
        id.machine = b"iPhone15,3\0".to_vec();
        id.board = b"D74AP\0".to_vec();
        id.target_type = b"D74\0".to_vec();
    }

    // Unlike phone presets, TV guests require the matching hardware tree.
    // A stale installer preference must not turn PineBoard into a phone guest.
    let fixed_guest = harmonios_format::iokit_registry::TvGuest::from_model(
        harmonios_format::iokit_registry::cstr_bytes(&id.machine),
    ).is_some();

    // Apply user-selected device model from installer `features.json` if present.
    let features = if fixed_guest { None } else { std::fs::read_to_string(&feat_path).ok() };
    if let Some(raw) = features {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(model) = val
                .get("deviceModel")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let (board, target) = device_board_for_model(model);
                id.machine = cstr_bytes(model);
                if !board.is_empty() {
                    id.board = cstr_bytes(board);
                }
                if !target.is_empty() {
                    id.target_type = cstr_bytes(target);
                }
            }
        }
    }

    // Apply explicit runtime launch override (e.g. `vmDeviceModel=iPhone19,4` from Want)
    // without mutating `features.json` on disk.
    if let Some(model) = device_model_override_store()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .filter(|_| !fixed_guest)
    {
        let (board, target) = device_board_for_model(&model);
        id.machine = cstr_bytes(&model);
        if !board.is_empty() {
            id.board = cstr_bytes(board);
        }
        if !target.is_empty() {
            id.target_type = cstr_bytes(target);
        }
    }

    // When `features.json` spoofs a newer device model (e.g. iPhone18,2 -> D94),
    // `CMCapture.framework/<target>` may not exist in the imported IPSW (e.g. D28).
    // Link `<target>` to the firmware's existing board directory so `CFBundle`
    // directory scans and `AVCaptureSession.plist` lookups succeed for any model.
    #[cfg(unix)]
    {
        let target_str = String::from_utf8_lossy(
            id.target_type.split(|&b| b == 0).next().unwrap_or(&[]),
        )
        .into_owned();
        let cm_dir = ios_root.join("System/Library/PrivateFrameworks/CMCapture.framework");
        if !target_str.is_empty() && cm_dir.is_dir() {
            let want = cm_dir.join(&target_str);
            if !want.exists() {
                if let Ok(entries) = std::fs::read_dir(&cm_dir) {
                    let mut fallback: Option<String> = None;
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_dir() && p.join("AVCaptureSession.plist").is_file() {
                            if let Some(name) = entry.file_name().to_str() {
                                if name == "D28" {
                                    fallback = Some(name.to_string());
                                    break;
                                }
                                if fallback.is_none() {
                                    fallback = Some(name.to_string());
                                }
                            }
                        }
                    }
                    if let Some(src_name) = fallback {
                        let _ = std::os::unix::fs::symlink(&src_name, &want);
                        if !want.exists() {
                            let src_dir = cm_dir.join(&src_name);
                            if std::fs::create_dir_all(&want).is_ok() {
                                if let Ok(files) = std::fs::read_dir(&src_dir) {
                                    for f in files.flatten() {
                                        let fp = f.path();
                                        if fp.is_file() {
                                            let _ = std::fs::copy(&fp, want.join(f.file_name()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !has_os_build || !has_os_version {
        let sys_ver = ios_root.join("System/Library/CoreServices/SystemVersion.plist");
        if let Ok(plist::Value::Dictionary(dict)) = plist::Value::from_file(&sys_ver) {
            if !has_os_build {
                if let Some(b) = dict
                    .get("ProductBuildVersion")
                    .and_then(plist::Value::as_string)
                    .filter(|s| !s.is_empty())
                {
                    id.os_build = cstr_bytes(b);
                }
            }
            if !has_os_version {
                if let Some(v) = dict
                    .get("ProductVersion")
                    .and_then(plist::Value::as_string)
                    .filter(|s| !s.is_empty())
                {
                    id.os_version = cstr_bytes(v);
                }
            }
        }
    }

    if let Ok(mut guard) = identity_store().write() {
        *guard = id;
    }
}

#[derive(Clone)]
struct DynSysctlEntry {
    name: String,
    value: Option<Vec<u8>>,
}

static DYN_SYSCTLS: OnceLock<Mutex<Vec<DynSysctlEntry>>> = OnceLock::new();

fn dyn_table() -> &'static Mutex<Vec<DynSysctlEntry>> {
    DYN_SYSCTLS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn reset_for_boot() {
    if let Some(tbl) = DYN_SYSCTLS.get() {
        tbl.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn dyn_find_or_alloc(name: &[u8], create: bool) -> Option<u32> {
    if name.is_empty() || name.len() > 96 {
        return None;
    }
    let key = std::str::from_utf8(name).ok()?;
    let mut tbl = dyn_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(idx) = tbl.iter().position(|e| e.name == key) {
        return Some(idx as u32);
    }
    if create && tbl.len() < MAX_DYN_SYSCTLS {
        let idx = tbl.len() as u32;
        tbl.push(DynSysctlEntry {
            name: key.to_string(),
            value: None,
        });
        return Some(idx);
    }
    None
}

fn dyn_write(process: &Process, idx: u32, newp: u64, newlen: u64) -> Option<u32> {
    let read = process.copy_in?;
    let capped = (newlen as usize).min(256);
    let mut buf = vec![0u8; capped];
    if capped > 0
        && unsafe { read(process.host_context, newp, buf.as_mut_ptr(), capped) } != 0
    {
        return Some(14);
    }
    let mut tbl = dyn_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = tbl.get_mut(idx as usize) else {
        return Some(2);
    };
    slot.value = Some(buf);
    Some(0)
}

fn dyn_read(process: &Process, frame: &TrapFrame, idx: u32) -> Option<u32> {
    let val = {
        let tbl = dyn_table().lock().unwrap_or_else(|e| e.into_inner());
        tbl.get(idx as usize).and_then(|s| s.value.clone())
    };
    match val {
        Some(bytes) => emit(process, frame, &bytes),
        None => Some(2), // ENOENT until guest writes a value
    }
}

const GUEST_PAGE_SIZE: i32 = 16384; // iOS ARM64 16 KiB software page size
const GUEST_MEMSIZE: u64 = 6 * 1024 * 1024 * 1024; // 6 GiB
const GUEST_PHYSMEM32: u32 = 0x8000_0000; // 2 GiB (standard 32-bit XNU cap)
// Match the Apple A15 24 MHz guest Mach timebase (`mach_timebase_info = 125/3`).
const GUEST_TBFREQ: u64 = 24_000_000;

fn realtime_usecs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(1_700_000_000_000_000)
}

fn boottime_bytes() -> [u8; 16] {
    // kern.boottime must remain constant across queries; libsystem's
    // clock_gettime(CLOCK_MONOTONIC) computes (gettimeofday() - kern.boottime),
    // so recomputing boottime from realtime_usecs() caused CLOCK_MONOTONIC to
    // wrap backwards by 1.0s every second.
    static BOOTTIME_SEC: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let sec = *BOOTTIME_SEC
        .get_or_init(|| (realtime_usecs() / 1_000_000).saturating_sub(60) as i64);
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&sec.to_le_bytes());
    out
}

fn host_ncpu() -> i32 {
    static NCPU: OnceLock<i32> = OnceLock::new();
    *NCPU.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 32) as i32)
            .unwrap_or(8)
    })
}

fn emit(process: &Process, frame: &TrapFrame, data: &[u8]) -> Option<u32> {
    let read = process.copy_in?;
    let write = process.copy_out?;
    let mut capacity = [0u8; 8];
    if frame.arguments[3] != 0
        && unsafe {
            read(
                process.host_context,
                frame.arguments[3],
                capacity.as_mut_ptr(),
                8,
            )
        } != 0
    {
        return Some(14);
    }
    let capacity = u64::from_le_bytes(capacity).min(usize::MAX as u64) as usize;
    let copied = if frame.arguments[2] == 0 {
        data.len()
    } else {
        capacity.min(data.len())
    };
    if frame.arguments[2] != 0
        && copied != 0
        && unsafe {
            write(
                process.host_context,
                frame.arguments[2],
                data.as_ptr(),
                copied,
            )
        } != 0
    {
        return Some(14);
    }
    if frame.arguments[3] != 0 {
        let length = (copied as u64).to_le_bytes();
        if unsafe { write(process.host_context, frame.arguments[3], length.as_ptr(), 8) } != 0 {
            return Some(14);
        }
    }
    Some(if frame.arguments[2] != 0 && capacity < data.len() {
        12
    } else {
        0
    })
}

fn reject_write(frame: &TrapFrame) -> Option<u32> {
    if frame.arguments[4] != 0 || frame.arguments[5] != 0 {
        return Some(0);
    }
    None
}

enum SysctlValue {
    Int(i32),
    Uint32(u32),
    Uint64(u64),
    Bytes(&'static [u8]),
    OwnedBytes(Vec<u8>),
    Timeval([u8; 16]),
}

fn emit_value(process: &Process, frame: &TrapFrame, value: SysctlValue) -> Option<u32> {
    if let Some(err) = reject_write(frame) {
        if err != 0 {
            return Some(err);
        }
        if frame.arguments[2] == 0 && frame.arguments[3] == 0 {
            return Some(0);
        }
    }
    // XNU `sysctl_io_number`: allow reading a 64-bit integer sysctl into a 4-byte `int`
    // buffer when its value fits in `i32` (e.g. `hw.pagesize` / `hw.cachelinesize`).
    if let SysctlValue::Uint64(v) = value {
        if frame.arguments[2] != 0
            && frame.arguments[3] != 0
            && i32::try_from(v).is_ok()
        {
            if let Some(read) = process.copy_in {
                let mut cap = [0u8; 8];
                if unsafe {
                    read(
                        process.host_context,
                        frame.arguments[3],
                        cap.as_mut_ptr(),
                        8,
                    )
                } == 0
                    && u64::from_le_bytes(cap) == 4
                {
                    let narrowed = (v as i32).to_le_bytes();
                    return emit(process, frame, &narrowed);
                }
            }
        }
    }
    match value {
        SysctlValue::Int(v) => emit(process, frame, &v.to_le_bytes()),
        SysctlValue::Uint32(v) => emit(process, frame, &v.to_le_bytes()),
        SysctlValue::Uint64(v) => emit(process, frame, &v.to_le_bytes()),
        SysctlValue::Bytes(b) => emit(process, frame, b),
        SysctlValue::OwnedBytes(b) => emit(process, frame, &b),
        SysctlValue::Timeval(b) => emit(process, frame, &b),
    }
}

fn lookup_mib(process: &Process, mib: [u32; 2]) -> Option<SysctlValue> {
    match mib {
        [CTL_KERN, KERN_OSTYPE] => Some(SysctlValue::Bytes(b"Darwin\0")),
        [CTL_KERN, KERN_OSRELEASE] => Some(SysctlValue::OwnedBytes(cstr_bytes(&current_os_release()))),
        [CTL_KERN, KERN_OSREVISION] => Some(SysctlValue::Int(199506)),
        [CTL_KERN, KERN_VERSION] => {
            Some(SysctlValue::OwnedBytes(cstr_bytes(&current_kernel_version())))
        }
        [CTL_KERN, KERN_MAXVNODES] => Some(SysctlValue::Int(150_000)),
        [CTL_KERN, KERN_MAXPROC] => Some(SysctlValue::Int(2048)),
        [CTL_KERN, KERN_MAXFILES] => Some(SysctlValue::Int(10240)),
        [CTL_KERN, KERN_ARGMAX] => Some(SysctlValue::Int(1024 * 1024)),
        [CTL_KERN, KERN_SECURELEVEL] => Some(SysctlValue::Int(0)),
        [CTL_KERN, KERN_HOSTNAME] => Some(SysctlValue::Bytes(b"iPhone\0")),
        [CTL_KERN, KERN_HOSTID] => Some(SysctlValue::Int(0)),
        [CTL_KERN, KERN_BOOTTIME] => Some(SysctlValue::Timeval(boottime_bytes())),
        [CTL_KERN, KERN_MAXFILESPERPROC] => Some(SysctlValue::Int(10240)),
        [CTL_KERN, KERN_MAXPROCPERUID] => Some(SysctlValue::Int(2048)),
        [CTL_KERN, KERN_USRSTACK64] => Some(SysctlValue::Uint64(process.stack_top)),
        [CTL_KERN, KERN_OSVERSION] => Some(SysctlValue::OwnedBytes(
            identity_store()
                .read()
                .map(|g| g.os_build.clone())
                .unwrap_or_else(|_| b"24A335\0".to_vec()),
        )),

        [CTL_HW, HW_MACHINE] | [CTL_HW, HW_PRODUCT] => Some(SysctlValue::OwnedBytes(
            identity_store()
                .read()
                .map(|g| g.machine.clone())
                .unwrap_or_else(|_| b"iPhone17,1\0".to_vec()),
        )),
        [CTL_HW, HW_MODEL] | [CTL_HW, HW_TARGET] => Some(SysctlValue::OwnedBytes(
            identity_store()
                .read()
                .map(|g| g.board.clone())
                .unwrap_or_else(|_| b"D93AP\0".to_vec()),
        )),
        [CTL_HW, HW_NCPU] | [CTL_HW, HW_AVAILCPU] => Some(SysctlValue::Int(host_ncpu())),
        [CTL_HW, HW_BYTEORDER] => Some(SysctlValue::Int(1234)),
        [CTL_HW, HW_PHYSMEM] | [CTL_HW, HW_USERMEM] => Some(SysctlValue::Uint32(GUEST_PHYSMEM32)),
        [CTL_HW, HW_PAGESIZE] => Some(SysctlValue::Int(GUEST_PAGE_SIZE)),
        [CTL_HW, HW_MACHINE_ARCH] => Some(SysctlValue::Bytes(b"arm64\0")),
        [CTL_HW, HW_CACHELINE] => Some(SysctlValue::Int(64)),
        [CTL_HW, HW_L1ICACHESIZE] => Some(SysctlValue::Int(131072)),
        [CTL_HW, HW_L1DCACHESIZE] => Some(SysctlValue::Int(65536)),
        [CTL_HW, HW_L2CACHESIZE] => Some(SysctlValue::Int(4 * 1024 * 1024)),
        [CTL_HW, HW_TB_FREQ] => Some(SysctlValue::Uint64(GUEST_TBFREQ)),
        [CTL_HW, HW_MEMSIZE] => Some(SysctlValue::Uint64(GUEST_MEMSIZE)),

        x if x == PRIV_OSPRODUCTVERSION => Some(SysctlValue::OwnedBytes(
            identity_store()
                .read()
                .map(|g| g.os_version.clone())
                .unwrap_or_else(|_| b"27.0\0".to_vec()),
        )),
        x if x == PRIV_SECURE_KERNEL => Some(SysctlValue::Int(0)),
        x if x == PRIV_CPUTYPE => Some(SysctlValue::Uint32(0x0100_000c)), // CPU_TYPE_ARM64
        x if x == PRIV_CPUSUBTYPE => Some(SysctlValue::Uint32(2)), // CPU_SUBTYPE_ARM64E
        x if x == PRIV_OPT_ONE => Some(SysctlValue::Int(1)),
        x if x == PRIV_OPT_ZERO => Some(SysctlValue::Int(0)),
        x if x == PRIV_NPERFLEVELS => Some(SysctlValue::Int(1)),
        x if x == PRIV_OSRELEASETYPE => Some(SysctlValue::Bytes(b"User\0")),
        x if x == PRIV_OSBUILDCONFIG => Some(SysctlValue::Bytes(b"user\0")),
        x if x == PRIV_UUID => Some(SysctlValue::Bytes(
            b"2E2AB47B-9C29-3D5B-9F11-2F6E6C2C1A27\0",
        )),
        x if x == PRIV_BOOTSESSIONUUID => Some(SysctlValue::Bytes(
            b"6F1B2B7C-34A4-4E0C-9B0A-1D4D8E2A9C10\0",
        )),
        x if x == PRIV_ZERO_U64 => Some(SysctlValue::Uint64(0)),
        x if x == PRIV_EMPTY_STR => Some(SysctlValue::Bytes(b"\0")),
        x if x == PRIV_NUM_TASKS => Some(SysctlValue::Int(4096)),
        x if x == PRIV_NUM_THREADS => Some(SysctlValue::Int(20480)),
        x if x == PRIV_MEMORYSTATUS_LEVEL => {
            Some(SysctlValue::Int(host_memory_pressure_snapshot().memorystatus_level))
        }
        x if x == PRIV_MEMORY_PRESSURE => {
            Some(SysctlValue::Int(host_memory_pressure_snapshot().pressure_level))
        }
        x if x == PRIV_EXCLAVES_STATUS => Some(SysctlValue::Int(0xff)), // EXCLAVES_STATUS_NOT_SUPPORTED
        x if x == PRIV_MONOTONICCLOCK_USECS => Some(SysctlValue::Uint64(realtime_usecs())),
        x if x == PRIV_WAKETIME => Some(SysctlValue::Timeval([0u8; 16])),
        x if x == PRIV_CPUFAMILY => Some(SysctlValue::Uint32(0xda33_d83d)),
        x if x == PRIV_CPUSUBFAMILY => Some(SysctlValue::Int(2)),
        x if x == PRIV_TARGETTYPE => Some(SysctlValue::OwnedBytes(
            identity_store()
                .read()
                .map(|g| g.target_type.clone())
                .unwrap_or_else(|_| b"D93\0".to_vec()),
        )),
        x if x == PRIV_PAGE_FREE_COUNT => {
            Some(SysctlValue::Int(host_memory_pressure_snapshot().page_free_count))
        }
        x if x == PRIV_PAGE_FREE_TARGET => Some(SysctlValue::Int(4000)),
        x if x == PRIV_WQ_MAX_THREADS => Some(SysctlValue::Int(512)),
        x if x == PRIV_SANDBOX_SENTINEL => Some(SysctlValue::Bytes(b".sb-00000000\0")),
        _ => None,
    }
}

enum NameLookup {
    Oid([u32; 2]),
    Bootargs,
    Errno(u32),
}

fn lookup_name(name: &[u8]) -> Option<NameLookup> {
    if name == b"security.codesigning.config" {
        return Some(NameLookup::Oid(PRIV_OPT_ZERO));
    }
    if name.starts_with(b"security.mac.") {
        return match name {
            b"security.mac.lockdown_mode_state"
            | b"security.mac.lockdown_mode_state_public" => Some(NameLookup::Oid(PRIV_OPT_ZERO)),
            b"security.mac.amfi.developer_mode_status" => Some(NameLookup::Oid(PRIV_OPT_ONE)),
            b"security.mac.sandbox.sentinel" => Some(NameLookup::Oid(PRIV_SANDBOX_SENTINEL)),
            _ => Some(NameLookup::Errno(2)),
        };
    }
    match name {
        b"kern.bootargs" => Some(NameLookup::Bootargs),
        // libmalloc treats a missing VM-user-range policy as an optional feature.
        b"vm.malloc_ranges" => Some(NameLookup::Errno(2)),
        b"kern.ostype" => Some(NameLookup::Oid([CTL_KERN, KERN_OSTYPE])),
        b"kern.osrelease" => Some(NameLookup::Oid([CTL_KERN, KERN_OSRELEASE])),
        b"kern.osrevision" => Some(NameLookup::Oid([CTL_KERN, KERN_OSREVISION])),
        b"kern.version" => Some(NameLookup::Oid([CTL_KERN, KERN_VERSION])),
        b"kern.maxvnodes" => Some(NameLookup::Oid([CTL_KERN, KERN_MAXVNODES])),
        b"kern.osversion" => Some(NameLookup::Oid([CTL_KERN, KERN_OSVERSION])),
        b"kern.osproductversion" | b"kern.osproductversioncompat" => {
            Some(NameLookup::Oid(PRIV_OSPRODUCTVERSION))
        }
        b"kern.osreleasetype" => Some(NameLookup::Oid(PRIV_OSRELEASETYPE)),
        b"kern.osbuildconfig" => Some(NameLookup::Oid(PRIV_OSBUILDCONFIG)),
        b"kern.maxproc" => Some(NameLookup::Oid([CTL_KERN, KERN_MAXPROC])),
        b"kern.maxfiles" => Some(NameLookup::Oid([CTL_KERN, KERN_MAXFILES])),
        b"kern.argmax" => Some(NameLookup::Oid([CTL_KERN, KERN_ARGMAX])),
        b"kern.securelevel" => Some(NameLookup::Oid([CTL_KERN, KERN_SECURELEVEL])),
        b"kern.hostname" => Some(NameLookup::Oid([CTL_KERN, KERN_HOSTNAME])),
        b"kern.hostid" => Some(NameLookup::Oid([CTL_KERN, KERN_HOSTID])),
        b"kern.boottime" => Some(NameLookup::Oid([CTL_KERN, KERN_BOOTTIME])),
        b"kern.waketime" => Some(NameLookup::Oid(PRIV_WAKETIME)),
        b"kern.maxfilesperproc" => Some(NameLookup::Oid([CTL_KERN, KERN_MAXFILESPERPROC])),
        b"kern.maxprocperuid" => Some(NameLookup::Oid([CTL_KERN, KERN_MAXPROCPERUID])),
        b"kern.usrstack64" => Some(NameLookup::Oid([CTL_KERN, KERN_USRSTACK64])),
        b"kern.secure_kernel" => Some(NameLookup::Oid(PRIV_SECURE_KERNEL)),
        b"kern.hv_vmm_present"
        | b"kern.willshutdown"
        | b"kern.development"
        | b"kern.tcsm_available"
        | b"kern.minimalboot" => Some(NameLookup::Oid(PRIV_OPT_ZERO)),
        b"kern.monotonicclock"
        | b"kern.monotonicclock_rate_usecs"
        | b"kern.exclaves_relaxed_requirements"
        | b"kern.initproc_spawned" => Some(NameLookup::Oid(PRIV_OPT_ONE)),
        b"kern.monotonicclock_usecs" => Some(NameLookup::Oid(PRIV_MONOTONICCLOCK_USECS)),
        b"kern.exclaves_status" => Some(NameLookup::Oid(PRIV_EXCLAVES_STATUS)),
        b"kern.num_tasks" => Some(NameLookup::Oid(PRIV_NUM_TASKS)),
        b"kern.num_threads" => Some(NameLookup::Oid(PRIV_NUM_THREADS)),
        b"kern.wq_max_threads" => Some(NameLookup::Oid(PRIV_WQ_MAX_THREADS)),
        b"kern.memorystatus_level" => Some(NameLookup::Oid(PRIV_MEMORYSTATUS_LEVEL)),
        b"kern.uuid" => Some(NameLookup::Oid(PRIV_UUID)),
        b"kern.bootsessionuuid" => Some(NameLookup::Oid(PRIV_BOOTSESSIONUUID)),
        b"kern.osvariant_status"
        | b"kern.dyld_system_flags"
        | b"kern.dyld_flags"
        | b"kern.prng.user_reseed_count" => Some(NameLookup::Oid(PRIV_ZERO_U64)),
        b"kern.bootobjectspath" => Some(NameLookup::Oid(PRIV_EMPTY_STR)),

        b"hw.machine" => Some(NameLookup::Oid([CTL_HW, HW_MACHINE])),
        b"hw.product" => Some(NameLookup::Oid([CTL_HW, HW_PRODUCT])),
        b"hw.model" => Some(NameLookup::Oid([CTL_HW, HW_MODEL])),
        b"hw.target" => Some(NameLookup::Oid([CTL_HW, HW_TARGET])),
        b"hw.targettype" | b"hw.jetsam_properties_product_type" => {
            Some(NameLookup::Oid(PRIV_TARGETTYPE))
        }
        b"hw.osenvironment" => Some(NameLookup::Oid(PRIV_EMPTY_STR)),
        b"hw.ephemeral_storage" | b"hw.features.allows_security_research" => {
            Some(NameLookup::Oid(PRIV_OPT_ZERO))
        }
        b"hw.machinearch" => Some(NameLookup::Oid([CTL_HW, HW_MACHINE_ARCH])),
        b"hw.pagesize"
        | b"hw.pagesize32"
        | b"hw.pagesize_compat"
        | b"vm.pagesize"
        | b"vm.page_size" => Some(NameLookup::Oid([CTL_HW, HW_PAGESIZE])),
        b"hw.memsize" | b"hw.memsize_usable" => Some(NameLookup::Oid([CTL_HW, HW_MEMSIZE])),
        b"hw.physmem" => Some(NameLookup::Oid([CTL_HW, HW_PHYSMEM])),
        b"hw.usermem" => Some(NameLookup::Oid([CTL_HW, HW_USERMEM])),
        b"hw.byteorder" => Some(NameLookup::Oid([CTL_HW, HW_BYTEORDER])),
        b"hw.ncpu"
        | b"hw.availcpu"
        | b"hw.activecpu"
        | b"hw.logicalcpu"
        | b"hw.logicalcpu_max"
        | b"hw.physicalcpu"
        | b"hw.physicalcpu_max"
        | b"hw.perflevel0.physicalcpu"
        | b"hw.perflevel0.physicalcpu_max"
        | b"hw.perflevel0.logicalcpu"
        | b"hw.perflevel0.logicalcpu_max" => Some(NameLookup::Oid([CTL_HW, HW_NCPU])),
        b"hw.nperflevels" => Some(NameLookup::Oid(PRIV_NPERFLEVELS)),
        b"hw.cachelinesize" => Some(NameLookup::Oid([CTL_HW, HW_CACHELINE])),
        b"hw.l1icachesize" => Some(NameLookup::Oid([CTL_HW, HW_L1ICACHESIZE])),
        b"hw.l1dcachesize" => Some(NameLookup::Oid([CTL_HW, HW_L1DCACHESIZE])),
        b"hw.l2cachesize" => Some(NameLookup::Oid([CTL_HW, HW_L2CACHESIZE])),
        b"hw.tbfrequency" => Some(NameLookup::Oid([CTL_HW, HW_TB_FREQ])),
        b"hw.cputype" => Some(NameLookup::Oid(PRIV_CPUTYPE)),
        b"hw.cpusubtype" => Some(NameLookup::Oid(PRIV_CPUSUBTYPE)),
        b"hw.cpu64bit_capable" => Some(NameLookup::Oid(PRIV_OPT_ONE)),
        b"hw.cpufamily" => Some(NameLookup::Oid(PRIV_CPUFAMILY)),
        b"hw.cpusubfamily" => Some(NameLookup::Oid(PRIV_CPUSUBFAMILY)),
        b"net.link.generic.system.ifcount" => Some(NameLookup::Oid(PRIV_OPT_ONE)),
        _ if name.starts_with(b"hw.optional.") => {
            let (hc, hc2) = host_arm64_hwcaps();
            if optional_arm_feature_supported(name, hc, hc2).unwrap_or(false) {
                Some(NameLookup::Oid(PRIV_OPT_ONE))
            } else {
                Some(NameLookup::Oid(PRIV_OPT_ZERO))
            }
        }
        b"vm.ecc.enabled" | b"vm.shared_region_pager_reclaimed" => {
            Some(NameLookup::Oid(PRIV_OPT_ZERO))
        }
        b"vm.memory_pressure" => Some(NameLookup::Oid(PRIV_MEMORY_PRESSURE)),
        b"vm.page_free_count" => Some(NameLookup::Oid(PRIV_PAGE_FREE_COUNT)),
        b"vm.vm_page_free_target" => Some(NameLookup::Oid(PRIV_PAGE_FREE_TARGET)),
        b"machdep.wake_abstime" | b"machdep.wake_conttime" => {
            Some(NameLookup::Oid(PRIV_ZERO_U64))
        }
        _ => None,
    }
}

fn fill_kinfo_proc_from_vpm(entry: &vpm_proc::VpmProcEntry, out: &mut [u8; KINFO_PROC_SIZE]) {
    out.fill(0);
    out[32..36].copy_from_slice(&0x4u32.to_le_bytes()); // p_flag: P_LP64
    out[36] = if entry.exited { 5 } else { 2 }; // SZOMB / SRUN
    out[KINFO_PROC_PID_OFFSET..KINFO_PROC_PID_OFFSET + 4]
        .copy_from_slice(&(entry.pid as i32).to_le_bytes());
    out[243..243 + entry.comm.len()].copy_from_slice(&entry.comm);
    out[392..396].copy_from_slice(&entry.cred.ruid.to_le_bytes());
    out[396..400].copy_from_slice(&entry.cred.svuid.to_le_bytes());
    out[400..404].copy_from_slice(&entry.cred.rgid.to_le_bytes());
    out[404..408].copy_from_slice(&entry.cred.svgid.to_le_bytes());
    out[420..424].copy_from_slice(&entry.cred.euid.to_le_bytes());
    out[424..426].copy_from_slice(&1u16.to_le_bytes()); // cr_ngroups
    out[428..432].copy_from_slice(&entry.cred.egid.to_le_bytes());
    out[KINFO_PROC_PPID_OFFSET..KINFO_PROC_PPID_OFFSET + 4]
        .copy_from_slice(&(entry.ppid as i32).to_le_bytes());
    out[564..568].copy_from_slice(&entry.pgid.max(1).to_le_bytes());
}

pub(super) fn query(process: &Process, frame: &TrapFrame) -> Option<u32> {
    let read = process.copy_in?;
    let namelen = frame.arguments[1];
    if namelen == 0 || namelen > 12 {
        return Some(22); // EINVAL
    }
    let mut raw_mib = [0u8; 48];
    let mib_byte_len = (namelen as usize) * 4;
    if unsafe {
        read(
            process.host_context,
            frame.arguments[0],
            raw_mib.as_mut_ptr(),
            mib_byte_len,
        )
    } != 0
    {
        return Some(14);
    }
    let mut oids = [0u32; 12];
    for i in 0..(namelen as usize) {
        oids[i] = u32::from_le_bytes(raw_mib[i * 4..i * 4 + 4].try_into().unwrap());
    }

    if namelen >= 3 && oids[0] == CTL_KERN && oids[1] == KERN_PROC {
        if namelen == 4 && oids[2] == KERN_PROC_PID {
            if let Some(err) = reject_write(frame) {
                if err != 0 {
                    return Some(err);
                }
            }
            let pid = if oids[3] != 0 {
                oids[3]
            } else {
                process.pid
            };
            let Some(entry) = vpm_proc::snapshot_pid(pid) else {
                return emit(process, frame, &[]);
            };
            let mut kinfo = [0u8; KINFO_PROC_SIZE];
            fill_kinfo_proc_from_vpm(&entry, &mut kinfo);
            return emit(process, frame, &kinfo);
        }
        if oids[2] == KERN_PROC_ALL {
            let pids = vpm_proc::list_live_pids();
            let mut buf = Vec::with_capacity(pids.len() * KINFO_PROC_SIZE);
            let mut kinfo = [0u8; KINFO_PROC_SIZE];
            for pid in pids {
                if let Some(entry) = vpm_proc::snapshot_pid(pid) {
                    fill_kinfo_proc_from_vpm(&entry, &mut kinfo);
                    buf.extend_from_slice(&kinfo);
                }
            }
            return emit(process, frame, &buf);
        }
        return emit(process, frame, &[]);
    }

    // CTL_NET (`PF_ROUTE` / `PF_LINK` interface list, routing table, and ifmib)
    if namelen >= 2 && oids[0] == CTL_NET {
        match super::wifi::query_ctl_net_mib(&oids[..namelen as usize]) {
            Ok(bytes) => return emit(process, frame, &bytes),
            Err(_) if oids[1] == 17 || oids[1] == 18 => return emit(process, frame, &[]),
            Err(errno) => return Some(errno),
        }
    }

    if namelen != 2 {
        return Some(2); // ENOENT (never ENOSYS)
    }

    let mib_bytes: [u8; 8] = raw_mib[..8].try_into().unwrap();
    if mib_bytes == BOOTARGS {
        if let Some(err) = reject_write(frame) {
            if err != 0 {
                return Some(err);
            }
        }
        return emit(process, frame, b"launchd_unsecure_cache=1\0");
    }
    let mib = [oids[0], oids[1]];
    if mib[0] == DYN_DOMAIN {
        if frame.arguments[4] != 0 {
            return dyn_write(process, mib[1], frame.arguments[4], frame.arguments[5]);
        }
        return dyn_read(process, frame, mib[1]);
    }
    if let Some(value) = lookup_mib(process, mib) {
        return emit_value(process, frame, value);
    }
    // CTL_SYSCTL / CTL_SYSCTL_NAME2OID resolves the name in newp to an integer MIB.
    if mib != [CTL_SYSCTL, CTL_SYSCTL_NAME2OID] {
        return Some(2);
    }
    let length = frame.arguments[5];
    if length == 0 || length > 1024 {
        return Some(22);
    }
    let mut name = [0u8; 1024];
    if unsafe {
        read(
            process.host_context,
            frame.arguments[4],
            name.as_mut_ptr(),
            length as usize,
        )
    } != 0
    {
        return Some(14);
    }
    let name = &name[..length as usize];
    let name = name.strip_suffix(&[0]).unwrap_or(name);
    if let Some(found) = lookup_name(name) {
        return match found {
            NameLookup::Bootargs => emit(process, frame, &BOOTARGS),
            NameLookup::Errno(err) => Some(err),
            NameLookup::Oid(oid) => {
                let mut bytes = [0u8; 8];
                bytes[0..4].copy_from_slice(&oid[0].to_le_bytes());
                bytes[4..8].copy_from_slice(&oid[1].to_le_bytes());
                emit(process, frame, &bytes)
            }
        };
    }
    if let Some(idx) = dyn_find_or_alloc(name, true) {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&DYN_DOMAIN.to_le_bytes());
        bytes[4..8].copy_from_slice(&idx.to_le_bytes());
        return emit(process, frame, &bytes);
    }
    Some(2) // ENOENT
}

/// BSD syscall 274: `sys_sysctlbyname(name, namelen, old, oldlenp, new, newlen)`.
pub(super) fn query_by_name(process: &Process, frame: &TrapFrame) -> Option<u32> {
    let read = process.copy_in?;
    let length = frame.arguments[1];
    if length == 0 || length > 1024 {
        return Some(22);
    }
    let mut name = [0u8; 1024];
    if unsafe {
        read(
            process.host_context,
            frame.arguments[0],
            name.as_mut_ptr(),
            length as usize,
        )
    } != 0
    {
        return Some(14);
    }
    let name = &name[..length as usize];
    let name = name.strip_suffix(&[0]).unwrap_or(name);
    if let Some(found) = lookup_name(name) {
        return match found {
            NameLookup::Bootargs => {
                if let Some(err) = reject_write(frame) {
                    if err != 0 {
                        return Some(err);
                    }
                }
                emit(process, frame, b"launchd_unsecure_cache=1\0")
            }
            NameLookup::Errno(err) => Some(err),
            NameLookup::Oid(oid) => {
                let Some(value) = lookup_mib(process, oid) else {
                    return Some(2);
                };
                emit_value(process, frame, value)
            }
        };
    }
    if frame.arguments[4] != 0 {
        if let Some(idx) = dyn_find_or_alloc(name, true) {
            return dyn_write(process, idx, frame.arguments[4], frame.arguments[5]);
        }
        return Some(0);
    }
    if let Some(idx) = dyn_find_or_alloc(name, false) {
        return dyn_read(process, frame, idx);
    }
    Some(2) // ENOENT
}

#[cfg(test)]
mod tests {
    use super::*;
    unsafe extern "C" fn read(
        context: *const std::ffi::c_void,
        address: u64,
        out: *mut u8,
        size: usize,
    ) -> u32 {
        let memory = &*(context as *const [u8; 2048]);
        let Some(end) = (address as usize).checked_add(size) else {
            return 14;
        };
        let Some(bytes) = memory.get(address as usize..end) else {
            return 14;
        };
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, size);
        0
    }
    unsafe extern "C" fn write(
        context: *const std::ffi::c_void,
        address: u64,
        data: *const u8,
        size: usize,
    ) -> u32 {
        let memory = &mut *(context as *mut [u8; 2048]);
        let Some(end) = (address as usize).checked_add(size) else {
            return 14;
        };
        let Some(bytes) = memory.get_mut(address as usize..end) else {
            return 14;
        };
        std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), size);
        0
    }
    #[test]
    fn bootargs_name_resolution_and_size_queries_use_guest_lengths() {
        let mut memory = [0xaau8; 2048];
        memory[..8].copy_from_slice(&[0, 0, 0, 0, 3, 0, 0, 0]);
        memory[64..78].copy_from_slice(b"kern.bootargs\0");
        memory[520..528].copy_from_slice(&32u64.to_le_bytes());
        let mut process = Process::new(1, 0, 2);
        process.copy_in = Some(read);
        process.copy_out = Some(write);
        process.host_context = (&mut memory as *mut [u8; 2048]).cast();
        let mut frame = TrapFrame {
            number: 202,
            arguments: [0, 2, 512, 520, 64, 14, 0, 0],
            ..Default::default()
        };
        assert_eq!(query(&process, &frame), Some(0));
        assert_eq!(&memory[512..520], &BOOTARGS);
        assert_eq!(u64::from_le_bytes(memory[520..528].try_into().unwrap()), 8);
        memory[..8].copy_from_slice(&BOOTARGS);
        frame.arguments[4] = 0;
        frame.arguments[5] = 0;
        assert_eq!(query(&process, &frame), Some(0));
        assert_eq!(memory[512], 0);
        assert_eq!(u64::from_le_bytes(memory[520..528].try_into().unwrap()), 1);
        frame.arguments[2] = 0;
        assert_eq!(query(&process, &frame), Some(0));
        assert_eq!(u64::from_le_bytes(memory[520..528].try_into().unwrap()), 1);
        frame.arguments[2] = 512;
        memory[520..528].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(query(&process, &frame), Some(12));
        frame.arguments[4] = 64;
        frame.arguments[5] = 1;
        assert_eq!(query(&process, &frame), Some(1));
    }
    #[test]
    fn absent_mac_namespace_returns_errno_without_inventing_policy_values() {
        let mut memory = [0u8; 2048];
        memory[..8].copy_from_slice(&[0, 0, 0, 0, 3, 0, 0, 0]);
        let name = b"security.mac.lockdown_mode_state";
        memory[64..64 + name.len()].copy_from_slice(name);
        let mut process = Process::new(1, 0, 2);
        process.copy_in = Some(read);
        process.host_context = (&memory as *const [u8; 2048]).cast();
        let mut frame = TrapFrame {
            number: 202,
            arguments: [0, 2, 512, 520, 64, name.len() as u64, 0, 0],
            ..Default::default()
        };
        assert_eq!(query(&process, &frame), Some(2));
        frame.arguments[5] = 1025;
        assert_eq!(query(&process, &frame), Some(22));
        frame.arguments[0] = 2048;
        assert_eq!(query(&process, &frame), Some(14));
        assert_eq!(&memory[512..528], &[0; 16]);
    }

    #[test]
    fn absent_malloc_ranges_use_libmalloc_optional_fallback() {
        let mut memory = [0u8; 2048];
        memory[..8].copy_from_slice(&[0, 0, 0, 0, 3, 0, 0, 0]);
        let name = b"vm.malloc_ranges";
        memory[64..64 + name.len()].copy_from_slice(name);
        let mut process = Process::new(1, 0, 2);
        process.copy_in = Some(read);
        process.host_context = (&memory as *const [u8; 2048]).cast();
        let frame = TrapFrame {
            number: 202,
            arguments: [0, 2, 512, 520, 64, name.len() as u64, 0, 0],
            ..Default::default()
        };
        assert_eq!(query(&process, &frame), Some(2));
    }

    #[test]
    fn hw_pagesize_and_sysctlbyname_report_16k_guest_pages() {
        let mut memory = [0u8; 2048];
        memory[0..4].copy_from_slice(&CTL_HW.to_le_bytes());
        memory[4..8].copy_from_slice(&HW_PAGESIZE.to_le_bytes());
        memory[520..528].copy_from_slice(&4u64.to_le_bytes());
        let mut process = Process::new(1, 0, 2);
        process.copy_in = Some(read);
        process.copy_out = Some(write);
        process.host_context = (&mut memory as *mut [u8; 2048]).cast();
        let frame = TrapFrame {
            number: 202,
            arguments: [0, 2, 512, 520, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(query(&process, &frame), Some(0));
        assert_eq!(i32::from_le_bytes(memory[512..516].try_into().unwrap()), 16384);
        assert_eq!(u64::from_le_bytes(memory[520..528].try_into().unwrap()), 4);

        let name = b"hw.memsize";
        memory[64..64 + name.len()].copy_from_slice(name);
        memory[520..528].copy_from_slice(&8u64.to_le_bytes());
        let byname = TrapFrame {
            number: 274,
            arguments: [64, name.len() as u64, 512, 520, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(query_by_name(&process, &byname), Some(0));
        assert_eq!(u64::from_le_bytes(memory[512..520].try_into().unwrap()), GUEST_MEMSIZE);
    }

    #[test]
    fn extended_kern_hw_and_machdep_sysctls_return_darwin_values() {
        let mut memory = [0u8; 2048];
        let mut process = Process::new(1, 0, 2);
        process.copy_in = Some(read);
        process.copy_out = Some(write);
        process.host_context = (&mut memory as *mut [u8; 2048]).cast();

        // Numeric MIB: kern.boottime (16-byte struct timeval)
        memory[0..4].copy_from_slice(&CTL_KERN.to_le_bytes());
        memory[4..8].copy_from_slice(&KERN_BOOTTIME.to_le_bytes());
        memory[520..528].copy_from_slice(&16u64.to_le_bytes());
        let boottime = TrapFrame {
            number: 202,
            arguments: [0, 2, 512, 520, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(query(&process, &boottime), Some(0));
        assert_eq!(u64::from_le_bytes(memory[520..528].try_into().unwrap()), 16);
        assert!(i64::from_le_bytes(memory[512..520].try_into().unwrap()) > 0);

        // Named sysctl: kern.osvariant_status (u64 == 0)
        let name = b"kern.osvariant_status";
        memory[64..64 + name.len()].copy_from_slice(name);
        memory[520..528].copy_from_slice(&8u64.to_le_bytes());
        let byname = TrapFrame {
            number: 274,
            arguments: [64, name.len() as u64, 512, 520, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(query_by_name(&process, &byname), Some(0));
        assert_eq!(u64::from_le_bytes(memory[512..520].try_into().unwrap()), 0);

        // Named sysctl: hw.cpufamily (u32 == 0xda33d83d)
        let name = b"hw.cpufamily";
        memory[64..64 + name.len()].copy_from_slice(name);
        memory[520..528].copy_from_slice(&4u64.to_le_bytes());
        let byname = TrapFrame {
            number: 274,
            arguments: [64, name.len() as u64, 512, 520, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(query_by_name(&process, &byname), Some(0));
        assert_eq!(
            u32::from_le_bytes(memory[512..516].try_into().unwrap()),
            0xda33_d83d
        );
    }

    #[test]
    fn tv_guest_identity_uses_firmware_even_with_stale_phone_preferences() {
        let root = std::env::temp_dir().join(format!("hm-tv-identity-{}", std::process::id()));
        let dir = root.join("System/Library/Caches/harmonios");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("features.json"), r#"{"deviceModel":"iPhone14,8"}"#).unwrap();
        let prev = identity_store().read().unwrap().clone();
        for (machine, board, target) in [
            ("AppleTV14,1", "J255AP", "J255"),
            ("HomeAccessory17,1", "J490AP", "J490"),
        ] {
            let id = format!("machine={machine}\nboard={board}\ntarget_type={target}\nos_build=fixture\n");
            std::fs::write(dir.join("identity"), id).unwrap();
            load_identity_from_ios_root(&root);
            let loaded = (current_machine(), current_board(), current_os_build(), tv_guest());
            *identity_store().write().unwrap() = prev.clone();
            assert_eq!(loaded.0, machine);
            assert_eq!(loaded.1, board);
            assert_eq!(loaded.2, "fixture");
            assert!(loaded.3.is_some());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_identity_from_ios_root_parses_identity_file() {
        let root = std::env::temp_dir().join(format!(
            "harmonios_sysctl_id_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let id_dir = root.join("System/Library/Caches/harmonios");
        std::fs::create_dir_all(&id_dir).unwrap();
        std::fs::write(
            id_dir.join("identity"),
            "machine=iPhone14,8\nboard=D28AP\ntarget_type=D28\nos_version=27.0\nos_build=24A437\n",
        )
        .unwrap();

        let prev = identity_store().read().unwrap().clone();
        load_identity_from_ios_root(&root);
        let loaded = identity_store().read().unwrap().clone();
        if let Ok(mut guard) = identity_store().write() {
            *guard = prev;
        }
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(loaded.machine, b"iPhone14,8\0");
        assert_eq!(loaded.board, b"D28AP\0");
        assert_eq!(loaded.target_type, b"D28\0");
        assert_eq!(loaded.os_version, b"27.0\0");
        assert_eq!(loaded.os_build, b"24A437\0");
    }

    #[test]
    fn optional_arm_features_reflect_host_hwcaps() {
        // Legacy baseline (ARMv8.1 + FP16, no DotProd/FRINT/BF16/I8MM)
        let legacy_hc =
            HWCAP_FP | HWCAP_ASIMD | HWCAP_CRC32 | HWCAP_ATOMICS | HWCAP_FPHP | HWCAP_ASIMDHP;
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_LSE", legacy_hc, 0),
            Some(true)
        );
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_DotProd", legacy_hc, 0),
            Some(false)
        );
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_FRINTTS", legacy_hc, 0),
            Some(false)
        );
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_BF16", legacy_hc, 0),
            Some(false)
        );

        // Kirin 9050 Pro real-device mask (LAP-AL10): AT_HWCAP=0xffffffff, AT_HWCAP2=0x1008803af381
        let k9050_hc = 0xffff_ffffu64;
        let k9050_hc2 = 0x1008_803a_f381u64;
        for feat in [
            b"hw.optional.arm.FEAT_DotProd".as_slice(),
            b"hw.optional.arm.FEAT_JSCVT",
            b"hw.optional.arm.FEAT_FCMA",
            b"hw.optional.arm.FEAT_LRCPC",
            b"hw.optional.arm.FEAT_LRCPC2",
            b"hw.optional.arm.FEAT_FlagM",
            b"hw.optional.arm.FEAT_FlagM2",
            b"hw.optional.arm.FEAT_FRINTTS",
            b"hw.optional.arm.FEAT_I8MM",
            b"hw.optional.arm.FEAT_BF16",
            b"hw.optional.arm.FEAT_SHA3",
            b"hw.optional.arm.FEAT_AFP",
            b"hw.optional.arm.FEAT_WFxT",
        ] {
            assert_eq!(
                optional_arm_feature_supported(feat, k9050_hc, k9050_hc2),
                Some(true),
                "expected {} to be supported on Kirin 9050 Pro",
                String::from_utf8_lossy(feat)
            );
        }
        // BTI / SME / SVE stay unexposed (None -> 0) even if host sets BTI/SVE bits.
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_BTI", k9050_hc, k9050_hc2),
            None
        );
        assert_eq!(
            optional_arm_feature_supported(b"hw.optional.arm.FEAT_SME", k9050_hc, k9050_hc2),
            None
        );
    }
}
