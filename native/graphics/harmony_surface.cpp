// Clean HarmonyOS NEXT NativeWindow + Vulkan Swapchain + 120Hz OH_NativeVSync shim.
// Rewritten from scratch: zero self-deadlocks, zero swapchain destroy-on-transient-error
// thrashing, unified LegacySession shared device/queue, zero 14.5MB lastPixels copies.

#include "harmony_surface.h"
#include "bgra_frame.h"
#include "frame_diagnostics.h"
#include "harmony_surface_state.h"
#include "../platform/execution_probe/session_state.h"

#include "hm_log.h"
#if defined(__OHOS__)
#include <native_window/buffer_handle.h>
#include <native_buffer/buffer_common.h>
#include <native_buffer/native_buffer.h>
#include <native_window/external_window.h>
#elif defined(__ANDROID__)
#include <android/native_window.h>
#endif

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstring>
#include <dlfcn.h>
#include <limits>
#include <mutex>
#include <thread>
#include <time.h>
#include <sys/mman.h>
#include <unistd.h>

extern "C" {
bool hm_metal_objc_swapchain_supported(uint64_t device);
uint64_t hm_metal_objc_swapchain_create(uint64_t device, uint64_t queue,
    void *native_window, uint32_t width, uint32_t height, char *info_out, size_t info_len);
int32_t hm_metal_objc_swapchain_present(uint64_t swapchain, uint64_t queue, uint64_t texture);
int32_t hm_metal_objc_swapchain_present_iosurface(uint64_t swapchain, uint64_t queue,
    uint32_t base_surface_id, const uint32_t *overlay_surface_ids, size_t overlay_count,
    bool direct_scanout);
void hm_metal_objc_swapchain_destroy(uint64_t swapchain);
uint64_t hm_metal_objc_get_shared_device();
uint64_t hm_metal_objc_get_shared_queue();
bool hm_metal_objc_device_raw_vk_handles(uint64_t device, uint64_t queue,
    struct HmVulkanSharedHandles *out);
void hm_sim_set_display_render_scale(float scale_factor);
float hm_sim_get_display_render_scale();
void hm_iokit_on_vsync_tick(uint64_t timestamp_ns, uint64_t period_ns, uint64_t seq,
    bool hardware_backed);
const char *hm_metal_objc_last_error();
bool hm_iokit_is_iphone_duo();
}

namespace {

hm::graphics::GuestSurfaceState &Surface() {
    return *hm::probe::CurrentSession().surface;
}

#if defined(__OHOS__)
OHNativeWindow *WindowOf(hm::graphics::GuestSurfaceState &s) {
    return static_cast<OHNativeWindow *>(s.window.get());
}
constexpr int32_t kHostPixelFormatBgra = NATIVEBUFFER_PIXEL_FMT_BGRA_8888;
inline bool RetainHostWindow(void *win) {
    return win && OH_NativeWindow_NativeObjectReference(win) == 0;
}
inline void CleanHostWindowCache(void *win) {
    if (win) (void)OH_NativeWindow_CleanCache(static_cast<OHNativeWindow *>(win));
}
void UnmapNativeBuffer(void *addr, size_t size) {
    if (addr && size) munmap(addr, size);
}
uint8_t *MapNativeBufferCached(hm::graphics::GuestSurfaceState &surface,
    OHNativeWindowBuffer *buffer, const BufferHandle *handle, bool &mappedTemp)
{
    mappedTemp = false;
    if (handle->virAddr) return static_cast<uint8_t *>(handle->virAddr);
    if (handle->fd < 0 || handle->size <= 0) return nullptr;
    const size_t mapSize = static_cast<size_t>(handle->size);
    for (const auto &entry : surface.mappedBuffers) {
        if (entry.buffer == buffer && entry.fd == handle->fd && entry.size == mapSize) {
            return entry.addr;
        }
    }
    void *raw = mmap(nullptr, mapSize, PROT_READ | PROT_WRITE, MAP_SHARED, handle->fd, 0);
    if (raw == MAP_FAILED) return nullptr;
    auto *addr = static_cast<uint8_t *>(raw);
    if (surface.mappedBuffers.size() >= 8) surface.clearMappedBuffers();
    surface.mappedBuffers.push_back({buffer, handle->fd, mapSize, addr, &UnmapNativeBuffer});
    return addr;
}

HmRenderSurfaceResult SubmitCpuLocked(hm::graphics::GuestSurfaceState &surface,
    const uint8_t *pixels, size_t size, uint32_t width, uint32_t height, uint32_t stride,
    HmFrameSource source)
{
    if (!pixels || !width || !height || stride < width * 4) return {false, "invalid-frame"};
    OHNativeWindow *win = WindowOf(surface);
    if (!win) return {false, "surface-not-attached"};
    if (width != surface.width || height != surface.height) {
        CleanHostWindowCache(win);
        if (OH_NativeWindow_NativeWindowHandleOpt(win, SET_BUFFER_GEOMETRY,
                static_cast<int32_t>(width), static_cast<int32_t>(height)) == 0) {
            surface.clearMappedBuffers();
            surface.width = width;
            surface.height = height;
        } else {
            return {false, "frame-geometry-mismatch"};
        }
    }
    OHNativeWindowBuffer *buffer = nullptr;
    BufferHandle *handle = nullptr;
    for (int attempt = 0; attempt < 2; ++attempt) {
        int fence = -1;
        if (OH_NativeWindow_NativeWindowRequestBuffer(win, &buffer, &fence) != 0 || !buffer) {
            return {false, "native-window-request-failed"};
        }
        if (fence >= 0) close(fence);
        handle = OH_NativeWindow_GetBufferHandleFromNative(buffer);
        const bool invalid = !handle || handle->stride <= 0 || handle->size <= 0 ||
            static_cast<uint32_t>(handle->stride) < width * 4;
        if (!invalid) break;
        if (attempt == 0) {
            // Host XComponent layout (e.g. DuoShell relayout after BOOT_READY) can reset
            // the OHNativeWindow buffer geometry behind surface.width/height's back.
            (void)OH_NativeWindow_NativeWindowAbortBuffer(win, buffer);
            buffer = nullptr;
            CleanHostWindowCache(win);
            surface.clearMappedBuffers();
            if (OH_NativeWindow_NativeWindowHandleOpt(win, SET_BUFFER_GEOMETRY,
                    static_cast<int32_t>(width), static_cast<int32_t>(height)) == 0) {
                surface.width = width;
                surface.height = height;
                continue;
            }
        }
        static std::atomic<uint32_t> s_invalidLogCount {0};
        if (s_invalidLogCount.fetch_add(1, std::memory_order_relaxed) < 8) {
            OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosRender",
                "native-window-invalid-buffer req=%{public}ux%{public}u minStride=%{public}u handle=%{public}d stride=%{public}d size=%{public}d hw=%{public}dx%{public}d",
                width, height, width * 4, handle ? 1 : 0,
                handle ? handle->stride : -1, handle ? handle->size : -1,
                handle ? handle->width : -1, handle ? handle->height : -1);
        }
        (void)OH_NativeWindow_NativeWindowAbortBuffer(win, buffer);
        CleanHostWindowCache(win);
        surface.clearMappedBuffers();
        return {false, "native-window-invalid-buffer"};
    }
    bool mappedTemp = false;
    uint8_t *mapped = MapNativeBufferCached(surface, buffer, handle, mappedTemp);
    const size_t dstSize = static_cast<size_t>(handle->size);
    const uint32_t dstStride = static_cast<uint32_t>(handle->stride);
    bool copied = false;
    if (mapped) {
        const size_t copyExtent = static_cast<size_t>(stride) * (height - 1) + static_cast<size_t>(width) * 4;
        if (stride == dstStride && copyExtent <= dstSize && copyExtent <= size) {
            std::memcpy(mapped, pixels, copyExtent);
            copied = true;
        } else {
            copied = hm_copy_bgra_frame(mapped, dstSize, dstStride, pixels, size, width, height, stride);
        }
    }
    if (!copied) {
        if (mappedTemp) munmap(mapped, dstSize);
        (void)OH_NativeWindow_NativeWindowAbortBuffer(win, buffer);
        return {false, "native-window-copy-failed"};
    }
    if (mappedTemp) munmap(mapped, dstSize);
    Region region {nullptr, 0};
    if (OH_NativeWindow_NativeWindowFlushBuffer(win, buffer, -1, region) != 0) {
        (void)OH_NativeWindow_NativeWindowAbortBuffer(win, buffer);
        return {false, "native-window-flush-failed"};
    }
    if (source == HM_FRAME_SOURCE_APPLE_TRANSACTION || source == HM_FRAME_SOURCE_GUEST_LAYER_SNAPSHOT) {
        hm::probe::CurrentSession().appleFramePresented.store(true, std::memory_order_release);
    }
    hm_frame_diagnostics_record_visibility(source, width, height, stride,
        dstStride, static_cast<uint32_t>(handle->format), pixels, size, true, false);
    return {true, "frame-presented"};
}
#else
void *WindowOf(hm::graphics::GuestSurfaceState &s) { return s.window.get(); }
constexpr int32_t kHostPixelFormatBgra = 0;
inline bool RetainHostWindow(void *) { return false; }
inline void CleanHostWindowCache(void *) {}
HmRenderSurfaceResult SubmitCpuLocked(hm::graphics::GuestSurfaceState &,
    const uint8_t *, size_t, uint32_t, uint32_t, uint32_t, HmFrameSource)
{
    return {false, "host-platform-unsupported"};
}
#endif

void DestroySwapchainLocked(hm::graphics::GuestSurfaceState &surface) {
    if (surface.swapchainHandle) {
        hm_metal_objc_swapchain_destroy(surface.swapchainHandle);
        surface.swapchainHandle = 0;
        surface.swapchainWidth = 0;
        surface.swapchainHeight = 0;
        surface.swapchainWindow = nullptr;
    }
}

extern "C" bool hm_gpu_iosurface_get_extent(uint32_t surface_id, uint32_t *out_width, uint32_t *out_height);

uint64_t EnsureSwapchainLocked(hm::graphics::GuestSurfaceState &surface,
    uint64_t device, uint64_t queue, uint32_t width, uint32_t height)
{
    if (!surface.window || !surface.visible || surface.swapchainFailed) return 0;
    if (surface.swapchainHandle &&
        surface.swapchainWindow == surface.window.get() &&
        surface.swapchainWidth == width &&
        surface.swapchainHeight == height) {
        return surface.swapchainHandle;
    }
    DestroySwapchainLocked(surface);
    if (!hm_metal_objc_swapchain_supported(device)) {
        surface.swapchainFailed = true;
        OH_LOG_Print(LOG_APP, LOG_ERROR, 0x484d, "HarmoniosRender",
            "Vulkan swapchain unsupported for device=0x%{public}llx (VK_KHR_swapchain unavailable)",
            (unsigned long long)device);
        return 0;
    }
    CleanHostWindowCache(surface.window.get());
    surface.clearMappedBuffers();
#if defined(__OHOS__)
    if (OHNativeWindow *win = WindowOf(surface)) {
        (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_BUFFER_GEOMETRY,
            static_cast<int32_t>(width), static_cast<int32_t>(height));
    }
#endif
    char info[256] {};
    const uint64_t sc = hm_metal_objc_swapchain_create(
        device, queue, surface.window.get(), width, height, info, sizeof(info));
    if (!sc) {
        surface.swapchainFailed = true;
        OH_LOG_Print(LOG_APP, LOG_ERROR, 0x484d, "HarmoniosRender",
            "Vulkan swapchain creation failed: %{public}s", hm_metal_objc_last_error());
        return 0;
    }
    surface.swapchainHandle = sc;
    surface.swapchainWindow = surface.window.get();
    surface.swapchainWidth = width;
    surface.swapchainHeight = height;
    surface.destroySwapchain = &hm_metal_objc_swapchain_destroy;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosRender",
        "Vulkan HWC Direct-Scanout swapchain active: %{public}s", info);
    return sc;
}

uint64_t MonotonicClockNs() {
    struct timespec ts {};
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return static_cast<uint64_t>(ts.tv_sec) * 1000000000ULL + static_cast<uint64_t>(ts.tv_nsec);
}

struct HarmonyVsyncDriver {
    std::mutex mutex;
    std::atomic<bool> running {false};
    std::atomic<bool> hwBacked {false};
    std::atomic<uint32_t> targetHz {120};
    std::atomic<uint64_t> periodNs {8333333ULL};
    std::atomic<uint64_t> lastTimestampNs {0};
    std::atomic<uint64_t> tickCount {0};
    HmVsyncTickCallback callback = nullptr;
    void *userData = nullptr;
    std::thread fallbackThread;
#if defined(__OHOS__)
    struct OhosVSyncRange { int32_t min; int32_t max; int32_t expected; };
    using FrameCb = void (*)(long long, void *);
    using CreateFn = void *(*)(const char *, unsigned int);
    using DestroyFn = void (*)(void *);
    using RequestFn = int (*)(void *, FrameCb, void *);
    using SetRangeFn = int (*)(void *, OhosVSyncRange *);
    using GetPeriodFn = int (*)(void *, long long *);
    using DVSyncFn = int (*)(void *, bool);
    void *vsyncHandle = nullptr;
    DestroyFn destroyFn = nullptr;
    RequestFn requestFn = nullptr;
    SetRangeFn setRangeFn = nullptr;
    GetPeriodFn getPeriodFn = nullptr;
    DVSyncFn dvSyncFn = nullptr;
#endif
};

HarmonyVsyncDriver &VsyncDriver() {
    static HarmonyVsyncDriver drv;
    return drv;
}

#if defined(__OHOS__)
void OnOhosNativeVsyncFrame(long long timestamp, void *data) {
    auto *drv = static_cast<HarmonyVsyncDriver *>(data);
    if (!drv || !drv->running.load(std::memory_order_acquire)) return;
    const uint64_t tsNs = timestamp > 0 ? static_cast<uint64_t>(timestamp) : MonotonicClockNs();
    long long rawPeriod = 0;
    if (drv->getPeriodFn && drv->vsyncHandle &&
        drv->getPeriodFn(drv->vsyncHandle, &rawPeriod) == 0 && rawPeriod > 0) {
        drv->periodNs.store(static_cast<uint64_t>(rawPeriod), std::memory_order_release);
    }
    const uint64_t period = drv->periodNs.load(std::memory_order_acquire);
    const uint64_t seq = drv->tickCount.fetch_add(1, std::memory_order_acq_rel) + 1;
    drv->lastTimestampNs.store(tsNs, std::memory_order_release);
    hm_iokit_on_vsync_tick(tsNs, period, seq, true);
    if (drv->callback) drv->callback(tsNs, period, seq, drv->userData);
    if (drv->running.load(std::memory_order_acquire) && drv->requestFn && drv->vsyncHandle) {
        (void)drv->requestFn(drv->vsyncHandle, &OnOhosNativeVsyncFrame, drv);
    }
}
#endif

} // namespace

// ============================================================================
// Surface Lifecycle
// ============================================================================

HmRenderSurfaceResult hm_harmony_surface_attach_native_window(void *native_window,
    uint32_t width, uint32_t height)
{
    if (!native_window || !width || !height || width > 8192 || height > 8192) {
        return {false, "invalid-surface-geometry"};
    }
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if (surface.window.get() == native_window && surface.width == width && surface.height == height) {
        return {true, "surface-attached"};
    }
    DestroySwapchainLocked(surface);
    surface.clearMappedBuffers();
    surface.swapchainFailed = false;
    if (!RetainHostWindow(native_window)) {
        return {false, "native-window-retain-failed"};
    }
    surface.window.reset(native_window, &hm_harmony_surface_release_native_window);
    surface.width = width;
    surface.height = height;
#if defined(__OHOS__)
    auto *win = static_cast<OHNativeWindow *>(native_window);
    (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_BUFFER_GEOMETRY,
        static_cast<int32_t>(width), static_cast<int32_t>(height));
    (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_FORMAT, kHostPixelFormatBgra);
    (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_USAGE,
        NATIVEBUFFER_USAGE_CPU_READ | NATIVEBUFFER_USAGE_CPU_WRITE |
        NATIVEBUFFER_USAGE_MEM_DMA | NATIVEBUFFER_USAGE_HW_RENDER);
#endif
    return {true, "surface-attached"};
}

HmRenderSurfaceResult hm_harmony_surface_attach(const char *surface_id,
    uint32_t width, uint32_t height)
{
#if defined(__OHOS__)
    if (!surface_id || !*surface_id || !width || !height || width > 8192 || height > 8192) {
        return {false, "invalid-surface-geometry"};
    }
    uint64_t parsed = 0;
    for (const char *p = surface_id; *p; ++p) {
        if (*p < '0' || *p > '9') return {false, "invalid-surface-id"};
        if (parsed > (std::numeric_limits<uint64_t>::max() - static_cast<uint64_t>(*p - '0')) / 10) {
            return {false, "invalid-surface-id"};
        }
        parsed = parsed * 10 + static_cast<uint64_t>(*p - '0');
    }
    if (parsed == 0) return {false, "invalid-surface-id"};
    OHNativeWindow *win = nullptr;
    if (OH_NativeWindow_CreateNativeWindowFromSurfaceId(parsed, &win) != 0 || !win) {
        return {false, "native-window-create-failed"};
    }
    const auto res = hm_harmony_surface_attach_native_window(win, width, height);
    OH_NativeWindow_DestroyNativeWindow(win);
    return res;
#else
    (void)surface_id; (void)width; (void)height;
    return {false, "host-platform-unsupported"};
#endif
}

void hm_harmony_surface_detach() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    DestroySwapchainLocked(surface);
    surface.clearMappedBuffers();
    surface.window.reset();
    surface.width = 0;
    surface.height = 0;
    surface.visible = false;
    surface.swapchainFailed = false;
}

HmRenderSurfaceResult hm_harmony_surface_set_visible(bool visible) {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    surface.visible = visible;
    if (!visible) DestroySwapchainLocked(surface);
    return {true, visible ? "surface-visible" : "surface-hidden"};
}

bool hm_harmony_surface_is_attached() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    return surface.window != nullptr && surface.width > 0 && surface.height > 0;
}

bool hm_harmony_surface_is_visible() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    return surface.window != nullptr && surface.visible;
}

bool hm_harmony_surface_get_geometry(uint32_t *width, uint32_t *height) {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if ((!surface.window && !hm::probe::CurrentSession().logicalPid) || !surface.width || !surface.height) {
        return false;
    }
    if (width) *width = surface.width;
    if (height) *height = surface.height;
    return true;
}

void hm_harmony_surface_destroy_swapchain() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> scLock(surface.swapchainMutex);
    DestroySwapchainLocked(surface);
}

void *hm_harmony_surface_retain_native_window() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    void *win = surface.window.get();
    return (win && RetainHostWindow(win)) ? win : nullptr;
}

void hm_harmony_surface_release_native_window(void *window) {
#if defined(__OHOS__)
    if (window) OH_NativeWindow_NativeObjectUnreference(window);
#elif defined(__ANDROID__)
    if (window) ANativeWindow_release(static_cast<ANativeWindow *>(window));
#else
    (void)window;
#endif
}

// ============================================================================
// GPU Zero-Copy & CPU Fallback Presentation
// ============================================================================

void hm_harmony_surface_set_shared_device(uint64_t device, uint64_t queue) {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if (device) surface.sharedDeviceHandle = device;
    if (queue) surface.sharedQueueHandle = queue;
}

bool hm_harmony_surface_get_vulkan_handles(struct HmVulkanSharedHandles *out) {
    if (!out) return false;
    uint64_t dev = 0, q = 0;
    {
        auto &surface = Surface();
        std::lock_guard<std::mutex> lock(surface.mutex);
        dev = surface.sharedDeviceHandle;
        q = surface.sharedQueueHandle;
    }
    return hm_metal_objc_device_raw_vk_handles(dev, q, out);
}

bool hm_harmony_surface_present_vk_texture(uint64_t device, uint64_t queue,
    uint64_t texture, uint32_t width, uint32_t height)
{
    if (!device || !queue || !texture) return false;
    auto &surface = Surface();
    uint32_t w = width, h = height;
    {
        std::lock_guard<std::mutex> lock(surface.mutex);
        if (!surface.window || !surface.visible || surface.swapchainFailed) return false;
        if (surface.width) w = surface.width;
        if (surface.height) h = surface.height;
    }
    std::lock_guard<std::mutex> scLock(surface.swapchainMutex);
    const uint64_t sc = EnsureSwapchainLocked(surface, device, queue, w, h);
    if (!sc) return false;
    const int32_t rc = hm_metal_objc_swapchain_present(sc, queue, texture);
    if (rc == 2) DestroySwapchainLocked(surface); // OUT_OF_DATE only
    return rc >= 0;
}

bool hm_harmony_surface_present_iosurface_gpu(uint32_t /*swap_id*/, uint32_t base_surface_id,
    const uint32_t *overlay_surface_ids, size_t overlay_count, bool direct_scanout)
{
    if (!base_surface_id) return false;
    auto &surface = Surface();
    uint32_t w = 0, h = 0;
    uint64_t dev = 0, q = 0;
    static std::atomic<uint32_t> s_gpuFailLogs {0};
    auto logFail = [&](const char *why) {
        if (s_gpuFailLogs.fetch_add(1, std::memory_order_relaxed) < 8) {
            OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosRender",
                "GPU present fallback: %{public}s sid=%{public}u w=%{public}u h=%{public}u err=%{public}s",
                why, base_surface_id, w, h,
                hm_metal_objc_last_error() ? hm_metal_objc_last_error() : "");
        }
    };
    {
        std::lock_guard<std::mutex> lock(surface.mutex);
        if (!surface.window || !surface.visible || !surface.width || !surface.height) {
            logFail("surface-not-ready");
            return false;
        }
        if (surface.swapchainFailed) {
            logFail("swapchain-failed");
            return false;
        }
        w = surface.width;
        h = surface.height;
        dev = surface.sharedDeviceHandle;
        q = surface.sharedQueueHandle;
        if (surface.overlayCount > 0) direct_scanout = false;
    }
    if (!dev) {
        dev = hm_metal_objc_get_shared_device();
        if (dev) hm_harmony_surface_set_shared_device(dev, 0);
    }
    if (!q && dev) {
        q = hm_metal_objc_get_shared_queue();
        if (q) hm_harmony_surface_set_shared_device(dev, q);
    }
    if (!dev || !q) {
        logFail("no-shared-device-or-queue");
        return false;
    }

    uint32_t swW = w, swH = h;
    uint32_t srcW = 0, srcH = 0;
    const bool isDuo = hm_iokit_is_iphone_duo();
    const bool hasSrcExtent = !isDuo &&
        hm_gpu_iosurface_get_extent(base_surface_id, &srcW, &srcH) &&
        srcW > 0 && srcH > 0;
    if (hasSrcExtent && srcW <= srcH && w <= h && srcW < w && srcH < h) {
        const double srcAspect = static_cast<double>(srcW) / static_cast<double>(srcH);
        const double dstAspect = static_cast<double>(w) / static_cast<double>(h);
        if (std::abs(srcAspect - dstAspect) <= 0.05) {
            swW = srcW;
            swH = srcH;
        }
    } else if (hasSrcExtent && ((srcW > srcH && w < h) || (srcW < srcH && w > h))) {
        // Guest switched orientation while XComponent still reports the old
        // orientation (e.g. during window rotation after SET_BUFFER_GEOMETRY
        // pinned the previous buffer geometry). Swap to match guest orientation
        // so the swapchain fills the rotated display instead of letterboxing.
        swW = h;
        swH = w;
    }
    std::lock_guard<std::mutex> scLock(surface.swapchainMutex);
    const uint64_t sc = EnsureSwapchainLocked(surface, dev, q, swW, swH);
    if (!sc) {
        logFail("ensure-swapchain-failed");
        return false;
    }

    const int32_t rc = hm_metal_objc_swapchain_present_iosurface(
        sc, q, base_surface_id, overlay_surface_ids, overlay_count, direct_scanout);
    if (rc == 2) {
        // Only recreate swapchain on explicit VK_ERROR_OUT_OF_DATE_KHR; never on transient -1!
        DestroySwapchainLocked(surface);
    }
    if (rc < 0) logFail("present-iosurface-err");
    return rc >= 0;
}

HmRenderSurfaceResult hm_harmony_surface_present_bgra(const uint8_t *pixels,
    size_t size, uint32_t width, uint32_t height, uint32_t stride)
{
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if (!surface.window) return {false, "surface-not-attached"};
    if (!surface.visible) return {true, "surface-hidden"};
    return SubmitCpuLocked(surface, pixels, size, width, height, stride,
        HM_FRAME_SOURCE_APPLE_TRANSACTION);
}

HmRenderSurfaceResult hm_harmony_surface_present_layer_snapshot(const uint8_t *pixels,
    size_t size, uint32_t width, uint32_t height, uint32_t stride)
{
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if (!surface.window) return {false, "surface-not-attached"};
    if (!surface.visible) return {true, "surface-hidden"};
    return SubmitCpuLocked(surface, pixels, size, width, height, stride,
        HM_FRAME_SOURCE_GUEST_LAYER_SNAPSHOT);
}

HmRenderSurfaceResult hm_harmony_surface_present_owned_layer_snapshot(
    std::vector<uint8_t> &pixels, uint32_t width, uint32_t height)
{
    // Lock once, no recursive call to PresentInternal (fixes prior self-deadlock).
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    if (!surface.window) return {false, "surface-not-attached"};
    if (!surface.visible) return {true, "surface-hidden"};
    return SubmitCpuLocked(surface, pixels.data(), pixels.size(), width, height, width * 4,
        HM_FRAME_SOURCE_GUEST_LAYER_SNAPSHOT);
}

HmRenderSurfaceResult hm_harmony_surface_present_swiftui_scene() {
    return {false, "removed-legacy-swiftui-stub"};
}

HmRenderSurfaceResult hm_harmony_surface_present_test_pattern(uint32_t pattern_id) {
    uint32_t w = 0, h = 0;
    if (!hm_harmony_surface_get_geometry(&w, &h) || !w || !h) {
        return {false, "invalid-surface-geometry"};
    }
    const uint32_t stride = w * 4;
    std::vector<uint8_t> buf(static_cast<size_t>(stride) * h, 0xFF);
    const uint8_t r = (pattern_id == 1) ? 0x20 : 0x12;
    const uint8_t g = (pattern_id == 1) ? 0x60 : 0x8a;
    const uint8_t b = (pattern_id == 1) ? 0xE0 : 0xeb;
    for (size_t i = 0; i + 3 < buf.size(); i += 4) {
        buf[i + 0] = b; buf[i + 1] = g; buf[i + 2] = r; buf[i + 3] = 0xFF;
    }
    return hm_harmony_surface_present_bgra(buf.data(), buf.size(), w, h, stride);
}

void hm_harmony_surface_set_overlay_count(uint32_t count) {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    surface.overlayCount = count;
    hm_game_mode_set_overlay_count(count);
}

uint32_t hm_harmony_surface_get_overlay_count() {
    auto &surface = Surface();
    std::lock_guard<std::mutex> lock(surface.mutex);
    return surface.overlayCount;
}

void hm_harmony_surface_set_render_scale(float scale_factor) {
    hm_sim_set_display_render_scale(scale_factor);
}

float hm_harmony_surface_get_render_scale() {
    return hm_sim_get_display_render_scale();
}

// ============================================================================
// 120Hz OH_NativeVSync Hardware Pacing Driver
// ============================================================================

bool hm_harmony_vsync_start(uint32_t target_hz, HmVsyncTickCallback cb, void *user_data) {
    auto &drv = VsyncDriver();
    std::lock_guard<std::mutex> lock(drv.mutex);
    const uint32_t clampedHz = std::clamp<uint32_t>(target_hz ? target_hz : 120u, 30u, 240u);
    drv.targetHz.store(clampedHz, std::memory_order_release);
    drv.periodNs.store(1000000000ULL / clampedHz, std::memory_order_release);
    drv.callback = cb;
    drv.userData = user_data;
    if (drv.running.load(std::memory_order_acquire)) return true;
    drv.running.store(true, std::memory_order_release);

#if defined(__OHOS__)
    if (void *vsLib = dlopen("libnative_vsync.so", RTLD_NOW | RTLD_LOCAL)) {
        auto createFn = reinterpret_cast<HarmonyVsyncDriver::CreateFn>(dlsym(vsLib, "OH_NativeVSync_Create"));
        drv.destroyFn = reinterpret_cast<HarmonyVsyncDriver::DestroyFn>(dlsym(vsLib, "OH_NativeVSync_Destroy"));
        drv.requestFn = reinterpret_cast<HarmonyVsyncDriver::RequestFn>(dlsym(vsLib, "OH_NativeVSync_RequestFrame"));
        drv.setRangeFn = reinterpret_cast<HarmonyVsyncDriver::SetRangeFn>(dlsym(vsLib, "OH_NativeVSync_SetExpectedFrameRateRange"));
        drv.getPeriodFn = reinterpret_cast<HarmonyVsyncDriver::GetPeriodFn>(dlsym(vsLib, "OH_NativeVSync_GetPeriod"));
        drv.dvSyncFn = reinterpret_cast<HarmonyVsyncDriver::DVSyncFn>(dlsym(vsLib, "OH_NativeVSync_DVSyncSwitch"));
        if (createFn && drv.requestFn) {
            constexpr const char kName[] = "HarmoniosIOMFB";
            if (void *vs = createFn(kName, static_cast<unsigned int>(sizeof(kName) - 1))) {
                drv.vsyncHandle = vs;
                if (drv.setRangeFn) {
                    HarmonyVsyncDriver::OhosVSyncRange range {
                        static_cast<int32_t>(clampedHz),
                        static_cast<int32_t>(clampedHz),
                        static_cast<int32_t>(clampedHz),
                    };
                    (void)drv.setRangeFn(vs, &range);
                }
                if (drv.dvSyncFn) (void)drv.dvSyncFn(vs, true);
                if (drv.requestFn(vs, &OnOhosNativeVsyncFrame, &drv) == 0) {
                    drv.hwBacked.store(true, std::memory_order_release);
                    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosRender",
                        "OH_NativeVSync 120Hz hardware driver started targetHz=%{public}u", clampedHz);
                    return true;
                }
                if (drv.destroyFn) drv.destroyFn(vs);
                drv.vsyncHandle = nullptr;
            }
        }
    }
#endif

    drv.hwBacked.store(false, std::memory_order_release);
    drv.fallbackThread = std::thread([&drv]() {
        while (drv.running.load(std::memory_order_acquire)) {
            const uint32_t hz = drv.targetHz.load(std::memory_order_acquire);
            const uint64_t period = 1000000000ULL / std::max<uint32_t>(hz, 30u);
            std::this_thread::sleep_for(std::chrono::nanoseconds(period));
            if (!drv.running.load(std::memory_order_acquire)) break;
            const uint64_t tsNs = MonotonicClockNs();
            const uint64_t seq = drv.tickCount.fetch_add(1, std::memory_order_acq_rel) + 1;
            drv.lastTimestampNs.store(tsNs, std::memory_order_release);
            drv.periodNs.store(period, std::memory_order_release);
            hm_iokit_on_vsync_tick(tsNs, period, seq, false);
            if (drv.callback) drv.callback(tsNs, period, seq, drv.userData);
        }
    });
    return true;
}

void hm_harmony_vsync_stop() {
    auto &drv = VsyncDriver();
    std::thread toJoin;
    {
        std::lock_guard<std::mutex> lock(drv.mutex);
        drv.running.store(false, std::memory_order_release);
#if defined(__OHOS__)
        if (drv.vsyncHandle && drv.destroyFn) {
            drv.destroyFn(drv.vsyncHandle);
            drv.vsyncHandle = nullptr;
        }
#endif
        if (drv.fallbackThread.joinable()) toJoin = std::move(drv.fallbackThread);
        drv.callback = nullptr;
        drv.userData = nullptr;
    }
    if (toJoin.joinable()) toJoin.join();
}

void hm_harmony_vsync_set_target_hz(uint32_t target_hz) {
    auto &drv = VsyncDriver();
    const uint32_t clampedHz = std::clamp<uint32_t>(target_hz ? target_hz : 120u, 30u, 240u);
    drv.targetHz.store(clampedHz, std::memory_order_release);
    drv.periodNs.store(1000000000ULL / clampedHz, std::memory_order_release);
#if defined(__OHOS__)
    std::lock_guard<std::mutex> lock(drv.mutex);
    if (drv.vsyncHandle && drv.setRangeFn) {
        HarmonyVsyncDriver::OhosVSyncRange range {
            static_cast<int32_t>(clampedHz),
            static_cast<int32_t>(clampedHz),
            static_cast<int32_t>(clampedHz),
        };
        (void)drv.setRangeFn(drv.vsyncHandle, &range);
    }
#endif
}

uint64_t hm_harmony_vsync_get_last_timestamp_ns() {
    return VsyncDriver().lastTimestampNs.load(std::memory_order_acquire);
}
uint64_t hm_harmony_vsync_get_period_ns() {
    return VsyncDriver().periodNs.load(std::memory_order_acquire);
}
uint64_t hm_harmony_vsync_get_tick_count() {
    return VsyncDriver().tickCount.load(std::memory_order_acquire);
}
