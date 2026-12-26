#include "control_center_kit.h"
#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
#include "../bluetooth/bluetooth_kit.h"
#include "../../../vpm_hardware_bridge.h"
#include "hm_log.h"

#include <algorithm>
#include <atomic>
#include <mutex>
#include <vector>

extern "C" {
float hm_iokit_get_display_brightness();
void hm_iokit_set_display_brightness(float brightness);
float hm_iokit_get_audio_volume();
bool hm_iokit_get_wifi_enabled();
void hm_iokit_set_wifi_enabled(bool enabled);
bool hm_iokit_get_cellular_enabled();
void hm_iokit_set_cellular_enabled(bool enabled);
bool hm_iokit_get_airplane_mode();
void hm_iokit_set_airplane_mode(bool enabled);
}

namespace hm::probe::kits {
namespace {

struct ControlCenterKitState {
    bool wifiMonInstalled = false;
    bool radiosInstalled = false;
    bool cellularInstalled = false;
    bool displayInstalled = false;
    bool volumeDsInstalled = false;
    bool volumeRouteDsInstalled = false;
    bool volumeCtrlInstalled = false;
    bool mruVolumeCtrlInstalled = false;
    bool mruVolumeVcInstalled = false;
    bool avSysCtrlInstalled = false;
    bool statusDomainsInstalled = false;
    bool bundleHookInstalled = false;
    void *origStatusDomainData = nullptr;
    void *origStatusDomainObserve = nullptr;
    void *origStatusDomainInvalidate = nullptr;
    void *clsWifiDomain = nullptr;
    void *clsBatteryDomain = nullptr;
    void *clsTelephonyDomain = nullptr;
    void *origDisplaySliderDidChange = nullptr;
    void *origDisplaySetBacklight = nullptr;
    void *origCellularButtonTapped = nullptr;
    void *origCellularSetEnabled = nullptr;
    void *origCellularSetSelected = nullptr;
    void *origCellularSetInoperative = nullptr;
    void *origMruSliderDidChange = nullptr;
    void *origBundleLoad = nullptr;
    void *origBundleLoadError = nullptr;

    struct DomainObserver {
        void *domain = nullptr;
        void *block = nullptr;
    };

    std::atomic<void *> blockCopyFn{nullptr};
    std::mutex observerMu;
    std::vector<DomainObserver> wifiObservers;
    std::vector<DomainObserver> batteryObservers;
    std::vector<DomainObserver> telephonyObservers;
    std::atomic<bool> statusTimerInstalled{false};

    bool hasLastWifi = false;
    bool lastWifiActive = false;
    uint64_t lastWifiBars = 0;

    bool hasLastBattery = false;
    uint32_t lastBatteryPercent = 0;
    bool lastBatteryCharging = false;
    bool lastBatteryExternal = false;

    bool hasLastTelephony = false;
    bool lastTelActive = false;
    bool lastTelAirplane = false;
    uint32_t lastTelBars = 0;
    uint32_t lastTelDataType = 0;
    std::string lastTelCarrier;
};

PerGuestState<ControlCenterKitState> gCcState;

bool AllControlCenterHooksInstalled(const ControlCenterKitState &st) {
    return st.wifiMonInstalled && st.radiosInstalled && st.cellularInstalled &&
           st.displayInstalled && st.volumeDsInstalled && st.volumeRouteDsInstalled &&
           st.volumeCtrlInstalled && st.mruVolumeCtrlInstalled &&
           st.mruVolumeVcInstalled && st.avSysCtrlInstalled && st.statusDomainsInstalled;
}

bool HookReturnTrue(void *, void *) { return true; }

void PostGuestNotificationUtf8(const char *name, void *sender) {
    GuestSceneCalls calls;
    void *nsName = Utf8ToGuestString(calls, name);
    if (!nsName) return;
    void *ncCls = calls.getClass("NSNotificationCenter");
    if (!ncCls) return;
    void *defImp = calls.lookup(ncCls, "defaultCenter");
    if (!defImp) return;
    using Msg0 = void *(*)(void *, void *);
    void *nc = reinterpret_cast<Msg0>(defImp)(ncCls, calls.selector("defaultCenter"));
    if (!nc) return;
    void *postImp = calls.lookup(nc, "postNotificationName:object:");
    if (!postImp) return;
    using Msg2 = void (*)(void *, void *, void *, void *);
    reinterpret_cast<Msg2>(postImp)(nc, calls.selector("postNotificationName:object:"), nsName, sender);
}

bool HookBundleLoad(void *self, void *cmd) {
    GuestX18Guard guard;
    void *orig = gCcState.current().origBundleLoad;
    if (!orig) return false;
    using OrigFn = bool (*)(void *, void *);
    const bool ok = reinterpret_cast<OrigFn>(orig)(self, cmd);
    if (ok && !AllControlCenterHooksInstalled(gCcState.current())) {
        GuestSceneCalls calls;
        InstallControlCenterKit(calls);
        InstallBluetoothKit(calls);
    }
    return ok;
}

bool HookBundleLoadError(void *self, void *cmd, void **errOut) {
    GuestX18Guard guard;
    void *orig = gCcState.current().origBundleLoadError;
    if (!orig) return false;
    using OrigFn = bool (*)(void *, void *, void **);
    const bool ok = reinterpret_cast<OrigFn>(orig)(self, cmd, errOut);
    if (ok && !AllControlCenterHooksInstalled(gCcState.current())) {
        GuestSceneCalls calls;
        InstallControlCenterKit(calls);
        InstallBluetoothKit(calls);
    }
    return ok;
}

// ---- SystemStatus.framework host telemetry passthrough (Status Bar) ----
void AutoreleaseGuestObj(GuestSceneCalls &calls, void *obj) {
    if (!obj) return;
    if (void *arImp = calls.lookup(obj, "autorelease")) {
        using Msg0 = void *(*)(void *, void *);
        reinterpret_cast<Msg0>(arImp)(obj, calls.selector("autorelease"));
    }
}

void InvokeDataBlock(void *block, void *data) {
    if (!block || !data) return;
    InvokeBlockVoidPtr(block, data);
}

void *BuildHostWifiStatusData(GuestSceneCalls &calls) {
    void *cls = calls.getClass("STMutableWifiStatusDomainData");
    if (!cls) return nullptr;
    using Msg0 = void *(*)(void *, void *);
    void *allocImp = calls.lookup(cls, "alloc");
    if (!allocImp) return nullptr;
    void *obj = reinterpret_cast<Msg0>(allocImp)(cls, calls.selector("alloc"));
    if (!obj) return nullptr;
    if (void *initImp = calls.lookup(obj, "init")) {
        obj = reinterpret_cast<Msg0>(initImp)(obj, calls.selector("init"));
    }
    if (!obj) return nullptr;

    bool powered = true, associated = false;
    int32_t rssi = -55;
    hm_vpm_hw_get_wifi_status(&powered, &associated, &rssi);
    const bool active = powered && associated && hm_iokit_get_wifi_enabled() && !hm_iokit_get_airplane_mode();
    uint64_t bars = 0;
    if (active) {
        if (rssi >= -55) bars = 3;
        else if (rssi >= -70) bars = 2;
        else bars = 1;
    }
    using SetBool = void (*)(void *, void *, bool);
    using SetU64 = void (*)(void *, void *, uint64_t);
    if (void *imp = calls.lookup(obj, "setWifiActive:")) {
        reinterpret_cast<SetBool>(imp)(obj, calls.selector("setWifiActive:"), active);
    }
    if (void *imp = calls.lookup(obj, "setSignalStrengthBars:")) {
        reinterpret_cast<SetU64>(imp)(obj, calls.selector("setSignalStrengthBars:"), bars);
    }
    AutoreleaseGuestObj(calls, obj);
    return obj;
}

void *BuildHostBatteryStatusData(GuestSceneCalls &calls) {
    void *cls = calls.getClass("STMutableBatteryStatusDomainData");
    if (!cls) return nullptr;
    using Msg0 = void *(*)(void *, void *);
    void *allocImp = calls.lookup(cls, "alloc");
    if (!allocImp) return nullptr;
    void *obj = reinterpret_cast<Msg0>(allocImp)(cls, calls.selector("alloc"));
    if (!obj) return nullptr;
    if (void *initImp = calls.lookup(obj, "init")) {
        obj = reinterpret_cast<Msg0>(initImp)(obj, calls.selector("init"));
    }
    if (!obj) return nullptr;

    uint32_t percent = 100;
    bool charging = false, external = false;
    hm_vpm_hw_get_battery(&percent, &charging, &external);
    // STBatteryStatusDomainChargingState: 0=None, 1=Charging, 2=NotCharging(plugged)
    const uint64_t chgState = charging ? 1u : (external ? 2u : 0u);
    using SetBool = void (*)(void *, void *, bool);
    using SetU64 = void (*)(void *, void *, uint64_t);
    if (void *imp = calls.lookup(obj, "setPercentCharge:")) {
        reinterpret_cast<SetU64>(imp)(obj, calls.selector("setPercentCharge:"), percent);
    }
    if (void *imp = calls.lookup(obj, "setChargingState:")) {
        reinterpret_cast<SetU64>(imp)(obj, calls.selector("setChargingState:"), chgState);
    }
    if (void *imp = calls.lookup(obj, "setBatterySaverModeActive:")) {
        reinterpret_cast<SetBool>(imp)(obj, calls.selector("setBatterySaverModeActive:"), false);
    }
    AutoreleaseGuestObj(calls, obj);
    return obj;
}

void *BuildHostTelephonyStatusData(GuestSceneCalls &calls) {
    void *cls = calls.getClass("STMutableTelephonyStatusDomainData");
    if (!cls) return nullptr;
    using Msg0 = void *(*)(void *, void *);
    void *allocImp = calls.lookup(cls, "alloc");
    if (!allocImp) return nullptr;
    void *obj = reinterpret_cast<Msg0>(allocImp)(cls, calls.selector("alloc"));
    if (!obj) return nullptr;
    if (void *initImp = calls.lookup(obj, "init")) {
        obj = reinterpret_cast<Msg0>(initImp)(obj, calls.selector("init"));
    }
    if (!obj) return nullptr;

    bool inService = false;
    uint32_t bars = 0, dataType = 0;
    std::string carrier;
    hm_vpm_hw_get_cellular(&inService, &bars, &dataType, carrier);
    const bool airplane = hm_iokit_get_airplane_mode();
    const bool active = inService && !airplane && hm_iokit_get_cellular_enabled();

    using SetBool = void (*)(void *, void *, bool);
    using SetU64 = void (*)(void *, void *, uint64_t);
    using SetObj = void (*)(void *, void *, void *);

    if (void *imp = calls.lookup(obj, "setCellularRadioCapabilityEnabled:")) {
        reinterpret_cast<SetBool>(imp)(obj, calls.selector("setCellularRadioCapabilityEnabled:"), !airplane);
    }
    if (void *imp = calls.lookup(obj, "setRadioModuleDead:")) {
        reinterpret_cast<SetBool>(imp)(obj, calls.selector("setRadioModuleDead:"), false);
    }

    if (void *simCls = calls.getClass("STMutableTelephonyStatusDomainSIMInfo")) {
        if (void *simAlloc = calls.lookup(simCls, "alloc")) {
            void *sim = reinterpret_cast<Msg0>(simAlloc)(simCls, calls.selector("alloc"));
            if (sim) {
                if (void *simInit = calls.lookup(sim, "init")) {
                    sim = reinterpret_cast<Msg0>(simInit)(sim, calls.selector("init"));
                }
            }
            if (sim) {
                if (void *imp = calls.lookup(sim, "setSIMPresent:")) {
                    reinterpret_cast<SetBool>(imp)(sim, calls.selector("setSIMPresent:"), active);
                }
                // STTelephonyStatusDomainServiceState: 2 = InService, 1 = Searching, 0 = NoService
                const uint64_t svcState = active ? 2u : 0u;
                if (void *imp = calls.lookup(sim, "setServiceState:")) {
                    reinterpret_cast<SetU64>(imp)(sim, calls.selector("setServiceState:"), svcState);
                }
                if (void *imp = calls.lookup(sim, "setCellularServiceState:")) {
                    reinterpret_cast<SetU64>(imp)(sim, calls.selector("setCellularServiceState:"), svcState);
                }
                if (void *imp = calls.lookup(sim, "setSignalStrengthBars:")) {
                    reinterpret_cast<SetU64>(imp)(sim, calls.selector("setSignalStrengthBars:"), active ? bars : 0u);
                }
                if (void *imp = calls.lookup(sim, "setMaxSignalStrengthBars:")) {
                    reinterpret_cast<SetU64>(imp)(sim, calls.selector("setMaxSignalStrengthBars:"), 4u);
                }
                if (void *imp = calls.lookup(sim, "setDataNetworkType:")) {
                    reinterpret_cast<SetU64>(imp)(sim, calls.selector("setDataNetworkType:"), active ? dataType : 0u);
                }
                if (active && !carrier.empty()) {
                    if (void *nsCarrier = Utf8ToGuestString(calls, carrier.c_str())) {
                        if (void *imp = calls.lookup(sim, "setServiceDescription:")) {
                            reinterpret_cast<SetObj>(imp)(sim, calls.selector("setServiceDescription:"), nsCarrier);
                        }
                    }
                }
                if (void *imp = calls.lookup(obj, "setSIMOneInfo:")) {
                    reinterpret_cast<SetObj>(imp)(obj, calls.selector("setSIMOneInfo:"), sim);
                }
                AutoreleaseGuestObj(calls, sim);
            }
        }
    }
    AutoreleaseGuestObj(calls, obj);
    return obj;
}

enum class StatusDomainKind {
    None,
    Wifi,
    Battery,
    Telephony,
};

StatusDomainKind ClassifyStatusDomain(GuestSceneCalls &calls, void *self) {
    auto &st = gCcState.current();
    if (!self) return StatusDomainKind::None;
    using Msg0 = void *(*)(void *, void *);
    void *clsImp = calls.lookup(self, "class");
    if (!clsImp) return StatusDomainKind::None;
    void *selfCls = reinterpret_cast<Msg0>(clsImp)(self, calls.selector("class"));
    if (!selfCls) return StatusDomainKind::None;
    if (st.clsWifiDomain && selfCls == st.clsWifiDomain) {
        return StatusDomainKind::Wifi;
    }
    if (st.clsBatteryDomain && selfCls == st.clsBatteryDomain) {
        return StatusDomainKind::Battery;
    }
    if (st.clsTelephonyDomain && selfCls == st.clsTelephonyDomain) {
        return StatusDomainKind::Telephony;
    }
    return StatusDomainKind::None;
}

void *CopyObserverBlock(ControlCenterKitState &st, GuestSceneCalls &calls, void *block) {
    if (!block) return nullptr;
    void *copyFn = st.blockCopyFn.load(std::memory_order_acquire);
    if (!copyFn) {
        uint64_t addr = GuestObjcRuntimeSymbol("__Block_copy");
        if (!addr) addr = GuestObjcRuntimeSymbol("_Block_copy");
        if (addr) {
            copyFn = reinterpret_cast<void *>(
                hm_pac_sign_pointer(hm_pac_strip_instruction(addr), 0, 0));
            st.blockCopyFn.store(copyFn, std::memory_order_release);
        }
    }
    if (copyFn) {
        using CopyFn = void *(*)(const void *);
        SyncCurrentGuestX18();
        if (void *copied = reinterpret_cast<CopyFn>(copyFn)(block)) {
            return copied;
        }
    }
    if (void *copyImp = calls.lookup(block, "copy")) {
        using Msg0 = void *(*)(void *, void *);
        if (void *copied = reinterpret_cast<Msg0>(copyImp)(block, calls.selector("copy"))) {
            return copied;
        }
    }
    return block;
}

void PollAndPushStatusDomains(GuestSceneCalls &calls) {
    auto &st = gCcState.current();

    std::vector<void *> wifiObs;
    std::vector<void *> batteryObs;
    std::vector<void *> telObs;
    {
        std::lock_guard<std::mutex> lock(st.observerMu);
        wifiObs.reserve(st.wifiObservers.size());
        for (const auto &o : st.wifiObservers) wifiObs.push_back(o.block);
        batteryObs.reserve(st.batteryObservers.size());
        for (const auto &o : st.batteryObservers) batteryObs.push_back(o.block);
        telObs.reserve(st.telephonyObservers.size());
        for (const auto &o : st.telephonyObservers) telObs.push_back(o.block);
    }

    if (!wifiObs.empty()) {
        bool powered = true, associated = false;
        int32_t rssi = -55;
        hm_vpm_hw_get_wifi_status(&powered, &associated, &rssi);
        const bool active = powered && associated && hm_iokit_get_wifi_enabled() && !hm_iokit_get_airplane_mode();
        uint64_t bars = 0;
        if (active) {
            if (rssi >= -55) bars = 3;
            else if (rssi >= -70) bars = 2;
            else bars = 1;
        }
        if (!st.hasLastWifi || active != st.lastWifiActive || bars != st.lastWifiBars) {
            st.hasLastWifi = true;
            st.lastWifiActive = active;
            st.lastWifiBars = bars;
            if (void *data = BuildHostWifiStatusData(calls)) {
                for (void *blk : wifiObs) {
                    if (blk) InvokeDataBlock(blk, data);
                }
            }
        }
    }

    if (!batteryObs.empty()) {
        uint32_t percent = 100;
        bool charging = false, external = false;
        hm_vpm_hw_get_battery(&percent, &charging, &external);
        if (!st.hasLastBattery || percent != st.lastBatteryPercent ||
            charging != st.lastBatteryCharging || external != st.lastBatteryExternal) {
            st.hasLastBattery = true;
            st.lastBatteryPercent = percent;
            st.lastBatteryCharging = charging;
            st.lastBatteryExternal = external;
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC",
                "Push battery status -> pct=%{public}u chg=%{public}d ext=%{public}d (obs=%{public}zu)",
                percent, charging ? 1 : 0, external ? 1 : 0, batteryObs.size());
            if (void *data = BuildHostBatteryStatusData(calls)) {
                for (void *blk : batteryObs) {
                    if (blk) InvokeDataBlock(blk, data);
                }
            }
        }
    }

    if (!telObs.empty()) {
        bool inService = false;
        uint32_t bars = 0, dataType = 0;
        std::string carrier;
        hm_vpm_hw_get_cellular(&inService, &bars, &dataType, carrier);
        const bool airplane = hm_iokit_get_airplane_mode();
        const bool active = inService && !airplane && hm_iokit_get_cellular_enabled();
        const uint32_t effBars = active ? bars : 0u;
        const uint32_t effDataType = active ? dataType : 0u;
        if (!st.hasLastTelephony || active != st.lastTelActive || airplane != st.lastTelAirplane ||
            effBars != st.lastTelBars || effDataType != st.lastTelDataType || carrier != st.lastTelCarrier) {
            st.hasLastTelephony = true;
            st.lastTelActive = active;
            st.lastTelAirplane = airplane;
            st.lastTelBars = effBars;
            st.lastTelDataType = effDataType;
            st.lastTelCarrier = carrier;
            if (void *data = BuildHostTelephonyStatusData(calls)) {
                for (void *blk : telObs) {
                    if (blk) InvokeDataBlock(blk, data);
                }
            }
        }
    }
}

void StatusTelemetryRunLoopTimerCb(void *, void *) {
    GuestX18Guard guard;
    GuestSceneCalls calls;
    PollAndPushStatusDomains(calls);
}

void InstallStatusTelemetryTimerIfNeeded() {
    auto &st = gCcState.current();
    if (st.statusTimerInstalled.load(std::memory_order_acquire)) {
        return;
    }
    using DlsymFn = void *(*)(void *, const char *);
    const auto dlsymAddr = hm_pac_strip_instruction(GuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsymAddr) return;
    auto dlsymFn = reinterpret_cast<DlsymFn>(hm_pac_sign_pointer(dlsymAddr, 0, 0));
    void *rtldDefault = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
    auto sym = [&](const char *name) -> void * {
        SyncCurrentGuestX18();
        return dlsymFn(rtldDefault, name);
    };
    using GetLoopFn = void *(*)();
    using GetTimeFn = double (*)();
    using TimerCb = void (*)(void *, void *);
    using CreateTimerFn = void *(*)(void *, double, double, uint64_t, int64_t, TimerCb, void *);
    using AddTimerFn = void (*)(void *, void *, void *);
    const auto getMain = reinterpret_cast<GetLoopFn>(sym("CFRunLoopGetMain"));
    const auto getTime = reinterpret_cast<GetTimeFn>(sym("CFAbsoluteTimeGetCurrent"));
    const auto createTimer = reinterpret_cast<CreateTimerFn>(sym("CFRunLoopTimerCreate"));
    const auto addTimer = reinterpret_cast<AddTimerFn>(sym("CFRunLoopAddTimer"));
    auto *commonModes = static_cast<void **>(sym("kCFRunLoopCommonModes"));
    if (!getMain || !getTime || !createTimer || !addTimer || !commonModes || !*commonModes) {
        return;
    }
    if (st.statusTimerInstalled.exchange(true, std::memory_order_acq_rel)) {
        return;
    }
    SyncCurrentGuestX18();
    void *mainLoop = getMain();
    if (mainLoop) {
        SyncCurrentGuestX18();
        const double now = getTime();
        const auto signedCb = reinterpret_cast<TimerCb>(
            hm_pac_sign_pointer(reinterpret_cast<uint64_t>(&StatusTelemetryRunLoopTimerCb), 0, 0));
        SyncCurrentGuestX18();
        void *timer = createTimer(nullptr, now + 1.5, 1.5, 0, 0, signedCb, nullptr);
        if (timer) {
            SyncCurrentGuestX18();
            addTimer(mainLoop, timer, *commonModes);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC",
                "Installed 1.5s CFRunLoopTimer for live Status Bar telemetry");
            return;
        }
    }
    st.statusTimerInstalled.store(false, std::memory_order_release);
}

void *BuildHostDomainDataForInstance(GuestSceneCalls &calls, void *self) {
    switch (ClassifyStatusDomain(calls, self)) {
        case StatusDomainKind::Wifi:
            return BuildHostWifiStatusData(calls);
        case StatusDomainKind::Battery:
            return BuildHostBatteryStatusData(calls);
        case StatusDomainKind::Telephony:
            return BuildHostTelephonyStatusData(calls);
        case StatusDomainKind::None:
        default:
            return nullptr;
    }
}

void *HookStStatusDomainData(void *self, void *cmd) {
    GuestX18Guard guard;
    GuestSceneCalls calls;
    if (void *hostData = BuildHostDomainDataForInstance(calls, self)) {
        return hostData;
    }
    if (void *orig = gCcState.current().origStatusDomainData) {
        SyncCurrentGuestX18();
        using OrigFn = void *(*)(void *, void *);
        return reinterpret_cast<OrigFn>(orig)(self, cmd);
    }
    return nullptr;
}

void HookStStatusDomainObserve(void *self, void *cmd, void *block) {
    GuestX18Guard guard;
    if (void *orig = gCcState.current().origStatusDomainObserve) {
        SyncCurrentGuestX18();
        using OrigFn = void (*)(void *, void *, void *);
        reinterpret_cast<OrigFn>(orig)(self, cmd, block);
    }
    GuestSceneCalls calls;
    const StatusDomainKind kind = ClassifyStatusDomain(calls, self);
    if (kind == StatusDomainKind::None) return;

    auto &st = gCcState.current();
    if (!block) {
        std::lock_guard<std::mutex> lock(st.observerMu);
        auto &vec = (kind == StatusDomainKind::Wifi)
            ? st.wifiObservers
            : (kind == StatusDomainKind::Battery ? st.batteryObservers : st.telephonyObservers);
        vec.erase(
            std::remove_if(vec.begin(), vec.end(),
                [self](const ControlCenterKitState::DomainObserver &o) { return o.domain == self; }),
            vec.end());
        return;
    }

    void *copiedBlock = CopyObserverBlock(st, calls, block);
    if (copiedBlock) {
        std::lock_guard<std::mutex> lock(st.observerMu);
        auto &vec = (kind == StatusDomainKind::Wifi)
            ? st.wifiObservers
            : (kind == StatusDomainKind::Battery ? st.batteryObservers : st.telephonyObservers);
        bool updated = false;
        for (auto &entry : vec) {
            if (entry.domain == self) {
                entry.block = copiedBlock;
                updated = true;
                break;
            }
        }
        if (!updated && vec.size() < 32) {
            vec.push_back({self, copiedBlock});
        }
    }
    InstallStatusTelemetryTimerIfNeeded();

    if (void *hostData = BuildHostDomainDataForInstance(calls, self)) {
        InvokeDataBlock(copiedBlock ? copiedBlock : block, hostData);
    }
}

void HookStStatusDomainInvalidate(void *self, void *cmd) {
    GuestX18Guard guard;
    auto &st = gCcState.current();
    if (self) {
        std::lock_guard<std::mutex> lock(st.observerMu);
        auto eraseSelf = [self](std::vector<ControlCenterKitState::DomainObserver> &vec) {
            vec.erase(
                std::remove_if(vec.begin(), vec.end(),
                    [self](const ControlCenterKitState::DomainObserver &o) { return o.domain == self; }),
                vec.end());
        };
        eraseSelf(st.wifiObservers);
        eraseSelf(st.batteryObservers);
        eraseSelf(st.telephonyObservers);
    }
    if (void *orig = st.origStatusDomainInvalidate) {
        SyncCurrentGuestX18();
        using OrigFn = void (*)(void *, void *);
        reinterpret_cast<OrigFn>(orig)(self, cmd);
    }
}

// ---- WFControlCenterStateMonitor (Control Center Wi-Fi virtual switch) ----
// WFControlCenterState: 1=Off, 2=Disconnected, 3=Associating, 4=Associated(ON)
int64_t HookWfState(void *, void *) {
    GuestX18Guard guard;
    return hm_iokit_get_wifi_enabled() ? 4 : 1;
}

void HookWfPerformAction(void *self, void *) {
    GuestX18Guard guard;
    const bool next = !hm_iokit_get_wifi_enabled();
    hm_iokit_set_wifi_enabled(next);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "WiFi toggle -> %{public}d", next ? 1 : 0);
    GuestSceneCalls calls;
    if (void *hImp = calls.lookup(self, "handler")) {
        using Msg0 = void *(*)(void *, void *);
        if (void *handler = reinterpret_cast<Msg0>(hImp)(self, calls.selector("handler"))) {
            InvokeVoidBlock(handler);
            return;
        }
    }
    if (void *sImp = calls.lookup(self, "setState:")) {
        using Msg1 = void (*)(void *, void *, int64_t);
        reinterpret_cast<Msg1>(sImp)(self, calls.selector("setState:"), next ? 4 : 1);
    }
}

void HookWfPerformActionCompletion(void *self, void *, void *completion) {
    GuestX18Guard guard;
    HookWfPerformAction(self, nullptr);
    if (completion) InvokeVoidBlock(completion);
}

// ---- RadiosPreferences (Control Center Airplane Mode virtual switch) ----
bool HookRadiosAirplaneMode(void *, void *) {
    GuestX18Guard guard;
    return hm_iokit_get_airplane_mode();
}

void HookRadiosSetAirplaneMode(void *self, void *, bool enabled) {
    GuestX18Guard guard;
    hm_iokit_set_airplane_mode(enabled);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "AirplaneMode toggle -> %{public}d", enabled ? 1 : 0);
    GuestSceneCalls calls;
    if (void *dImp = calls.lookup(self, "delegate")) {
        using Msg0 = void *(*)(void *, void *);
        if (void *del = reinterpret_cast<Msg0>(dImp)(self, calls.selector("delegate"))) {
            if (void *cImp = calls.lookup(del, "airplaneModeChanged")) {
                using MsgVoid0 = void (*)(void *, void *);
                reinterpret_cast<MsgVoid0>(cImp)(del, calls.selector("airplaneModeChanged"));
            }
        }
    }
    PostGuestNotificationUtf8("BluetoothPowerChangedNotification", nullptr);
}

// ---- CCUICellularDataModuleViewController (Control Center Cellular Data virtual switch) ----
bool HookCellularSelected(void *, void *) {
    GuestX18Guard guard;
    return hm_iokit_get_cellular_enabled();
}

bool HookCellularOff(void *, void *) {
    GuestX18Guard guard;
    return !hm_iokit_get_cellular_enabled();
}

void HookCellularSetEnabled(void *self, void *cmd, bool) {
    GuestX18Guard guard;
    if (void *orig = gCcState.current().origCellularSetEnabled) {
        using OrigFn = void (*)(void *, void *, bool);
        reinterpret_cast<OrigFn>(orig)(self, cmd, true);
    }
}

void HookCellularSetSelected(void *self, void *cmd, bool) {
    GuestX18Guard guard;
    if (void *orig = gCcState.current().origCellularSetSelected) {
        using OrigFn = void (*)(void *, void *, bool);
        reinterpret_cast<OrigFn>(orig)(self, cmd, hm_iokit_get_cellular_enabled());
    }
}

void HookCellularSetInoperative(void *self, void *cmd, bool) {
    GuestX18Guard guard;
    if (void *orig = gCcState.current().origCellularSetInoperative) {
        using OrigFn = void (*)(void *, void *, bool);
        reinterpret_cast<OrigFn>(orig)(self, cmd, false);
    }
}

void HookCellularButtonTapped(void *self, void *cmd, void *button, void *event) {
    GuestX18Guard guard;
    const bool next = !hm_iokit_get_cellular_enabled();
    hm_iokit_set_cellular_enabled(next);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "Cellular toggle -> %{public}d", next ? 1 : 0);
    GuestSceneCalls calls;
    if (void *sImp = calls.lookup(self, "setSelected:")) {
        using MsgBool = void (*)(void *, void *, bool);
        reinterpret_cast<MsgBool>(sImp)(self, calls.selector("setSelected:"), next);
    }
    if (void *subImp = calls.lookup(self, "setSubtitle:")) {
        using MsgObj = void (*)(void *, void *, void *);
        reinterpret_cast<MsgObj>(subImp)(self, calls.selector("setSubtitle:"),
            Utf8ToGuestString(calls, next ? "On" : "Off"));
    }
    void *orig = gCcState.current().origCellularButtonTapped;
    if (orig) {
        using OrigFn = void (*)(void *, void *, void *, void *);
        reinterpret_cast<OrigFn>(orig)(self, cmd, button, event);
    }
}

// ---- CCUIDisplayModuleViewController (Real Brightness -> HarmonyOS window.setWindowBrightness) ----
float HookDisplayBacklightLevel(void *, void *) {
    GuestX18Guard guard;
    return hm_iokit_get_display_brightness();
}

void HookDisplaySetBacklightLevel(void *self, void *cmd, float level) {
    GuestX18Guard guard;
    hm_iokit_set_display_brightness(level);
    void *orig = gCcState.current().origDisplaySetBacklight;
    if (orig) {
        using OrigFn = void (*)(void *, void *, float);
        reinterpret_cast<OrigFn>(orig)(self, cmd, level);
    }
}

void HookDisplaySliderValueDidChange(void *self, void *cmd, void *slider) {
    GuestX18Guard guard;
    if (slider) {
        GuestSceneCalls calls;
        if (void *vImp = calls.lookup(slider, "value")) {
            using MsgFloat = float (*)(void *, void *);
            const float val = reinterpret_cast<MsgFloat>(vImp)(slider, calls.selector("value"));
            hm_iokit_set_display_brightness(val);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "Brightness slider -> %{public}.3f", val);
        }
    }
    void *orig = gCcState.current().origDisplaySliderDidChange;
    if (orig) {
        using OrigFn = void (*)(void *, void *, void *);
        reinterpret_cast<OrigFn>(orig)(self, cmd, slider);
    }
}

// ---- MPVolumeController / MRUVolumeController / AVSystemController (Real Volume -> OHAudio) ----
uint32_t HookVolumeCapabilities(void *, void *) {
    return 7; // Relative (1) | Absolute (2) | Mute (4)
}

float HookVolumeDsGetVolume(void *, void *) {
    GuestX18Guard guard;
    return hm_iokit_get_audio_volume();
}

void NotifyVolumeDsDelegate(void *self, float vol) {
    GuestSceneCalls calls;
    void *dImp = calls.lookup(self, "delegate");
    if (!dImp) return;
    using Msg0 = void *(*)(void *, void *);
    void *del = reinterpret_cast<Msg0>(dImp)(self, calls.selector("delegate"));
    if (!del) return;
    if (void *cImp = calls.lookup(del, "volumeControllerDataSource:didChangeVolume:")) {
        using MsgVol = void (*)(void *, void *, void *, float);
        reinterpret_cast<MsgVol>(cImp)(
            del, calls.selector("volumeControllerDataSource:didChangeVolume:"), self, vol);
    }
}

void HookVolumeDsSetVolume(void *self, void *, float vol) {
    GuestX18Guard guard;
    hm_vpm_audio_output_set_volume(vol);
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "Volume slider -> %{public}.3f", vol);
    NotifyVolumeDsDelegate(self, hm_iokit_get_audio_volume());
}

void HookVolumeDsSetVolumeDelay(void *self, void *, float vol, double) {
    GuestX18Guard guard;
    hm_vpm_audio_output_set_volume(vol);
    NotifyVolumeDsDelegate(self, hm_iokit_get_audio_volume());
}

void HookVolumeDsNoop(void *, void *) {}

bool HookVolumeDsReturnFalse(void *, void *) { return false; }

void HookMruSliderValueDidChange(void *self, void *cmd, void *slider) {
    GuestX18Guard guard;
    if (slider) {
        GuestSceneCalls calls;
        if (void *vImp = calls.lookup(slider, "value")) {
            using MsgFloat = float (*)(void *, void *);
            const float val = reinterpret_cast<MsgFloat>(vImp)(slider, calls.selector("value"));
            hm_vpm_audio_output_set_volume(val);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "MRUVolume slider -> %{public}.3f", val);
        }
    }
    void *orig = gCcState.current().origMruSliderDidChange;
    if (orig) {
        using OrigFn = void (*)(void *, void *, void *);
        reinterpret_cast<OrigFn>(orig)(self, cmd, slider);
    }
}

bool HookAvSysCtrlGetVolume(void *, void *, float *outVol, void *) {
    GuestX18Guard guard;
    if (outVol) *outVol = hm_iokit_get_audio_volume();
    return true;
}

bool HookAvSysCtrlSetVolume(void *, void *, float vol, void *) {
    GuestX18Guard guard;
    hm_vpm_audio_output_set_volume(vol);
    return true;
}

} // namespace

void ResetControlCenterKit() { gCcState.eraseCurrent(); }

bool IsSpringBoardProcess()
{
    const auto &argv = CurrentSession().customArgv;
    if (argv.empty()) return false;
    const std::string &exe = argv[0];
    const size_t slash = exe.rfind('/');
    const std::string_view base = (slash == std::string::npos)
        ? std::string_view(exe)
        : std::string_view(exe).substr(slash + 1);
    return base == "SpringBoard" || base == "Carousel";
}

bool InstallControlCenterKit(GuestSceneCalls &calls)
{
    if (!IsSpringBoardProcess()) {
        return false;
    }
    auto &st = gCcState.current();
    bool installedAny = false;

    if (!st.wifiMonInstalled) {
        if (void *cls = calls.getClass("WFControlCenterStateMonitor")) {
            SwizzleInstanceMethod(calls, cls, "state", reinterpret_cast<void *>(HookWfState));
            SwizzleInstanceMethod(calls, cls, "performAction", reinterpret_cast<void *>(HookWfPerformAction));
            SwizzleInstanceMethod(calls, cls, "performAction:", reinterpret_cast<void *>(HookWfPerformActionCompletion));
            st.wifiMonInstalled = true;
            installedAny = true;
        }
    }
    if (!st.radiosInstalled) {
        if (void *cls = calls.getClass("RadiosPreferences")) {
            SwizzleInstanceMethod(calls, cls, "airplaneMode", reinterpret_cast<void *>(HookRadiosAirplaneMode));
            SwizzleInstanceMethod(calls, cls, "setAirplaneMode:", reinterpret_cast<void *>(HookRadiosSetAirplaneMode));
            st.radiosInstalled = true;
            installedAny = true;
        }
    }
    if (!st.cellularInstalled) {
        if (void *cls = calls.getClass("CCUICellularDataModuleViewController")) {
            SwizzleInstanceMethod(calls, cls, "isEnabled", reinterpret_cast<void *>(HookReturnTrue));
            SwizzleInstanceMethod(calls, cls, "isInoperative", reinterpret_cast<void *>(HookReturnFalse));
            SwizzleInstanceMethod(calls, cls, "isSelected", reinterpret_cast<void *>(HookCellularSelected));
            SwizzleInstanceMethod(calls, cls, "_isCellularDataDisabled", reinterpret_cast<void *>(HookReturnFalse));
            SwizzleInstanceMethod(calls, cls, "_isCellularDataActive", reinterpret_cast<void *>(HookCellularSelected));
            SwizzleInstanceMethod(calls, cls, "_isCellularDataOff", reinterpret_cast<void *>(HookCellularOff));
            st.origCellularSetEnabled = SwizzleInstanceMethod(
                calls, cls, "setEnabled:", reinterpret_cast<void *>(HookCellularSetEnabled));
            st.origCellularSetInoperative = SwizzleInstanceMethod(
                calls, cls, "setInoperative:", reinterpret_cast<void *>(HookCellularSetInoperative));
            st.origCellularSetSelected = SwizzleInstanceMethod(
                calls, cls, "setSelected:", reinterpret_cast<void *>(HookCellularSetSelected));
            st.origCellularButtonTapped = SwizzleInstanceMethod(
                calls, cls, "buttonTapped:forEvent:", reinterpret_cast<void *>(HookCellularButtonTapped));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC", "Hooked CCUICellularDataModuleViewController");
            st.cellularInstalled = true;
            installedAny = true;
        }
    }
    if (!st.displayInstalled) {
        if (void *cls = calls.getClass("CCUIDisplayModuleViewController")) {
            SwizzleInstanceMethod(calls, cls, "_backlightLevel", reinterpret_cast<void *>(HookDisplayBacklightLevel));
            st.origDisplaySetBacklight = SwizzleInstanceMethod(
                calls, cls, "_setBacklightLevel:", reinterpret_cast<void *>(HookDisplaySetBacklightLevel));
            st.origDisplaySliderDidChange = SwizzleInstanceMethod(
                calls, cls, "_sliderValueDidChange:", reinterpret_cast<void *>(HookDisplaySliderValueDidChange));
            st.displayInstalled = true;
            installedAny = true;
        }
    }
    if (!st.volumeDsInstalled) {
        if (void *cls = calls.getClass("MPVolumeControllerSystemDataSource")) {
            SwizzleInstanceMethod(calls, cls, "isVolumeControlAvailable", reinterpret_cast<void *>(HookReturnTrue));
            SwizzleInstanceMethod(calls, cls, "volumeControlCapabilities", reinterpret_cast<void *>(HookVolumeCapabilities));
            SwizzleInstanceMethod(calls, cls, "volume", reinterpret_cast<void *>(HookVolumeDsGetVolume));
            SwizzleInstanceMethod(calls, cls, "setVolume:", reinterpret_cast<void *>(HookVolumeDsSetVolume));
            SwizzleInstanceMethod(
                calls, cls, "setVolume:withNotificationDelay:", reinterpret_cast<void *>(HookVolumeDsSetVolumeDelay));
            SwizzleInstanceMethod(calls, cls, "_setup", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "_reload", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "reload", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "initializeVolume", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "_tearDown", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "isMuted", reinterpret_cast<void *>(HookVolumeDsReturnFalse));
            SwizzleInstanceMethod(calls, cls, "_supportsNativeMute", reinterpret_cast<void *>(HookVolumeDsReturnFalse));
            st.volumeDsInstalled = true;
            installedAny = true;
        }
    }
    if (!st.volumeRouteDsInstalled) {
        if (void *cls = calls.getClass("MPVolumeControllerRouteDataSource")) {
            SwizzleInstanceMethod(calls, cls, "isVolumeControlAvailable", reinterpret_cast<void *>(HookReturnTrue));
            SwizzleInstanceMethod(calls, cls, "volumeControlCapabilities", reinterpret_cast<void *>(HookVolumeCapabilities));
            SwizzleInstanceMethod(calls, cls, "volume", reinterpret_cast<void *>(HookVolumeDsGetVolume));
            SwizzleInstanceMethod(calls, cls, "setVolume:", reinterpret_cast<void *>(HookVolumeDsSetVolume));
            SwizzleInstanceMethod(
                calls, cls, "setVolume:withNotificationDelay:", reinterpret_cast<void *>(HookVolumeDsSetVolumeDelay));
            SwizzleInstanceMethod(calls, cls, "_initializeVolume", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "initializeVolume", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "reload", reinterpret_cast<void *>(HookVolumeDsNoop));
            SwizzleInstanceMethod(calls, cls, "isMuted", reinterpret_cast<void *>(HookVolumeDsReturnFalse));
            SwizzleInstanceMethod(calls, cls, "_supportsNativeMute", reinterpret_cast<void *>(HookVolumeDsReturnFalse));
            st.volumeRouteDsInstalled = true;
            installedAny = true;
        }
    }
    if (!st.volumeCtrlInstalled) {
        if (void *cls = calls.getClass("MPVolumeController")) {
            SwizzleInstanceMethod(calls, cls, "isVolumeControlAvailable", reinterpret_cast<void *>(HookReturnTrue));
            SwizzleInstanceMethod(calls, cls, "volumeControlCapabilities", reinterpret_cast<void *>(HookVolumeCapabilities));
            SwizzleInstanceMethod(calls, cls, "volumeValue", reinterpret_cast<void *>(HookVolumeDsGetVolume));
            SwizzleInstanceMethod(calls, cls, "setVolumeValue:", reinterpret_cast<void *>(HookVolumeDsSetVolume));
            st.volumeCtrlInstalled = true;
            installedAny = true;
        }
    }
    if (!st.mruVolumeCtrlInstalled) {
        if (void *cls = calls.getClass("MRUVolumeController")) {
            SwizzleInstanceMethod(calls, cls, "isVolumeControlAvailable", reinterpret_cast<void *>(HookReturnTrue));
            SwizzleInstanceMethod(calls, cls, "volumeControlCapabilities", reinterpret_cast<void *>(HookVolumeCapabilities));
            SwizzleInstanceMethod(calls, cls, "volumeValue", reinterpret_cast<void *>(HookVolumeDsGetVolume));
            SwizzleInstanceMethod(calls, cls, "setVolumeValue:", reinterpret_cast<void *>(HookVolumeDsSetVolume));
            st.mruVolumeCtrlInstalled = true;
            installedAny = true;
        }
    }
    if (!st.mruVolumeVcInstalled) {
        if (void *cls = calls.getClass("MRUVolumeViewController")) {
            st.origMruSliderDidChange = SwizzleInstanceMethod(
                calls, cls, "sliderValueDidChange:", reinterpret_cast<void *>(HookMruSliderValueDidChange));
            st.mruVolumeVcInstalled = true;
            installedAny = true;
        }
    }
    if (!st.avSysCtrlInstalled) {
        if (void *cls = calls.getClass("AVSystemController")) {
            SwizzleInstanceMethod(calls, cls, "getVolume:forCategory:", reinterpret_cast<void *>(HookAvSysCtrlGetVolume));
            SwizzleInstanceMethod(calls, cls, "setVolumeTo:forCategory:", reinterpret_cast<void *>(HookAvSysCtrlSetVolume));
            st.avSysCtrlInstalled = true;
            installedAny = true;
        }
    }
    if (!st.statusDomainsInstalled) {
        if (void *baseCls = calls.getClass("STStatusDomain")) {
            st.clsWifiDomain = calls.getClass("STWifiStatusDomain");
            st.clsBatteryDomain = calls.getClass("STBatteryStatusDomain");
            st.clsTelephonyDomain = calls.getClass("STTelephonyStatusDomain");
            st.origStatusDomainData = SwizzleInstanceMethod(
                calls, baseCls, "data", reinterpret_cast<void *>(HookStStatusDomainData));
            st.origStatusDomainObserve = SwizzleInstanceMethod(
                calls, baseCls, "observeDataWithBlock:", reinterpret_cast<void *>(HookStStatusDomainObserve));
            st.origStatusDomainInvalidate = SwizzleInstanceMethod(
                calls, baseCls, "invalidate", reinterpret_cast<void *>(HookStStatusDomainInvalidate));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosCC",
                "Hooked STStatusDomain (wifi=%{public}p bat=%{public}p tel=%{public}p)",
                st.clsWifiDomain, st.clsBatteryDomain, st.clsTelephonyDomain);
            st.statusDomainsInstalled = true;
            installedAny = true;
        }
    }
    if (!st.bundleHookInstalled) {
        if (void *cls = calls.getClass("NSBundle")) {
            st.origBundleLoad = SwizzleInstanceMethod(
                calls, cls, "load", reinterpret_cast<void *>(HookBundleLoad));
            st.origBundleLoadError = SwizzleInstanceMethod(
                calls, cls, "loadAndReturnError:", reinterpret_cast<void *>(HookBundleLoadError));
            st.bundleHookInstalled = true;
            installedAny = true;
        }
    }
    return installedAny;
}

} // namespace hm::probe::kits
#endif
