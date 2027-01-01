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
    fn mach_absolute_time() -> u64;
    fn mach_wait_until(deadline: u64) -> i32;
}

static VSYNC_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WANT_VSYNC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn start_vsync_thread() {
    if !WANT_VSYNC.load(Ordering::Acquire) {
        return;
    }
    if VSYNC_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let pid = CURRENT_PID.load(Ordering::Acquire);
    let target_hz: u64 = std::env::var("HM_VSYNC_HZ")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(120)
        .clamp(30, 240);
    let period_ns = 1_000_000_000u64 / target_hz;
    // Apple Silicon `mach_absolute_time()` runs at 24 MHz (125/3 ns per tick).
    let period_ticks = (period_ns as u128 * 3 / 125) as u64;
    let _ = std::thread::Builder::new()
        .name(format!("hm-vsync-{target_hz}hz"))
        .spawn(move || {
            let mut seq = 1u64;
            let mut next_tick = unsafe { mach_absolute_time() }.saturating_add(period_ticks);
            let mut last_log = std::time::Instant::now();
            loop {
                unsafe { mach_wait_until(next_tick) };
                let now_ticks = unsafe { mach_absolute_time() };
                let now_ns = ((now_ticks as u128).saturating_mul(125) / 3) as u64;
                unsafe { hm_iokit_on_vsync_tick(now_ns, period_ns, seq, true) };
                seq = seq.wrapping_add(1);
                next_tick = next_tick.saturating_add(period_ticks);
                if next_tick + period_ticks < now_ticks {
                    next_tick = now_ticks.saturating_add(period_ticks);
                }
                if last_log.elapsed() >= std::time::Duration::from_secs(5) {
                    last_log = std::time::Instant::now();
                    let (mut c, mut p, mut d, mut w) = (0u64, 0u64, 0u64, 0u64);
                    unsafe { hm_metal_objc_gpu_hud_totals(&mut c, &mut p, &mut d, &mut w) };
                    let front = unsafe { hm_iokit_front_surface_id() };
                    if std::env::var("HM_TRACE_METAL_HUD").as_deref() == Ok("1") {
                        eprintln!(
                            "[metal_hud] pid={pid} hz={target_hz} commits={c} passes={p} draws={d} work_us={w} front_sid={front} vsync_seq={seq}"
                        );
                    }
                }
            }
        });
}

static CACHE_BASE: AtomicU64 = AtomicU64::new(0);
static CACHE_SLIDE: AtomicU64 = AtomicU64::new(0);
static CURRENT_PID: AtomicU32 = AtomicU32::new(0);
static WANT_METAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WANT_DISABLE_ICON_GLASS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WANT_POSTER_PNG_GUARD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WANT_CHRONOD_DEV_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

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
    let want_metal = should_register_metal(guest_exe_path);
    let want_vsync = guest_exe_path.ends_with("/backboardd");
    let want_disable_glass = should_disable_icon_glass(guest_exe_path);
    let want_poster_png = should_install_poster_png_guard(guest_exe_path);
    let want_chronod_dev = should_enable_chronod_dev_mode(guest_exe_path);
    WANT_METAL.store(want_metal, Ordering::Release);
    WANT_VSYNC.store(want_vsync, Ordering::Release);
    WANT_DISABLE_ICON_GLASS.store(want_disable_glass, Ordering::Release);
    WANT_POSTER_PNG_GUARD.store(want_poster_png, Ordering::Release);
    WANT_CHRONOD_DEV_MODE.store(want_chronod_dev, Ordering::Release);
    if want_metal {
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
            | "SBRendererService"
            | "MercuryPosterExtension"
            | "CollectionsPoster"
            | "WidgetRenderer_Default"
            | "WidgetRenderer_Snapshots"
            | "chronod"
            | "ChronoCore"
    )
}

/// Returns true if `guest_exe_path` should swizzle iOS 27 `ISDefaults` /
/// `ISCompositor` Liquid Glass / Solarium icon flags to `NO` (matching
/// HarmonyOS `scene_guard.cpp::DisableIconServicesGlassInGuest`) so
/// `iconservicesagent` and `SpringBoard` render crisp colorful standard icons
/// instead of stalling or hitting NULL colorspace in CPU CoreImage shaders.
pub fn should_disable_icon_glass(guest_exe_path: &str) -> bool {
    if std::env::var("HM_DISABLE_ICON_GLASS").as_deref() == Ok("0") {
        return false;
    }
    let name = guest_exe_path.rsplit('/').next().unwrap_or(guest_exe_path);
    matches!(name, "iconservicesagent" | "SpringBoard")
}

pub fn should_install_poster_png_guard(guest_exe_path: &str) -> bool {
    let name = guest_exe_path.rsplit('/').next().unwrap_or(guest_exe_path);
    name == "SpringBoard" || name.contains("Poster")
}

pub fn should_enable_chronod_dev_mode(guest_exe_path: &str) -> bool {
    guest_exe_path.ends_with("/chronod")
}

pub fn should_hook_main_entry(guest_exe_path: &str) -> bool {
    should_register_metal(guest_exe_path)
        || should_disable_icon_glass(guest_exe_path)
        || should_install_poster_png_guard(guest_exe_path)
        || should_enable_chronod_dev_mode(guest_exe_path)
}

extern "C" fn sim_iconservices_return_false(
    _self: *mut libc::c_void,
    _cmd: *mut libc::c_void,
) -> bool {
    false
}

fn disable_iconservices_glass_in_guest() -> u32 {
    let resolve = |sym: &str| -> u64 {
        let Ok(c) = CString::new(sym) else {
            return 0;
        };
        hm_emulator_resolve_guest_symbol(c.as_ptr())
    };
    let get_class_addr = resolve("_objc_getClass");
    let sel_reg_addr = resolve("_sel_registerName");
    let get_method_addr = resolve("_class_getInstanceMethod");
    let set_imp_addr = resolve("_method_setImplementation");
    if get_class_addr == 0 || sel_reg_addr == 0 || get_method_addr == 0 || set_imp_addr == 0 {
        return 0;
    }
    type GetClassFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type SelRegFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type GetMethodFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    type SetImpFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    let get_class: GetClassFn = unsafe { std::mem::transmute(get_class_addr as usize) };
    let sel_reg: SelRegFn = unsafe { std::mem::transmute(sel_reg_addr as usize) };
    let get_method: GetMethodFn = unsafe { std::mem::transmute(get_method_addr as usize) };
    let set_imp: SetImpFn = unsafe { std::mem::transmute(set_imp_addr as usize) };

    const TARGETS: &[(&str, &str)] = &[
        ("ISDefaults", "isEnhancedGlassEnabled"),
        ("ISDefaults", "isSolariumEnabled"),
        ("ISDefaults", "isSolariumCornerRadiusEnabled"),
        ("ISDefaults", "iconStackAppIconsAllowed"),
        ("ISDefaults", "isDarkIconSegmentationEnabled"),
        ("ISDefaults", "isIconSegmentationAnalyticsForAllIconsEnabled"),
        ("ISCompositor", "canUseCoreImage"),
        ("ISCompositor", "canUseCoreImageForEffects"),
    ];
    let mut swizzled = 0u32;
    for &(cls_name, sel_name) in TARGETS {
        let (Ok(c_cls), Ok(c_sel)) = (CString::new(cls_name), CString::new(sel_name)) else {
            continue;
        };
        unsafe {
            let cls = get_class(c_cls.as_ptr());
            if cls.is_null() {
                continue;
            }
            let sel = sel_reg(c_sel.as_ptr());
            if sel.is_null() {
                continue;
            }
            let method = get_method(cls, sel);
            if method.is_null() {
                continue;
            }
            set_imp(
                method,
                sim_iconservices_return_false as *const () as *mut libc::c_void,
            );
            swizzled += 1;
        }
    }
    swizzled
}

static ORIG_COMPOSITE_IMAGE: AtomicU64 = AtomicU64::new(0);
static ICON_OBJC_MSG_SEND: AtomicU64 = AtomicU64::new(0);
static SEL_BACKGROUND: AtomicU64 = AtomicU64::new(0);
static SEL_SHOULD_APPLY_MASK: AtomicU64 = AtomicU64::new(0);
static SEL_PLATFORM: AtomicU64 = AtomicU64::new(0);
static SEL_SHAPE: AtomicU64 = AtomicU64::new(0);
static SEL_APPEARANCE: AtomicU64 = AtomicU64::new(0);
static SEL_APPEARANCE_VARIANT: AtomicU64 = AtomicU64::new(0);
static SEL_TINT_COLOR: AtomicU64 = AtomicU64::new(0);
static SEL_ASSET_DESCRIPTION: AtomicU64 = AtomicU64::new(0);
static SEL_UTF8_STRING: AtomicU64 = AtomicU64::new(0);
static SEL_COPY: AtomicU64 = AtomicU64::new(0);
static SEL_SET_BACKGROUND: AtomicU64 = AtomicU64::new(0);
static SEL_SET_SHOULD_APPLY_MASK: AtomicU64 = AtomicU64::new(0);
static SEL_RELEASE: AtomicU64 = AtomicU64::new(0);

/// On iOS 27 the CPU compositor (`ISICRCompositor`) still adds a bright chiclet
/// specular white rim to `background == 1` (`kSystemGlass`) requests even after
/// `ISDefaults` disables Solarium. Static stacks (`MultisizeImageCompositeStack`)
/// already have rounded artwork, whereas dynamic stacks (Calendar/Clock) still
/// need the original mask. Matches HarmonyOS `iconservices_kit.cpp::HookCompositeImage`.
extern "C" fn sim_iconservices_composite_image(
    self_obj: *mut libc::c_void,
    sel: *mut libc::c_void,
    descriptor: *mut libc::c_void,
) -> *mut libc::c_void {
    type DrawFn = unsafe extern "C" fn(
        *mut libc::c_void,
        *mut libc::c_void,
        *mut libc::c_void,
    ) -> *mut libc::c_void;
    type MsgUsizeFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> usize;
    type MsgObjFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    type MsgCStrFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *const c_char;
    type MsgSetUsizeFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void, usize);
    type MsgSetBoolFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void, bool);
    type MsgVoidFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void);

    let orig_addr = ORIG_COMPOSITE_IMAGE.load(Ordering::Acquire);
    if orig_addr == 0 {
        return std::ptr::null_mut();
    }
    let orig: DrawFn = unsafe { std::mem::transmute(orig_addr as usize) };
    let msg_addr = ICON_OBJC_MSG_SEND.load(Ordering::Acquire);
    if msg_addr == 0 || self_obj.is_null() || descriptor.is_null() {
        return unsafe { orig(self_obj, sel, descriptor) };
    }

    let msg_usize: MsgUsizeFn = unsafe { std::mem::transmute(msg_addr as usize) };
    let msg_obj: MsgObjFn = unsafe { std::mem::transmute(msg_addr as usize) };
    let msg_cstr: MsgCStrFn = unsafe { std::mem::transmute(msg_addr as usize) };
    let msg_set_usize: MsgSetUsizeFn = unsafe { std::mem::transmute(msg_addr as usize) };
    let msg_set_bool: MsgSetBoolFn = unsafe { std::mem::transmute(msg_addr as usize) };
    let msg_void: MsgVoidFn = unsafe { std::mem::transmute(msg_addr as usize) };

    const K_SYSTEM_GLASS: usize = 1;
    const K_IOS: usize = 4;

    unsafe {
        let is_static_app_icon = msg_usize(descriptor, SEL_BACKGROUND.load(Ordering::Acquire) as *mut libc::c_void)
            == K_SYSTEM_GLASS
            && (msg_usize(
                descriptor,
                SEL_SHOULD_APPLY_MASK.load(Ordering::Acquire) as *mut libc::c_void,
            ) & 1)
                != 0
            && msg_usize(
                descriptor,
                SEL_PLATFORM.load(Ordering::Acquire) as *mut libc::c_void,
            ) == K_IOS
            && msg_usize(
                descriptor,
                SEL_SHAPE.load(Ordering::Acquire) as *mut libc::c_void,
            ) == 0
            && msg_usize(
                descriptor,
                SEL_APPEARANCE.load(Ordering::Acquire) as *mut libc::c_void,
            ) <= 1
            && msg_usize(
                descriptor,
                SEL_APPEARANCE_VARIANT.load(Ordering::Acquire) as *mut libc::c_void,
            ) == 0
            && msg_obj(
                descriptor,
                SEL_TINT_COLOR.load(Ordering::Acquire) as *mut libc::c_void,
            )
            .is_null()
            && {
                let desc_str = msg_obj(
                    self_obj,
                    SEL_ASSET_DESCRIPTION.load(Ordering::Acquire) as *mut libc::c_void,
                );
                if desc_str.is_null() {
                    false
                } else {
                    let cstr = msg_cstr(
                        desc_str,
                        SEL_UTF8_STRING.load(Ordering::Acquire) as *mut libc::c_void,
                    );
                    !cstr.is_null()
                        && CStr::from_ptr(cstr).to_bytes() == b"MultisizeImageCompositeStack"
                }
            };

        if is_static_app_icon {
            let copy = msg_obj(
                descriptor,
                SEL_COPY.load(Ordering::Acquire) as *mut libc::c_void,
            );
            if !copy.is_null() {
                let mut image: *mut libc::c_void = std::ptr::null_mut();
                if copy != descriptor {
                    msg_set_usize(
                        copy,
                        SEL_SET_BACKGROUND.load(Ordering::Acquire) as *mut libc::c_void,
                        0,
                    );
                    msg_set_bool(
                        copy,
                        SEL_SET_SHOULD_APPLY_MASK.load(Ordering::Acquire) as *mut libc::c_void,
                        false,
                    );
                    image = orig(self_obj, sel, copy);
                }
                msg_void(
                    copy,
                    SEL_RELEASE.load(Ordering::Acquire) as *mut libc::c_void,
                );
                if !image.is_null() {
                    return image;
                }
            }
        }
        orig(self_obj, sel, descriptor)
    }
}

/// Port of HarmonyOS `iconservices_kit.cpp::InstallStaticIconCompositor` to
/// eliminate the bright white chiclet rim on static iOS 27 app icons while
/// keeping dynamic icons (Calendar/Clock) properly rounded.
fn install_static_icon_compositor() -> bool {
    if ORIG_COMPOSITE_IMAGE.load(Ordering::Acquire) != 0 {
        return true;
    }
    let resolve = |sym: &str| -> u64 {
        let Ok(c) = CString::new(sym) else {
            return 0;
        };
        hm_emulator_resolve_guest_symbol(c.as_ptr())
    };
    let get_class_addr = resolve("_objc_getClass");
    let sel_reg_addr = resolve("_sel_registerName");
    let get_method_addr = resolve("_class_getInstanceMethod");
    let set_imp_addr = resolve("_method_setImplementation");
    let msg_send_addr = resolve("_objc_msgSend");
    if get_class_addr == 0
        || sel_reg_addr == 0
        || get_method_addr == 0
        || set_imp_addr == 0
        || msg_send_addr == 0
    {
        return false;
    }
    type GetClassFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type SelRegFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type GetMethodFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    type SetImpFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    let get_class: GetClassFn = unsafe { std::mem::transmute(get_class_addr as usize) };
    let sel_reg: SelRegFn = unsafe { std::mem::transmute(sel_reg_addr as usize) };
    let get_method: GetMethodFn = unsafe { std::mem::transmute(get_method_addr as usize) };
    let set_imp: SetImpFn = unsafe { std::mem::transmute(set_imp_addr as usize) };

    unsafe {
        let compositor = get_class(c"ISICRCompositor".as_ptr());
        let descriptor = get_class(c"ISCompositingDescriptor".as_ptr());
        let icon = get_class(c"ICRFinalizedIcon".as_ptr());
        if compositor.is_null() || descriptor.is_null() || icon.is_null() {
            return false;
        }
        let sel_asset_desc = sel_reg(c"assetDescription".as_ptr());
        let sel_full_bleed =
            sel_reg(c"renderedFullBleedIconWithConfiguration:excludeChicletSpecularHighlights:".as_ptr());
        let sel_composite = sel_reg(c"imageForCompositingDescriptor:".as_ptr());
        if get_method(compositor, sel_asset_desc).is_null()
            || get_method(icon, sel_full_bleed).is_null()
        {
            return false;
        }
        let composite_method = get_method(compositor, sel_composite);
        if composite_method.is_null() {
            return false;
        }
        let req_sels: [(&std::ffi::CStr, &AtomicU64); 10] = [
            (c"background", &SEL_BACKGROUND),
            (c"shouldApplyMask", &SEL_SHOULD_APPLY_MASK),
            (c"platform", &SEL_PLATFORM),
            (c"shape", &SEL_SHAPE),
            (c"appearance", &SEL_APPEARANCE),
            (c"appearanceVariant", &SEL_APPEARANCE_VARIANT),
            (c"tintColor", &SEL_TINT_COLOR),
            (c"copy", &SEL_COPY),
            (c"setBackground:", &SEL_SET_BACKGROUND),
            (c"setShouldApplyMask:", &SEL_SET_SHOULD_APPLY_MASK),
        ];
        for (name, slot) in req_sels {
            let s = sel_reg(name.as_ptr());
            if s.is_null() || get_method(descriptor, s).is_null() {
                return false;
            }
            slot.store(s as u64, Ordering::Release);
        }
        SEL_ASSET_DESCRIPTION.store(sel_asset_desc as u64, Ordering::Release);
        SEL_UTF8_STRING.store(sel_reg(c"UTF8String".as_ptr()) as u64, Ordering::Release);
        SEL_RELEASE.store(sel_reg(c"release".as_ptr()) as u64, Ordering::Release);
        ICON_OBJC_MSG_SEND.store(msg_send_addr, Ordering::Release);

        let orig = set_imp(
            composite_method,
            sim_iconservices_composite_image as *const () as *mut libc::c_void,
        );
        if orig.is_null() {
            return false;
        }
        ORIG_COMPOSITE_IMAGE.store(orig as u64, Ordering::Release);
        true
    }
}

/// Force `PUIImageOnDiskFormat` to save/load wallpaper snapshots as PNG
/// instead of pre-twiddled ATX/ASTC (matching HarmonyOS `scene_guard.cpp:967`).
fn install_poster_png_snapshot_guard() -> u32 {
    let resolve = |sym: &str| -> u64 {
        let Ok(c) = CString::new(sym) else { return 0 };
        hm_emulator_resolve_guest_symbol(c.as_ptr())
    };
    let get_class_addr = resolve("_objc_getClass");
    let sel_reg_addr = resolve("_sel_registerName");
    let get_class_method_addr = resolve("_class_getClassMethod");
    let get_imp_addr = resolve("_method_getImplementation");
    let set_imp_addr = resolve("_method_setImplementation");
    if get_class_addr == 0
        || sel_reg_addr == 0
        || get_class_method_addr == 0
        || get_imp_addr == 0
        || set_imp_addr == 0
    {
        return 0;
    }
    type GetClassFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type SelRegFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type GetMethodFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    type GetImpFn = unsafe extern "C" fn(*mut libc::c_void) -> *mut libc::c_void;
    type SetImpFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    let get_class: GetClassFn = unsafe { std::mem::transmute(get_class_addr as usize) };
    let sel_reg: SelRegFn = unsafe { std::mem::transmute(sel_reg_addr as usize) };
    let get_class_method: GetMethodFn =
        unsafe { std::mem::transmute(get_class_method_addr as usize) };
    let get_imp: GetImpFn = unsafe { std::mem::transmute(get_imp_addr as usize) };
    let set_imp: SetImpFn = unsafe { std::mem::transmute(set_imp_addr as usize) };

    let (Ok(c_cls), Ok(c_png)) = (CString::new("PUIImageOnDiskFormat"), CString::new("png")) else {
        return 0;
    };
    let mut swizzled = 0u32;
    unsafe {
        let cls = get_class(c_cls.as_ptr());
        if cls.is_null() {
            return 0;
        }
        let png_sel = sel_reg(c_png.as_ptr());
        if png_sel.is_null() {
            return 0;
        }
        let png_method = get_class_method(cls, png_sel);
        if png_method.is_null() {
            return 0;
        }
        let png_imp = get_imp(png_method);
        if png_imp.is_null() {
            return 0;
        }
        for name in ["defaultFormat", "defaultATX", "atxWithBlockSize:twiddling:"] {
            let Ok(c_name) = CString::new(name) else { continue };
            let sel = sel_reg(c_name.as_ptr());
            if sel.is_null() {
                continue;
            }
            let m = get_class_method(cls, sel);
            if !m.is_null() {
                set_imp(m, png_imp);
                swizzled += 1;
            }
        }
    }
    swizzled
}

/// Set `widgetKitDeveloperModeEnabled = YES` in `chronod`'s `NSUserDefaults`
/// (matching HarmonyOS `scene_guard.cpp:1258`) so ChronoCore bypasses DASD
/// budget throttling when refreshing widget timelines.
fn enable_chronod_widget_dev_mode() -> bool {
    let resolve = |sym: &str| -> u64 {
        let Ok(c) = CString::new(sym) else { return 0 };
        hm_emulator_resolve_guest_symbol(c.as_ptr())
    };
    let get_class_addr = resolve("_objc_getClass");
    let sel_reg_addr = resolve("_sel_registerName");
    let msg_send_addr = resolve("_objc_msgSend");
    if get_class_addr == 0 || sel_reg_addr == 0 || msg_send_addr == 0 {
        return false;
    }
    type GetClassFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type SelRegFn = unsafe extern "C" fn(*const c_char) -> *mut libc::c_void;
    type MsgObj0Fn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> *mut libc::c_void;
    type MsgObj1Fn = unsafe extern "C" fn(
        *mut libc::c_void,
        *mut libc::c_void,
        *mut libc::c_void,
    ) -> *mut libc::c_void;
    type MsgSetBoolFn =
        unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void, u8, *mut libc::c_void);
    let get_class: GetClassFn = unsafe { std::mem::transmute(get_class_addr as usize) };
    let sel_reg: SelRegFn = unsafe { std::mem::transmute(sel_reg_addr as usize) };
    let msg0: MsgObj0Fn = unsafe { std::mem::transmute(msg_send_addr as usize) };
    let msg1: MsgObj1Fn = unsafe { std::mem::transmute(msg_send_addr as usize) };
    let msg_set_bool: MsgSetBoolFn = unsafe { std::mem::transmute(msg_send_addr as usize) };
    unsafe {
        let ud_cls = get_class(c"NSUserDefaults".as_ptr());
        let str_cls = get_class(c"NSString".as_ptr());
        if ud_cls.is_null() || str_cls.is_null() {
            return false;
        }
        let sel_str = sel_reg(c"stringWithUTF8String:".as_ptr());
        let sel_set_bool = sel_reg(c"setBool:forKey:".as_ptr());
        let sel_std = sel_reg(c"standardUserDefaults".as_ptr());
        let sel_alloc = sel_reg(c"alloc".as_ptr());
        let sel_init_suite = sel_reg(c"initWithSuiteName:".as_ptr());
        let key = msg1(
            str_cls,
            sel_str,
            c"widgetKitDeveloperModeEnabled".as_ptr() as *mut libc::c_void,
        );
        if key.is_null() {
            return false;
        }
        let std_ud = msg0(ud_cls, sel_std);
        if !std_ud.is_null() {
            msg_set_bool(std_ud, sel_set_bool, 1, key);
        }
        let suite = msg1(
            str_cls,
            sel_str,
            c"com.apple.chrono".as_ptr() as *mut libc::c_void,
        );
        if !suite.is_null() {
            let alloc_ud = msg0(ud_cls, sel_alloc);
            if !alloc_ud.is_null() {
                let suite_ud = msg1(alloc_ud, sel_init_suite, suite);
                if !suite_ud.is_null() {
                    msg_set_bool(suite_ud, sel_set_bool, 1, key);
                }
            }
        }
        true
    }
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
    if WANT_DISABLE_ICON_GLASS.load(Ordering::Acquire) {
        let swizzled = disable_iconservices_glass_in_guest();
        let static_icons = install_static_icon_compositor();
        eprintln!(
            "[iconservices] pid={pid} os_pid={} disabled IconServices EnhancedGlass/Solarium (swizzled={swizzled} staticIcons={})",
            std::process::id(),
            if static_icons { 1 } else { 0 }
        );
    }
    if WANT_POSTER_PNG_GUARD.load(Ordering::Acquire) {
        let swizzled = install_poster_png_snapshot_guard();
        if swizzled > 0 {
            eprintln!(
                "[poster] pid={pid} os_pid={} installed PUIImageOnDiskFormat PNG guard (swizzled={swizzled})",
                std::process::id()
            );
        }
    }
    if WANT_CHRONOD_DEV_MODE.load(Ordering::Acquire) {
        let ok = enable_chronod_widget_dev_mode();
        eprintln!(
            "[chronod] pid={pid} os_pid={} enabled widgetKitDeveloperModeEnabled={ok}",
            std::process::id()
        );
    }
    if WANT_METAL.load(Ordering::Acquire) {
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
