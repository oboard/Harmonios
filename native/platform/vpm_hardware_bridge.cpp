#include "vpm_hardware_bridge.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <dlfcn.h>
#include <mutex>
#include <vector>

#if defined(__OHOS__)
#include <hilog/log.h>
#include <sensors/oh_sensor.h>
#define VPM_HW_LOGI(fmt, ...) OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosHwBridge", fmt, ##__VA_ARGS__)
#define VPM_HW_LOGW(fmt, ...) OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosHwBridge", fmt, ##__VA_ARGS__)
#else
#define VPM_HW_LOGI(fmt, ...) ((void)0)
#define VPM_HW_LOGW(fmt, ...) ((void)0)
#endif

extern "C" {
using RustSetBrightnessCb = void (*)(float brightness);
using RustAudioOutCtrlCb = int32_t (*)(bool start, uint32_t sampleRate, uint32_t channels);
using RustAudioOutWriteCb = int32_t (*)(const uint8_t *pcm, size_t len, uint32_t sampleRate, uint32_t channels);
using RustAudioInCtrlCb = int32_t (*)(bool start, uint32_t sampleRate, uint32_t channels);
using RustAudioInReadCb = int32_t (*)(uint8_t *out, size_t cap);

void hm_iokit_set_brightness_callback(RustSetBrightnessCb cb);
void hm_iokit_set_display_brightness(float brightness);
float hm_iokit_get_display_brightness();
uint64_t hm_iokit_brightness_seq();

void hm_iokit_set_audio_callbacks(
    RustAudioOutCtrlCb outCtrl,
    RustAudioOutWriteCb outWrite,
    RustAudioInCtrlCb inCtrl,
    RustAudioInReadCb inRead);
void hm_iokit_set_mic_permission(bool granted);
bool hm_iokit_is_mic_permission_granted();
void hm_iokit_set_audio_volume(float volume);
float hm_iokit_get_audio_volume();

void hm_iokit_set_bluetooth_state(uint32_t cbState, bool poweredOn);
uint32_t hm_iokit_get_bluetooth_state();
void hm_bt_add_le_adv(
    const uint8_t *addrPtr,
    uint8_t addrType,
    bool connectable,
    int32_t rssi,
    const uint8_t *dataPtr,
    size_t dataLen);
void hm_bt_add_classic_device(
    const uint8_t *addrPtr,
    uint32_t cod,
    int32_t rssi,
    const uint8_t *namePtr,
    size_t nameLen);
uint32_t hm_bt_scan_want_state();
void hm_wifi_set_report(
    bool powered,
    bool associated,
    int32_t rssi,
    uint32_t frequency,
    uint32_t linkSpeed,
    uint8_t security,
    const uint8_t *ssidPtr,
    size_t ssidLen,
    const uint8_t *bssidPtr);
void hm_wifi_set_scan_lines(const uint8_t *ptr, size_t len);
uint64_t hm_wifi_scan_request_seq();

uint32_t hm_locationd_diag(void);
int32_t hm_iokit_hid_orientation(uint32_t orientation, uint64_t time_ns,
                                 uint32_t *head_out, uint32_t *tail_out, uint32_t *pid_out);
void hm_iokit_hid_motion(double ax, double ay, double az,
                         double gx, double gy, double gz, uint64_t time_ns);
}

namespace {

constexpr int32_t kOhStreamTypeRenderer = 1;
constexpr int32_t kOhStreamTypeCapturer = 2;
constexpr int32_t kOhSampleS16Le = 1;
constexpr int32_t kOhUsageMusic = 1;
constexpr int32_t kOhSourceTypeMic = 0;
constexpr int32_t kOhLatencyModeFast = 1;

constexpr size_t kOutputRingBytes = 192 * 1024; // ~1s @ 48kHz stereo S16LE
constexpr size_t kInputRingBytes = 96 * 1024;   // ~1s @ 48kHz mono S16LE

struct ByteRingBuffer {
    std::vector<uint8_t> data;
    size_t readPos = 0;
    size_t writePos = 0;
    size_t count = 0;

    explicit ByteRingBuffer(size_t capacity) : data(capacity, 0) {}

    void Clear()
    {
        readPos = 0;
        writePos = 0;
        count = 0;
    }

    size_t Write(const uint8_t *src, size_t len)
    {
        if (!src || len == 0 || data.empty()) return 0;
        const size_t cap = data.size();
        if (len >= cap) {
            src += (len - cap);
            len = cap;
            Clear();
        } else if (count + len > cap) {
            const size_t drop = (count + len) - cap;
            readPos = (readPos + drop) % cap;
            count -= drop;
        }
        const size_t first = std::min(len, cap - writePos);
        std::memcpy(data.data() + writePos, src, first);
        if (len > first) {
            std::memcpy(data.data(), src + first, len - first);
        }
        writePos = (writePos + len) % cap;
        count += len;
        return len;
    }

    size_t Read(uint8_t *dst, size_t capLen)
    {
        if (!dst || capLen == 0 || count == 0 || data.empty()) return 0;
        const size_t cap = data.size();
        const size_t take = std::min(capLen, count);
        const size_t first = std::min(take, cap - readPos);
        std::memcpy(dst, data.data() + readPos, first);
        if (take > first) {
            std::memcpy(dst + first, data.data(), take - first);
        }
        readPos = (readPos + take) % cap;
        count -= take;
        return take;
    }
};

// Matches OH_AudioCapturer_Callbacks_Struct (API 10+) for fallback when API 20
// OH_AudioStreamBuilder_SetCapturerReadDataCallback is not present.
struct OhCapturerCallbacksApi10 {
    int32_t (*onReadData)(void *capturer, void *userData, void *buffer, int32_t length) = nullptr;
    int32_t (*onStreamEvent)(void *capturer, void *userData, int32_t event) = nullptr;
    int32_t (*onInterruptEvent)(void *capturer, void *userData, int32_t forceType, int32_t hint) = nullptr;
    int32_t (*onError)(void *capturer, void *userData, int32_t error) = nullptr;
};

struct OhAudioSymbols {
    std::once_flag once;
    using BuilderCreateFn = int32_t (*)(void **builder, int32_t type);
    using BuilderDestroyFn = int32_t (*)(void *builder);
    using BuilderSetIntFn = int32_t (*)(void *builder, int32_t value);
    using RendererWriteCb = int32_t (*)(void *renderer, void *userData, void *audioData, int32_t audioDataSize);
    using BuilderSetWriteCbFn = int32_t (*)(void *builder, RendererWriteCb cb, void *userData);
    using BuilderGenFn = int32_t (*)(void *builder, void **stream);
    using StreamCtrlFn = int32_t (*)(void *stream);
    using RendererSetVolFn = int32_t (*)(void *renderer, float volume);
    using CapturerReadCbApi20 = void (*)(void *capturer, void *userData, void *audioData, int32_t audioDataSize);
    using BuilderSetCapReadCbFn = int32_t (*)(void *builder, CapturerReadCbApi20 cb, void *userData);
    using BuilderSetCapCbApi10Fn = int32_t (*)(void *builder, OhCapturerCallbacksApi10 cbs, void *userData);

    BuilderCreateFn builderCreate = nullptr;
    BuilderDestroyFn builderDestroy = nullptr;
    BuilderSetIntFn builderSetRate = nullptr;
    BuilderSetIntFn builderSetChannels = nullptr;
    BuilderSetIntFn builderSetFormat = nullptr;
    BuilderSetIntFn builderSetRendererInfo = nullptr;
    BuilderSetIntFn builderSetCapturerInfo = nullptr;
    BuilderSetIntFn builderSetLatencyMode = nullptr;
    BuilderSetWriteCbFn builderSetWriteCb = nullptr;
    BuilderGenFn builderGenRenderer = nullptr;
    StreamCtrlFn rendererStart = nullptr;
    StreamCtrlFn rendererStop = nullptr;
    StreamCtrlFn rendererRelease = nullptr;
    RendererSetVolFn rendererSetVolume = nullptr;

    BuilderSetCapReadCbFn builderSetCapReadCb = nullptr;
    BuilderSetCapCbApi10Fn builderSetCapCbApi10 = nullptr;
    BuilderGenFn builderGenCapturer = nullptr;
    StreamCtrlFn capturerStart = nullptr;
    StreamCtrlFn capturerStop = nullptr;
    StreamCtrlFn capturerRelease = nullptr;

    void Load()
    {
        std::call_once(once, [this]() {
            void *h = dlopen("libohaudio.so", RTLD_LAZY | RTLD_LOCAL);
            if (!h) return;
            builderCreate = reinterpret_cast<BuilderCreateFn>(dlsym(h, "OH_AudioStreamBuilder_Create"));
            builderDestroy = reinterpret_cast<BuilderDestroyFn>(dlsym(h, "OH_AudioStreamBuilder_Destroy"));
            builderSetRate = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetSamplingRate"));
            builderSetChannels = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetChannelCount"));
            builderSetFormat = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetSampleFormat"));
            builderSetRendererInfo = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetRendererInfo"));
            builderSetCapturerInfo = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetCapturerInfo"));
            builderSetLatencyMode = reinterpret_cast<BuilderSetIntFn>(dlsym(h, "OH_AudioStreamBuilder_SetLatencyMode"));
            builderSetWriteCb = reinterpret_cast<BuilderSetWriteCbFn>(dlsym(h, "OH_AudioStreamBuilder_SetRendererWriteDataCallback"));
            builderGenRenderer = reinterpret_cast<BuilderGenFn>(dlsym(h, "OH_AudioStreamBuilder_GenerateRenderer"));
            rendererStart = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioRenderer_Start"));
            rendererStop = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioRenderer_Stop"));
            rendererRelease = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioRenderer_Release"));
            rendererSetVolume = reinterpret_cast<RendererSetVolFn>(dlsym(h, "OH_AudioRenderer_SetVolume"));

            builderSetCapReadCb = reinterpret_cast<BuilderSetCapReadCbFn>(
                dlsym(h, "OH_AudioStreamBuilder_SetCapturerReadDataCallback"));
            builderSetCapCbApi10 = reinterpret_cast<BuilderSetCapCbApi10Fn>(
                dlsym(h, "OH_AudioStreamBuilder_SetCapturerCallback"));
            builderGenCapturer = reinterpret_cast<BuilderGenFn>(dlsym(h, "OH_AudioStreamBuilder_GenerateCapturer"));
            capturerStart = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioCapturer_Start"));
            capturerStop = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioCapturer_Stop"));
            capturerRelease = reinterpret_cast<StreamCtrlFn>(dlsym(h, "OH_AudioCapturer_Release"));
        });
    }
};

OhAudioSymbols &OhAudio()
{
    static OhAudioSymbols syms;
    return syms;
}

std::mutex gAudioOutMutex;
void *gOhRenderer = nullptr;
uint32_t gOutSampleRate = 48000;
uint32_t gOutChannels = 2;
bool gOutRunning = false;
ByteRingBuffer gOutRing(kOutputRingBytes);
std::atomic<uint64_t> gOutBytesWritten {0};

std::mutex gAudioInMutex;
void *gOhCapturer = nullptr;
uint32_t gInSampleRate = 48000;
uint32_t gInChannels = 1;
bool gInRunning = false;
ByteRingBuffer gInRing(kInputRingBytes);
std::atomic<uint64_t> gInBytesCaptured {0};

std::atomic<bool> gHwInitialized {false};
std::atomic<float> gBrightness {0.5f};
std::atomic<uint64_t> gBrightnessSeq {0};
std::atomic<HmVpmBrightnessCallback> gBrightnessCb {nullptr};

int32_t OnOhRendererWriteData(void *, void *, void *audioData, int32_t audioDataSize)
{
    if (!audioData || audioDataSize <= 0) return 0;
    auto *dst = static_cast<uint8_t *>(audioData);
    const size_t want = static_cast<size_t>(audioDataSize);
    size_t got = 0;
    {
        std::lock_guard<std::mutex> lock(gAudioOutMutex);
        got = gOutRing.Read(dst, want);
    }
    if (got < want) {
        std::memset(dst + got, 0, want - got);
    }
    return 0;
}

void PushCapturedBytes(const void *audioData, int32_t audioDataSize)
{
    if (!audioData || audioDataSize <= 0) return;
    const auto *src = static_cast<const uint8_t *>(audioData);
    const size_t len = static_cast<size_t>(audioDataSize);
    {
        std::lock_guard<std::mutex> lock(gAudioInMutex);
        gInRing.Write(src, len);
    }
    gInBytesCaptured.fetch_add(len, std::memory_order_relaxed);
}

void OnOhCapturerReadDataApi20(void *, void *, void *audioData, int32_t audioDataSize)
{
    PushCapturedBytes(audioData, audioDataSize);
}

int32_t OnOhCapturerReadDataApi10(void *, void *, void *audioData, int32_t audioDataSize)
{
    PushCapturedBytes(audioData, audioDataSize);
    return 0;
}

void OnRustBrightnessChanged(float brightness)
{
    const float clamped = std::isfinite(brightness) ? std::clamp(brightness, 0.0f, 1.0f) : 0.5f;
    gBrightness.store(clamped, std::memory_order_release);
    gBrightnessSeq.fetch_add(1, std::memory_order_acq_rel);
    VPM_HW_LOGI("Guest brightness changed -> %{public}.3f", clamped);
    if (auto cb = gBrightnessCb.load(std::memory_order_acquire)) {
        cb(clamped);
    }
}

int32_t OnRustAudioOutCtrl(bool start, uint32_t sampleRate, uint32_t channels)
{
    if (start) {
        return hm_vpm_audio_output_start(sampleRate, channels);
    }
    hm_vpm_audio_output_stop();
    return 0;
}

int32_t OnRustAudioOutWrite(const uint8_t *pcm, size_t len, uint32_t sampleRate, uint32_t channels)
{
    return hm_vpm_audio_output_write(pcm, len, sampleRate, channels);
}

int32_t OnRustAudioInCtrl(bool start, uint32_t sampleRate, uint32_t channels)
{
    if (start) {
        return hm_vpm_audio_input_start(sampleRate, channels);
    }
    hm_vpm_audio_input_stop();
    return 0;
}

int32_t OnRustAudioInRead(uint8_t *out, size_t cap)
{
    return hm_vpm_audio_input_read(out, cap);
}

#if defined(__OHOS__)
struct OhSensorApi {
    void *lib = nullptr;
    bool attempted = false;
    bool ready = false;
    Sensor_SubscriptionId *(*createId)() = nullptr;
    int32_t (*destroyId)(Sensor_SubscriptionId *) = nullptr;
    int32_t (*setIdType)(Sensor_SubscriptionId *, Sensor_Type) = nullptr;
    Sensor_SubscriptionAttribute *(*createAttr)() = nullptr;
    int32_t (*destroyAttr)(Sensor_SubscriptionAttribute *) = nullptr;
    int32_t (*setInterval)(Sensor_SubscriptionAttribute *, int64_t) = nullptr;
    Sensor_Subscriber *(*createSubscriber)() = nullptr;
    int32_t (*destroySubscriber)(Sensor_Subscriber *) = nullptr;
    int32_t (*setCallback)(Sensor_Subscriber *, Sensor_EventCallback) = nullptr;
    Sensor_Result (*subscribe)(const Sensor_SubscriptionId *, const Sensor_SubscriptionAttribute *, const Sensor_Subscriber *) = nullptr;
    Sensor_Result (*unsubscribe)(const Sensor_SubscriptionId *, const Sensor_Subscriber *) = nullptr;
    int32_t (*getData)(Sensor_Event *, float **, uint32_t *) = nullptr;
    int32_t (*getTimestamp)(Sensor_Event *, int64_t *) = nullptr;

    void Load()
    {
        if (attempted) return;
        attempted = true;
        lib = dlopen("libohsensor.so", RTLD_LAZY | RTLD_LOCAL);
        if (!lib) {
            VPM_HW_LOGW("dlopen(libohsensor.so) failed: %{public}s", dlerror());
            return;
        }
        createId = reinterpret_cast<decltype(createId)>(dlsym(lib, "OH_Sensor_CreateSubscriptionId"));
        destroyId = reinterpret_cast<decltype(destroyId)>(dlsym(lib, "OH_Sensor_DestroySubscriptionId"));
        setIdType = reinterpret_cast<decltype(setIdType)>(dlsym(lib, "OH_SensorSubscriptionId_SetType"));
        createAttr = reinterpret_cast<decltype(createAttr)>(dlsym(lib, "OH_Sensor_CreateSubscriptionAttribute"));
        destroyAttr = reinterpret_cast<decltype(destroyAttr)>(dlsym(lib, "OH_Sensor_DestroySubscriptionAttribute"));
        setInterval = reinterpret_cast<decltype(setInterval)>(dlsym(lib, "OH_SensorSubscriptionAttribute_SetSamplingInterval"));
        createSubscriber = reinterpret_cast<decltype(createSubscriber)>(dlsym(lib, "OH_Sensor_CreateSubscriber"));
        destroySubscriber = reinterpret_cast<decltype(destroySubscriber)>(dlsym(lib, "OH_Sensor_DestroySubscriber"));
        setCallback = reinterpret_cast<decltype(setCallback)>(dlsym(lib, "OH_SensorSubscriber_SetCallback"));
        subscribe = reinterpret_cast<decltype(subscribe)>(dlsym(lib, "OH_Sensor_Subscribe"));
        unsubscribe = reinterpret_cast<decltype(unsubscribe)>(dlsym(lib, "OH_Sensor_Unsubscribe"));
        getData = reinterpret_cast<decltype(getData)>(dlsym(lib, "OH_SensorEvent_GetData"));
        getTimestamp = reinterpret_cast<decltype(getTimestamp)>(dlsym(lib, "OH_SensorEvent_GetTimestamp"));
        ready = createId && destroyId && setIdType && createAttr && destroyAttr && setInterval &&
                createSubscriber && destroySubscriber && setCallback && subscribe && unsubscribe &&
                getData && getTimestamp;
        if (!ready) {
            VPM_HW_LOGW("libohsensor.so missing required OH_Sensor symbols");
        }
    }
};

OhSensorApi &OhSensor()
{
    static OhSensorApi api;
    return api;
}

std::mutex gSensorMutex;
Sensor_SubscriptionId *gAccelId = nullptr;
Sensor_Subscriber *gAccelSub = nullptr;
Sensor_SubscriptionId *gGyroId = nullptr;
Sensor_Subscriber *gGyroSub = nullptr;
bool gHasFilteredAccel = false;
double gFilteredAx = 0.0, gFilteredAy = 0.0, gFilteredAz = 0.0;
double gLastAx = 0.0, gLastAy = -1.0, gLastAz = 0.0;
double gLastGx = 0.0, gLastGy = 0.0, gLastGz = 0.0;
uint32_t gLastOrient = 0;
uint32_t gPendingOrient = 0;
int64_t gPendingOrientSinceNs = 0;
int64_t gFirstDeliverNs = 0;
bool gPostBootResyncDone = false;
uint32_t gResyncTargetOrient = 0;
int64_t gResyncFollowupAtNs = 0;

uint32_t DeriveDeviceOrientation(double ax, double ay, double az)
{
    const double absX = std::fabs(ax);
    const double absY = std::fabs(ay);
    const double absZ = std::fabs(az);
    if (absZ > 0.90 && absX < 0.25 && absY < 0.25) {
        return az > 0.0 ? 5u : 6u;
    }
    if (absY >= absX * 1.15 && absY > 0.45) {
        return ay > 0.0 ? 1u : 2u;
    }
    if (absX >= absY * 1.15 && absX > 0.45) {
        return ax > 0.0 ? 3u : 4u;
    }
    return 0u;
}

void OnNativeAccelEvent(Sensor_Event *event)
{
    auto &api = OhSensor();
    if (!api.ready || !event) return;
    float *data = nullptr;
    uint32_t len = 0;
    if (api.getData(event, &data, &len) != 0 || !data || len < 3) return;
    int64_t tsNs = 0;
    api.getTimestamp(event, &tsNs);
    const double g = 9.80665;
    const double rawAx = static_cast<double>(data[0]) / g;
    const double rawAy = static_cast<double>(data[1]) / g;
    const double rawAz = static_cast<double>(data[2]) / g;

    uint32_t emitOrient = 0;
    bool needPostBootResync = false;
    double ax = rawAx, ay = rawAy, az = rawAz;
    double gx = 0.0, gy = 0.0, gz = 0.0;
    {
        std::lock_guard<std::mutex> lock(gSensorMutex);
        if (!gHasFilteredAccel) {
            gFilteredAx = rawAx;
            gFilteredAy = rawAy;
            gFilteredAz = rawAz;
            gHasFilteredAccel = true;
        } else {
            const double alpha = 0.2;
            gFilteredAx += alpha * (rawAx - gFilteredAx);
            gFilteredAy += alpha * (rawAy - gFilteredAy);
            gFilteredAz += alpha * (rawAz - gFilteredAz);
        }
        gLastAx = rawAx;
        gLastAy = rawAy;
        gLastAz = rawAz;
        gx = gLastGx;
        gy = gLastGy;
        gz = gLastGz;
        ax = gFilteredAx;
        ay = gFilteredAy;
        az = gFilteredAz;
        const uint32_t derived = DeriveDeviceOrientation(ax, ay, az);
        if (derived != 0 && derived != gLastOrient) {
            if (derived != gPendingOrient) {
                gPendingOrient = derived;
                gPendingOrientSinceNs = tsNs;
            } else if (tsNs - gPendingOrientSinceNs >= 180000000LL) {
                gLastOrient = derived;
                gPendingOrient = 0;
                emitOrient = derived;
            }
        } else {
            gPendingOrient = 0;
        }
        if (emitOrient == 0 && gResyncTargetOrient != 0 && tsNs >= gResyncFollowupAtNs) {
            emitOrient = gResyncTargetOrient;
            gResyncTargetOrient = 0;
            gResyncFollowupAtNs = 0;
            needPostBootResync = true;
        } else if (emitOrient == 0 && !gPostBootResyncDone && gFirstDeliverNs > 0 &&
            gLastOrient >= 2 && gLastOrient <= 4 &&
            (tsNs - gFirstDeliverNs) >= 25000000000LL) {
            // Pulse portrait first and complete to landscape 250ms later on the next sample
            gPostBootResyncDone = true;
            gResyncTargetOrient = gLastOrient;
            gResyncFollowupAtNs = tsNs + 250000000LL;
            needPostBootResync = true;
            emitOrient = 1;
        }
    }
    const uint64_t uTs = tsNs > 0 ? static_cast<uint64_t>(tsNs) : 0ULL;
    hm_iokit_hid_motion(rawAx, rawAy, rawAz, gx, gy, gz, uTs);
    if (emitOrient != 0) {
        uint32_t qh = 0, qt = 0, qp = 0;
        const int32_t status = hm_iokit_hid_orientation(emitOrient, uTs, &qh, &qt, &qp);
        if (status < 2) {
            // `backboardd` has not opened/bound the orientation HID queue yet; clear
            // `gLastOrient` so we retry once `notify_port` is registered instead of dropping it.
            std::lock_guard<std::mutex> lock(gSensorMutex);
            if (gLastOrient == emitOrient) {
                gLastOrient = 0;
            }
        } else {
            std::lock_guard<std::mutex> lock(gSensorMutex);
            if (gFirstDeliverNs == 0) {
                gFirstDeliverNs = tsNs;
            }
        }
        static uint32_t sRetryLogCount = 0;
        if (status >= 2 || (sRetryLogCount++ % 8) == 0) {
            VPM_HW_LOGI(
                "NativeSensor orientation -> %{public}u (ax=%{public}.2f ay=%{public}.2f az=%{public}.2f resync=%{public}d) status=%{public}d head=%{public}u tail=%{public}u pid=%{public}u loc=0x%{public}x",
                emitOrient, ax, ay, az, needPostBootResync ? 1 : 0, status, qh, qt, qp, hm_locationd_diag());
        }
    }
}

void OnNativeGyroEvent(Sensor_Event *event)
{
    auto &api = OhSensor();
    if (!api.ready || !event) return;
    float *data = nullptr;
    uint32_t len = 0;
    if (api.getData(event, &data, &len) != 0 || !data || len < 3) return;
    std::lock_guard<std::mutex> lock(gSensorMutex);
    gLastGx = static_cast<double>(data[0]);
    gLastGy = static_cast<double>(data[1]);
    gLastGz = static_cast<double>(data[2]);
}

void StartNativeMotionSensors()
{
    auto &api = OhSensor();
    api.Load();
    if (!api.ready) return;
    std::lock_guard<std::mutex> lock(gSensorMutex);
    if (!gAccelSub) {
        Sensor_SubscriptionId *id = api.createId();
        Sensor_SubscriptionAttribute *attr = api.createAttr();
        Sensor_Subscriber *sub = api.createSubscriber();
        if (id && attr && sub) {
            api.setIdType(id, SENSOR_TYPE_ACCELEROMETER);
            api.setInterval(attr, 50000000LL);
            api.setCallback(sub, OnNativeAccelEvent);
            const Sensor_Result r = api.subscribe(id, attr, sub);
            if (r == SENSOR_SUCCESS) {
                gAccelId = id;
                gAccelSub = sub;
                VPM_HW_LOGI("Native OH_Sensor ACCELEROMETER subscribed (50ms)");
            } else {
                VPM_HW_LOGW("Native OH_Sensor ACCELEROMETER subscribe failed ret=%{public}d", static_cast<int>(r));
                api.destroySubscriber(sub);
                api.destroyId(id);
            }
        } else {
            if (sub) api.destroySubscriber(sub);
            if (id) api.destroyId(id);
        }
        if (attr) api.destroyAttr(attr);
    }
    if (!gGyroSub) {
        Sensor_SubscriptionId *id = api.createId();
        Sensor_SubscriptionAttribute *attr = api.createAttr();
        Sensor_Subscriber *sub = api.createSubscriber();
        if (id && attr && sub) {
            api.setIdType(id, SENSOR_TYPE_GYROSCOPE);
            api.setInterval(attr, 50000000LL);
            api.setCallback(sub, OnNativeGyroEvent);
            const Sensor_Result r = api.subscribe(id, attr, sub);
            if (r == SENSOR_SUCCESS) {
                gGyroId = id;
                gGyroSub = sub;
                VPM_HW_LOGI("Native OH_Sensor GYROSCOPE subscribed (50ms)");
            } else {
                VPM_HW_LOGW("Native OH_Sensor GYROSCOPE subscribe failed ret=%{public}d", static_cast<int>(r));
                api.destroySubscriber(sub);
                api.destroyId(id);
            }
        } else {
            if (sub) api.destroySubscriber(sub);
            if (id) api.destroyId(id);
        }
        if (attr) api.destroyAttr(attr);
    }
}

void StopNativeMotionSensors()
{
    auto &api = OhSensor();
    std::lock_guard<std::mutex> lock(gSensorMutex);
    if (gAccelSub && gAccelId) {
        if (api.ready) {
            api.unsubscribe(gAccelId, gAccelSub);
            api.destroySubscriber(gAccelSub);
            api.destroyId(gAccelId);
        }
        gAccelSub = nullptr;
        gAccelId = nullptr;
    }
    if (gGyroSub && gGyroId) {
        if (api.ready) {
            api.unsubscribe(gGyroId, gGyroSub);
            api.destroySubscriber(gGyroSub);
            api.destroyId(gGyroId);
        }
        gGyroSub = nullptr;
        gGyroId = nullptr;
    }
    gHasFilteredAccel = false;
    gLastOrient = 0;
    gPendingOrient = 0;
    gFirstDeliverNs = 0;
    gPostBootResyncDone = false;
    gResyncTargetOrient = 0;
    gResyncFollowupAtNs = 0;
}
#endif

} // namespace

void hm_vpm_hw_init()
{
    if (gHwInitialized.exchange(true, std::memory_order_acq_rel)) {
        return;
    }
    OhAudio().Load();
    gBrightness.store(hm_iokit_get_display_brightness(), std::memory_order_release);
    gBrightnessSeq.store(hm_iokit_brightness_seq(), std::memory_order_release);
    hm_iokit_set_brightness_callback(OnRustBrightnessChanged);
    hm_iokit_set_audio_callbacks(
        OnRustAudioOutCtrl,
        OnRustAudioOutWrite,
        OnRustAudioInCtrl,
        OnRustAudioInRead);
#if defined(__OHOS__)
    StartNativeMotionSensors();
#endif
    VPM_HW_LOGI("VPM hardware bridges initialized (audio/mic/brightness/bluetooth/sensors)");
}

void hm_vpm_hw_shutdown()
{
    if (!gHwInitialized.exchange(false, std::memory_order_acq_rel)) {
        return;
    }
#if defined(__OHOS__)
    StopNativeMotionSensors();
#endif
    hm_iokit_set_brightness_callback(nullptr);
    hm_iokit_set_audio_callbacks(nullptr, nullptr, nullptr, nullptr);
    hm_vpm_audio_output_stop();
    hm_vpm_audio_input_stop();
}

void hm_vpm_hw_set_brightness_callback(HmVpmBrightnessCallback cb)
{
    gBrightnessCb.store(cb, std::memory_order_release);
}

void hm_vpm_hw_set_host_brightness(float brightness)
{
    const float clamped = std::isfinite(brightness) ? std::clamp(brightness, 0.0f, 1.0f) : 0.5f;
    gBrightness.store(clamped, std::memory_order_release);
    hm_iokit_set_display_brightness(clamped);
}

float hm_vpm_hw_get_brightness(uint64_t *outSeq)
{
    if (outSeq) {
        *outSeq = gBrightnessSeq.load(std::memory_order_acquire);
    }
    return gBrightness.load(std::memory_order_acquire);
}

int32_t hm_vpm_audio_output_start(uint32_t sampleRate, uint32_t channels)
{
    const uint32_t rate = (sampleRate >= 8000 && sampleRate <= 192000) ? sampleRate : 48000;
    const uint32_t ch = (channels >= 1 && channels <= 2) ? channels : 2;
    auto &oh = OhAudio();
    oh.Load();

    std::lock_guard<std::mutex> lock(gAudioOutMutex);
    if (gOutRunning && gOhRenderer && gOutSampleRate == rate && gOutChannels == ch) {
        return 0;
    }
    if (gOhRenderer) {
        if (oh.rendererStop) oh.rendererStop(gOhRenderer);
        if (oh.rendererRelease) oh.rendererRelease(gOhRenderer);
        gOhRenderer = nullptr;
    }
    gOutSampleRate = rate;
    gOutChannels = ch;
    gOutRing.Clear();

    if (!oh.builderCreate || !oh.builderGenRenderer || !oh.rendererStart) {
        gOutRunning = true;
        return 0;
    }

    void *builder = nullptr;
    if (oh.builderCreate(&builder, kOhStreamTypeRenderer) != 0 || !builder) {
        VPM_HW_LOGW("OH_AudioStreamBuilder_Create(renderer) failed");
        return -1;
    }
    if (oh.builderSetRate) oh.builderSetRate(builder, static_cast<int32_t>(rate));
    if (oh.builderSetChannels) oh.builderSetChannels(builder, static_cast<int32_t>(ch));
    if (oh.builderSetFormat) oh.builderSetFormat(builder, kOhSampleS16Le);
    if (oh.builderSetRendererInfo) oh.builderSetRendererInfo(builder, kOhUsageMusic);
    if (oh.builderSetLatencyMode) oh.builderSetLatencyMode(builder, kOhLatencyModeFast);
    if (oh.builderSetWriteCb) oh.builderSetWriteCb(builder, OnOhRendererWriteData, nullptr);

    void *renderer = nullptr;
    const int32_t genRet = oh.builderGenRenderer(builder, &renderer);
    if (oh.builderDestroy) oh.builderDestroy(builder);
    if (genRet != 0 || !renderer) {
        VPM_HW_LOGW("OH_AudioStreamBuilder_GenerateRenderer failed ret=%{public}d", genRet);
        return genRet != 0 ? genRet : -1;
    }
    if (oh.rendererSetVolume) {
        oh.rendererSetVolume(renderer, hm_iokit_get_audio_volume());
    }
    const int32_t startRet = oh.rendererStart(renderer);
    if (startRet != 0) {
        VPM_HW_LOGW("OH_AudioRenderer_Start failed ret=%{public}d", startRet);
        if (oh.rendererRelease) oh.rendererRelease(renderer);
        return startRet;
    }
    gOhRenderer = renderer;
    gOutRunning = true;
    VPM_HW_LOGI("OH_AudioRenderer started rate=%{public}u ch=%{public}u", rate, ch);
    return 0;
}

void hm_vpm_audio_output_stop()
{
    auto &oh = OhAudio();
    void *renderer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioOutMutex);
        renderer = gOhRenderer;
        gOhRenderer = nullptr;
        gOutRunning = false;
        gOutRing.Clear();
    }
    if (renderer) {
        if (oh.rendererStop) oh.rendererStop(renderer);
        if (oh.rendererRelease) oh.rendererRelease(renderer);
    }
}

int32_t hm_vpm_audio_output_write(const uint8_t *pcm, size_t byteLen, uint32_t sampleRate, uint32_t channels)
{
    if (!pcm || byteLen == 0) return 0;
    {
        bool needStart = false;
        {
            std::lock_guard<std::mutex> lock(gAudioOutMutex);
            needStart = !gOutRunning;
        }
        if (needStart) {
            (void)hm_vpm_audio_output_start(sampleRate, channels);
        }
    }
    size_t written = 0;
    {
        std::lock_guard<std::mutex> lock(gAudioOutMutex);
        written = gOutRing.Write(pcm, byteLen);
    }
    gOutBytesWritten.fetch_add(written, std::memory_order_relaxed);
    return static_cast<int32_t>(written);
}

void hm_vpm_audio_output_set_volume(float volume)
{
    const float clamped = std::isfinite(volume) ? std::clamp(volume, 0.0f, 1.0f) : 1.0f;
    hm_iokit_set_audio_volume(clamped);
    auto &oh = OhAudio();
    std::lock_guard<std::mutex> lock(gAudioOutMutex);
    if (gOhRenderer && oh.rendererSetVolume) {
        oh.rendererSetVolume(gOhRenderer, clamped);
    }
}

void hm_vpm_hw_set_mic_permission(bool granted)
{
    hm_iokit_set_mic_permission(granted);
    if (!granted) {
        hm_vpm_audio_input_stop();
    }
}

bool hm_vpm_hw_is_mic_permission_granted()
{
    return hm_iokit_is_mic_permission_granted();
}

int32_t hm_vpm_audio_input_start(uint32_t sampleRate, uint32_t channels)
{
    if (!hm_iokit_is_mic_permission_granted()) {
        VPM_HW_LOGW("Microphone capture denied: ohos.permission.MICROPHONE not granted");
        return -1;
    }
    const uint32_t rate = (sampleRate >= 8000 && sampleRate <= 192000) ? sampleRate : 48000;
    const uint32_t ch = (channels >= 1 && channels <= 2) ? channels : 1;
    auto &oh = OhAudio();
    oh.Load();

    std::lock_guard<std::mutex> lock(gAudioInMutex);
    if (gInRunning && gOhCapturer && gInSampleRate == rate && gInChannels == ch) {
        return 0;
    }
    if (gOhCapturer) {
        if (oh.capturerStop) oh.capturerStop(gOhCapturer);
        if (oh.capturerRelease) oh.capturerRelease(gOhCapturer);
        gOhCapturer = nullptr;
    }
    gInSampleRate = rate;
    gInChannels = ch;
    gInRing.Clear();

    if (!oh.builderCreate || !oh.builderGenCapturer || !oh.capturerStart) {
        gInRunning = true;
        return 0;
    }

    void *builder = nullptr;
    if (oh.builderCreate(&builder, kOhStreamTypeCapturer) != 0 || !builder) {
        VPM_HW_LOGW("OH_AudioStreamBuilder_Create(capturer) failed");
        return -1;
    }
    if (oh.builderSetRate) oh.builderSetRate(builder, static_cast<int32_t>(rate));
    if (oh.builderSetChannels) oh.builderSetChannels(builder, static_cast<int32_t>(ch));
    if (oh.builderSetFormat) oh.builderSetFormat(builder, kOhSampleS16Le);
    if (oh.builderSetCapturerInfo) oh.builderSetCapturerInfo(builder, kOhSourceTypeMic);
    if (oh.builderSetLatencyMode) oh.builderSetLatencyMode(builder, kOhLatencyModeFast);

    if (oh.builderSetCapReadCb) {
        oh.builderSetCapReadCb(builder, OnOhCapturerReadDataApi20, nullptr);
    } else if (oh.builderSetCapCbApi10) {
        OhCapturerCallbacksApi10 cbs {};
        cbs.onReadData = OnOhCapturerReadDataApi10;
        oh.builderSetCapCbApi10(builder, cbs, nullptr);
    }

    void *capturer = nullptr;
    const int32_t genRet = oh.builderGenCapturer(builder, &capturer);
    if (oh.builderDestroy) oh.builderDestroy(builder);
    if (genRet != 0 || !capturer) {
        VPM_HW_LOGW("OH_AudioStreamBuilder_GenerateCapturer failed ret=%{public}d", genRet);
        return genRet != 0 ? genRet : -1;
    }
    const int32_t startRet = oh.capturerStart(capturer);
    if (startRet != 0) {
        VPM_HW_LOGW("OH_AudioCapturer_Start failed ret=%{public}d", startRet);
        if (oh.capturerRelease) oh.capturerRelease(capturer);
        return startRet;
    }
    gOhCapturer = capturer;
    gInRunning = true;
    VPM_HW_LOGI("OH_AudioCapturer started rate=%{public}u ch=%{public}u", rate, ch);
    return 0;
}

void hm_vpm_audio_input_stop()
{
    auto &oh = OhAudio();
    void *capturer = nullptr;
    {
        std::lock_guard<std::mutex> lock(gAudioInMutex);
        capturer = gOhCapturer;
        gOhCapturer = nullptr;
        gInRunning = false;
        gInRing.Clear();
    }
    if (capturer) {
        if (oh.capturerStop) oh.capturerStop(capturer);
        if (oh.capturerRelease) oh.capturerRelease(capturer);
    }
}

int32_t hm_vpm_audio_input_read(uint8_t *outBuf, size_t capBytes)
{
    if (!outBuf || capBytes == 0) return 0;
    if (!hm_iokit_is_mic_permission_granted()) return -1;
    std::lock_guard<std::mutex> lock(gAudioInMutex);
    return static_cast<int32_t>(gInRing.Read(outBuf, capBytes));
}

void hm_vpm_hw_set_bluetooth_state(uint32_t cbManagerState, bool poweredOn)
{
    hm_iokit_set_bluetooth_state(cbManagerState, poweredOn);
    VPM_HW_LOGI("Bluetooth state updated cbState=%{public}u poweredOn=%{public}d",
        cbManagerState, poweredOn ? 1 : 0);
}

uint32_t hm_vpm_hw_get_bluetooth_state()
{
    return hm_iokit_get_bluetooth_state();
}

void hm_vpm_hw_bt_add_le_adv(
    const uint8_t *addr6,
    uint8_t addrType,
    bool connectable,
    int32_t rssi,
    const uint8_t *data,
    size_t dataLen)
{
    hm_bt_add_le_adv(addr6, addrType, connectable, rssi, data, dataLen);
}

void hm_vpm_hw_bt_add_classic_device(
    const uint8_t *addr6,
    uint32_t cod,
    int32_t rssi,
    const char *name,
    size_t nameLen)
{
    hm_bt_add_classic_device(addr6, cod, rssi, reinterpret_cast<const uint8_t *>(name), nameLen);
}

uint32_t hm_vpm_hw_bt_scan_want_state()
{
    return hm_bt_scan_want_state();
}

extern "C" void hm_hw_log_str(const char *msg)
{
    if (msg && msg[0]) {
        VPM_HW_LOGI("%{public}s", msg);
    }
}

namespace {
std::atomic<bool> gHostWifiPowered {true};
std::atomic<bool> gHostWifiAssociated {false};
std::atomic<int32_t> gHostWifiRssi {-55};

std::atomic<uint32_t> gHostBatteryPercent {100};
std::atomic<bool> gHostBatteryCharging {false};
std::atomic<bool> gHostBatteryExternal {false};

std::mutex gHostCellMutex;
bool gHostCellInService = false;
uint32_t gHostCellBars = 0;
uint32_t gHostCellDataType = 0;
std::string gHostCellCarrier;
} // namespace

extern "C" void hm_iokit_set_battery(uint32_t percent, bool charging, bool external);

void hm_vpm_hw_set_wifi_report(
    bool powered,
    bool associated,
    int32_t rssi,
    uint32_t frequency,
    uint32_t linkSpeed,
    uint8_t security,
    const char *ssid,
    const uint8_t *bssid6)
{
    gHostWifiPowered.store(powered, std::memory_order_release);
    gHostWifiAssociated.store(associated, std::memory_order_release);
    gHostWifiRssi.store(rssi, std::memory_order_release);
    const size_t ssidLen = ssid ? std::strlen(ssid) : 0;
    hm_wifi_set_report(
        powered,
        associated,
        rssi,
        frequency,
        linkSpeed,
        security,
        reinterpret_cast<const uint8_t *>(ssid),
        ssidLen,
        bssid6);
}

void hm_vpm_hw_get_wifi_status(bool *outPowered, bool *outAssociated, int32_t *outRssi)
{
    if (outPowered) *outPowered = gHostWifiPowered.load(std::memory_order_acquire);
    if (outAssociated) *outAssociated = gHostWifiAssociated.load(std::memory_order_acquire);
    if (outRssi) *outRssi = gHostWifiRssi.load(std::memory_order_acquire);
}

void hm_vpm_hw_set_battery(uint32_t percent, bool charging, bool external)
{
    const uint32_t clamped = std::max<uint32_t>(1u, std::min<uint32_t>(100u, percent));
    gHostBatteryPercent.store(clamped, std::memory_order_release);
    gHostBatteryCharging.store(charging, std::memory_order_release);
    gHostBatteryExternal.store(external, std::memory_order_release);
    hm_iokit_set_battery(clamped, charging, external);
}

void hm_vpm_hw_get_battery(uint32_t *outPercent, bool *outCharging, bool *outExternal)
{
    if (outPercent) *outPercent = gHostBatteryPercent.load(std::memory_order_acquire);
    if (outCharging) *outCharging = gHostBatteryCharging.load(std::memory_order_acquire);
    if (outExternal) *outExternal = gHostBatteryExternal.load(std::memory_order_acquire);
}

void hm_vpm_hw_set_cellular(
    bool inService,
    uint32_t bars,
    uint32_t dataNetworkType,
    const char *carrierName)
{
    std::lock_guard<std::mutex> lock(gHostCellMutex);
    gHostCellInService = inService;
    gHostCellBars = std::min<uint32_t>(4u, bars);
    gHostCellDataType = dataNetworkType;
    gHostCellCarrier = carrierName ? carrierName : "";
}

void hm_vpm_hw_get_cellular(
    bool *outInService,
    uint32_t *outBars,
    uint32_t *outDataNetworkType,
    std::string &outCarrier)
{
    std::lock_guard<std::mutex> lock(gHostCellMutex);
    if (outInService) *outInService = gHostCellInService;
    if (outBars) *outBars = gHostCellBars;
    if (outDataNetworkType) *outDataNetworkType = gHostCellDataType;
    outCarrier = gHostCellCarrier;
}

void hm_vpm_hw_set_wifi_scan_lines(const char *lines, size_t len)
{
    hm_wifi_set_scan_lines(reinterpret_cast<const uint8_t *>(lines), len);
}

uint64_t hm_vpm_hw_wifi_scan_request_seq()
{
    return hm_wifi_scan_request_seq();
}

std::string hm_vpm_hw_status_json()
{
    char buf[384];
    const float br = gBrightness.load(std::memory_order_acquire);
    const uint64_t brSeq = gBrightnessSeq.load(std::memory_order_acquire);
    const uint32_t btState = hm_iokit_get_bluetooth_state();
    const bool micOk = hm_iokit_is_mic_permission_granted();
    const uint64_t outBytes = gOutBytesWritten.load(std::memory_order_relaxed);
    const uint64_t inBytes = gInBytesCaptured.load(std::memory_order_relaxed);
    std::snprintf(
        buf,
        sizeof(buf),
        "{\"displayBrightness\":%.4f,\"displayBrightnessSeq\":%llu,"
        "\"audioOutBytes\":%llu,\"audioInBytes\":%llu,"
        "\"micGranted\":%s,\"bluetoothState\":%u}",
        static_cast<double>(br),
        static_cast<unsigned long long>(brSeq),
        static_cast<unsigned long long>(outBytes),
        static_cast<unsigned long long>(inBytes),
        micOk ? "true" : "false",
        btState);
    return std::string(buf);
}
