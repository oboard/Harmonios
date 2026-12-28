#include "napi/native_api.h"
#include <ace/xcomponent/native_interface_xcomponent.h>
#include <algorithm>
#include <atomic>
#include <dlfcn.h>
#include <string>
#include <hilog/log.h>
#ifdef HM_CACHE_SHARDS_HEADER
#include HM_CACHE_SHARDS_HEADER
#include <cerrno>
#include <cstring>
#include <fcntl.h>
#include <link.h>
#include <sys/mman.h>
#include <unistd.h>
#include <utility>
#include <vector>
#endif

namespace {
#ifndef HM_TARGET_LIBRARY_NAME
#define HM_TARGET_LIBRARY_NAME "libhm_target.so"
#endif
#ifndef HM_CACHE_LIBRARY_NAME
#define HM_CACHE_LIBRARY_NAME "libhm_ioscache.so"
#endif
#ifndef HM_RUNTIME_LIBRARY_NAME
#define HM_RUNTIME_LIBRARY_NAME "libharmonios.so"
#endif
#ifndef HM_RUNTIME_MODULE_PATH
#define HM_RUNTIME_MODULE_PATH "fun.oboard.harmonios/hmruntime"
#endif

void *cacheHandle = nullptr;
void *targetHandle = nullptr;
void *runtimeHandle = nullptr;

using SimTouchCFn = void (*)(uint32_t, uint32_t, float, float, uint64_t);
using DuoTouchRectCFn = bool (*)(float *);
using DuoTouchRotCFn = uint32_t (*)();
std::atomic<SimTouchCFn> g_simTouchFn {nullptr};
std::atomic<DuoTouchRectCFn> g_duoTouchRectFn {nullptr};
std::atomic<DuoTouchRotCFn> g_duoTouchRotFn {nullptr};
std::atomic<uint64_t> g_xcSurfaceW {1272};
std::atomic<uint64_t> g_xcSurfaceH {2860};
int32_t g_xcFingerSlots[5] = {-1, -1, -1, -1, -1};

int32_t AllocXcFingerSlot(int32_t pointerId, bool createIfMissing)
{
    for (int32_t i = 0; i < 5; ++i) {
        if (g_xcFingerSlots[i] == pointerId) return i;
    }
    if (!createIfMissing) return -1;
    for (int32_t i = 0; i < 5; ++i) {
        if (g_xcFingerSlots[i] < 0) {
            g_xcFingerSlots[i] = pointerId;
            return i;
        }
    }
    g_xcFingerSlots[0] = pointerId;
    return 0;
}

void ReleaseXcFingerSlot(int32_t slot)
{
    if (slot >= 0 && slot < 5) {
        g_xcFingerSlots[slot] = -1;
    }
}

uint32_t MapXcTouchPhase(OH_NativeXComponent_TouchEventType t)
{
    switch (t) {
        case OH_NATIVEXCOMPONENT_DOWN: return 0;
        case OH_NATIVEXCOMPONENT_MOVE: return 1;
        case OH_NATIVEXCOMPONENT_UP: return 2;
        default: return 3;
    }
}

void OnXcSurfaceCreated(OH_NativeXComponent *component, void *window)
{
    if (!component || !window) return;
    uint64_t w = 0, h = 0;
    if (OH_NativeXComponent_GetXComponentSize(component, window, &w, &h) == OH_NATIVEXCOMPONENT_RESULT_SUCCESS &&
        w > 0 && h > 0) {
        g_xcSurfaceW.store(w, std::memory_order_release);
        g_xcSurfaceH.store(h, std::memory_order_release);
    }
    OH_NativeXComponent_ExpectedRateRange range {120, 120, 120};
    (void)OH_NativeXComponent_SetExpectedFrameRateRange(component, &range);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad",
        "OH_NativeXComponent created size=%{public}llux%{public}llu expectedHz=120",
        static_cast<unsigned long long>(w), static_cast<unsigned long long>(h));
}

void OnXcSurfaceChanged(OH_NativeXComponent *component, void *window)
{
    if (!component || !window) return;
    uint64_t w = 0, h = 0;
    if (OH_NativeXComponent_GetXComponentSize(component, window, &w, &h) == OH_NATIVEXCOMPONENT_RESULT_SUCCESS &&
        w > 0 && h > 0) {
        g_xcSurfaceW.store(w, std::memory_order_release);
        g_xcSurfaceH.store(h, std::memory_order_release);
    }
}

void OnXcSurfaceDestroyed(OH_NativeXComponent *, void *)
{
    for (int32_t &s : g_xcFingerSlots) s = -1;
}

void OnXcDispatchTouchEvent(OH_NativeXComponent *component, void *window)
{
    SimTouchCFn touchFn = g_simTouchFn.load(std::memory_order_acquire);
    if (!touchFn || !component || !window) return;
    OH_NativeXComponent_TouchEvent ev {};
    if (OH_NativeXComponent_GetTouchEvent(component, window, &ev) != OH_NATIVEXCOMPONENT_RESULT_SUCCESS) {
        return;
    }
    const float w = static_cast<float>(std::max<uint64_t>(1, g_xcSurfaceW.load(std::memory_order_acquire)));
    const float h = static_cast<float>(std::max<uint64_t>(1, g_xcSurfaceH.load(std::memory_order_acquire)));
    const uint64_t evTs = ev.timeStamp > 0 ? static_cast<uint64_t>(ev.timeStamp) : 0ULL;

    auto dispatchOne = [&](int32_t id, OH_NativeXComponent_TouchEventType type, float x, float y, uint64_t ts) {
        if (type == OH_NATIVEXCOMPONENT_UNKNOWN) return;
        const uint32_t phase = MapXcTouchPhase(type);
        const int32_t slot = AllocXcFingerSlot(id, phase == 0 || phase == 1);
        if (slot < 0) return;
        float nx = std::max(0.0f, std::min(1.0f, x / w));
        float ny = std::max(0.0f, std::min(1.0f, y / h));
        bool duoActive = false;
        float outX = nx, outY = ny;
        if (auto rectFn = g_duoTouchRectFn.load(std::memory_order_acquire)) {
            float rect[4] = {0.0f, 0.0f, 1.0f, 1.0f};
            if (rectFn(rect)) {
                duoActive = true;
                const float rw = std::max(0.01f, rect[2] - rect[0]);
                const float rh = std::max(0.01f, rect[3] - rect[1]);
                nx = std::max(0.0f, std::min(1.0f, (nx - rect[0]) / rw));
                ny = std::max(0.0f, std::min(1.0f, (ny - rect[1]) / rh));
                // Undo the renderer's inner-panel UV rotation (same transform as applyRotUv)
                // so screen touches land in portrait digitizer space.
                uint32_t rot = 0;
                if (auto rotFn = g_duoTouchRotFn.load(std::memory_order_acquire)) rot = rotFn() % 360;
                if (rot == 90) { outX = ny; outY = 1.0f - nx; }
                else if (rot == 180) { outX = 1.0f - nx; outY = 1.0f - ny; }
                else if (rot == 270) { outX = 1.0f - ny; outY = nx; }
                else { outX = nx; outY = ny; }
            }
        }
        // backboardd always receives portrait digitizer coordinates; when HarmonyOS
        // rotates the XComponent window into landscape (w > h), rotate touch back
        // 90 degrees into portrait digitizer space so hit-testing stays 1:1.
        // Only skip this when the Duo renderer actually published a touch rect.
        if (!duoActive && w > h) {
            outX = 1.0f - ny;
            outY = nx;
        }
        touchFn(static_cast<uint32_t>(slot), phase, outX, outY, ts);
        if (phase == 2 || phase == 3) {
            ReleaseXcFingerSlot(slot);
        }
    };

    if (ev.numPoints > 0) {
        const uint32_t n = std::min<uint32_t>(ev.numPoints, OH_MAX_TOUCH_POINTS_NUMBER);
        for (uint32_t i = 0; i < n; ++i) {
            const auto &pt = ev.touchPoints[i];
            const uint64_t ptTs = pt.timeStamp > 0 ? static_cast<uint64_t>(pt.timeStamp) : evTs;
            dispatchOne(pt.id, pt.type, pt.x, pt.y, ptTs);
        }
    } else {
        dispatchOne(ev.id, ev.type, ev.x, ev.y, evTs);
    }
}

OH_NativeXComponent_Callback g_xcCallback = {
    OnXcSurfaceCreated,
    OnXcSurfaceChanged,
    OnXcSurfaceDestroyed,
    OnXcDispatchTouchEvent,
};

#ifdef HM_CACHE_SHARDS_HEADER
struct ShardPathQuery {
    const char *library;
    std::string path;
};

int FindShardPath(dl_phdr_info *info, size_t, void *context)
{
    auto &query = *static_cast<ShardPathQuery *>(context);
    const char *name = info->dlpi_name ? info->dlpi_name : "";
    const char *slash = std::strrchr(name, '/');
    if (std::strcmp(slash ? slash + 1 : name, query.library) == 0) {
        query.path = name;
        return 1;
    }
    return 0;
}

bool ReadShardBytes(int fd, uint64_t offset, uint8_t *bytes, size_t size)
{
    while (size) {
        const auto count = pread(fd, bytes, size, static_cast<off_t>(offset));
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) return false;
        bytes += count;
        offset += count;
        size -= count;
    }
    return true;
}

bool MapCacheShards(void *handle, std::string &error)
{
    static bool mapped = false;
    static std::vector<void *> handles;
    if (mapped) return true;
    const auto base = static_cast<uint8_t *>(dlsym(handle, "hm_ios_cache_base"));
    const auto descriptor = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_descriptor"));
    if (!base || !descriptor) {
        error = "cache shard shell symbols are missing";
        return false;
    }
    uint64_t span;
    std::memcpy(&span, descriptor + 24, sizeof(span));
    struct ShardFile {
        std::string library;
        int fd = -1;
        std::string path;
        ~ShardFile() { if (fd >= 0) close(fd); }
    };
    std::vector<ShardFile> shards;
    shards.reserve(sizeof(hmCacheShardRanges) / sizeof(hmCacheShardRanges[0]));
    for (const auto &range : hmCacheShardRanges) {
        if (!range.size || range.cacheOffset % 0x4000 || range.fileOffset % 0x4000 ||
            range.size % 0x4000 || range.cacheOffset > span || range.size > span - range.cacheOffset ||
            range.fileOffset > INT64_MAX || range.size > INT64_MAX - range.fileOffset) {
            error = std::string("invalid cache shard range for ") + range.library;
            return false;
        }
        auto found = shards.begin();
        for (; found != shards.end(); ++found) {
            if (found->library == range.library) break;
        }
        if (found == shards.end()) {
            dlerror();
            void *shardHandle = dlopen(range.library, RTLD_NOW | RTLD_LOCAL);
            if (!shardHandle) {
                const char *detail = dlerror();
                error = std::string("cache shard dlopen failed for ") + range.library + ": " +
                    (detail ? detail : "unknown");
                return false;
            }
            handles.push_back(shardHandle);
            ShardPathQuery query {range.library, {}};
            dl_iterate_phdr(FindShardPath, &query);
            if (query.path.empty()) {
                error = std::string("cache shard path not found for ") + range.library;
                return false;
            }
            shards.emplace_back();
            found = shards.end() - 1;
            found->library = range.library;
            found->path = std::move(query.path);
            found->fd = open(found->path.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
            if (found->fd < 0) {
                error = std::string("cache shard open failed for ") + found->path + ": " + std::strerror(errno);
                return false;
            }
        }
        auto *destination = base + range.cacheOffset;
        void *result = mmap(destination, range.size, PROT_READ | PROT_EXEC,
            MAP_PRIVATE | MAP_FIXED, found->fd, static_cast<off_t>(range.fileOffset));
        if (result == MAP_FAILED) {
            error = std::string("cache shard mmap failed for ") + range.library + ": " + std::strerror(errno);
            return false;
        }
        if (result != destination) {
            munmap(result, range.size);
            error = "cache shard mmap returned an unexpected address";
            return false;
        }
        uint8_t expected[16];
        if (!ReadShardBytes(found->fd, range.fileOffset, expected, sizeof(expected)) ||
            std::memcmp(destination, expected, sizeof(expected)) != 0) {
            error = std::string("cache shard byte check failed for ") + range.library;
            return false;
        }
    }
    mapped = true;
    return true;
}
#endif

napi_value Load(napi_env env, napi_callback_info info)
{
    size_t argc = 2, size = 0;
    napi_value args[2] {nullptr, nullptr};
    void *mode=nullptr;
    napi_get_cb_info(env, info, &argc, args, nullptr, &mode);
    char name[256] {};
    if (argc < 1 || argc > 2 ||
        napi_get_value_string_utf8(env, args[0], name, sizeof(name), &size) != napi_ok) {
        napi_throw_type_error(env, nullptr, "Expected the ioscache HSP library name or path");
        return nullptr;
    }
    const std::string libSpec(name);
    const bool validSimple = (libSpec == HM_CACHE_LIBRARY_NAME);
    // Allow per-VM flat soname `libhm_ioscache_<4hex>.so` (installed into
    // `/data/storage/el1/bundle/libs/arm64/` without colliding with primary `libhm_ioscache.so`).
    bool validSlotted = false;
    std::string vmSlot;
    const std::string slotPrefix = "libhm_ioscache_";
    if (libSpec.rfind(slotPrefix, 0) == 0 && libSpec.size() == slotPrefix.size() + 4 + 3 &&
        libSpec.compare(libSpec.size() - 3, 3, ".so") == 0) {
        vmSlot = libSpec.substr(slotPrefix.size(), 4);
        validSlotted = true;
        for (char ch : vmSlot) {
            if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) {
                validSlotted = false;
                break;
            }
        }
    }
    if (!validSimple && !validSlotted) {
        napi_throw_type_error(env, nullptr, "Expected the ioscache HSP library name");
        return nullptr;
    }
    if (validSlotted) {
        const std::string cacheMod = "hmc_" + vmSlot;
        setenv("HM_IOSCACHE_MODULE", cacheMod.c_str(), 1);
        setenv("HM_VM_SLOT", vmSlot.c_str(), 1);
    } else {
        setenv("HM_IOSCACHE_MODULE", "ioscache", 1);
        unsetenv("HM_VM_SLOT");
    }
    if (argc >= 2 && args[1]) {
        char systmMod[64] {};
        size_t systmLen = 0;
        if (napi_get_value_string_utf8(env, args[1], systmMod, sizeof(systmMod), &systmLen) == napi_ok &&
            systmLen > 0 && std::strchr(systmMod, '/') == nullptr && std::strstr(systmMod, "..") == nullptr) {
            setenv("HM_IOSSYSTM_MODULE", systmMod, 1);
        }
    }
    dlerror();
    if (!cacheHandle) cacheHandle = dlopen(name, RTLD_NOW | RTLD_GLOBAL);
    if (!cacheHandle) {
        const char *error = dlerror();
        const auto message = std::string("Signed HSP cache dlopen failed: ") + (error ? error : "unknown");
        OH_LOG_Print(LOG_APP, LOG_ERROR, 0x484d, "HarmoniosLoad", "%{public}s", message.c_str());
        napi_throw_error(env, nullptr, message.c_str()); return nullptr;
    }
    Dl_info origin {};
    const auto symbol = dlsym(cacheHandle, "hm_ios_cache_descriptor_end");
    if (symbol) dladdr(symbol, &origin);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad", "Preloaded cache ELF: %{public}s symbol=%{public}p",
        origin.dli_fname ? origin.dli_fname : "unknown", symbol);
#ifdef HM_CACHE_SHARDS_HEADER
    std::string shardError;
    if (!MapCacheShards(cacheHandle, shardError)) {
        OH_LOG_Print(LOG_APP, LOG_ERROR, 0x484d, "HarmoniosLoad", "%{public}s", shardError.c_str());
        napi_throw_error(env, nullptr, shardError.c_str());
        return nullptr;
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad", "Mapped %{public}zu signed cache shard ranges",
        sizeof(hmCacheShardRanges) / sizeof(hmCacheShardRanges[0]));
#endif
    // Guest HAPs carry a module-named target library. Its direct DT_NEEDED
    // dependency pulls in the shared runtime before registering the descriptor
    // through a stable C ABI. The launcher intentionally has no target library.
    dlerror();
    if (!targetHandle) targetHandle = dlopen(HM_TARGET_LIBRARY_NAME, RTLD_NOW | RTLD_LOCAL);
    const void *sessionDescriptor=nullptr;
    if (targetHandle && mode) {
        using Describe = const void *(*)();
        auto describe=reinterpret_cast<Describe>(dlsym(targetHandle,"hm_target_descriptor_v1"));
        if (!describe || !(sessionDescriptor=describe())) {napi_throw_error(env,nullptr,"Target descriptor unavailable");return nullptr;}
    } else if (targetHandle) {
        using RegisterTarget = int (*)();
        dlerror();
        auto registerTarget = reinterpret_cast<RegisterTarget>(dlsym(targetHandle, "hm_target_register_v1"));
        Dl_info targetOrigin {};
        if (registerTarget) dladdr(reinterpret_cast<void *>(registerTarget), &targetOrigin);
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad",
            "Target registration symbol from %{public}s symbol=%{public}p",
            targetOrigin.dli_fname ? targetOrigin.dli_fname : "unknown", registerTarget);
        const int registration = registerTarget ? registerTarget() : -100;
        if (registration != 0) {
            const auto message = std::string("Application AOT target registration failed: ") +
                std::to_string(registration);
            napi_throw_error(env, nullptr, message.c_str());
            return nullptr;
        }
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad", "Registered per-application AOT target");
    } else {
        const char *targetError = dlerror();
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad",
            "No application target loaded: %{public}s", targetError ? targetError : "not present");
    }
    if (!runtimeHandle) runtimeHandle = dlopen(HM_RUNTIME_LIBRARY_NAME, RTLD_NOW | RTLD_LOCAL);
    if (!runtimeHandle) {
        const char *error = dlerror();
        napi_throw_error(env, nullptr, error ? error : "Runtime dlopen failed after HSP preload");
        return nullptr;
    }
    if (auto *sym = dlsym(runtimeHandle, "hm_ios_simulator_touch_c")) {
        g_simTouchFn.store(reinterpret_cast<SimTouchCFn>(sym), std::memory_order_release);
    }
    if (auto *sym = dlsym(runtimeHandle, "hm_iokit_get_duo_touch_rect")) {
        g_duoTouchRectFn.store(reinterpret_cast<DuoTouchRectCFn>(sym), std::memory_order_release);
    }
    if (auto *sym = dlsym(runtimeHandle, "hm_iokit_get_duo_touch_rotation")) {
        g_duoTouchRotFn.store(reinterpret_cast<DuoTouchRotCFn>(sym), std::memory_order_release);
    }
    napi_value exports;
    if (napi_load_module_with_info(env, HM_RUNTIME_LIBRARY_NAME, HM_RUNTIME_MODULE_PATH, &exports) != napi_ok) {
        napi_throw_error(env, nullptr, "Runtime N-API exports could not be loaded from hmruntime HSP"); return nullptr;
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad", "Loaded shared runtime HSP after cache and target preload");
    if (mode) {
        if (!sessionDescriptor) {napi_throw_error(env,nullptr,"Session requires an application target");return nullptr;}
        napi_value loaded,descriptor;
        napi_create_object(env,&loaded);
        napi_create_external(env,const_cast<void *>(sessionDescriptor),nullptr,nullptr,&descriptor);
        napi_set_named_property(env,loaded,"runtime",exports);
        napi_set_named_property(env,loaded,"descriptor",descriptor);
        return loaded;
    }
    return exports;
}

napi_value Probe(napi_env env, napi_callback_info)
{
    // Keep this module independent of the cache ELF so dlerror survives a
    // dependency load failure in the actual runtime module.
    dlerror();
    static void *handle = nullptr;
    if (!handle) handle = dlopen(HM_RUNTIME_LIBRARY_NAME, RTLD_NOW | RTLD_LOCAL);
    const char *message = handle ? "Runtime loaded; native exports unavailable" : dlerror();
    napi_value result;
    napi_create_string_utf8(env, message ? message : "Runtime load failed without dlerror",
        NAPI_AUTO_LENGTH, &result);
    return result;
}

napi_value Init(napi_env env, napi_value exports)
{
    napi_property_descriptor properties[] = {
        {"probeRuntimeLoad", nullptr, Probe, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"loadRuntime", nullptr, Load, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"loadRuntimeSession", nullptr, Load, nullptr, nullptr, nullptr, napi_default, reinterpret_cast<void *>(1)}
    };
    napi_define_properties(env, exports, 3, properties);
    napi_value xcObj = nullptr;
    if (napi_get_named_property(env, exports, OH_NATIVE_XCOMPONENT_OBJ, &xcObj) == napi_ok && xcObj) {
        OH_NativeXComponent *nativeXc = nullptr;
        if (napi_unwrap(env, xcObj, reinterpret_cast<void **>(&nativeXc)) == napi_ok && nativeXc) {
            OH_NativeXComponent_RegisterCallback(nativeXc, &g_xcCallback);
            OH_NativeXComponent_ExpectedRateRange range {120, 120, 120};
            (void)OH_NativeXComponent_SetExpectedFrameRateRange(nativeXc, &range);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosLoad",
                "Registered zero-NAPI OH_NativeXComponent touch + 120Hz callback");
        }
    }
    return exports;
}

napi_module module = {
    .nm_version = 1, .nm_flags = 0, .nm_filename = nullptr,
    .nm_register_func = Init, .nm_modname = "hm_load_probe", .nm_priv = nullptr, .reserved = {0}
};
}

extern "C" __attribute__((constructor)) void RegisterLoadProbe()
{
    napi_module_register(&module);
}
