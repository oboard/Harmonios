#include "audio_kit.h"
#include "cache_image.h"
#include "vpm_hardware_bridge.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstddef>
#include <cstring>
#include <dlfcn.h>
#include <fcntl.h>
#include <mutex>
#include <sys/mman.h>
#include <sys/stat.h>
#include <thread>
#include <unistd.h>
#include <unordered_map>
#include <unordered_set>
#include <vector>
#if defined(__OHOS__)
#include <ohaudio/native_audio_session_manager.h>
#elif defined(__ANDROID__)
#include <aaudio/AAudio.h>
#endif

#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
namespace hm::probe::kits {
namespace {

struct OhAudioBackend {
    std::once_flag initOnce;
    using GetAudioSessionMgrFn = int32_t (*)(void **mgr);
    using ActivateAudioSessionFn = int32_t (*)(void *mgr, const void *strategy);
    using DeactivateAudioSessionFn = int32_t (*)(void *mgr);
    using AudioBuilderCreateFn = int32_t (*)(void **builder, int32_t type);
    using AudioBuilderDestroyFn = int32_t (*)(void *builder);
    using AudioBuilderSetIntFn = int32_t (*)(void *builder, int32_t value);
    using AudioWriteDataCb = int32_t (*)(void *renderer, void *userData, void *audioData, int32_t audioDataSize);
    using AudioBuilderSetWriteCbFn = int32_t (*)(void *builder, AudioWriteDataCb callback, void *userData);
    using AudioBuilderGenRendererFn = int32_t (*)(void *builder, void **renderer);
    using AudioRendererCtrlFn = int32_t (*)(void *renderer);

    GetAudioSessionMgrFn getAudioSessionMgr = nullptr;
    ActivateAudioSessionFn activateAudioSession = nullptr;
    DeactivateAudioSessionFn deactivateAudioSession = nullptr;
    AudioBuilderCreateFn audioBuilderCreate = nullptr;
    AudioBuilderDestroyFn audioBuilderDestroy = nullptr;
    AudioBuilderSetIntFn audioBuilderSetRate = nullptr;
    AudioBuilderSetIntFn audioBuilderSetChannels = nullptr;
    AudioBuilderSetIntFn audioBuilderSetFormat = nullptr;
    AudioBuilderSetIntFn audioBuilderSetRendererInfo = nullptr;
    AudioBuilderSetIntFn audioBuilderSetLatencyMode = nullptr;
    AudioBuilderSetWriteCbFn audioBuilderSetWriteCb = nullptr;
    AudioBuilderGenRendererFn audioBuilderGenRenderer = nullptr;
    AudioRendererCtrlFn audioRendererStart = nullptr;
    AudioRendererCtrlFn audioRendererStop = nullptr;
    AudioRendererCtrlFn audioRendererPause = nullptr;
    AudioRendererCtrlFn audioRendererRelease = nullptr;
    void *audioSessionMgr = nullptr;

    void EnsureLoaded()
    {
        std::call_once(initOnce, [this]() {
#if defined(__ANDROID__)
            static struct AAudioShim {
                using CreateBuilderFn = aaudio_result_t (*)(AAudioStreamBuilder **);
                using DeleteBuilderFn = aaudio_result_t (*)(AAudioStreamBuilder *);
                using SetIntFn = void (*)(AAudioStreamBuilder *, int32_t);
                using SetDataCbFn = void (*)(AAudioStreamBuilder *, AAudioStream_dataCallback, void *);
                using OpenStreamFn = aaudio_result_t (*)(AAudioStreamBuilder *, AAudioStream **);
                using StreamCtrlFn = aaudio_result_t (*)(AAudioStream *);
                using GetIntFn = int32_t (*)(AAudioStream *);

                CreateBuilderFn createBuilder = nullptr;
                DeleteBuilderFn deleteBuilder = nullptr;
                SetIntFn setDirection = nullptr;
                SetIntFn setSampleRate = nullptr;
                SetIntFn setChannelCount = nullptr;
                SetIntFn setFormat = nullptr;
                SetIntFn setPerformanceMode = nullptr;
                SetIntFn setUsage = nullptr;
                SetDataCbFn setDataCb = nullptr;
                OpenStreamFn openStream = nullptr;
                StreamCtrlFn requestStart = nullptr;
                StreamCtrlFn requestPause = nullptr;
                StreamCtrlFn requestStop = nullptr;
                StreamCtrlFn closeStream = nullptr;
                GetIntFn getChannelCount = nullptr;

                struct BuilderState {
                    int32_t rate = 48000;
                    int32_t channels = 2;
                    AudioWriteDataCb cb = nullptr;
                    void *userData = nullptr;
                };
                struct StreamState {
                    AAudioStream *stream = nullptr;
                    AudioWriteDataCb cb = nullptr;
                    void *userData = nullptr;
                    int32_t channels = 2;
                };

                static aaudio_data_callback_result_t DataCallback(
                    AAudioStream *, void *userData, void *audioData, int32_t numFrames)
                {
                    auto *st = static_cast<StreamState *>(userData);
                    if (!st || !audioData || numFrames <= 0) {
                        return AAUDIO_CALLBACK_RESULT_CONTINUE;
                    }
                    const int32_t byteCount = numFrames * st->channels * 2; // PCM S16LE
                    if (st->cb) {
                        st->cb(st, st->userData, audioData, byteCount);
                    } else {
                        std::memset(audioData, 0, static_cast<size_t>(byteCount));
                    }
                    return AAUDIO_CALLBACK_RESULT_CONTINUE;
                }
            } sAAudio;

            if (void *h = dlopen("libaaudio.so", RTLD_LAZY | RTLD_LOCAL)) {
                sAAudio.createBuilder = reinterpret_cast<AAudioShim::CreateBuilderFn>(dlsym(h, "AAudio_createStreamBuilder"));
                sAAudio.deleteBuilder = reinterpret_cast<AAudioShim::DeleteBuilderFn>(dlsym(h, "AAudioStreamBuilder_delete"));
                sAAudio.setDirection = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setDirection"));
                sAAudio.setSampleRate = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setSampleRate"));
                sAAudio.setChannelCount = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setChannelCount"));
                sAAudio.setFormat = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setFormat"));
                sAAudio.setPerformanceMode = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setPerformanceMode"));
                sAAudio.setUsage = reinterpret_cast<AAudioShim::SetIntFn>(dlsym(h, "AAudioStreamBuilder_setUsage"));
                sAAudio.setDataCb = reinterpret_cast<AAudioShim::SetDataCbFn>(dlsym(h, "AAudioStreamBuilder_setDataCallback"));
                sAAudio.openStream = reinterpret_cast<AAudioShim::OpenStreamFn>(dlsym(h, "AAudioStreamBuilder_openStream"));
                sAAudio.requestStart = reinterpret_cast<AAudioShim::StreamCtrlFn>(dlsym(h, "AAudioStream_requestStart"));
                sAAudio.requestPause = reinterpret_cast<AAudioShim::StreamCtrlFn>(dlsym(h, "AAudioStream_requestPause"));
                sAAudio.requestStop = reinterpret_cast<AAudioShim::StreamCtrlFn>(dlsym(h, "AAudioStream_requestStop"));
                sAAudio.closeStream = reinterpret_cast<AAudioShim::StreamCtrlFn>(dlsym(h, "AAudioStream_close"));
                sAAudio.getChannelCount = reinterpret_cast<AAudioShim::GetIntFn>(dlsym(h, "AAudioStream_getChannelCount"));

                if (sAAudio.createBuilder && sAAudio.openStream && sAAudio.requestStart && sAAudio.closeStream) {
                    audioBuilderCreate = [](void **out, int32_t) -> int32_t {
                        if (!out) return -1;
                        *out = new AAudioShim::BuilderState();
                        return 0;
                    };
                    audioBuilderDestroy = [](void *builder) -> int32_t {
                        delete static_cast<AAudioShim::BuilderState *>(builder);
                        return 0;
                    };
                    audioBuilderSetRate = [](void *builder, int32_t rate) -> int32_t {
                        if (builder && rate >= 8000) static_cast<AAudioShim::BuilderState *>(builder)->rate = rate;
                        return 0;
                    };
                    audioBuilderSetChannels = [](void *builder, int32_t ch) -> int32_t {
                        if (builder && ch >= 1) static_cast<AAudioShim::BuilderState *>(builder)->channels = ch;
                        return 0;
                    };
                    audioBuilderSetFormat = [](void *, int32_t) -> int32_t { return 0; };
                    audioBuilderSetRendererInfo = [](void *, int32_t) -> int32_t { return 0; };
                    audioBuilderSetLatencyMode = [](void *, int32_t) -> int32_t { return 0; };
                    audioBuilderSetWriteCb = [](void *builder, AudioWriteDataCb cb, void *userData) -> int32_t {
                        if (!builder) return -1;
                        auto *bs = static_cast<AAudioShim::BuilderState *>(builder);
                        bs->cb = cb;
                        bs->userData = userData;
                        return 0;
                    };
                    audioBuilderGenRenderer = [](void *builder, void **out) -> int32_t {
                        if (!builder || !out) return -1;
                        auto *bs = static_cast<AAudioShim::BuilderState *>(builder);
                        AAudioStreamBuilder *ab = nullptr;
                        if (sAAudio.createBuilder(&ab) != AAUDIO_OK || !ab) return -1;
                        auto *st = new AAudioShim::StreamState();
                        st->cb = bs->cb;
                        st->userData = bs->userData;
                        st->channels = bs->channels > 0 ? bs->channels : 2;
                        if (sAAudio.setDirection) sAAudio.setDirection(ab, AAUDIO_DIRECTION_OUTPUT);
                        if (sAAudio.setSampleRate) sAAudio.setSampleRate(ab, bs->rate);
                        if (sAAudio.setChannelCount) sAAudio.setChannelCount(ab, st->channels);
                        if (sAAudio.setFormat) sAAudio.setFormat(ab, AAUDIO_FORMAT_PCM_I16);
                        if (sAAudio.setPerformanceMode) sAAudio.setPerformanceMode(ab, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
                        if (sAAudio.setUsage) sAAudio.setUsage(ab, AAUDIO_USAGE_MEDIA);
                        if (sAAudio.setDataCb) sAAudio.setDataCb(ab, &AAudioShim::DataCallback, st);
                        AAudioStream *stream = nullptr;
                        const aaudio_result_t rc = sAAudio.openStream(ab, &stream);
                        if (sAAudio.deleteBuilder) sAAudio.deleteBuilder(ab);
                        if (rc != AAUDIO_OK || !stream) {
                            delete st;
                            return static_cast<int32_t>(rc);
                        }
                        if (sAAudio.getChannelCount) {
                            const int32_t actualCh = sAAudio.getChannelCount(stream);
                            if (actualCh >= 1) st->channels = actualCh;
                        }
                        st->stream = stream;
                        *out = st;
                        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                            "AAudio output stream opened rate=%d ch=%d", bs->rate, st->channels);
                        return 0;
                    };
                    audioRendererStart = [](void *renderer) -> int32_t {
                        auto *st = static_cast<AAudioShim::StreamState *>(renderer);
                        return (st && st->stream && sAAudio.requestStart) ? static_cast<int32_t>(sAAudio.requestStart(st->stream)) : -1;
                    };
                    audioRendererPause = [](void *renderer) -> int32_t {
                        auto *st = static_cast<AAudioShim::StreamState *>(renderer);
                        return (st && st->stream && sAAudio.requestPause) ? static_cast<int32_t>(sAAudio.requestPause(st->stream)) : -1;
                    };
                    audioRendererStop = [](void *renderer) -> int32_t {
                        auto *st = static_cast<AAudioShim::StreamState *>(renderer);
                        return (st && st->stream && sAAudio.requestStop) ? static_cast<int32_t>(sAAudio.requestStop(st->stream)) : -1;
                    };
                    audioRendererRelease = [](void *renderer) -> int32_t {
                        auto *st = static_cast<AAudioShim::StreamState *>(renderer);
                        if (!st) return 0;
                        if (st->stream && sAAudio.closeStream) sAAudio.closeStream(st->stream);
                        delete st;
                        return 0;
                    };
                }
            }
#else
            if (void *h = dlopen("libohaudio.so", RTLD_LAZY | RTLD_LOCAL)) {
                getAudioSessionMgr = reinterpret_cast<GetAudioSessionMgrFn>(
                    dlsym(h, "OH_AudioManager_GetAudioSessionManager"));
                activateAudioSession = reinterpret_cast<ActivateAudioSessionFn>(
                    dlsym(h, "OH_AudioSessionManager_ActivateAudioSession"));
                deactivateAudioSession = reinterpret_cast<DeactivateAudioSessionFn>(
                    dlsym(h, "OH_AudioSessionManager_DeactivateAudioSession"));
                audioBuilderCreate = reinterpret_cast<AudioBuilderCreateFn>(
                    dlsym(h, "OH_AudioStreamBuilder_Create"));
                audioBuilderDestroy = reinterpret_cast<AudioBuilderDestroyFn>(
                    dlsym(h, "OH_AudioStreamBuilder_Destroy"));
                audioBuilderSetRate = reinterpret_cast<AudioBuilderSetIntFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetSamplingRate"));
                audioBuilderSetChannels = reinterpret_cast<AudioBuilderSetIntFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetChannelCount"));
                audioBuilderSetFormat = reinterpret_cast<AudioBuilderSetIntFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetSampleFormat"));
                audioBuilderSetRendererInfo = reinterpret_cast<AudioBuilderSetIntFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetRendererInfo"));
                audioBuilderSetLatencyMode = reinterpret_cast<AudioBuilderSetIntFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetLatencyMode"));
                audioBuilderSetWriteCb = reinterpret_cast<AudioBuilderSetWriteCbFn>(
                    dlsym(h, "OH_AudioStreamBuilder_SetRendererWriteDataCallback"));
                audioBuilderGenRenderer = reinterpret_cast<AudioBuilderGenRendererFn>(
                    dlsym(h, "OH_AudioStreamBuilder_GenerateRenderer"));
                audioRendererStart = reinterpret_cast<AudioRendererCtrlFn>(
                    dlsym(h, "OH_AudioRenderer_Start"));
                audioRendererStop = reinterpret_cast<AudioRendererCtrlFn>(
                    dlsym(h, "OH_AudioRenderer_Stop"));
                audioRendererPause = reinterpret_cast<AudioRendererCtrlFn>(
                    dlsym(h, "OH_AudioRenderer_Pause"));
                audioRendererRelease = reinterpret_cast<AudioRendererCtrlFn>(
                    dlsym(h, "OH_AudioRenderer_Release"));
            }
#endif
        });
    }

    bool SetAudioSessionActive(bool active)
    {
        EnsureLoaded();
        if (!getAudioSessionMgr || !activateAudioSession || !deactivateAudioSession) return true;
        if (!audioSessionMgr) {
            void *mgr = nullptr;
            if (getAudioSessionMgr(&mgr) == 0 && mgr) audioSessionMgr = mgr;
        }
        if (!audioSessionMgr) return true;
#if defined(__OHOS__)
        static bool sessionActivated = false;
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "SetAudioSessionActive active=%{public}d was=%{public}d", active ? 1 : 0, sessionActivated ? 1 : 0);
        if (active) {
            if (!sessionActivated) {
                OH_AudioSession_Strategy strategy {};
                strategy.concurrencyMode = CONCURRENCY_MIX_WITH_OTHERS;
                activateAudioSession(audioSessionMgr, &strategy);
                sessionActivated = true;
            }
        } else if (sessionActivated) {
            deactivateAudioSession(audioSessionMgr);
            sessionActivated = false;
        }
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "SetAudioSessionActive done active=%{public}d", active ? 1 : 0);
#else
        (void)active;
#endif
        return true;
    }
};

OhAudioBackend &AudioBackend()
{
    static OhAudioBackend b;
    return b;
}

struct CaAudioComponentDescription;

using OrigFindNextFn = void *(*)(void *, const CaAudioComponentDescription *);
using OrigInstanceNewFn = int32_t (*)(void *, void **);
using OrigInstanceDisposeFn = int32_t (*)(void *);
using OrigSetPropFn = int32_t (*)(void *, uint32_t, uint32_t, uint32_t, const void *, uint32_t);
using OrigGetPropFn = int32_t (*)(void *, uint32_t, uint32_t, uint32_t, void *, uint32_t *);
using OrigGetPropInfoFn = int32_t (*)(void *, uint32_t, uint32_t, uint32_t, uint32_t *, uint8_t *);
using OrigAddListenerFn = int32_t (*)(void *, uint32_t, void *, void *);
using OrigRemoveListenerFn = int32_t (*)(void *, uint32_t, void *, void *);
using OrigUnitCtrlFn = int32_t (*)(void *);
using OrigUnitResetFn = int32_t (*)(void *, uint32_t, uint32_t);

struct AudioGuestState {
    bool sessionInstalled = false;
    bool engineInstalled = false;
    bool avAudioPlayerInstalled = false;
    bool audioUnitGotPatched = false;
    void *stubAudioSession = nullptr;
    void *stubAudioSessionDelegate = nullptr;
    void *stubAudioRoute = nullptr;
    void *cachedAudioFormat = nullptr;
    OrigFindNextFn origAudioCompFindNext = nullptr;
    OrigInstanceNewFn origAudioCompNew = nullptr;
    OrigInstanceDisposeFn origAudioCompDispose = nullptr;
    OrigSetPropFn origAudioUnitSetProp = nullptr;
    OrigGetPropFn origAudioUnitGetProp = nullptr;
    OrigGetPropInfoFn origAudioUnitGetPropInfo = nullptr;
    OrigAddListenerFn origAudioUnitAddListener = nullptr;
    OrigRemoveListenerFn origAudioUnitRemoveListener = nullptr;
    OrigUnitCtrlFn origAudioUnitInit = nullptr;
    OrigUnitCtrlFn origAudioUnitUninit = nullptr;
    OrigUnitResetFn origAudioUnitReset = nullptr;
    OrigUnitCtrlFn origAudioOutputStart = nullptr;
    OrigUnitCtrlFn origAudioOutputStop = nullptr;
};

PerGuestState<AudioGuestState> gAudioGuest;


bool HookAudioSessionSetActive(void *, void *, bool active, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return AudioBackend().SetAudioSessionActive(active);
}

bool HookAudioSessionSetActiveOpts(void *, void *, bool active, uint64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return AudioBackend().SetAudioSessionActive(active);
}

bool HookAudioSessionSetCategory1(void *, void *, void *, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetCategory2(void *, void *, void *, uint64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetCategory3(void *, void *, void *, void *, uint64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetCategory4(void *, void *, void *, void *, uint64_t, uint64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetMode(void *, void *, void *, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionOverridePort(void *, void *, uint64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetDoubleErr(void *, void *, double, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetIntErr(void *, void *, int64_t, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

bool HookAudioSessionSetBoolErr(void *, void *, bool, void **errorOut)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    return true;
}

void *HookAudioSessionCategory(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return Utf8ToGuestString(calls, "AVAudioSessionCategoryPlayback");
}

void *HookAudioSessionMode(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return Utf8ToGuestString(calls, "AVAudioSessionModeDefault");
}

float HookAudioSessionVolume(void *, void *)
{
    GuestX18Guard guard;
    return 1.0f;
}

double HookAudioSessionSampleRate(void *, void *)
{
    GuestX18Guard guard;
    return 48000.0;
}

double HookAudioSessionBufferDuration(void *, void *)
{
    GuestX18Guard guard;
    return 0.005;
}

int64_t HookAudioSessionChannels(void *, void *)
{
    GuestX18Guard guard;
    return 2;
}

int64_t HookAudioSessionZeroInt(void *, void *)
{
    GuestX18Guard guard;
    return 0;
}

bool HookAudioSessionFalse(void *, void *)
{
    GuestX18Guard guard;
    return false;
}

void *HookAudioSessionEmptyArray(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return CreateGuestEmptyArray(calls);
}

void HookAudioSessionRequestPerm(void *, void *, void *block)
{
    GuestX18Guard guard;
    const bool granted = hm_vpm_hw_is_mic_permission_granted();
    if (block) {
        using PermBlock = void (*)(void *, bool);
        struct BlockLit { void *isa; int32_t flags; int32_t reserved; void *invoke; };
        auto *lit = reinterpret_cast<BlockLit *>(block);
        if (lit && lit->invoke) {
            reinterpret_cast<PermBlock>(hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke)))(block, granted);
        }
    }
}

int64_t HookAudioSessionRecordPermission(void *, void *)
{
    GuestX18Guard guard;
    // AVAudioSessionRecordPermissionGranted = 'grnt' (0x67726e74)
    // AVAudioSessionRecordPermissionDenied  = 'deny' (0x64656e79)
    return hm_vpm_hw_is_mic_permission_granted() ? 0x67726e74LL : 0x64656e79LL;
}

bool HookAudioSessionInputAvailable(void *, void *)
{
    GuestX18Guard guard;
    return hm_vpm_hw_is_mic_permission_granted();
}

int64_t HookAudioSessionInputChannels(void *, void *)
{
    GuestX18Guard guard;
    return hm_vpm_hw_is_mic_permission_granted() ? 1 : 0;
}

bool HookAudioSessionIsKindOfClass(void *, void *, void *cls)
{
    GuestX18Guard guard;
    if (!cls) return false;
    GuestSceneCalls calls;
    void *avCls = calls.getClass("AVAudioSession");
    void *nsCls = calls.getClass("NSObject");
    return cls == avCls || cls == nsCls;
}

void *HookAudioRouteEmptyArray(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return CreateGuestEmptyArray(calls);
}

void *HookAudioStubInit(void *self, void *)
{
    return self;
}

void *EnsureStubAudioRoute(GuestSceneCalls &calls)
{
    auto &ag = gAudioGuest.current();
    if (ag.stubAudioRoute) return ag.stubAudioRoute;
    void *cls = calls.getClass("HMStubAudioSessionRoute");
    if (!cls) {
        using AllocClsFn = void *(*)(void *, const char *, size_t);
        using AddMethodFn = bool (*)(void *, void *, void *, const char *);
        using RegClsFn = void (*)(void *);
        const auto allocCls = reinterpret_cast<AllocClsFn>(GuestObjcRuntimeSymbol("_objc_allocateClassPair"));
        const auto addMethod = reinterpret_cast<AddMethodFn>(GuestObjcRuntimeSymbol("_class_addMethod"));
        const auto regCls = reinterpret_cast<RegClsFn>(GuestObjcRuntimeSymbol("_objc_registerClassPair"));
        if (!allocCls || !addMethod || !regCls) return nullptr;
        void *routeSuper = calls.getClass("AVAudioSessionRouteDescription");
        if (!routeSuper) routeSuper = calls.getClass("NSObject");
        cls = allocCls(routeSuper, "HMStubAudioSessionRoute", 0);
        if (!cls) return nullptr;
        addMethod(cls, calls.selector("init"), reinterpret_cast<void *>(&HookAudioStubInit), "@@:");
        addMethod(cls, calls.selector("inputs"), reinterpret_cast<void *>(&HookAudioRouteEmptyArray), "@@:");
        addMethod(cls, calls.selector("outputs"), reinterpret_cast<void *>(&HookAudioRouteEmptyArray), "@@:");
        regCls(cls);
    }
    void *obj = calls.callObject(calls.callObject(cls, "alloc"), "init");
    if (obj) calls.callObject(obj, "retain");
    ag.stubAudioRoute = obj;
    return obj;
}

void *HookAudioSessionCurrentRoute(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return EnsureStubAudioRoute(calls);
}

void HookAudioSessionSetDelegate(void *, void *, void *delegate)
{
    GuestX18Guard guard;
    gAudioGuest.current().stubAudioSessionDelegate = delegate;
}

void *HookAudioSessionDelegate(void *, void *)
{
    GuestX18Guard guard;
    return gAudioGuest.current().stubAudioSessionDelegate;
}

uint32_t HookAudioSessionOpaqueSessionID(void *, void *)
{
    return 1u;
}

bool HookAudioSessionTrue(void *, void *)
{
    return true;
}

float HookAudioSessionZeroFloat(void *, void *)
{
    return 0.0f;
}

void *HookAudioSessionSharedInstance(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    auto &ag = gAudioGuest.current();
    if (ag.stubAudioSession) return ag.stubAudioSession;
    EnsureStubAudioRoute(calls);
    void *cls = calls.getClass("HMStubAudioSession");
    if (!cls) {
        using AllocClsFn = void *(*)(void *, const char *, size_t);
        using AddMethodFn = bool (*)(void *, void *, void *, const char *);
        using RegClsFn = void (*)(void *);
        const auto allocCls = reinterpret_cast<AllocClsFn>(GuestObjcRuntimeSymbol("_objc_allocateClassPair"));
        const auto addMethod = reinterpret_cast<AddMethodFn>(GuestObjcRuntimeSymbol("_class_addMethod"));
        const auto regCls = reinterpret_cast<RegClsFn>(GuestObjcRuntimeSymbol("_objc_registerClassPair"));
        if (!allocCls || !addMethod || !regCls) return nullptr;
        void *sessionSuper = calls.getClass("AVAudioSession");
        if (!sessionSuper) sessionSuper = calls.getClass("NSObject");
        cls = allocCls(sessionSuper, "HMStubAudioSession", 0);
        if (!cls) return nullptr;
        addMethod(cls, calls.selector("init"), reinterpret_cast<void *>(&HookAudioStubInit), "@@:");
        addMethod(cls, calls.selector("isKindOfClass:"), reinterpret_cast<void *>(&HookAudioSessionIsKindOfClass), "B@:#");
        addMethod(cls, calls.selector("setActive:error:"), reinterpret_cast<void *>(&HookAudioSessionSetActive), "B@:B^@");
        addMethod(cls, calls.selector("setActive:withOptions:error:"), reinterpret_cast<void *>(&HookAudioSessionSetActiveOpts), "B@:BQ^@");
        addMethod(cls, calls.selector("setCategory:error:"), reinterpret_cast<void *>(&HookAudioSessionSetCategory1), "B@:@^@");
        addMethod(cls, calls.selector("setCategory:withOptions:error:"), reinterpret_cast<void *>(&HookAudioSessionSetCategory2), "B@:@Q^@");
        addMethod(cls, calls.selector("setCategory:mode:options:error:"), reinterpret_cast<void *>(&HookAudioSessionSetCategory3), "B@:@@Q^@");
        addMethod(cls, calls.selector("setCategory:mode:routeSharingPolicy:options:error:"), reinterpret_cast<void *>(&HookAudioSessionSetCategory4), "B@:@@QQ^@");
        addMethod(cls, calls.selector("setMode:error:"), reinterpret_cast<void *>(&HookAudioSessionSetMode), "B@:@^@");
        addMethod(cls, calls.selector("overrideOutputAudioPort:error:"), reinterpret_cast<void *>(&HookAudioSessionOverridePort), "B@:Q^@");
        addMethod(cls, calls.selector("setPreferredSampleRate:error:"), reinterpret_cast<void *>(&HookAudioSessionSetDoubleErr), "B@:d^@");
        addMethod(cls, calls.selector("setPreferredIOBufferDuration:error:"), reinterpret_cast<void *>(&HookAudioSessionSetDoubleErr), "B@:d^@");
        addMethod(cls, calls.selector("setPreferredOutputNumberOfChannels:error:"), reinterpret_cast<void *>(&HookAudioSessionSetIntErr), "B@:q^@");
        addMethod(cls, calls.selector("setPreferredInputNumberOfChannels:error:"), reinterpret_cast<void *>(&HookAudioSessionSetIntErr), "B@:q^@");
        addMethod(cls, calls.selector("setAllowHapticsAndSystemSoundsDuringRecording:error:"), reinterpret_cast<void *>(&HookAudioSessionSetBoolErr), "B@:B^@");
        addMethod(cls, calls.selector("setPrefersNoInterruptionsFromSystemAlerts:error:"), reinterpret_cast<void *>(&HookAudioSessionSetBoolErr), "B@:B^@");
        addMethod(cls, calls.selector("category"), reinterpret_cast<void *>(&HookAudioSessionCategory), "@@:");
        addMethod(cls, calls.selector("mode"), reinterpret_cast<void *>(&HookAudioSessionMode), "@@:");
        addMethod(cls, calls.selector("categoryOptions"), reinterpret_cast<void *>(&HookAudioSessionZeroInt), "Q@:");
        addMethod(cls, calls.selector("routeSharingPolicy"), reinterpret_cast<void *>(&HookAudioSessionZeroInt), "Q@:");
        addMethod(cls, calls.selector("recordPermission"), reinterpret_cast<void *>(&HookAudioSessionRecordPermission), "Q@:");
        addMethod(cls, calls.selector("outputVolume"), reinterpret_cast<void *>(&HookAudioSessionVolume), "f@:");
        addMethod(cls, calls.selector("sampleRate"), reinterpret_cast<void *>(&HookAudioSessionSampleRate), "d@:");
        addMethod(cls, calls.selector("preferredSampleRate"), reinterpret_cast<void *>(&HookAudioSessionSampleRate), "d@:");
        addMethod(cls, calls.selector("IOBufferDuration"), reinterpret_cast<void *>(&HookAudioSessionBufferDuration), "d@:");
        addMethod(cls, calls.selector("preferredIOBufferDuration"), reinterpret_cast<void *>(&HookAudioSessionBufferDuration), "d@:");
        addMethod(cls, calls.selector("outputLatency"), reinterpret_cast<void *>(&HookAudioSessionBufferDuration), "d@:");
        addMethod(cls, calls.selector("inputLatency"), reinterpret_cast<void *>(&HookAudioSessionBufferDuration), "d@:");
        addMethod(cls, calls.selector("outputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionChannels), "q@:");
        addMethod(cls, calls.selector("maximumOutputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionChannels), "q@:");
        addMethod(cls, calls.selector("preferredOutputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionChannels), "q@:");
        addMethod(cls, calls.selector("inputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionInputChannels), "q@:");
        addMethod(cls, calls.selector("maximumInputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionInputChannels), "q@:");
        addMethod(cls, calls.selector("isOtherAudioPlaying"), reinterpret_cast<void *>(&HookAudioSessionFalse), "B@:");
        addMethod(cls, calls.selector("secondaryAudioShouldBeSilencedHint"), reinterpret_cast<void *>(&HookAudioSessionFalse), "B@:");
        addMethod(cls, calls.selector("isInputAvailable"), reinterpret_cast<void *>(&HookAudioSessionInputAvailable), "B@:");
        addMethod(cls, calls.selector("availableCategories"), reinterpret_cast<void *>(&HookAudioSessionEmptyArray), "@@:");
        addMethod(cls, calls.selector("availableModes"), reinterpret_cast<void *>(&HookAudioSessionEmptyArray), "@@:");
        addMethod(cls, calls.selector("availableInputs"), reinterpret_cast<void *>(&HookAudioSessionEmptyArray), "@@:");
        addMethod(cls, calls.selector("currentRoute"), reinterpret_cast<void *>(&HookAudioSessionCurrentRoute), "@@:");
        addMethod(cls, calls.selector("requestRecordPermission:"), reinterpret_cast<void *>(&HookAudioSessionRequestPerm), "v@:@?");
        addMethod(cls, calls.selector("setDelegate:"), reinterpret_cast<void *>(&HookAudioSessionSetDelegate), "v@:@");
        addMethod(cls, calls.selector("delegate"), reinterpret_cast<void *>(&HookAudioSessionDelegate), "@@:");
        addMethod(cls, calls.selector("inputIsAvailable"), reinterpret_cast<void *>(&HookAudioSessionInputAvailable), "B@:");
        addMethod(cls, calls.selector("currentHardwareSampleRate"), reinterpret_cast<void *>(&HookAudioSessionSampleRate), "d@:");
        addMethod(cls, calls.selector("currentHardwareInputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionInputChannels), "q@:");
        addMethod(cls, calls.selector("currentHardwareOutputNumberOfChannels"), reinterpret_cast<void *>(&HookAudioSessionChannels), "q@:");
        addMethod(cls, calls.selector("opaqueSessionID"), reinterpret_cast<void *>(&HookAudioSessionOpaqueSessionID), "I@:");
        addMethod(cls, calls.selector("isActive"), reinterpret_cast<void *>(&HookAudioSessionTrue), "B@:");
        addMethod(cls, calls.selector("isAudioInputAvailable"), reinterpret_cast<void *>(&HookAudioSessionInputAvailable), "B@:");
        addMethod(cls, calls.selector("isInputGainSettable"), reinterpret_cast<void *>(&HookAudioSessionFalse), "B@:");
        addMethod(cls, calls.selector("inputGain"), reinterpret_cast<void *>(&HookAudioSessionZeroFloat), "f@:");
        addMethod(cls, calls.selector("promptStyle"), reinterpret_cast<void *>(&HookAudioSessionZeroInt), "Q@:");
        addMethod(cls, calls.selector("availableOutputs"), reinterpret_cast<void *>(&HookAudioSessionEmptyArray), "@@:");
        addMethod(cls, calls.selector("setAggregatedIOPreference:error:"), reinterpret_cast<void *>(&HookAudioSessionSetIntErr), "B@:Q^@");
        addMethod(cls, calls.selector("sessionCore"), reinterpret_cast<void *>(&HookAudioSessionZeroInt), "@@:");
        addMethod(cls, calls.selector("sessionIDs"), reinterpret_cast<void *>(&HookAudioSessionEmptyArray), "@@:");
        addMethod(cls, calls.selector("setActive:withFlags:error:"), reinterpret_cast<void *>(&HookAudioSessionSetActiveOpts), "B@:BQ^@");
        regCls(cls);
    }
    void *obj = calls.callObject(calls.callObject(cls, "alloc"), "init");
    if (obj) calls.callObject(obj, "retain");
    ag.stubAudioSession = obj;
    return obj;
}



struct AudioEngineBridgeState {
    void *ohRenderer = nullptr;
    void *mainMixer = nullptr;
    void *outputNode = nullptr;
    void *inputNode = nullptr;
    bool running = false;
};

struct AudioNodeBridgeState {
    void *engine = nullptr;
    bool playing = false;
    bool bypass = false;
    float rate = 1.0f;
    float pitch = 0.0f;
    float overlap = 8.0f;
    float globalGain = 0.0f;
    float outputVolume = 1.0f;
};

std::mutex gAudioEngineMutex;
std::unordered_map<void *, AudioEngineBridgeState> gAudioEngines;
std::unordered_map<void *, AudioNodeBridgeState> gAudioNodes;

void *EnsureDefaultAudioFormat(GuestSceneCalls &calls)
{
    auto &ag = gAudioGuest.current();
    if (ag.cachedAudioFormat) return ag.cachedAudioFormat;
    void *cls = calls.getClass("AVAudioFormat");
    if (!cls) return nullptr;
    void *obj = calls.callObject(cls, "alloc");
    if (!obj) return nullptr;
    void *imp = calls.lookup(cls, "initStandardFormatWithSampleRate:channels:");
    if (!imp) return nullptr;
    using Fn = void *(*)(void *, void *, double, uint32_t);
    void *fmt = reinterpret_cast<Fn>(imp)(obj, calls.selector("initStandardFormatWithSampleRate:channels:"), 44100.0, 2);
    if (fmt) {
        calls.callObject(fmt, "retain");
        ag.cachedAudioFormat = fmt;
    }
    return ag.cachedAudioFormat;
}

void *HookAudioEngineInit(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return nullptr;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioEngines[self] = AudioEngineBridgeState {};
    return self;
}

void HookAudioEngineDealloc(void *self, void *)
{
    GuestX18Guard guard;
    void *ohRenderer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        auto it = gAudioEngines.find(self);
        if (it != gAudioEngines.end()) {
            ohRenderer = it->second.ohRenderer;
            gAudioEngines.erase(it);
        }
    }
    if (ohRenderer && AudioBackend().audioRendererRelease) {
        if (AudioBackend().audioRendererStop) AudioBackend().audioRendererStop(ohRenderer);
        AudioBackend().audioRendererRelease(ohRenderer);
    }
    CallNSObjectDealloc(self);
}

void *GetOrCreateEngineNode(void *engine, void *AudioEngineBridgeState::*member, const char *clsName)
{
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        auto &st = gAudioEngines[engine];
        if (st.*member) return st.*member;
    }
    GuestSceneCalls calls;
    void *cls = calls.getClass(clsName);
    if (!cls) return nullptr;
    void *node = calls.callObject(calls.callObject(cls, "alloc"), "init");
    if (!node) return nullptr;
    calls.callObject(node, "retain");
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioEngines[engine].*member = node;
    gAudioNodes[node].engine = engine;
    return node;
}

void *HookAudioEngineMainMixerNode(void *self, void *)
{
    GuestX18Guard guard;
    return GetOrCreateEngineNode(self, &AudioEngineBridgeState::mainMixer, "AVAudioMixerNode");
}

void *HookAudioEngineOutputNode(void *self, void *)
{
    GuestX18Guard guard;
    return GetOrCreateEngineNode(self, &AudioEngineBridgeState::outputNode, "AVAudioOutputNode");
}

void *HookAudioEngineInputNode(void *self, void *)
{
    GuestX18Guard guard;
    return GetOrCreateEngineNode(self, &AudioEngineBridgeState::inputNode, "AVAudioInputNode");
}

void HookAudioEngineAttachNode(void *self, void *, void *node)
{
    GuestX18Guard guard;
    if (!node) return;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[node].engine = self;
}

void HookAudioEngineDetachNode(void *, void *, void *node)
{
    GuestX18Guard guard;
    if (!node) return;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(node);
    if (it != gAudioNodes.end()) it->second.engine = nullptr;
}

void HookAudioEngineConnect(void *, void *, void *, void *, void *) {}
void HookAudioEngineConnectBuses(void *, void *, void *, void *, uint64_t, uint64_t, void *) {}
void HookAudioEngineDisconnect(void *, void *, void *) {}
void HookAudioEngineDisconnectBus(void *, void *, void *, uint64_t) {}

bool HookAudioEngineStart(void *self, void *, void **outError)
{
    GuestX18Guard guard;
    if (outError) *outError = nullptr;
    auto &backend = AudioBackend();
    backend.EnsureLoaded();
    void *renderer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        auto &st = gAudioEngines[self];
        renderer = st.ohRenderer;
        st.running = true;
    }
    if (!renderer && backend.audioBuilderCreate && backend.audioBuilderGenRenderer) {
        void *builder = nullptr;
        if (backend.audioBuilderCreate(&builder, 1 /* AUDIOSTREAM_TYPE_RENDERER */) == 0 && builder) {
            if (backend.audioBuilderSetRate) backend.audioBuilderSetRate(builder, 44100);
            if (backend.audioBuilderSetChannels) backend.audioBuilderSetChannels(builder, 2);
            if (backend.audioBuilderSetFormat) backend.audioBuilderSetFormat(builder, 1 /* S16LE */);
            if (backend.audioBuilderGenRenderer(builder, &renderer) == 0 && renderer) {
                std::lock_guard<std::mutex> lock(gAudioEngineMutex);
                gAudioEngines[self].ohRenderer = renderer;
            }
            if (backend.audioBuilderDestroy) backend.audioBuilderDestroy(builder);
        }
    }
    if (renderer && backend.audioRendererStart) {
        backend.audioRendererStart(renderer);
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
        "AVAudioEngine startAndReturnError: engine=%{public}p ohRenderer=%{public}p", self, renderer);
    return true;
}

void HookAudioEnginePause(void *self, void *)
{
    GuestX18Guard guard;
    void *renderer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        auto &st = gAudioEngines[self];
        st.running = false;
        renderer = st.ohRenderer;
    }
    if (renderer && AudioBackend().audioRendererPause) AudioBackend().audioRendererPause(renderer);
}

void HookAudioEngineStop(void *self, void *)
{
    GuestX18Guard guard;
    void *renderer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        auto &st = gAudioEngines[self];
        st.running = false;
        renderer = st.ohRenderer;
    }
    if (renderer && AudioBackend().audioRendererStop) AudioBackend().audioRendererStop(renderer);
}

bool HookAudioEngineIsRunning(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioEngines.find(self);
    return it != gAudioEngines.end() && it->second.running;
}

void *HookAudioNodeInit(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return nullptr;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self] = AudioNodeBridgeState {};
    return self;
}

void *HookAudioNodeInit1(void *self, void *, uint64_t)
{
    return HookAudioNodeInit(self, nullptr);
}

void *HookAudioNodeInit2(void *self, void *, void *, void *)
{
    return HookAudioNodeInit(self, nullptr);
}

void HookAudioNodeDealloc(void *self, void *)
{
    GuestX18Guard guard;
    {
        std::lock_guard<std::mutex> lock(gAudioEngineMutex);
        gAudioNodes.erase(self);
    }
    CallNSObjectDealloc(self);
}

void *HookAudioNodeFormatForBus(void *, void *, uint64_t)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return EnsureDefaultAudioFormat(calls);
}

void *HookAudioNodeEngine(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.engine : nullptr;
}

void HookAudioPlayerPlay(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].playing = true;
}

void HookAudioPlayerStop(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].playing = false;
}

bool HookAudioPlayerIsPlaying(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() && it->second.playing;
}

void HookAudioPlayerSchedule2(void *, void *, void *, void *handler)
{
    GuestX18Guard guard;
    InvokeVoidBlock(handler);
}

void HookAudioPlayerSchedule3(void *, void *, void *, int64_t, void *handler)
{
    GuestX18Guard guard;
    InvokeVoidBlock(handler);
}

void HookAudioPlayerSchedule4(void *, void *, void *, void *, uint64_t, void *handler)
{
    GuestX18Guard guard;
    InvokeVoidBlock(handler);
}

float HookAudioTimePitchRate(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.rate : 1.0f;
}

void HookAudioTimePitchSetRate(void *self, void *, float rate)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].rate = rate;
}

float HookAudioTimePitchPitch(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.pitch : 0.0f;
}

void HookAudioTimePitchSetPitch(void *self, void *, float pitch)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].pitch = pitch;
}

float HookAudioTimePitchOverlap(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.overlap : 8.0f;
}

void HookAudioTimePitchSetOverlap(void *self, void *, float overlap)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].overlap = overlap;
}

bool HookAudioEffectBypass(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() && it->second.bypass;
}

void HookAudioEffectSetBypass(void *self, void *, bool bypass)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].bypass = bypass;
}

float HookAudioEQGlobalGain(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.globalGain : 0.0f;
}

void HookAudioEQSetGlobalGain(void *self, void *, float gain)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].globalGain = gain;
}

void *HookAudioEQBands(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return CreateGuestEmptyArray(calls);
}

float HookAudioMixerOutputVolume(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    auto it = gAudioNodes.find(self);
    return it != gAudioNodes.end() ? it->second.outputVolume : 1.0f;
}

void HookAudioMixerSetOutputVolume(void *self, void *, float vol)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAudioEngineMutex);
    gAudioNodes[self].outputVolume = vol;
}



// ---------------------------------------------------------------------------
// CoreAudio AudioUnit (RemoteIO) -> HarmonyOS OH_AudioRenderer bridge
// ---------------------------------------------------------------------------

struct CaAudioComponentDescription {
    uint32_t componentType;
    uint32_t componentSubType;
    uint32_t componentManufacturer;
    uint32_t componentFlags;
    uint32_t componentFlagsMask;
};

struct CaAudioStreamBasicDescription {
    double   mSampleRate;
    uint32_t mFormatID;
    uint32_t mFormatFlags;
    uint32_t mBytesPerPacket;
    uint32_t mFramesPerPacket;
    uint32_t mBytesPerFrame;
    uint32_t mChannelsPerFrame;
    uint32_t mBitsPerChannel;
    uint32_t mReserved;
};
static_assert(sizeof(CaAudioStreamBasicDescription) == 40, "ASBD size mismatch");

struct CaSmpteTime {
    int16_t  mSubframes;
    int16_t  mSubframeDivisor;
    uint32_t mCounter;
    uint32_t mType;
    uint32_t mFlags;
    int16_t  mHours;
    int16_t  mMinutes;
    int16_t  mSeconds;
    int16_t  mFrames;
};

struct CaAudioTimeStamp {
    double      mSampleTime;
    uint64_t    mHostTime;
    double      mRateScalar;
    uint64_t    mWordClockTime;
    CaSmpteTime mSMPTETime;
    uint32_t    mFlags;
    uint32_t    mReserved;
};
static_assert(sizeof(CaAudioTimeStamp) == 64, "AudioTimeStamp size mismatch");

struct CaAudioBuffer {
    uint32_t mNumberChannels;
    uint32_t mDataByteSize;
    void    *mData;
};

struct CaAudioBufferList {
    uint32_t      mNumberBuffers;
    CaAudioBuffer mBuffers[2];
};
static_assert(offsetof(CaAudioBufferList, mBuffers) == 8, "AudioBufferList alignment mismatch");

using CaRenderCallbackFn = int32_t (*)(
    void *inRefCon, uint32_t *ioActionFlags, const CaAudioTimeStamp *inTimeStamp,
    uint32_t inBusNumber, uint32_t inNumberFrames, CaAudioBufferList *ioData);

struct CaAURenderCallbackStruct {
    CaRenderCallbackFn inputProc;
    void *inputProcRefCon;
};

constexpr uint32_t kCaAudioUnitTypeOutput = 0x61756f75U;        // 'auou'
constexpr uint32_t kCaAudioFormatLinearPCM = 0x6c70636dU;       // 'lpcm'
constexpr uint32_t kCaFormatFlagIsFloat = 1U << 0;
constexpr uint32_t kCaFormatFlagIsSignedInt = 1U << 2;
constexpr uint32_t kCaFormatFlagIsPacked = 1U << 3;
constexpr uint32_t kCaFormatFlagIsNonInterleaved = 1U << 5;
constexpr uint32_t kCaUnitMagic = 0x484d4155U;                  // 'HMAU'

static void *const kSyntheticRemoteIoComponent = reinterpret_cast<void *>(static_cast<uintptr_t>(0x484d4143ULL));

struct HmAudioUnit {
    uint32_t magic = kCaUnitMagic;
    uint64_t guestBegin = 0;
    CaAudioStreamBasicDescription format {};
    CaRenderCallbackFn renderProc = nullptr;
    void *renderRefCon = nullptr;
    uint32_t maxFramesPerSlice = 4096;
    bool initialized = false;
    bool running = false;
    bool paused = false;
    std::atomic<bool> pumping {false};
    uint64_t sampleTime = 0;
    void *ohRenderer = nullptr;
    int32_t ohRate = 48000;
    int32_t ohChannels = 2;
    int16_t resamplePrev[2] {0, 0};
    double resampleFrac = 0.0;

    std::mutex ringMutex;
    std::condition_variable ioCv;
    std::atomic<bool> ioThreadRunning {false};
    std::atomic<bool> ioThreadStop {false};
    bool ioThreadExited = true;
    std::vector<int16_t> ring;
    size_t ringRead = 0;
    size_t ringWrite = 0;
    size_t ringCount = 0;
    uint64_t pumpedChunks = 0;
    uint64_t writeCallbacks = 0;
    uint64_t underruns = 0;
    size_t lastCallbackSamples = 0;

    HmAudioUnit()
    {
        format.mSampleRate = 44100.0;
        format.mFormatID = kCaAudioFormatLinearPCM;
        format.mFormatFlags = kCaFormatFlagIsSignedInt | kCaFormatFlagIsPacked;
        format.mFramesPerPacket = 1;
        format.mChannelsPerFrame = 2;
        format.mBitsPerChannel = 16;
        format.mBytesPerFrame = 4;
        format.mBytesPerPacket = 4;
        ring.resize(32768 * 2, 0);
    }
};

std::mutex gAudioUnitsMutex;
std::vector<HmAudioUnit *> gAudioUnits;

bool IsHmAudioUnit(void *ptr)
{
    if (!ptr) return false;
    std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
    return std::find(gAudioUnits.begin(), gAudioUnits.end(), static_cast<HmAudioUnit *>(ptr)) != gAudioUnits.end();
}

int32_t OhAudioWriteDataCb(void *, void *userData, void *audioData, int32_t audioDataSize)
{
    auto *unit = static_cast<HmAudioUnit *>(userData);
    if (!unit || !audioData || audioDataSize <= 0) return 0;
    auto *dst = static_cast<int16_t *>(audioData);
    const size_t wantSamples = static_cast<size_t>(audioDataSize) / sizeof(int16_t);
    {
        std::lock_guard<std::mutex> lock(unit->ringMutex);
        ++unit->writeCallbacks;
        unit->lastCallbackSamples = wantSamples;
        const size_t cap = unit->ring.size();
        const size_t avail = std::min(wantSamples, unit->ringCount);
        for (size_t i = 0; i < avail; ++i) {
            dst[i] = unit->ring[unit->ringRead];
            unit->ringRead = (unit->ringRead + 1) % cap;
        }
        unit->ringCount -= avail;
        if (avail < wantSamples) {
            std::memset(dst + avail, 0, (wantSamples - avail) * sizeof(int16_t));
            ++unit->underruns;
        }
    }
    if (unit->ioThreadRunning.load(std::memory_order_acquire)) {
        unit->ioCv.notify_one();
    }
    return 0; // AUDIO_DATA_CALLBACK_RESULT_VALID
}

inline int16_t FloatToS16(float v)
{
    if (!(v == v)) return 0; // NaN guard
    if (v > 1.0f) v = 1.0f;
    else if (v < -1.0f) v = -1.0f;
    return static_cast<int16_t>(v * 32767.0f);
}

void PumpOneAudioUnit(HmAudioUnit *unit, int maxChunks)
{
    if (!unit || !unit->running || !unit->renderProc) return;
    if (unit->pumping.exchange(true, std::memory_order_acquire)) return;
    struct PumpGuard {
        std::atomic<bool> &flag;
        ~PumpGuard() { flag.store(false, std::memory_order_release); }
    } pumpGuard {unit->pumping};
    const uint32_t ch = (unit->format.mChannelsPerFrame == 1) ? 1U : 2U;
    const uint32_t guestRate = unit->format.mSampleRate >= 8000.0 ? static_cast<uint32_t>(unit->format.mSampleRate) : 44100U;
    const uint32_t ohRate = unit->ohRate >= 8000 ? static_cast<uint32_t>(unit->ohRate) : 48000U;
    size_t cbSamples = 0;
    {
        std::lock_guard<std::mutex> lock(unit->ringMutex);
        cbSamples = unit->lastCallbackSamples;
    }
    // Keep ~120ms buffered when driven by the dedicated CoreAudio IOProc guest
    // pthread (or ~140ms on main-thread fallback) at 48 kHz FAST mode (5ms callbacks)
    // so even Boehm GC stop-the-world pauses never underrun the ring buffer.
    const uint64_t targetMs = unit->ioThreadRunning.load(std::memory_order_acquire) ? 120ULL : 140ULL;
    const size_t minMsSamples = static_cast<size_t>((ohRate * targetMs) / 1000ULL) * ch;
    const size_t cbTargetSamples = cbSamples > 0 ? (cbSamples * 2 + 512U * ch) : minMsSamples;
    const size_t targetSamples = std::min<size_t>(
        16384U * ch, std::max<size_t>(minMsSamples, cbTargetSamples));
    // Match iOS RemoteIO ~10.67ms slice (256 frames @ 24kHz, 512 frames @ 44.1/48kHz).
    const uint32_t chunkFrames = (guestRate <= 24000U) ? 256U : 512U;
    const size_t maxOutSamples = static_cast<size_t>(
        (static_cast<uint64_t>(chunkFrames) * ohRate + guestRate - 1) / guestRate + 4) * ch;
    const bool isFloat = (unit->format.mFormatFlags & kCaFormatFlagIsFloat) != 0;
    const bool isNonInterleaved = (unit->format.mFormatFlags & kCaFormatFlagIsNonInterleaved) != 0;
    const uint32_t bits = unit->format.mBitsPerChannel ? unit->format.mBitsPerChannel : 16U;
    const uint32_t sampleBytes = std::max<uint32_t>(2U, bits / 8U);

    static thread_local std::vector<uint8_t> scratchA;
    static thread_local std::vector<uint8_t> scratchB;
    static thread_local std::vector<int16_t> converted;
    static thread_local std::vector<int16_t> resampled;

    for (int iter = 0; iter < maxChunks; ++iter) {
        {
            std::lock_guard<std::mutex> lock(unit->ringMutex);
            if (unit->ringCount >= targetSamples) break;
            if (unit->ring.size() - unit->ringCount < maxOutSamples) break;
        }
        CaAudioBufferList abl {};
        if (isNonInterleaved && ch == 2) {
            const uint32_t planeBytes = chunkFrames * sampleBytes;
            scratchA.assign(planeBytes, 0);
            scratchB.assign(planeBytes, 0);
            abl.mNumberBuffers = 2;
            abl.mBuffers[0] = {1, planeBytes, scratchA.data()};
            abl.mBuffers[1] = {1, planeBytes, scratchB.data()};
        } else {
            const uint32_t bufBytes = chunkFrames * ch * sampleBytes;
            scratchA.assign(bufBytes, 0);
            abl.mNumberBuffers = 1;
            abl.mBuffers[0] = {ch, bufBytes, scratchA.data()};
        }
        uint32_t actionFlags = 0;
        CaAudioTimeStamp ts {};
        ts.mSampleTime = static_cast<double>(unit->sampleTime);
        ts.mRateScalar = 1.0;
        ts.mFlags = 1U; // kAudioTimeStampSampleTimeValid
        const auto proc = reinterpret_cast<CaRenderCallbackFn>(
            hm_pac_strip_instruction(reinterpret_cast<uint64_t>(unit->renderProc)));
        SyncCurrentGuestX18();
        const int32_t status = proc(unit->renderRefCon, &actionFlags, &ts, 0, chunkFrames, &abl);
        unit->sampleTime += chunkFrames;
        if (status != 0) break;

        converted.resize(static_cast<size_t>(chunkFrames) * ch);
        if ((actionFlags & (1U << 4)) != 0) { // kAudioUnitRenderAction_OutputIsSilence
            std::fill(converted.begin(), converted.end(), int16_t(0));
        } else if (isFloat && bits == 32) {
            if (isNonInterleaved && ch == 2 && abl.mNumberBuffers >= 2 && abl.mBuffers[0].mData && abl.mBuffers[1].mData) {
                const auto *l = static_cast<const float *>(abl.mBuffers[0].mData);
                const auto *r = static_cast<const float *>(abl.mBuffers[1].mData);
                for (uint32_t f = 0; f < chunkFrames; ++f) {
                    converted[f * 2] = FloatToS16(l[f]);
                    converted[f * 2 + 1] = FloatToS16(r[f]);
                }
            } else if (abl.mBuffers[0].mData) {
                const auto *src = static_cast<const float *>(abl.mBuffers[0].mData);
                for (size_t i = 0; i < converted.size(); ++i) converted[i] = FloatToS16(src[i]);
            }
        } else if (bits == 16) {
            if (isNonInterleaved && ch == 2 && abl.mNumberBuffers >= 2 && abl.mBuffers[0].mData && abl.mBuffers[1].mData) {
                const auto *l = static_cast<const int16_t *>(abl.mBuffers[0].mData);
                const auto *r = static_cast<const int16_t *>(abl.mBuffers[1].mData);
                for (uint32_t f = 0; f < chunkFrames; ++f) {
                    converted[f * 2] = l[f];
                    converted[f * 2 + 1] = r[f];
                }
            } else if (abl.mBuffers[0].mData) {
                std::memcpy(converted.data(), abl.mBuffers[0].mData, converted.size() * sizeof(int16_t));
            }
        } else if (bits == 32 && !isFloat) {
            // 8.24 fixed-point (kAudioFormatFlagsCanonical) or signed 32-bit PCM
            const int shift = ((unit->format.mFormatFlags >> 7) & 0x3fU) == 24 ? 9 : 16;
            if (isNonInterleaved && ch == 2 && abl.mNumberBuffers >= 2 && abl.mBuffers[0].mData && abl.mBuffers[1].mData) {
                const auto *l = static_cast<const int32_t *>(abl.mBuffers[0].mData);
                const auto *r = static_cast<const int32_t *>(abl.mBuffers[1].mData);
                for (uint32_t f = 0; f < chunkFrames; ++f) {
                    converted[f * 2] = static_cast<int16_t>(std::clamp<int32_t>(l[f] >> shift, -32768, 32767));
                    converted[f * 2 + 1] = static_cast<int16_t>(std::clamp<int32_t>(r[f] >> shift, -32768, 32767));
                }
            } else if (abl.mBuffers[0].mData) {
                const auto *src = static_cast<const int32_t *>(abl.mBuffers[0].mData);
                for (size_t i = 0; i < converted.size(); ++i) {
                    converted[i] = static_cast<int16_t>(std::clamp<int32_t>(src[i] >> shift, -32768, 32767));
                }
            }
        } else {
            std::fill(converted.begin(), converted.end(), int16_t(0));
        }

        const std::vector<int16_t> *outBuf = &converted;
        if (guestRate != ohRate) {
            resampled.clear();
            const double step = static_cast<double>(guestRate) / static_cast<double>(ohRate);
            double pos = unit->resampleFrac;
            const double limit = static_cast<double>(chunkFrames);
            while (pos < limit) {
                const int64_t idx = static_cast<int64_t>(std::floor(pos));
                const double frac = pos - static_cast<double>(idx);
                for (uint32_t c = 0; c < ch; ++c) {
                    const int16_t s0 = (idx < 0)
                        ? unit->resamplePrev[c]
                        : converted[static_cast<size_t>(idx) * ch + c];
                    const int64_t idx1 = std::min<int64_t>(idx + 1, static_cast<int64_t>(chunkFrames) - 1);
                    const int16_t s1 = converted[static_cast<size_t>(idx1) * ch + c];
                    const double v = static_cast<double>(s0) * (1.0 - frac) + static_cast<double>(s1) * frac;
                    resampled.push_back(static_cast<int16_t>(std::clamp(std::lround(v), -32768L, 32767L)));
                }
                pos += step;
            }
            for (uint32_t c = 0; c < ch; ++c) {
                unit->resamplePrev[c] = converted[static_cast<size_t>(chunkFrames - 1) * ch + c];
            }
            unit->resampleFrac = pos - limit;
            outBuf = &resampled;
        }

        {
            std::lock_guard<std::mutex> lock(unit->ringMutex);
            const size_t cap = unit->ring.size();
            const size_t space = cap - unit->ringCount;
            const size_t pushN = std::min(space, outBuf->size());
            for (size_t i = 0; i < pushN; ++i) {
                unit->ring[unit->ringWrite] = (*outBuf)[i];
                unit->ringWrite = (unit->ringWrite + 1) % cap;
            }
            unit->ringCount += pushN;
            ++unit->pumpedChunks;
            if (unit->pumpedChunks == 1 || unit->pumpedChunks == 10 ||
                unit->pumpedChunks == 50 || unit->pumpedChunks == 200 ||
                (unit->pumpedChunks % 500 == 0)) {
                int16_t peak = 0;
                for (int16_t s : converted) {
                    int16_t a = s == INT16_MIN ? INT16_MAX : (s < 0 ? static_cast<int16_t>(-s) : s);
                    if (a > peak) peak = a;
                }
                OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                    "AudioUnit pump chunks=%{public}llu writeCbs=%{public}llu underruns=%{public}llu cbSamples=%{public}zu peak=%{public}d",
                    (unsigned long long)unit->pumpedChunks, (unsigned long long)unit->writeCallbacks,
                    (unsigned long long)unit->underruns, unit->lastCallbackSamples, (int)peak);
            }
        }
    }
}

void *AudioUnitIoThreadMain(void *arg)
{
    GuestX18Guard guard;
    auto *unit = static_cast<HmAudioUnit *>(arg);
    if (!unit) return nullptr;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioUnit IOProc guest pthread started unit=%{public}p", unit);
    while (unit->running && !unit->ioThreadStop.load(std::memory_order_acquire) &&
           !CurrentSession().stopRequested.load(std::memory_order_acquire)) {
        if (unit->paused) {
            std::unique_lock<std::mutex> lock(unit->ringMutex);
            unit->ioCv.wait_for(lock, std::chrono::milliseconds(50), [&]() {
                return !unit->paused || !unit->running ||
                       unit->ioThreadStop.load(std::memory_order_acquire);
            });
            continue;
        }
        const uint32_t ch = (unit->format.mChannelsPerFrame == 1) ? 1U : 2U;
        const uint32_t ohRate = unit->ohRate >= 8000 ? static_cast<uint32_t>(unit->ohRate) : 48000U;
        const size_t targetSamples = static_cast<size_t>((ohRate * 120ULL) / 1000ULL) * ch;
        bool needChunk = false;
        {
            std::unique_lock<std::mutex> lock(unit->ringMutex);
            unit->ioCv.wait_for(lock, std::chrono::milliseconds(10), [&]() {
                return !unit->running || unit->paused ||
                       unit->ioThreadStop.load(std::memory_order_acquire) ||
                       unit->ringCount < targetSamples;
            });
            needChunk = unit->running && !unit->paused &&
                        !unit->ioThreadStop.load(std::memory_order_acquire) &&
                        unit->ringCount < targetSamples;
        }
        if (needChunk) {
            // Pull exactly ONE ~10.67ms chunk per iteration so async guest mixer
            // threads (e.g. FMOD OutputCoreAudio) never have readPos overtake writePos.
            PumpOneAudioUnit(unit, 1);
            bool stillLow = false;
            {
                std::lock_guard<std::mutex> lock(unit->ringMutex);
                stillLow = unit->ringCount < targetSamples;
            }
            if (stillLow) {
                std::this_thread::sleep_for(std::chrono::milliseconds(4));
            }
        }
    }
    {
        std::lock_guard<std::mutex> lock(unit->ringMutex);
        unit->ioThreadRunning.store(false, std::memory_order_release);
        unit->ioThreadExited = true;
    }
    unit->ioCv.notify_all();
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioUnit IOProc guest pthread exited unit=%{public}p", unit);
    return nullptr;
}

void StopOhRendererForUnit(HmAudioUnit *unit)
{
    if (!unit) return;
    unit->running = false;
    unit->ioThreadStop.store(true, std::memory_order_release);
    unit->ioCv.notify_all();
    auto &b = AudioBackend();
    if (unit->ohRenderer) {
        if (b.audioRendererStop) b.audioRendererStop(unit->ohRenderer);
        if (b.audioRendererRelease) b.audioRendererRelease(unit->ohRenderer);
        unit->ohRenderer = nullptr;
    }
    {
        std::unique_lock<std::mutex> lock(unit->ringMutex);
        unit->ioCv.wait_for(lock, std::chrono::milliseconds(200), [&]() {
            return unit->ioThreadExited;
        });
        unit->ringRead = unit->ringWrite = unit->ringCount = 0;
    }
}

void *HookAudioComponentFindNext(void *inComponent, const CaAudioComponentDescription *inDesc)
{
    GuestX18Guard guard;
    if (!inComponent && inDesc && inDesc->componentType == kCaAudioUnitTypeOutput) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "AudioComponentFindNext matched output type=0x%{public}x sub=0x%{public}x",
            inDesc->componentType, inDesc->componentSubType);
        return kSyntheticRemoteIoComponent;
    }
    if (inComponent == kSyntheticRemoteIoComponent) return nullptr;
    if (auto orig = gAudioGuest.current().origAudioCompFindNext) {
        SyncCurrentGuestX18();
        return orig(inComponent, inDesc);
    }
    return nullptr;
}

int32_t HookAudioComponentInstanceNew(void *inComponent, void **outInstance)
{
    GuestX18Guard guard;
    if (inComponent == kSyntheticRemoteIoComponent) {
        if (!outInstance) return -50; // paramErr
        auto *unit = new HmAudioUnit();
        unit->guestBegin = CurrentSession().g_guestBegin;
        {
            std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
            gAudioUnits.push_back(unit);
        }
        *outInstance = unit;
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "AudioComponentInstanceNew created HmAudioUnit=%{public}p", unit);
        return 0;
    }
    if (auto orig = gAudioGuest.current().origAudioCompNew) {
        SyncCurrentGuestX18();
        return orig(inComponent, outInstance);
    }
    return -3000;
}

int32_t HookAudioComponentInstanceDispose(void *inInstance)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inInstance)) {
        auto *unit = static_cast<HmAudioUnit *>(inInstance);
        StopOhRendererForUnit(unit);
        {
            std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
            gAudioUnits.erase(std::remove(gAudioUnits.begin(), gAudioUnits.end(), unit), gAudioUnits.end());
        }
        delete unit;
        return 0;
    }
    if (auto orig = gAudioGuest.current().origAudioCompDispose) {
        SyncCurrentGuestX18();
        return orig(inInstance);
    }
    return 0;
}

int32_t HookAudioUnitSetProperty(void *inUnit, uint32_t inID, uint32_t inScope,
    uint32_t inElement, const void *inData, uint32_t inDataSize)
{
    GuestX18Guard guard;
    if (!IsHmAudioUnit(inUnit)) {
        if (auto orig = gAudioGuest.current().origAudioUnitSetProp) {
            SyncCurrentGuestX18();
            return orig(inUnit, inID, inScope, inElement, inData, inDataSize);
        }
        return 0;
    }
    auto *unit = static_cast<HmAudioUnit *>(inUnit);
    if (inID == 8 /* kAudioUnitProperty_StreamFormat */ && inData && inDataSize >= sizeof(CaAudioStreamBasicDescription)) {
        // Playback format is set on kAudioUnitScope_Input (1) bus 0 (or Output scope 2 bus 0).
        if (inElement == 0) {
            std::memcpy(&unit->format, inData, sizeof(CaAudioStreamBasicDescription));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                "AudioUnitSetProperty StreamFormat scope=%{public}u rate=%.0f ch=%{public}u bits=%{public}u flags=0x%{public}x",
                inScope, unit->format.mSampleRate, unit->format.mChannelsPerFrame,
                unit->format.mBitsPerChannel, unit->format.mFormatFlags);
        }
        return 0;
    }
    if (inID == 23 /* kAudioUnitProperty_SetRenderCallback */ && inData && inDataSize >= sizeof(CaAURenderCallbackStruct)) {
        const auto *cb = static_cast<const CaAURenderCallbackStruct *>(inData);
        unit->renderProc = cb->inputProc;
        unit->renderRefCon = cb->inputProcRefCon;
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "AudioUnitSetProperty SetRenderCallback proc=%{public}p refCon=%{public}p",
            reinterpret_cast<void *>(unit->renderProc), unit->renderRefCon);
        return 0;
    }
    if (inID == 2 /* kAudioUnitProperty_SampleRate */ && inData && inDataSize >= sizeof(double)) {
        double sr = 44100.0;
        std::memcpy(&sr, inData, sizeof(double));
        if (sr >= 8000.0) unit->format.mSampleRate = sr;
        return 0;
    }
    if (inID == 14 /* kAudioUnitProperty_MaximumFramesPerSlice */ && inData && inDataSize >= sizeof(uint32_t)) {
        std::memcpy(&unit->maxFramesPerSlice, inData, sizeof(uint32_t));
        return 0;
    }
    return 0;
}

int32_t HookAudioUnitGetProperty(void *inUnit, uint32_t inID, uint32_t inScope,
    uint32_t inElement, void *outData, uint32_t *ioDataSize)
{
    GuestX18Guard guard;
    if (!IsHmAudioUnit(inUnit)) {
        if (auto orig = gAudioGuest.current().origAudioUnitGetProp) {
            SyncCurrentGuestX18();
            return orig(inUnit, inID, inScope, inElement, outData, ioDataSize);
        }
        return 0;
    }
    auto *unit = static_cast<HmAudioUnit *>(inUnit);
    if (!outData || !ioDataSize) return -50;
    if (inID == 8 /* kAudioUnitProperty_StreamFormat */) {
        if (*ioDataSize < sizeof(CaAudioStreamBasicDescription)) return -50;
        std::memcpy(outData, &unit->format, sizeof(CaAudioStreamBasicDescription));
        *ioDataSize = sizeof(CaAudioStreamBasicDescription);
        return 0;
    }
    if (inID == 2 /* kAudioUnitProperty_SampleRate */) {
        if (*ioDataSize < sizeof(double)) return -50;
        std::memcpy(outData, &unit->format.mSampleRate, sizeof(double));
        *ioDataSize = sizeof(double);
        return 0;
    }
    if (inID == 14 /* kAudioUnitProperty_MaximumFramesPerSlice */) {
        if (*ioDataSize < sizeof(uint32_t)) return -50;
        std::memcpy(outData, &unit->maxFramesPerSlice, sizeof(uint32_t));
        *ioDataSize = sizeof(uint32_t);
        return 0;
    }
    if (inID == 2001 /* kAudioOutputUnitProperty_IsRunning */) {
        if (*ioDataSize < sizeof(uint32_t)) return -50;
        uint32_t val = unit->running ? 1U : 0U;
        std::memcpy(outData, &val, sizeof(uint32_t));
        *ioDataSize = sizeof(uint32_t);
        return 0;
    }
    return 0;
}

int32_t HookAudioUnitGetPropertyInfo(void *inUnit, uint32_t inID, uint32_t inScope,
    uint32_t inElement, uint32_t *outDataSize, uint8_t *outWritable)
{
    GuestX18Guard guard;
    if (!IsHmAudioUnit(inUnit)) {
        if (auto orig = gAudioGuest.current().origAudioUnitGetPropInfo) {
            SyncCurrentGuestX18();
            return orig(inUnit, inID, inScope, inElement, outDataSize, outWritable);
        }
        return 0;
    }
    if (outWritable) *outWritable = 1;
    if (outDataSize) {
        if (inID == 8) *outDataSize = sizeof(CaAudioStreamBasicDescription);
        else if (inID == 2) *outDataSize = sizeof(double);
        else if (inID == 23) *outDataSize = sizeof(CaAURenderCallbackStruct);
        else *outDataSize = sizeof(uint32_t);
    }
    return 0;
}

int32_t HookAudioUnitAddPropertyListener(void *inUnit, uint32_t inID, void *inProc, void *inUserData)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inUnit)) return 0;
    if (auto orig = gAudioGuest.current().origAudioUnitAddListener) {
        SyncCurrentGuestX18();
        return orig(inUnit, inID, inProc, inUserData);
    }
    return 0;
}

int32_t HookAudioUnitRemovePropertyListener(void *inUnit, uint32_t inID, void *inProc, void *inUserData)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inUnit)) return 0;
    if (auto orig = gAudioGuest.current().origAudioUnitRemoveListener) {
        SyncCurrentGuestX18();
        return orig(inUnit, inID, inProc, inUserData);
    }
    return 0;
}

int32_t HookAudioUnitInitialize(void *inUnit)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inUnit)) {
        static_cast<HmAudioUnit *>(inUnit)->initialized = true;
        return 0;
    }
    if (auto orig = gAudioGuest.current().origAudioUnitInit) {
        SyncCurrentGuestX18();
        return orig(inUnit);
    }
    return 0;
}

int32_t HookAudioUnitUninitialize(void *inUnit)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inUnit)) {
        auto *unit = static_cast<HmAudioUnit *>(inUnit);
        StopOhRendererForUnit(unit);
        unit->initialized = false;
        return 0;
    }
    if (auto orig = gAudioGuest.current().origAudioUnitUninit) {
        SyncCurrentGuestX18();
        return orig(inUnit);
    }
    return 0;
}

int32_t HookAudioUnitReset(void *inUnit, uint32_t inScope, uint32_t inElement)
{
    GuestX18Guard guard;
    if (IsHmAudioUnit(inUnit)) {
        auto *unit = static_cast<HmAudioUnit *>(inUnit);
        std::lock_guard<std::mutex> lock(unit->ringMutex);
        unit->ringRead = unit->ringWrite = unit->ringCount = 0;
        return 0;
    }
    if (auto orig = gAudioGuest.current().origAudioUnitReset) {
        SyncCurrentGuestX18();
        return orig(inUnit, inScope, inElement);
    }
    return 0;
}

int32_t HookAudioOutputUnitStart(void *inUnit)
{
    GuestX18Guard guard;
    if (!IsHmAudioUnit(inUnit)) {
        if (auto orig = gAudioGuest.current().origAudioOutputStart) {
            SyncCurrentGuestX18();
            return orig(inUnit);
        }
        return 0;
    }
    auto *unit = static_cast<HmAudioUnit *>(inUnit);
    if (unit->running && unit->ohRenderer) return 0;
    auto &b = AudioBackend();
    b.EnsureLoaded();
    const int32_t guestRate = unit->format.mSampleRate >= 8000.0
        ? static_cast<int32_t>(unit->format.mSampleRate) : 44100;
    // Always open OH_AudioRenderer at 48 kHz so HarmonyOS grants
    // AUDIOSTREAM_LATENCY_MODE_FAST (~10ms callbacks instead of 93ms NORMAL mode).
    const int32_t ohRate = 48000;
    const int32_t ch = (unit->format.mChannelsPerFrame == 1) ? 1 : 2;
    unit->ohRate = ohRate;
    unit->ohChannels = ch;
    unit->resamplePrev[0] = 0;
    unit->resamplePrev[1] = 0;
    unit->resampleFrac = 0.0;
    {
        std::lock_guard<std::mutex> lock(unit->ringMutex);
        unit->ring.assign(32768U * static_cast<size_t>(ch), 0);
        unit->ringRead = unit->ringWrite = unit->ringCount = 0;
        unit->lastCallbackSamples = 0;
    }
    unit->running = true;
    unit->ioThreadStop.store(false, std::memory_order_release);

    // Spawn a dedicated Darwin guest pthread as the CoreAudio RemoteIO IOProc
    // thread so AudioUnit render callbacks run steadily every ~10.67ms even when
    // the guest main thread is busy loading scenes or running GC.
    bool spawnedIoThread = false;
    if (unit->ioThreadExited) {
        using DlsymFn = void *(*)(void *, const char *);
        using PthreadCreateFn = int (*)(void **, const void *, void *(*)(void *), void *);
        using PthreadDetachFn = int (*)(void *);
        if (const auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"))) {
            void *const rtldDefault = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
            const auto ptCreate = reinterpret_cast<PthreadCreateFn>(
                hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "pthread_create"))));
            const auto ptDetach = reinterpret_cast<PthreadDetachFn>(
                hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "pthread_detach"))));
            if (ptCreate) {
                {
                    std::lock_guard<std::mutex> lock(unit->ringMutex);
                    unit->ioThreadExited = false;
                    unit->ioThreadRunning.store(true, std::memory_order_release);
                }
                void *guestTid = nullptr;
                SyncCurrentGuestX18();
                if (ptCreate(&guestTid, nullptr, &AudioUnitIoThreadMain, unit) == 0) {
                    spawnedIoThread = true;
                    if (ptDetach && guestTid) {
                        SyncCurrentGuestX18();
                        ptDetach(guestTid);
                    }
                } else {
                    std::lock_guard<std::mutex> lock(unit->ringMutex);
                    unit->ioThreadRunning.store(false, std::memory_order_release);
                    unit->ioThreadExited = true;
                }
            }
        }
    }
    if (!spawnedIoThread) {
        // Main-thread fallback: prefill 1 chunk only (never burst-spin).
        PumpOneAudioUnit(unit, 1);
    }

    int32_t genRes = -1, startRes = -1;
    if (b.audioBuilderCreate && b.audioBuilderGenRenderer && b.audioRendererStart && b.audioBuilderSetWriteCb) {
        void *builder = nullptr;
        if (b.audioBuilderCreate(&builder, 1 /* AUDIOSTREAM_TYPE_RENDERER */) == 0 && builder) {
            if (b.audioBuilderSetRate) b.audioBuilderSetRate(builder, ohRate);
            if (b.audioBuilderSetChannels) b.audioBuilderSetChannels(builder, ch);
            if (b.audioBuilderSetFormat) b.audioBuilderSetFormat(builder, 1 /* AUDIOSTREAM_SAMPLE_S16LE */);
            if (b.audioBuilderSetRendererInfo) b.audioBuilderSetRendererInfo(builder, 11 /* AUDIOSTREAM_USAGE_GAME */);
            if (b.audioBuilderSetLatencyMode) b.audioBuilderSetLatencyMode(builder, 1 /* AUDIOSTREAM_LATENCY_MODE_FAST */);
            b.audioBuilderSetWriteCb(builder, OhAudioWriteDataCb, unit);
            void *renderer = nullptr;
            genRes = b.audioBuilderGenRenderer(builder, &renderer);
            if (b.audioBuilderDestroy) b.audioBuilderDestroy(builder);
            if (genRes == 0 && renderer) {
                unit->ohRenderer = renderer;
                startRes = b.audioRendererStart(renderer);
            }
        }
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioOutputUnitStart unit=%{public}p guestRate=%{public}d ohRate=%{public}d ch=%{public}d bits=%{public}u flags=0x%{public}x gen=%{public}d start=%{public}d",
        unit, guestRate, ohRate, ch, unit->format.mBitsPerChannel, unit->format.mFormatFlags, genRes, startRes);
    return 0;
}

int32_t HookAudioOutputUnitStop(void *inUnit)
{
    GuestX18Guard guard;
    if (!IsHmAudioUnit(inUnit)) {
        if (auto orig = gAudioGuest.current().origAudioOutputStop) {
            SyncCurrentGuestX18();
            return orig(inUnit);
        }
        return 0;
    }
    auto *unit = static_cast<HmAudioUnit *>(inUnit);
    StopOhRendererForUnit(unit);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioOutputUnitStop unit=%{public}p chunks=%{public}llu writeCbs=%{public}llu underruns=%{public}llu",
        unit, (unsigned long long)unit->pumpedChunks, (unsigned long long)unit->writeCallbacks,
        (unsigned long long)unit->underruns);
    return 0;
}

struct AudioMachHeader64 {
    uint32_t magic, cputype, cpusubtype, filetype, ncmds, sizeofcmds, flags, reserved;
};
struct AudioLoadCommand {
    uint32_t cmd, cmdsize;
};
struct AudioSegmentCommand64 {
    uint32_t cmd, cmdsize;
    char segname[16];
    uint64_t vmaddr, vmsize, fileoff, filesize;
    uint32_t maxprot, initprot, nsects, flags;
};
struct AudioSection64 {
    char sectname[16];
    char segname[16];
    uint64_t addr, size;
    uint32_t offset, align, reloff, nreloc, flags, r1, r2, r3;
};

int PatchAudioGotInImage(const AudioMachHeader64 *hdr, intptr_t slide,
                         const std::unordered_map<uint64_t, void *> &patchMap)
{
    if (!hdr || hdr->magic != 0xfeedfacfU || patchMap.empty()) return 0;
    int patched = 0;
    const size_t pageSize = static_cast<size_t>(sysconf(_SC_PAGESIZE));
    const uint8_t *cursor = reinterpret_cast<const uint8_t *>(hdr) + sizeof(AudioMachHeader64);
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const AudioLoadCommand *>(cursor);
        if (lc->cmd == 0x19 /* LC_SEGMENT_64 */) {
            const auto *seg = reinterpret_cast<const AudioSegmentCommand64 *>(cursor);
            if (std::strncmp(seg->segname, "__DATA", 6) == 0 ||
                std::strncmp(seg->segname, "__AUTH", 6) == 0) {
                const auto *sects = reinterpret_cast<const AudioSection64 *>(cursor + sizeof(AudioSegmentCommand64));
                for (uint32_t s = 0; s < seg->nsects; ++s) {
                    const auto &sec = sects[s];
                    if (std::strncmp(sec.sectname, "__got", 5) != 0 &&
                        std::strncmp(sec.sectname, "__la_symbol_ptr", 15) != 0 &&
                        std::strncmp(sec.sectname, "__auth_got", 10) != 0) {
                        continue;
                    }
                    auto *slots = reinterpret_cast<uint64_t *>(static_cast<uintptr_t>(sec.addr) + slide);
                    const size_t count = sec.size / sizeof(uint64_t);
                    for (size_t k = 0; k < count; ++k) {
                        const uint64_t stripped = hm_pac_strip_instruction(slots[k]);
                        auto it = patchMap.find(stripped);
                        if (it == patchMap.end()) continue;
                        const uintptr_t pageAddr = reinterpret_cast<uintptr_t>(&slots[k]) & ~(pageSize - 1);
                        mprotect(reinterpret_cast<void *>(pageAddr), pageSize, PROT_READ | PROT_WRITE);
                        slots[k] = reinterpret_cast<uint64_t>(it->second);
                        ++patched;
                    }
                }
            }
        }
        cursor += lc->cmdsize;
    }
    return patched;
}

// ---------------------------------------------------------------------------
// AVAudioPlayer -> HarmonyOS OH_AVPlayer bridge (MP3/AAC/WAV/M4A/CAF BGM)
// ---------------------------------------------------------------------------

struct OhAvPlayerApi {
    std::once_flag initOnce;
    using CreateFn = void *(*)();
    using SetFdSourceFn = int32_t (*)(void *player, int32_t fd, int64_t offset, int64_t size);
    using PrepareFn = int32_t (*)(void *player);
    using PlayFn = int32_t (*)(void *player);
    using PauseFn = int32_t (*)(void *player);
    using StopFn = int32_t (*)(void *player);
    using ResetFn = int32_t (*)(void *player);
    using ReleaseFn = int32_t (*)(void *player);
    using SetVolumeFn = int32_t (*)(void *player, float left, float right);
    using SetLoopingFn = int32_t (*)(void *player, bool loop);
    using SeekFn = int32_t (*)(void *player, int32_t ms, int32_t mode);
    using OnInfoFn = void (*)(void *player, int32_t type, int32_t extra);
    using OnErrorFn = void (*)(void *player, int32_t errorCode, const char *errorMsg);
    struct Callback {
        OnInfoFn onInfo;
        OnErrorFn onError;
    };
    using SetCallbackFn = int32_t (*)(void *player, Callback cb);

    CreateFn create = nullptr;
    SetFdSourceFn setFdSource = nullptr;
    PrepareFn prepare = nullptr;
    PlayFn play = nullptr;
    PauseFn pause = nullptr;
    StopFn stop = nullptr;
    ResetFn reset = nullptr;
    ReleaseFn release = nullptr;
    SetVolumeFn setVolume = nullptr;
    SetLoopingFn setLooping = nullptr;
    SeekFn seek = nullptr;
    SetCallbackFn setCallback = nullptr;
    bool available = false;

    void EnsureLoaded()
    {
        std::call_once(initOnce, [this]() {
            void *h = dlopen("libavplayer.so", RTLD_LAZY | RTLD_LOCAL);
            if (!h) h = dlopen("libmedia_kit.so", RTLD_LAZY | RTLD_LOCAL);
            if (!h) {
                OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosAudio",
                    "OH_AVPlayer library not available");
                return;
            }
            create = reinterpret_cast<CreateFn>(dlsym(h, "OH_AVPlayer_Create"));
            setFdSource = reinterpret_cast<SetFdSourceFn>(dlsym(h, "OH_AVPlayer_SetFDSource"));
            prepare = reinterpret_cast<PrepareFn>(dlsym(h, "OH_AVPlayer_Prepare"));
            play = reinterpret_cast<PlayFn>(dlsym(h, "OH_AVPlayer_Play"));
            pause = reinterpret_cast<PauseFn>(dlsym(h, "OH_AVPlayer_Pause"));
            stop = reinterpret_cast<StopFn>(dlsym(h, "OH_AVPlayer_Stop"));
            reset = reinterpret_cast<ResetFn>(dlsym(h, "OH_AVPlayer_Reset"));
            release = reinterpret_cast<ReleaseFn>(dlsym(h, "OH_AVPlayer_Release"));
            setVolume = reinterpret_cast<SetVolumeFn>(dlsym(h, "OH_AVPlayer_SetVolume"));
            setLooping = reinterpret_cast<SetLoopingFn>(dlsym(h, "OH_AVPlayer_SetLooping"));
            seek = reinterpret_cast<SeekFn>(dlsym(h, "OH_AVPlayer_Seek"));
            setCallback = reinterpret_cast<SetCallbackFn>(dlsym(h, "OH_AVPlayer_SetPlayerCallback"));
            available = (create && setFdSource && prepare && play && pause && stop && release);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                "OH_AVPlayer loaded available=%{public}d", available ? 1 : 0);
        });
    }
};

OhAvPlayerApi gOhAvPlayer;

struct HmAvAudioPlayer {
    uint64_t guestBegin = 0;
    void *ohPlayer = nullptr;
    int fd = -1;
    int32_t state = 0; // AVPlayerState: 0=IDLE, 1=INITIALIZED, 2=PREPARED, 3=PLAYING, 4=PAUSED, 5=STOPPED, 6=COMPLETED
    bool wantPlay = false;
    bool pausedByBackground = false;
    float volume = 1.0f;
    int64_t loops = 0;
    void *delegate = nullptr;
    std::string path;
};

std::mutex gAvPlayersMutex;
std::unordered_map<void *, HmAvAudioPlayer *> gAvPlayersByGuest;
std::unordered_map<void *, HmAvAudioPlayer *> gAvPlayersByOh;

void OnOhAvPlayerInfo(void *player, int32_t type, int32_t extra)
{
    if (type != 4 /* AV_INFO_TYPE_STATE_CHANGE */) return;
    bool shouldPlay = false;
    bool loop = false;
    float vol = 1.0f;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByOh.find(player);
        if (it == gAvPlayersByOh.end() || !it->second) return;
        HmAvAudioPlayer *st = it->second;
        st->state = extra;
        if (extra == 2 /* AV_PREPARED */) {
            shouldPlay = st->wantPlay && !st->pausedByBackground;
            loop = (st->loops != 0);
            vol = st->volume;
        }
    }
    if (extra == 2 /* AV_PREPARED */) {
        if (gOhAvPlayer.setLooping) gOhAvPlayer.setLooping(player, loop);
        if (gOhAvPlayer.setVolume) gOhAvPlayer.setVolume(player, vol, vol);
        if (shouldPlay && gOhAvPlayer.play) {
            const int32_t rc = gOhAvPlayer.play(player);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                "OH_AVPlayer auto-play on PREPARED player=%{public}p rc=%{public}d", player, rc);
        }
    }
}

void OnOhAvPlayerError(void *player, int32_t errorCode, const char *errorMsg)
{
    OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosAudio",
        "OH_AVPlayer error player=%{public}p code=%{public}d msg=%{public}s",
        player, errorCode, errorMsg ? errorMsg : "");
}

int OpenGuestAudioFd(GuestSceneCalls &calls, void *urlObj, void *dataObj, int64_t &outSize, std::string &outLabel)
{
    outSize = 0;
    if (urlObj) {
        if (void *pathObj = calls.callObject(urlObj, "path")) {
            std::string gpath = GuestStringToUtf8(calls, pathObj);
            outLabel = gpath;
            int fd = ::open(gpath.c_str(), O_RDONLY);
            if (fd >= 0) {
                struct stat st {};
                if (::fstat(fd, &st) == 0 && st.st_size > 0) {
                    outSize = st.st_size;
                    return fd;
                }
                ::close(fd);
            }
            // Fallback: read via guest NSData (handles virtual VFS paths) into memfd.
            if (!dataObj) {
                if (void *nsDataCls = calls.getClass("NSData")) {
                    dataObj = calls.callObjects(nsDataCls, "dataWithContentsOfURL:", urlObj);
                }
            }
        }
    }
    if (dataObj) {
        using LenFn = uint64_t (*)(void *, void *);
        using BytesFn = const void *(*)(void *, void *);
        auto lenImp = reinterpret_cast<LenFn>(calls.lookup(dataObj, "length"));
        auto bytesImp = reinterpret_cast<BytesFn>(calls.lookup(dataObj, "bytes"));
        if (lenImp && bytesImp) {
            const uint64_t len = lenImp(dataObj, calls.selector("length"));
            const void *bytes = bytesImp(dataObj, calls.selector("bytes"));
            if (bytes && len > 0 && len < 256ULL * 1024ULL * 1024ULL) {
                int mfd = memfd_create("hm_avaudioplayer", MFD_CLOEXEC);
                if (mfd >= 0) {
                    const uint8_t *p = static_cast<const uint8_t *>(bytes);
                    size_t remaining = static_cast<size_t>(len);
                    bool ok = true;
                    while (remaining > 0) {
                        ssize_t w = ::write(mfd, p, remaining);
                        if (w <= 0) { ok = false; break; }
                        p += w;
                        remaining -= static_cast<size_t>(w);
                    }
                    if (ok && ::lseek(mfd, 0, SEEK_SET) == 0) {
                        outSize = static_cast<int64_t>(len);
                        return mfd;
                    }
                    ::close(mfd);
                }
            }
        }
    }
    return -1;
}

void *InitAvAudioPlayerCommon(void *self, void *urlObj, void *dataObj, void **outError)
{
    if (!self) return nullptr;
    if (outError) *outError = nullptr;
    gOhAvPlayer.EnsureLoaded();
    if (!gOhAvPlayer.available) return self;

    GuestSceneCalls calls;
    int64_t fileSize = 0;
    std::string label;
    const int fd = OpenGuestAudioFd(calls, urlObj, dataObj, fileSize, label);
    if (fd < 0 || fileSize <= 0) {
        OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosAudio",
            "AVAudioPlayer failed to open audio source path=%{public}s", label.c_str());
        return self;
    }

    void *ohPlayer = gOhAvPlayer.create();
    if (!ohPlayer) {
        ::close(fd);
        return self;
    }

    auto *st = new HmAvAudioPlayer();
    st->guestBegin = CurrentSession().g_guestBegin;
    st->ohPlayer = ohPlayer;
    st->fd = fd;
    st->path = label;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto oldIt = gAvPlayersByGuest.find(self);
        if (oldIt != gAvPlayersByGuest.end() && oldIt->second) {
            HmAvAudioPlayer *old = oldIt->second;
            gAvPlayersByOh.erase(old->ohPlayer);
            if (old->ohPlayer && gOhAvPlayer.release) gOhAvPlayer.release(old->ohPlayer);
            if (old->fd >= 0) ::close(old->fd);
            delete old;
        }
        gAvPlayersByGuest[self] = st;
        gAvPlayersByOh[ohPlayer] = st;
    }

    if (gOhAvPlayer.setCallback) {
        OhAvPlayerApi::Callback cb {OnOhAvPlayerInfo, OnOhAvPlayerError};
        gOhAvPlayer.setCallback(ohPlayer, cb);
    }
    const int32_t fdRc = gOhAvPlayer.setFdSource(ohPlayer, fd, 0, fileSize);
    const int32_t prepRc = (fdRc == 0) ? gOhAvPlayer.prepare(ohPlayer) : fdRc;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AVAudioPlayer bridged self=%{public}p oh=%{public}p size=%{public}lld fdRc=%{public}d prepRc=%{public}d path=%{public}s",
        self, ohPlayer, static_cast<long long>(fileSize), fdRc, prepRc, label.c_str());
    return self;
}

void *HookAvAudioPlayerInitWithUrl(void *self, void *, void *urlObj, void **outError)
{
    GuestX18Guard guard;
    return InitAvAudioPlayerCommon(self, urlObj, nullptr, outError);
}

void *HookAvAudioPlayerInitWithUrlHint(void *self, void *, void *urlObj, void *, void **outError)
{
    GuestX18Guard guard;
    return InitAvAudioPlayerCommon(self, urlObj, nullptr, outError);
}

void *HookAvAudioPlayerInitWithData(void *self, void *, void *dataObj, void **outError)
{
    GuestX18Guard guard;
    return InitAvAudioPlayerCommon(self, nullptr, dataObj, outError);
}

void *HookAvAudioPlayerInitWithDataHint(void *self, void *, void *dataObj, void *, void **outError)
{
    GuestX18Guard guard;
    return InitAvAudioPlayerCommon(self, nullptr, dataObj, outError);
}

bool HookAvAudioPlayerPrepareToPlay(void *, void *)
{
    GuestX18Guard guard;
    return true;
}

bool HookAvAudioPlayerPlay(void *self, void *)
{
    GuestX18Guard guard;
    void *ohPlayer = nullptr;
    int32_t state = 0;
    bool bgPaused = false;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return true;
        it->second->wantPlay = true;
        bgPaused = it->second->pausedByBackground;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (!bgPaused && ohPlayer && gOhAvPlayer.available) {
        if (state == 2 /* PREPARED */ || state == 4 /* PAUSED */ || state == 6 /* COMPLETED */) {
            gOhAvPlayer.play(ohPlayer);
        } else if (state == 5 /* STOPPED */) {
            gOhAvPlayer.prepare(ohPlayer);
        }
    }
    return true;
}

void HookAvAudioPlayerPause(void *self, void *)
{
    GuestX18Guard guard;
    void *ohPlayer = nullptr;
    int32_t state = 0;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return;
        it->second->wantPlay = false;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (ohPlayer && gOhAvPlayer.pause && state == 3 /* PLAYING */) {
        gOhAvPlayer.pause(ohPlayer);
    }
}

void HookAvAudioPlayerStop(void *self, void *)
{
    GuestX18Guard guard;
    void *ohPlayer = nullptr;
    int32_t state = 0;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return;
        it->second->wantPlay = false;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (ohPlayer && gOhAvPlayer.stop && (state == 2 || state == 3 || state == 4 || state == 6)) {
        gOhAvPlayer.stop(ohPlayer);
    }
}

bool HookAvAudioPlayerIsPlaying(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAvPlayersMutex);
    auto it = gAvPlayersByGuest.find(self);
    return it != gAvPlayersByGuest.end() && it->second && (it->second->state == 3 || it->second->wantPlay);
}

void HookAvAudioPlayerSetVolume(void *self, void *, float vol)
{
    GuestX18Guard guard;
    const float clamped = std::clamp(vol, 0.0f, 1.0f);
    void *ohPlayer = nullptr;
    int32_t state = 0;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return;
        it->second->volume = clamped;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (ohPlayer && gOhAvPlayer.setVolume && state >= 2 && state <= 6) {
        gOhAvPlayer.setVolume(ohPlayer, clamped, clamped);
    }
}

float HookAvAudioPlayerVolume(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAvPlayersMutex);
    auto it = gAvPlayersByGuest.find(self);
    return (it != gAvPlayersByGuest.end() && it->second) ? it->second->volume : 1.0f;
}

void HookAvAudioPlayerSetLoops(void *self, void *, int64_t loops)
{
    GuestX18Guard guard;
    void *ohPlayer = nullptr;
    int32_t state = 0;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return;
        it->second->loops = loops;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (ohPlayer && gOhAvPlayer.setLooping && state >= 2 && state <= 6) {
        gOhAvPlayer.setLooping(ohPlayer, loops != 0);
    }
}

int64_t HookAvAudioPlayerLoops(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAvPlayersMutex);
    auto it = gAvPlayersByGuest.find(self);
    return (it != gAvPlayersByGuest.end() && it->second) ? it->second->loops : 0;
}

void HookAvAudioPlayerSetDelegate(void *self, void *, void *delegate)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAvPlayersMutex);
    auto it = gAvPlayersByGuest.find(self);
    if (it != gAvPlayersByGuest.end() && it->second) it->second->delegate = delegate;
}

void *HookAvAudioPlayerDelegate(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gAvPlayersMutex);
    auto it = gAvPlayersByGuest.find(self);
    return (it != gAvPlayersByGuest.end() && it->second) ? it->second->delegate : nullptr;
}

void HookAvAudioPlayerSetCurrentTime(void *self, void *, double secs)
{
    GuestX18Guard guard;
    void *ohPlayer = nullptr;
    int32_t state = 0;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it == gAvPlayersByGuest.end() || !it->second) return;
        ohPlayer = it->second->ohPlayer;
        state = it->second->state;
    }
    if (ohPlayer && gOhAvPlayer.seek && (state == 2 || state == 3 || state == 4 || state == 6)) {
        const int32_t ms = static_cast<int32_t>(std::max(0.0, secs * 1000.0));
        gOhAvPlayer.seek(ohPlayer, ms, 0);
    }
}

void HookAvAudioPlayerDealloc(void *self, void *)
{
    GuestX18Guard guard;
    HmAvAudioPlayer *st = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        auto it = gAvPlayersByGuest.find(self);
        if (it != gAvPlayersByGuest.end()) {
            st = it->second;
            gAvPlayersByGuest.erase(it);
            if (st) gAvPlayersByOh.erase(st->ohPlayer);
        }
    }
    if (st) {
        if (st->ohPlayer && gOhAvPlayer.release) gOhAvPlayer.release(st->ohPlayer);
        if (st->fd >= 0) ::close(st->fd);
        delete st;
    }
    using FreeFn = void (*)(void *);
    if (const auto dispose = reinterpret_cast<FreeFn>(HmGuestObjcRuntimeSymbol("_object_dispose"))) {
        dispose(self);
    }
}

// ---------------------------------------------------------------------------
// AudioQueue output bridge (backed by OH_AudioRenderer)
// ---------------------------------------------------------------------------

struct CaAudioQueueBuffer {
    uint32_t mAudioDataBytesCapacity;
    uint32_t mPad0;
    void    *mAudioData;
    uint32_t mAudioDataByteSize;
    uint32_t mPad1;
    void    *mUserData;
    uint32_t mPacketDescriptionCapacity;
    uint32_t mPad2;
    void    *mPacketDescriptions;
    uint32_t mPacketDescriptionCount;
    uint32_t mPad3;
};
static_assert(offsetof(CaAudioQueueBuffer, mAudioData) == 8, "AQB mAudioData");
static_assert(offsetof(CaAudioQueueBuffer, mAudioDataByteSize) == 16, "AQB mAudioDataByteSize");
static_assert(offsetof(CaAudioQueueBuffer, mUserData) == 24, "AQB mUserData");

using CaAudioQueueOutputCb = void (*)(void *inUserData, void *inAQ, CaAudioQueueBuffer *inBuffer);

constexpr uint32_t kHmAudioQueueMagic = 0x484d4151U; // 'HMAQ'
constexpr uint32_t kAqPropIsRunning = 0x6171726eU;   // 'aqrn'
constexpr uint32_t kAqPropCurrentLevelMeter = 0x61716c6dU; // 'aqlm'
constexpr uint32_t kAqPropStreamDesc = 0x61716674U;  // 'aqft'

struct HmAudioQueue {
    uint32_t magic = kHmAudioQueueMagic;
    uint64_t guestBegin = 0;
    CaAudioStreamBasicDescription format {};
    CaAudioQueueOutputCb callback = nullptr;
    void *userData = nullptr;
    void *ohRenderer = nullptr;
    int32_t ohRate = 48000;
    int32_t ohChannels = 2;
    float volume = 1.0f;
    bool running = false;
    bool paused = false;
    std::atomic<bool> stopFlag {false};
    std::atomic<bool> cbThreadRunning {false};
    bool cbThreadExited = true;
    uint64_t playedGuestFrames = 0;
    double resampleFrac = 0.0;
    int16_t resamplePrev[2] {0, 0};

    std::mutex mtx;
    std::condition_variable cv;
    std::vector<CaAudioQueueBuffer *> queued;
    std::vector<CaAudioQueueBuffer *> completed;
    std::vector<CaAudioQueueBuffer *> ownedBuffers;
    std::vector<int16_t> pcmQueue;
    size_t pcmRead = 0;
};

std::mutex gAudioQueuesMutex;
std::unordered_set<HmAudioQueue *> gAudioQueues;

bool IsHmAudioQueue(void *aq)
{
    if (!aq) return false;
    std::lock_guard<std::mutex> lock(gAudioQueuesMutex);
    return gAudioQueues.count(static_cast<HmAudioQueue *>(aq)) > 0;
}

void AppendAqBufferPcmLocked(HmAudioQueue *q, const CaAudioQueueBuffer *buf)
{
    if (!buf || !buf->mAudioData || buf->mAudioDataByteSize == 0) return;
    if (q->format.mFormatID != kCaAudioFormatLinearPCM) return;
    const uint32_t srcCh = q->format.mChannelsPerFrame > 0 ? q->format.mChannelsPerFrame : 2;
    const uint32_t dstCh = static_cast<uint32_t>(q->ohChannels);
    const uint32_t bits = q->format.mBitsPerChannel;
    const bool isFloat = (q->format.mFormatFlags & kCaFormatFlagIsFloat) != 0;
    const bool isNonInterleaved = (q->format.mFormatFlags & kCaFormatFlagIsNonInterleaved) != 0;
    const uint32_t sampleBytes = (bits == 32) ? 4 : (bits == 16 ? 2 : 0);
    if (sampleBytes == 0 || isNonInterleaved) return;
    const size_t frameBytes = static_cast<size_t>(sampleBytes) * srcCh;
    const size_t frames = buf->mAudioDataByteSize / frameBytes;
    if (frames == 0) return;

    const uint8_t *raw = static_cast<const uint8_t *>(buf->mAudioData);
    auto readSample = [&](size_t frame, uint32_t ch) -> int16_t {
        const size_t idx = (frame * srcCh + std::min(ch, srcCh - 1)) * sampleBytes;
        if (isFloat && bits == 32) {
            float f = 0.0f;
            std::memcpy(&f, raw + idx, 4);
            f *= q->volume;
            if (f > 1.0f) f = 1.0f;
            if (f < -1.0f) f = -1.0f;
            return static_cast<int16_t>(f * 32767.0f);
        }
        if (!isFloat && bits == 16) {
            int16_t s = 0;
            std::memcpy(&s, raw + idx, 2);
            if (q->volume < 0.999f || q->volume > 1.001f) {
                float f = static_cast<float>(s) * q->volume;
                if (f > 32767.0f) f = 32767.0f;
                if (f < -32768.0f) f = -32768.0f;
                return static_cast<int16_t>(f);
            }
            return s;
        }
        return 0;
    };

    if (q->pcmRead > 0 && q->pcmRead >= q->pcmQueue.size()) {
        q->pcmQueue.clear();
        q->pcmRead = 0;
    } else if (q->pcmRead > 16384U) {
        q->pcmQueue.erase(q->pcmQueue.begin(), q->pcmQueue.begin() + static_cast<ptrdiff_t>(q->pcmRead));
        q->pcmRead = 0;
    }
    const double srcRate = q->format.mSampleRate >= 8000.0 ? q->format.mSampleRate : 44100.0;
    const double step = srcRate / static_cast<double>(q->ohRate);
    if (std::fabs(step - 1.0) < 0.001) {
        const size_t oldSz = q->pcmQueue.size();
        q->pcmQueue.resize(oldSz + frames * dstCh);
        for (size_t i = 0; i < frames; ++i) {
            for (uint32_t c = 0; c < dstCh; ++c) {
                q->pcmQueue[oldSz + i * dstCh + c] = readSample(i, c);
            }
        }
    } else {
        for (size_t i = 0; i < frames; ++i) {
            int16_t cur[2] { readSample(i, 0), readSample(i, dstCh > 1 ? 1 : 0) };
            while (q->resampleFrac < 1.0) {
                const float t = static_cast<float>(q->resampleFrac);
                for (uint32_t c = 0; c < dstCh; ++c) {
                    const float v = static_cast<float>(q->resamplePrev[c]) * (1.0f - t) +
                                    static_cast<float>(cur[c]) * t;
                    q->pcmQueue.push_back(static_cast<int16_t>(v));
                }
                q->resampleFrac += step;
            }
            q->resampleFrac -= 1.0;
            q->resamplePrev[0] = cur[0];
            q->resamplePrev[1] = cur[1];
        }
    }
    q->playedGuestFrames += frames;
}

int32_t OhAudioAqWriteDataCb(void *, void *userData, void *buffer, int32_t length)
{
    if (!userData || !buffer || length <= 0) return 0;
    auto *q = static_cast<HmAudioQueue *>(userData);
    int16_t *dst = static_cast<int16_t *>(buffer);
    const size_t wantSamples = static_cast<size_t>(length) / sizeof(int16_t);
    size_t written = 0;
    bool notify = false;
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        while (written < wantSamples) {
            const size_t avail = q->pcmQueue.size() > q->pcmRead ? (q->pcmQueue.size() - q->pcmRead) : 0;
            if (avail > 0) {
                const size_t take = std::min(avail, wantSamples - written);
                std::memcpy(dst + written, q->pcmQueue.data() + q->pcmRead, take * sizeof(int16_t));
                q->pcmRead += take;
                written += take;
                if (q->pcmRead >= q->pcmQueue.size()) {
                    q->pcmQueue.clear();
                    q->pcmRead = 0;
                }
                continue;
            }
            if (!q->running || q->paused || q->queued.empty()) {
                break;
            }
            CaAudioQueueBuffer *nextBuf = q->queued.front();
            q->queued.erase(q->queued.begin());
            AppendAqBufferPcmLocked(q, nextBuf);
            q->completed.push_back(nextBuf);
            notify = true;
        }
    }
    if (written < wantSamples) {
        std::memset(dst + written, 0, (wantSamples - written) * sizeof(int16_t));
    }
    if (notify) q->cv.notify_all();
    return 0;
}

void *AudioQueueCbThreadMain(void *arg)
{
    auto *q = static_cast<HmAudioQueue *>(arg);
    if (!q) return nullptr;
    for (;;) {
        CaAudioQueueBuffer *buf = nullptr;
        CaAudioQueueOutputCb cb = nullptr;
        void *ud = nullptr;
        {
            std::unique_lock<std::mutex> lock(q->mtx);
            q->cv.wait_for(lock, std::chrono::milliseconds(50), [&] {
                return q->stopFlag.load(std::memory_order_acquire) || !q->completed.empty();
            });
            if (q->stopFlag.load(std::memory_order_acquire) && q->completed.empty()) {
                q->cbThreadRunning.store(false, std::memory_order_release);
                q->cbThreadExited = true;
                return nullptr;
            }
            if (!q->completed.empty()) {
                buf = q->completed.front();
                q->completed.erase(q->completed.begin());
                cb = q->callback;
                ud = q->userData;
            }
        }
        if (buf && cb) {
            cb(ud, q, buf);
        }
    }
}

int32_t HookAudioQueueNewOutput(
    const CaAudioStreamBasicDescription *inFormat,
    CaAudioQueueOutputCb inCallbackProc,
    void *inUserData,
    void *,
    void *,
    uint32_t,
    void **outAQ)
{
    GuestX18Guard guard;
    if (!inFormat || !outAQ) return -50;
    auto *q = new HmAudioQueue();
    q->guestBegin = CurrentSession().g_guestBegin;
    q->format = *inFormat;
    q->callback = inCallbackProc;
    q->userData = inUserData;
    q->ohChannels = (inFormat->mChannelsPerFrame == 1) ? 1 : 2;
    {
        std::lock_guard<std::mutex> lock(gAudioQueuesMutex);
        gAudioQueues.insert(q);
    }
    *outAQ = q;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioQueueNewOutput aq=%{public}p fmt=0x%{public}x rate=%{public}.0f ch=%{public}u bits=%{public}u flags=0x%{public}x",
        q, inFormat->mFormatID, inFormat->mSampleRate, inFormat->mChannelsPerFrame,
        inFormat->mBitsPerChannel, inFormat->mFormatFlags);
    return 0;
}

int32_t HookAudioQueueAllocateBuffer(void *inAQ, uint32_t inBufferByteSize, CaAudioQueueBuffer **outBuffer)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !outBuffer || inBufferByteSize == 0) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    auto *buf = new CaAudioQueueBuffer {};
    buf->mAudioDataBytesCapacity = inBufferByteSize;
    buf->mAudioData = std::calloc(1, inBufferByteSize);
    if (!buf->mAudioData) {
        delete buf;
        return -108;
    }
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        q->ownedBuffers.push_back(buf);
    }
    *outBuffer = buf;
    return 0;
}

int32_t HookAudioQueueAllocateBufferWithPacketDescriptions(
    void *inAQ, uint32_t inBufferByteSize, uint32_t inNumberPacketDescriptions, CaAudioQueueBuffer **outBuffer)
{
    const int32_t rc = HookAudioQueueAllocateBuffer(inAQ, inBufferByteSize, outBuffer);
    if (rc == 0 && outBuffer && *outBuffer && inNumberPacketDescriptions > 0) {
        (*outBuffer)->mPacketDescriptionCapacity = inNumberPacketDescriptions;
        (*outBuffer)->mPacketDescriptions = std::calloc(inNumberPacketDescriptions, 16);
    }
    return rc;
}

int32_t HookAudioQueueFreeBuffer(void *inAQ, CaAudioQueueBuffer *inBuffer)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !inBuffer) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        auto it = std::find(q->ownedBuffers.begin(), q->ownedBuffers.end(), inBuffer);
        if (it == q->ownedBuffers.end()) return 0;
        q->ownedBuffers.erase(it);
    }
    std::free(inBuffer->mAudioData);
    std::free(inBuffer->mPacketDescriptions);
    delete inBuffer;
    return 0;
}

int32_t HookAudioQueueEnqueueBuffer(
    void *inAQ, CaAudioQueueBuffer *inBuffer, uint32_t, const void *)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !inBuffer) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    static std::atomic<uint32_t> enqLogs {0};
    if (enqLogs.fetch_add(1, std::memory_order_relaxed) < 8) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "AudioQueueEnqueueBuffer aq=%{public}p buf=%{public}p bytes=%{public}u",
            q, inBuffer, inBuffer->mAudioDataByteSize);
    }
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        q->queued.push_back(inBuffer);
    }
    q->cv.notify_all();
    return 0;
}

int32_t HookAudioQueueStart(void *inAQ, const CaAudioTimeStamp *)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    q->paused = false;
    q->running = true;
    q->stopFlag.store(false, std::memory_order_release);

    if (q->cbThreadExited && q->callback) {
        using DlsymFn = void *(*)(void *, const char *);
        using PthreadCreateFn = int (*)(void **, const void *, void *(*)(void *), void *);
        using PthreadDetachFn = int (*)(void *);
        if (const auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"))) {
            void *const rtldDefault = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
            const auto ptCreate = reinterpret_cast<PthreadCreateFn>(
                hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "pthread_create"))));
            const auto ptDetach = reinterpret_cast<PthreadDetachFn>(
                hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "pthread_detach"))));
            if (ptCreate) {
                q->cbThreadExited = false;
                q->cbThreadRunning.store(true, std::memory_order_release);
                void *guestTid = nullptr;
                SyncCurrentGuestX18();
                if (ptCreate(&guestTid, nullptr, &AudioQueueCbThreadMain, q) == 0) {
                    if (ptDetach && guestTid) {
                        SyncCurrentGuestX18();
                        ptDetach(guestTid);
                    }
                } else {
                    q->cbThreadRunning.store(false, std::memory_order_release);
                    q->cbThreadExited = true;
                }
            }
        }
    }

    int32_t genRes = -1, startRes = -1;
    auto &b = AudioBackend();
    b.EnsureLoaded();
    if (!q->ohRenderer && b.audioBuilderCreate && b.audioBuilderGenRenderer &&
        b.audioRendererStart && b.audioBuilderSetWriteCb) {
        void *builder = nullptr;
        if (b.audioBuilderCreate(&builder, 1 /* AUDIOSTREAM_TYPE_RENDERER */) == 0 && builder) {
            if (b.audioBuilderSetRate) b.audioBuilderSetRate(builder, q->ohRate);
            if (b.audioBuilderSetChannels) b.audioBuilderSetChannels(builder, q->ohChannels);
            if (b.audioBuilderSetFormat) b.audioBuilderSetFormat(builder, 1 /* AUDIOSTREAM_SAMPLE_S16LE */);
            if (b.audioBuilderSetRendererInfo) b.audioBuilderSetRendererInfo(builder, 2 /* AUDIOSTREAM_USAGE_MUSIC */);
            if (b.audioBuilderSetLatencyMode) b.audioBuilderSetLatencyMode(builder, 1 /* AUDIOSTREAM_LATENCY_MODE_FAST */);
            b.audioBuilderSetWriteCb(builder, OhAudioAqWriteDataCb, q);
            void *renderer = nullptr;
            genRes = b.audioBuilderGenRenderer(builder, &renderer);
            if (b.audioBuilderDestroy) b.audioBuilderDestroy(builder);
            if (genRes == 0 && renderer) {
                q->ohRenderer = renderer;
                startRes = b.audioRendererStart(renderer);
            }
        }
    } else if (q->ohRenderer && b.audioRendererStart) {
        startRes = b.audioRendererStart(q->ohRenderer);
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
        "AudioQueueStart aq=%{public}p rate=%{public}.0f ohRate=%{public}d ch=%{public}d gen=%{public}d start=%{public}d",
        q, q->format.mSampleRate, q->ohRate, q->ohChannels, genRes, startRes);
    return 0;
}

int32_t HookAudioQueuePause(void *inAQ)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    q->paused = true;
    auto &b = AudioBackend();
    if (q->ohRenderer && b.audioRendererPause) b.audioRendererPause(q->ohRenderer);
    return 0;
}

int32_t HookAudioQueueStop(void *inAQ, uint8_t)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    q->running = false;
    q->paused = false;
    q->stopFlag.store(true, std::memory_order_release);
    auto &b = AudioBackend();
    if (q->ohRenderer && b.audioRendererStop) b.audioRendererStop(q->ohRenderer);
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        q->pcmQueue.clear();
        q->pcmRead = 0;
        for (auto *buf : q->queued) q->completed.push_back(buf);
        q->queued.clear();
    }
    q->cv.notify_all();
    return 0;
}

int32_t HookAudioQueueFlush(void *) { return 0; }

int32_t HookAudioQueueReset(void *inAQ)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    {
        std::lock_guard<std::mutex> lock(q->mtx);
        q->pcmQueue.clear();
        q->pcmRead = 0;
        q->queued.clear();
        q->playedGuestFrames = 0;
    }
    return 0;
}

int32_t HookAudioQueueDispose(void *inAQ, uint8_t)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    HookAudioQueueStop(inAQ, 1);
    auto &b = AudioBackend();
    if (q->ohRenderer && b.audioRendererRelease) {
        b.audioRendererRelease(q->ohRenderer);
        q->ohRenderer = nullptr;
    }
    {
        std::lock_guard<std::mutex> lock(gAudioQueuesMutex);
        gAudioQueues.erase(q);
    }
    for (auto *buf : q->ownedBuffers) {
        std::free(buf->mAudioData);
        std::free(buf->mPacketDescriptions);
        delete buf;
    }
    q->ownedBuffers.clear();
    delete q;
    return 0;
}

int32_t HookAudioQueueGetCurrentTime(void *inAQ, void *, CaAudioTimeStamp *outTimeStamp, uint8_t *)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !outTimeStamp) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    std::memset(outTimeStamp, 0, sizeof(*outTimeStamp));
    outTimeStamp->mSampleTime = static_cast<double>(q->playedGuestFrames);
    outTimeStamp->mFlags = 1U; // kAudioTimeStampSampleTimeValid
    return 0;
}

int32_t HookAudioQueueGetProperty(void *inAQ, uint32_t inID, void *outData, uint32_t *ioDataSize)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !outData || !ioDataSize) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    if (inID == kAqPropIsRunning && *ioDataSize >= 4) {
        const uint32_t v = (q->running && !q->paused) ? 1U : 0U;
        std::memcpy(outData, &v, 4);
        *ioDataSize = 4;
        return 0;
    }
    if (inID == kAqPropStreamDesc && *ioDataSize >= sizeof(q->format)) {
        std::memcpy(outData, &q->format, sizeof(q->format));
        *ioDataSize = sizeof(q->format);
        return 0;
    }
    if (inID == kAqPropCurrentLevelMeter && *ioDataSize >= 8) {
        std::memset(outData, 0, *ioDataSize);
        return 0;
    }
    return 0;
}

int32_t HookAudioQueueSetProperty(void *, uint32_t, const void *, uint32_t) { return 0; }

int32_t HookAudioQueueGetParameter(void *inAQ, uint32_t inParamID, float *outValue)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ) || !outValue) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    *outValue = (inParamID == 1U) ? q->volume : 0.0f;
    return 0;
}

int32_t HookAudioQueueSetParameter(void *inAQ, uint32_t inParamID, float inValue)
{
    GuestX18Guard guard;
    if (!IsHmAudioQueue(inAQ)) return -50;
    auto *q = static_cast<HmAudioQueue *>(inAQ);
    if (inParamID == 1U) q->volume = std::max(0.0f, std::min(inValue, 2.0f));
    return 0;
}

int32_t HookAudioQueueAddPropertyListener(void *, uint32_t, void *, void *) { return 0; }
int32_t HookAudioQueueRemovePropertyListener(void *, uint32_t, void *, void *) { return 0; }

void InstallAudioUnitGotHooks()
{
    auto &ag = gAudioGuest.current();
    if (ag.audioUnitGotPatched) return;
    using DlsymFn = void *(*)(void *, const char *);
    using ImageCountFn = uint32_t (*)();
    using ImageHeaderFn = const AudioMachHeader64 *(*)(uint32_t);
    using ImageSlideFn = intptr_t (*)(uint32_t);
    using ImageNameFn = const char *(*)(uint32_t);

    const auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsymFn) return;
    void *const rtldDefault = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
    const auto imgCountFn = reinterpret_cast<ImageCountFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "_dyld_image_count"))));
    const auto imgHdrFn = reinterpret_cast<ImageHeaderFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "_dyld_get_image_header"))));
    const auto imgSlideFn = reinterpret_cast<ImageSlideFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "_dyld_get_image_vmaddr_slide"))));
    const auto imgNameFn = reinterpret_cast<ImageNameFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtldDefault, "_dyld_get_image_name"))));
    if (!imgCountFn || !imgHdrFn || !imgSlideFn || !imgNameFn) return;

    std::unordered_map<uint64_t, void *> patchMap;
    auto reg = [&](const char *sym, void *hook, auto &origOut) {
        if (void *p = dlsymFn(rtldDefault, sym)) {
            const uint64_t addr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(p));
            if (addr) {
                origOut = reinterpret_cast<std::remove_reference_t<decltype(origOut)>>(addr);
                patchMap[addr] = hook;
            }
        }
    };
    reg("AudioComponentFindNext", reinterpret_cast<void *>(&HookAudioComponentFindNext), ag.origAudioCompFindNext);
    reg("AudioComponentInstanceNew", reinterpret_cast<void *>(&HookAudioComponentInstanceNew), ag.origAudioCompNew);
    reg("AudioComponentInstanceDispose", reinterpret_cast<void *>(&HookAudioComponentInstanceDispose), ag.origAudioCompDispose);
    reg("AudioUnitSetProperty", reinterpret_cast<void *>(&HookAudioUnitSetProperty), ag.origAudioUnitSetProp);
    reg("AudioUnitGetProperty", reinterpret_cast<void *>(&HookAudioUnitGetProperty), ag.origAudioUnitGetProp);
    reg("AudioUnitGetPropertyInfo", reinterpret_cast<void *>(&HookAudioUnitGetPropertyInfo), ag.origAudioUnitGetPropInfo);
    reg("AudioUnitAddPropertyListener", reinterpret_cast<void *>(&HookAudioUnitAddPropertyListener), ag.origAudioUnitAddListener);
    reg("AudioUnitRemovePropertyListenerWithUserData", reinterpret_cast<void *>(&HookAudioUnitRemovePropertyListener), ag.origAudioUnitRemoveListener);
    reg("AudioUnitInitialize", reinterpret_cast<void *>(&HookAudioUnitInitialize), ag.origAudioUnitInit);
    reg("AudioUnitUninitialize", reinterpret_cast<void *>(&HookAudioUnitUninitialize), ag.origAudioUnitUninit);
    reg("AudioUnitReset", reinterpret_cast<void *>(&HookAudioUnitReset), ag.origAudioUnitReset);
    reg("AudioOutputUnitStart", reinterpret_cast<void *>(&HookAudioOutputUnitStart), ag.origAudioOutputStart);
    reg("AudioOutputUnitStop", reinterpret_cast<void *>(&HookAudioOutputUnitStop), ag.origAudioOutputStop);

    auto regAq = [&](const char *sym, void *hook) {
        if (void *p = dlsymFn(rtldDefault, sym)) {
            const uint64_t addr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(p));
            if (addr) patchMap[addr] = hook;
        }
    };
    regAq("AudioQueueNewOutput", reinterpret_cast<void *>(&HookAudioQueueNewOutput));
    regAq("AudioQueueAllocateBuffer", reinterpret_cast<void *>(&HookAudioQueueAllocateBuffer));
    regAq("AudioQueueAllocateBufferWithPacketDescriptions", reinterpret_cast<void *>(&HookAudioQueueAllocateBufferWithPacketDescriptions));
    regAq("AudioQueueFreeBuffer", reinterpret_cast<void *>(&HookAudioQueueFreeBuffer));
    regAq("AudioQueueEnqueueBuffer", reinterpret_cast<void *>(&HookAudioQueueEnqueueBuffer));
    regAq("AudioQueueStart", reinterpret_cast<void *>(&HookAudioQueueStart));
    regAq("AudioQueuePause", reinterpret_cast<void *>(&HookAudioQueuePause));
    regAq("AudioQueueStop", reinterpret_cast<void *>(&HookAudioQueueStop));
    regAq("AudioQueueFlush", reinterpret_cast<void *>(&HookAudioQueueFlush));
    regAq("AudioQueueReset", reinterpret_cast<void *>(&HookAudioQueueReset));
    regAq("AudioQueueDispose", reinterpret_cast<void *>(&HookAudioQueueDispose));
    regAq("AudioQueueGetCurrentTime", reinterpret_cast<void *>(&HookAudioQueueGetCurrentTime));
    regAq("AudioQueueGetProperty", reinterpret_cast<void *>(&HookAudioQueueGetProperty));
    regAq("AudioQueueSetProperty", reinterpret_cast<void *>(&HookAudioQueueSetProperty));
    regAq("AudioQueueGetParameter", reinterpret_cast<void *>(&HookAudioQueueGetParameter));
    regAq("AudioQueueSetParameter", reinterpret_cast<void *>(&HookAudioQueueSetParameter));
    regAq("AudioQueueAddPropertyListener", reinterpret_cast<void *>(&HookAudioQueueAddPropertyListener));
    regAq("AudioQueueRemovePropertyListener", reinterpret_cast<void *>(&HookAudioQueueRemovePropertyListener));

    if (patchMap.empty()) return;
    const uint32_t count = imgCountFn();
    for (uint32_t i = 0; i < count; ++i) {
        const char *name = imgNameFn(i);
        if (!name || std::strstr(name, ".app/") == nullptr) continue;
        const int n = PatchAudioGotInImage(imgHdrFn(i), imgSlideFn(i), patchMap);
        if (n > 0) {
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                "Patched %{public}d AudioUnit GOT entries in %{public}s", n, name);
        }
    }
    ag.audioUnitGotPatched = true;
}

} // namespace

void PumpAudioUnits()
{
    const uint64_t base = CurrentSession().g_guestBegin;
    std::vector<HmAudioUnit *> active;
    {
        std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
        for (auto *u : gAudioUnits) {
            if (u && u->guestBegin == base && u->running && !u->paused && u->renderProc &&
                !u->ioThreadRunning.load(std::memory_order_acquire)) {
                active.push_back(u);
            }
        }
    }
    for (auto *u : active) {
        PumpOneAudioUnit(u, 8);
    }
}

void SetAudioOutputPaused(bool paused)
{
    const uint64_t base = CurrentSession().g_guestBegin;
    auto &b = AudioBackend();
    std::vector<HmAudioUnit *> activeUnits;
    {
        std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
        for (auto *u : gAudioUnits) {
            if (u && u->guestBegin == base && u->running && u->ohRenderer && u->paused != paused) {
                u->paused = paused;
                activeUnits.push_back(u);
            }
        }
    }
    for (auto *u : activeUnits) {
        u->ioCv.notify_all();
        if (paused) {
            if (b.audioRendererPause) b.audioRendererPause(u->ohRenderer);
            else if (b.audioRendererStop) b.audioRendererStop(u->ohRenderer);
        } else {
            if (b.audioRendererStart) b.audioRendererStart(u->ohRenderer);
        }
    }
    std::vector<std::pair<void *, bool>> avActions;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        for (auto &kv : gAvPlayersByGuest) {
            HmAvAudioPlayer *p = kv.second;
            if (!p || p->guestBegin != base || !p->ohPlayer) continue;
            if (paused) {
                if (!p->pausedByBackground) {
                    p->pausedByBackground = true;
                    if (p->state == 3 /* PLAYING */) {
                        avActions.emplace_back(p->ohPlayer, false);
                    }
                }
            } else {
                if (p->pausedByBackground) {
                    p->pausedByBackground = false;
                    if (p->wantPlay && (p->state == 2 /* PREPARED */ || p->state == 4 /* PAUSED */)) {
                        avActions.emplace_back(p->ohPlayer, true);
                    }
                }
            }
        }
    }
    for (const auto &act : avActions) {
        if (act.second) {
            if (gOhAvPlayer.play) gOhAvPlayer.play(act.first);
        } else {
            if (gOhAvPlayer.pause) gOhAvPlayer.pause(act.first);
        }
    }
    if (!activeUnits.empty() || !avActions.empty()) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
            "SetAudioOutputPaused paused=%{public}d units=%{public}zu avPlayers=%{public}zu",
            paused ? 1 : 0, activeUnits.size(), avActions.size());
    }
}

void ResetAudioKit()
{
    gAudioGuest.eraseCurrent();
    const uint64_t base = CurrentSession().g_guestBegin;
    std::vector<HmAudioUnit *> toDelete;
    {
        std::lock_guard<std::mutex> lock(gAudioUnitsMutex);
        auto it = gAudioUnits.begin();
        while (it != gAudioUnits.end()) {
            HmAudioUnit *u = *it;
            if (!base || !u || u->guestBegin == base) {
                if (u) toDelete.push_back(u);
                it = gAudioUnits.erase(it);
            } else {
                ++it;
            }
        }
    }
    for (auto *u : toDelete) {
        StopOhRendererForUnit(u);
        delete u;
    }
    std::vector<HmAvAudioPlayer *> avToDelete;
    {
        std::lock_guard<std::mutex> lock(gAvPlayersMutex);
        for (auto it = gAvPlayersByGuest.begin(); it != gAvPlayersByGuest.end(); ) {
            HmAvAudioPlayer *p = it->second;
            if (!base || !p || p->guestBegin == base) {
                if (p) {
                    gAvPlayersByOh.erase(p->ohPlayer);
                    avToDelete.push_back(p);
                }
                it = gAvPlayersByGuest.erase(it);
            } else {
                ++it;
            }
        }
    }
    for (auto *p : avToDelete) {
        if (p->ohPlayer && gOhAvPlayer.stop) gOhAvPlayer.stop(p->ohPlayer);
        if (p->ohPlayer && gOhAvPlayer.release) gOhAvPlayer.release(p->ohPlayer);
        if (p->fd >= 0) ::close(p->fd);
        delete p;
    }
    // Note: gAudioEngines and gAudioNodes are keyed by guest ObjC object pointers
    // which are unique per guest address space; do not clear them globally when
    // another guest may still be active.
}

int InstallAudioKit(GuestSceneCalls &calls)
{
    AudioBackend().EnsureLoaded();
    auto &ag = gAudioGuest.current();
    int installed = 0;
    const bool camDiagFirst = !ag.sessionInstalled;
    if (!ag.sessionInstalled) {
        if (void *cls = calls.getClass("AVAudioSession")) {
            SwizzleClassMethod(calls, cls, "sharedInstance", reinterpret_cast<void *>(HookAudioSessionSharedInstance));
            SwizzleInstanceMethod(calls, cls, "setActive:error:", reinterpret_cast<void *>(HookAudioSessionSetActive));
            SwizzleInstanceMethod(calls, cls, "setActive:withOptions:error:", reinterpret_cast<void *>(HookAudioSessionSetActiveOpts));
            SwizzleInstanceMethod(calls, cls, "setCategory:error:", reinterpret_cast<void *>(HookAudioSessionSetCategory1));
            SwizzleInstanceMethod(calls, cls, "setCategory:withOptions:error:", reinterpret_cast<void *>(HookAudioSessionSetCategory2));
            SwizzleInstanceMethod(calls, cls, "setCategory:mode:options:error:", reinterpret_cast<void *>(HookAudioSessionSetCategory3));
            SwizzleInstanceMethod(calls, cls, "setCategory:mode:routeSharingPolicy:options:error:", reinterpret_cast<void *>(HookAudioSessionSetCategory4));
            SwizzleInstanceMethod(calls, cls, "setMode:error:", reinterpret_cast<void *>(HookAudioSessionSetMode));
            SwizzleInstanceMethod(calls, cls, "overrideOutputAudioPort:error:", reinterpret_cast<void *>(HookAudioSessionOverridePort));
            // MediaPlayer's MPVolumeView reads AVAudioSession.sharedInstance.sessionCore during init;
            // since user apps receive HMStubAudioSession (no AVAudioSessionCore _impl ivar), delegate
            // MPVolumeView init to UIView's initWithFrame: to avoid NULL dereference at cache+0x1f60687c.
            // MPVolumeView can inherit init from UIView. Mutating that Method would
            // skip initWithFrame: on unrelated UIKit subclasses and their Swift models.
            if (void *mvCls = calls.getClass("MPVolumeView")) {
                struct CgRect4 { double x, y, w, h; };
                auto initFn = +[](void *self, void *, CgRect4 frame, int64_t) -> void * {
                    GuestX18Guard guard;
                    GuestSceneCalls c;
                    if (void *uiView = c.getClass("UIView")) {
                        void *sel = c.selector("initWithFrame:");
                        using GetMethodFn = void *(*)(void *, void *);
                        using GetImpFn = void *(*)(void *);
                        const auto getMethod = reinterpret_cast<GetMethodFn>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
                        const auto getImp = reinterpret_cast<GetImpFn>(GuestObjcRuntimeSymbol("_method_getImplementation"));
                        if (getMethod && getImp) {
                            if (void *m = getMethod(uiView, sel)) {
                                if (void *imp = getImp(m)) {
                                    using InitFrameFn = void *(*)(void *, void *, CgRect4);
                                    SyncCurrentGuestX18();
                                    return reinterpret_cast<InitFrameFn>(imp)(self, sel, frame);
                                }
                            }
                        }
                    }
                    return self;
                };
                OverrideInstanceMethod(calls, mvCls, "initWithFrame:style:", reinterpret_cast<void *>(initFn));
                OverrideInstanceMethod(calls, mvCls, "initWithFrame:", reinterpret_cast<void *>(+[](void *self, void *, CgRect4 frame) -> void * {
                    GuestX18Guard guard;
                    GuestSceneCalls c;
                    if (void *uiView = c.getClass("UIView")) {
                        void *sel = c.selector("initWithFrame:");
                        using GetMethodFn = void *(*)(void *, void *);
                        using GetImpFn = void *(*)(void *);
                        const auto getMethod = reinterpret_cast<GetMethodFn>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
                        const auto getImp = reinterpret_cast<GetImpFn>(GuestObjcRuntimeSymbol("_method_getImplementation"));
                        if (getMethod && getImp) {
                            if (void *m = getMethod(uiView, sel)) {
                                if (void *imp = getImp(m)) {
                                    using InitFrameFn = void *(*)(void *, void *, CgRect4);
                                    SyncCurrentGuestX18();
                                    return reinterpret_cast<InitFrameFn>(imp)(self, sel, frame);
                                }
                            }
                        }
                    }
                    return self;
                }));
                OverrideInstanceMethod(calls, mvCls, "init", reinterpret_cast<void *>(+[](void *self, void *) -> void * {
                    GuestX18Guard guard;
                    GuestSceneCalls c;
                    if (void *uiView = c.getClass("UIView")) {
                        void *sel = c.selector("initWithFrame:");
                        using GetMethodFn = void *(*)(void *, void *);
                        using GetImpFn = void *(*)(void *);
                        const auto getMethod = reinterpret_cast<GetMethodFn>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
                        const auto getImp = reinterpret_cast<GetImpFn>(GuestObjcRuntimeSymbol("_method_getImplementation"));
                        if (getMethod && getImp) {
                            if (void *m = getMethod(uiView, sel)) {
                                if (void *imp = getImp(m)) {
                                    using InitFrameFn = void *(*)(void *, void *, CgRect4);
                                    SyncCurrentGuestX18();
                                    return reinterpret_cast<InitFrameFn>(imp)(self, sel, CgRect4{0.0, 0.0, 0.0, 0.0});
                                }
                            }
                        }
                    }
                    return self;
                }));
                OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio", "MPVolumeView: isolated view initializers");
            }
            ag.sessionInstalled = true;
            ++installed;
        }
    }
    if (!ag.engineInstalled) {
        if (void *engCls = calls.getClass("AVAudioEngine")) {
            SwizzleInstanceMethod(calls, engCls, "init", reinterpret_cast<void *>(HookAudioEngineInit));
            SwizzleInstanceMethod(calls, engCls, "dealloc", reinterpret_cast<void *>(HookAudioEngineDealloc));
            SwizzleInstanceMethod(calls, engCls, "mainMixerNode", reinterpret_cast<void *>(HookAudioEngineMainMixerNode));
            SwizzleInstanceMethod(calls, engCls, "outputNode", reinterpret_cast<void *>(HookAudioEngineOutputNode));
            SwizzleInstanceMethod(calls, engCls, "inputNode", reinterpret_cast<void *>(HookAudioEngineInputNode));
            SwizzleInstanceMethod(calls, engCls, "attachNode:", reinterpret_cast<void *>(HookAudioEngineAttachNode));
            SwizzleInstanceMethod(calls, engCls, "detachNode:", reinterpret_cast<void *>(HookAudioEngineDetachNode));
            SwizzleInstanceMethod(calls, engCls, "connect:to:format:", reinterpret_cast<void *>(HookAudioEngineConnect));
            SwizzleInstanceMethod(calls, engCls, "connect:to:fromBus:toBus:format:", reinterpret_cast<void *>(HookAudioEngineConnectBuses));
            SwizzleInstanceMethod(calls, engCls, "connect:toConnectionPoints:fromBus:format:", reinterpret_cast<void *>(HookAudioEngineConnect));
            SwizzleInstanceMethod(calls, engCls, "disconnectNodeInput:", reinterpret_cast<void *>(HookAudioEngineDisconnect));
            SwizzleInstanceMethod(calls, engCls, "disconnectNodeInput:bus:", reinterpret_cast<void *>(HookAudioEngineDisconnectBus));
            SwizzleInstanceMethod(calls, engCls, "disconnectNodeOutput:", reinterpret_cast<void *>(HookAudioEngineDisconnect));
            SwizzleInstanceMethod(calls, engCls, "disconnectNodeOutput:bus:", reinterpret_cast<void *>(HookAudioEngineDisconnectBus));
            SwizzleInstanceMethod(calls, engCls, "prepare", reinterpret_cast<void *>(HookNoopVoid));
            SwizzleInstanceMethod(calls, engCls, "startAndReturnError:", reinterpret_cast<void *>(HookAudioEngineStart));
            SwizzleInstanceMethod(calls, engCls, "pause", reinterpret_cast<void *>(HookAudioEnginePause));
            SwizzleInstanceMethod(calls, engCls, "stop", reinterpret_cast<void *>(HookAudioEngineStop));
            SwizzleInstanceMethod(calls, engCls, "reset", reinterpret_cast<void *>(HookAudioEngineStop));
            SwizzleInstanceMethod(calls, engCls, "isRunning", reinterpret_cast<void *>(HookAudioEngineIsRunning));
            if (void *nodeCls = calls.getClass("AVAudioNode")) {
                SwizzleInstanceMethod(calls, nodeCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, nodeCls, "dealloc", reinterpret_cast<void *>(HookAudioNodeDealloc));
                SwizzleInstanceMethod(calls, nodeCls, "outputFormatForBus:", reinterpret_cast<void *>(HookAudioNodeFormatForBus));
                SwizzleInstanceMethod(calls, nodeCls, "inputFormatForBus:", reinterpret_cast<void *>(HookAudioNodeFormatForBus));
                SwizzleInstanceMethod(calls, nodeCls, "engine", reinterpret_cast<void *>(HookAudioNodeEngine));
                SwizzleInstanceMethod(calls, nodeCls, "reset", reinterpret_cast<void *>(HookNoopVoid));
            }
            if (void *unitCls = calls.getClass("AVAudioUnit")) {
                SwizzleInstanceMethod(calls, unitCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, unitCls, "dealloc", reinterpret_cast<void *>(HookAudioNodeDealloc));
            }
            if (void *effCls = calls.getClass("AVAudioUnitEffect")) {
                SwizzleInstanceMethod(calls, effCls, "bypass", reinterpret_cast<void *>(HookAudioEffectBypass));
                SwizzleInstanceMethod(calls, effCls, "setBypass:", reinterpret_cast<void *>(HookAudioEffectSetBypass));
            }
            if (void *tpCls = calls.getClass("AVAudioUnitTimePitch")) {
                SwizzleInstanceMethod(calls, tpCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, tpCls, "rate", reinterpret_cast<void *>(HookAudioTimePitchRate));
                SwizzleInstanceMethod(calls, tpCls, "setRate:", reinterpret_cast<void *>(HookAudioTimePitchSetRate));
                SwizzleInstanceMethod(calls, tpCls, "pitch", reinterpret_cast<void *>(HookAudioTimePitchPitch));
                SwizzleInstanceMethod(calls, tpCls, "setPitch:", reinterpret_cast<void *>(HookAudioTimePitchSetPitch));
                SwizzleInstanceMethod(calls, tpCls, "overlap", reinterpret_cast<void *>(HookAudioTimePitchOverlap));
                SwizzleInstanceMethod(calls, tpCls, "setOverlap:", reinterpret_cast<void *>(HookAudioTimePitchSetOverlap));
                SwizzleInstanceMethod(calls, tpCls, "bypass", reinterpret_cast<void *>(HookAudioEffectBypass));
                SwizzleInstanceMethod(calls, tpCls, "setBypass:", reinterpret_cast<void *>(HookAudioEffectSetBypass));
            }
            if (void *eqCls = calls.getClass("AVAudioUnitEQ")) {
                SwizzleInstanceMethod(calls, eqCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, eqCls, "initWithNumberOfBands:", reinterpret_cast<void *>(HookAudioNodeInit1));
                SwizzleInstanceMethod(calls, eqCls, "bands", reinterpret_cast<void *>(HookAudioEQBands));
                SwizzleInstanceMethod(calls, eqCls, "globalGain", reinterpret_cast<void *>(HookAudioEQGlobalGain));
                SwizzleInstanceMethod(calls, eqCls, "setGlobalGain:", reinterpret_cast<void *>(HookAudioEQSetGlobalGain));
                SwizzleInstanceMethod(calls, eqCls, "bypass", reinterpret_cast<void *>(HookAudioEffectBypass));
                SwizzleInstanceMethod(calls, eqCls, "setBypass:", reinterpret_cast<void *>(HookAudioEffectSetBypass));
            }
            if (void *plCls = calls.getClass("AVAudioPlayerNode")) {
                SwizzleInstanceMethod(calls, plCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, plCls, "play", reinterpret_cast<void *>(HookAudioPlayerPlay));
                SwizzleInstanceMethod(calls, plCls, "pause", reinterpret_cast<void *>(HookAudioPlayerStop));
                SwizzleInstanceMethod(calls, plCls, "stop", reinterpret_cast<void *>(HookAudioPlayerStop));
                SwizzleInstanceMethod(calls, plCls, "isPlaying", reinterpret_cast<void *>(HookAudioPlayerIsPlaying));
                SwizzleInstanceMethod(calls, plCls, "scheduleBuffer:completionHandler:", reinterpret_cast<void *>(HookAudioPlayerSchedule2));
                SwizzleInstanceMethod(calls, plCls, "scheduleBuffer:completionCallbackType:completionHandler:", reinterpret_cast<void *>(HookAudioPlayerSchedule3));
                SwizzleInstanceMethod(calls, plCls, "scheduleBuffer:atTime:options:completionHandler:", reinterpret_cast<void *>(HookAudioPlayerSchedule4));
            }
            if (void *srcCls = calls.getClass("AVAudioSourceNode")) {
                SwizzleInstanceMethod(calls, srcCls, "initWithRenderBlock:", reinterpret_cast<void *>(HookAudioNodeInit1));
                SwizzleInstanceMethod(calls, srcCls, "initWithFormat:renderBlock:", reinterpret_cast<void *>(HookAudioNodeInit2));
            }
            if (void *mixCls = calls.getClass("AVAudioMixerNode")) {
                SwizzleInstanceMethod(calls, mixCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
                SwizzleInstanceMethod(calls, mixCls, "outputVolume", reinterpret_cast<void *>(HookAudioMixerOutputVolume));
                SwizzleInstanceMethod(calls, mixCls, "setOutputVolume:", reinterpret_cast<void *>(HookAudioMixerSetOutputVolume));
            }
            if (void *outCls = calls.getClass("AVAudioOutputNode")) {
                SwizzleInstanceMethod(calls, outCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
            }
            if (void *inCls = calls.getClass("AVAudioInputNode")) {
                SwizzleInstanceMethod(calls, inCls, "init", reinterpret_cast<void *>(HookAudioNodeInit));
            }
            ag.engineInstalled = true;
            ++installed;
        }
    }
    if (!ag.avAudioPlayerInstalled) {
        if (void *avpCls = calls.getClass("AVAudioPlayer")) {
            SwizzleInstanceMethod(calls, avpCls, "initWithContentsOfURL:error:",
                reinterpret_cast<void *>(HookAvAudioPlayerInitWithUrl));
            SwizzleInstanceMethod(calls, avpCls, "initWithContentsOfURL:fileTypeHint:error:",
                reinterpret_cast<void *>(HookAvAudioPlayerInitWithUrlHint));
            SwizzleInstanceMethod(calls, avpCls, "initWithData:error:",
                reinterpret_cast<void *>(HookAvAudioPlayerInitWithData));
            SwizzleInstanceMethod(calls, avpCls, "initWithData:fileTypeHint:error:",
                reinterpret_cast<void *>(HookAvAudioPlayerInitWithDataHint));
            SwizzleInstanceMethod(calls, avpCls, "prepareToPlay",
                reinterpret_cast<void *>(HookAvAudioPlayerPrepareToPlay));
            SwizzleInstanceMethod(calls, avpCls, "play",
                reinterpret_cast<void *>(HookAvAudioPlayerPlay));
            SwizzleInstanceMethod(calls, avpCls, "pause",
                reinterpret_cast<void *>(HookAvAudioPlayerPause));
            SwizzleInstanceMethod(calls, avpCls, "stop",
                reinterpret_cast<void *>(HookAvAudioPlayerStop));
            SwizzleInstanceMethod(calls, avpCls, "isPlaying",
                reinterpret_cast<void *>(HookAvAudioPlayerIsPlaying));
            SwizzleInstanceMethod(calls, avpCls, "setVolume:",
                reinterpret_cast<void *>(HookAvAudioPlayerSetVolume));
            SwizzleInstanceMethod(calls, avpCls, "volume",
                reinterpret_cast<void *>(HookAvAudioPlayerVolume));
            SwizzleInstanceMethod(calls, avpCls, "setNumberOfLoops:",
                reinterpret_cast<void *>(HookAvAudioPlayerSetLoops));
            SwizzleInstanceMethod(calls, avpCls, "numberOfLoops",
                reinterpret_cast<void *>(HookAvAudioPlayerLoops));
            SwizzleInstanceMethod(calls, avpCls, "setDelegate:",
                reinterpret_cast<void *>(HookAvAudioPlayerSetDelegate));
            SwizzleInstanceMethod(calls, avpCls, "delegate",
                reinterpret_cast<void *>(HookAvAudioPlayerDelegate));
            SwizzleInstanceMethod(calls, avpCls, "setCurrentTime:",
                reinterpret_cast<void *>(HookAvAudioPlayerSetCurrentTime));
            SwizzleInstanceMethod(calls, avpCls, "dealloc",
                reinterpret_cast<void *>(HookAvAudioPlayerDealloc));
            ag.avAudioPlayerInstalled = true;
            ++installed;
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosAudio",
                "Installed AVAudioPlayer -> OH_AVPlayer bridge");
        }
    }
    InstallAudioUnitGotHooks();

    // Bind Camera.app's preview layer to the active CAImageQueue slot written
    // by cameracaptured whenever a capture session starts or reconfigures.
    if (camDiagFirst) {
        static void *sLastPreviewLayer = nullptr;
        if (void *sCls = calls.getClass("AVCaptureSession")) {
            static void (*origHandleNotif)(void *, void *, void *, void *) = nullptr;
            static GuestSceneCalls sNotifCalls{};
            sNotifCalls = calls;
            if (void *orig = SwizzleInstanceMethod(calls, sCls, "_handleNotification:payload:", reinterpret_cast<void *>(+[](void *self, void *sel, void *notif, void *payload) {
                using Utf8Fn = const char *(*)(void *, void *);
                const char *ns = nullptr;
                if (notif) {
                    if (auto fn = reinterpret_cast<Utf8Fn>(sNotifCalls.lookup(notif, "UTF8String")))
                        ns = fn(notif, sNotifCalls.selector("UTF8String"));
                }
                if (origHandleNotif) origHandleNotif(self, sel, notif, payload);
                if (ns && (strcmp(ns, "DidStartRunning") == 0 || strcmp(ns, "ConfigurationDidBecomeLive") == 0)) {
                    void *previewLayer = sLastPreviewLayer;
                    if (!previewLayer) {
                        using ArrFn = void *(*)(void *, void *);
                        using CountFn = unsigned long (*)(void *, void *);
                        using ObjAtFn = void *(*)(void *, void *, unsigned long);
                        using LayerFn = void *(*)(void *, void *);
                        if (auto cf = reinterpret_cast<ArrFn>(sNotifCalls.lookup(self, "connections"))) {
                            if (void *conns = cf(self, sNotifCalls.selector("connections"))) {
                                auto cntf = reinterpret_cast<CountFn>(sNotifCalls.lookup(conns, "count"));
                                auto objf = reinterpret_cast<ObjAtFn>(sNotifCalls.lookup(conns, "objectAtIndex:"));
                                if (cntf && objf) {
                                    unsigned long n = cntf(conns, sNotifCalls.selector("count"));
                                    for (unsigned long i = 0; i < n; ++i) {
                                        void *conn = objf(conns, sNotifCalls.selector("objectAtIndex:"), i);
                                        if (!conn) continue;
                                        if (auto lf = reinterpret_cast<LayerFn>(sNotifCalls.lookup(conn, "videoPreviewLayer"))) {
                                            if (void *pl = lf(conn, sNotifCalls.selector("videoPreviewLayer"))) {
                                                previewLayer = pl;
                                                sLastPreviewLayer = pl;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if (!previewLayer) return;
                    unsigned int slot = 0;
                    if (void *nsStrCls = sNotifCalls.getClass("NSString")) {
                        using StrWithUtf8Fn = void *(*)(void *, void *, const char *);
                        using StrFromFileFn = void *(*)(void *, void *, void *, uint64_t, void *);
                        using IntValFn = int64_t (*)(void *, void *);
                        void *path = nullptr;
                        if (auto sfn = reinterpret_cast<StrWithUtf8Fn>(sNotifCalls.lookup(nsStrCls, "stringWithUTF8String:"))) {
                            path = sfn(nsStrCls, sNotifCalls.selector("stringWithUTF8String:"), "/tmp/hm_cam_slot");
                        }
                        if (path) {
                            if (auto ffn = reinterpret_cast<StrFromFileFn>(sNotifCalls.lookup(nsStrCls, "stringWithContentsOfFile:encoding:error:"))) {
                                if (void *txt = ffn(nsStrCls, sNotifCalls.selector("stringWithContentsOfFile:encoding:error:"), path, 4, nullptr)) {
                                    if (auto ifn = reinterpret_cast<IntValFn>(sNotifCalls.lookup(txt, "longLongValue"))) {
                                        slot = static_cast<unsigned int>(ifn(txt, sNotifCalls.selector("longLongValue")));
                                    }
                                }
                            }
                        }
                    }
                    if (slot) {
                        struct HMSize { double w; double h; };
                        using UpdateFn = void (*)(void *, void *, unsigned int, void *, float, HMSize);
                        if (auto ufn = reinterpret_cast<UpdateFn>(sNotifCalls.lookup(previewLayer, "didUpdatePreviewImageQueueSlot:imageQueue:rotationDegrees:size:"))) {
                            ufn(previewLayer, sNotifCalls.selector("didUpdatePreviewImageQueueSlot:imageQueue:rotationDegrees:size:"), slot, nullptr, 90.0f, HMSize{1280.0, 720.0});
                        }
                        using DescFn = void *(*)(void *, void *);
                        using ObjForSlotFn = void *(*)(void *, void *, unsigned int);
                        using SetObjFn = void (*)(void *, void *, void *);
                        using VoidFn = void (*)(void *, void *);
                        using FirstObjFn = void *(*)(void *, void *);
                        void *slotObj = nullptr;
                        if (void *caCtxCls = sNotifCalls.getClass("CAContext")) {
                            if (auto osf = reinterpret_cast<ObjForSlotFn>(sNotifCalls.lookup(caCtxCls, "objectForSlot:"))) {
                                slotObj = osf(caCtxCls, sNotifCalls.selector("objectForSlot:"), slot);
                            }
                        }
                        void *sub0 = nullptr;
                        if (auto lfn = reinterpret_cast<DescFn>(sNotifCalls.lookup(previewLayer, "sublayers"))) {
                            if (void *arr = lfn(previewLayer, sNotifCalls.selector("sublayers"))) {
                                if (auto ff = reinterpret_cast<FirstObjFn>(sNotifCalls.lookup(arr, "firstObject"))) {
                                    sub0 = ff(arr, sNotifCalls.selector("firstObject"));
                                }
                            }
                        }
                        struct HMRect { double x, y, w, h; };
                        using RectFn = HMRect (*)(void *, void *);
                        using SetRectFn = void (*)(void *, void *, HMRect);
                        using StrWithUtf8Fn = void *(*)(void *, void *, const char *);
                        if (sub0 && slotObj) {
                            HMRect curSb{0, 0, 0, 0};
                            if (auto rf = reinterpret_cast<RectFn>(sNotifCalls.lookup(sub0, "bounds"))) {
                                curSb = rf(sub0, sNotifCalls.selector("bounds"));
                            }
                            if (curSb.w < 1.0 || curSb.h < 1.0) {
                                if (auto sbf = reinterpret_cast<SetRectFn>(sNotifCalls.lookup(sub0, "setBounds:"))) {
                                    sbf(sub0, sNotifCalls.selector("setBounds:"), HMRect{0.0, 0.0, 1280.0, 720.0});
                                }
                            }
                            if (void *nsStrCls = sNotifCalls.getClass("NSString")) {
                                if (auto sfn = reinterpret_cast<StrWithUtf8Fn>(sNotifCalls.lookup(nsStrCls, "stringWithUTF8String:"))) {
                                    void *grav = sfn(nsStrCls, sNotifCalls.selector("stringWithUTF8String:"), "resizeAspectFill");
                                    if (auto sg = reinterpret_cast<SetObjFn>(sNotifCalls.lookup(sub0, "setContentsGravity:"))) {
                                        sg(sub0, sNotifCalls.selector("setContentsGravity:"), grav);
                                    }
                                }
                            }
                            if (auto sc = reinterpret_cast<SetObjFn>(sNotifCalls.lookup(sub0, "setContents:"))) {
                                sc(sub0, sNotifCalls.selector("setContents:"), slotObj);
                            }
                            if (void *catCls = sNotifCalls.getClass("CATransaction")) {
                                if (auto fl = reinterpret_cast<VoidFn>(sNotifCalls.lookup(catCls, "flush"))) {
                                    fl(catCls, sNotifCalls.selector("flush"));
                                }
                            }
                        }
                    }
                }
            }))) origHandleNotif = reinterpret_cast<decltype(origHandleNotif)>(orig);
        }
        if (void *plCls = calls.getClass("AVCaptureVideoPreviewLayer")) {
            static void (*origDidBecomeVis)(void *, void *, bool) = nullptr;
            if (void *orig = SwizzleInstanceMethod(calls, plCls, "layerDidBecomeVisible:", reinterpret_cast<void *>(+[](void *self, void *sel, bool vis) {
                if (vis) sLastPreviewLayer = self;
                if (origDidBecomeVis) origDidBecomeVis(self, sel, vis);
            }))) origDidBecomeVis = reinterpret_cast<decltype(origDidBecomeVis)>(orig);
        }
    }
    return installed;
}

} // namespace hm::probe::kits
#endif
