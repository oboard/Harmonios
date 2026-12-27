#include "foundation_kit.h"

#include <cctype>
#include <cstdio>
#include <cstring>
#include <dirent.h>
#include <mutex>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <unordered_map>
#include <unordered_set>

extern "C" bool hm_sysctl_is_watchos();

#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
namespace hm::probe::kits {
namespace {

struct UserDefaultsSuiteStore {
    void *dict = nullptr; // retained guest NSMutableDictionary*
    std::unordered_set<std::string> removedKeys;
    std::string guestPlistPath;
};

struct FoundationGuestState {
    bool userDefaultsInstalled = false;
    bool fileCoordInstalled = false;
    bool provisioningInstalled = false;
    bool fileManagerDirUrlInstalled = false;
    bool attInstalled = false;
    bool ctCarrierInstalled = false;
    bool numberFormatterInstalled = false;
    bool appearanceTintInstalled = false;
    bool deviceIdInstalled = false;
    bool utTypeInstalled = false;
    void *origAppearanceTintColor = nullptr;
    void *origNumberFromString = nullptr;
    void *origIdentifierForVendor = nullptr;
    void *cachedVendorUuid = nullptr; // retained guest NSUUID*
    void *stubCtCarrier = nullptr;
    void *origContentsOfDirAtUrl = nullptr;
    void *origEnumeratorAtUrl = nullptr;
    void *origUserDefaultsObjectForKey = nullptr;
    void *origUserDefaultsSetObjectForKey = nullptr;
    void *origUserDefaultsRemoveObjectForKey = nullptr;
    void *origUserDefaultsBoolForKey = nullptr;
    void *origUserDefaultsIntegerForKey = nullptr;
    void *origUserDefaultsDoubleForKey = nullptr;
    void *origUserDefaultsFloatForKey = nullptr;
    void *origUserDefaultsStringForKey = nullptr;
    void *origUserDefaultsArrayForKey = nullptr;
    void *origUserDefaultsDictionaryForKey = nullptr;
    void *origUserDefaultsDataForKey = nullptr;
    void *origUserDefaultsStringArrayForKey = nullptr;
    std::unordered_map<std::string, UserDefaultsSuiteStore> userDefaultsSuites;
    std::vector<void *> pendingAttHandlers;
    void *blockCopyFn = nullptr;
    bool blockCopyLookedUp = false;
    void *blockReleaseFn = nullptr;
    bool blockReleaseLookedUp = false;
    void *mainQueueDrainFn = nullptr;
    bool mainQueueDrainLookedUp = false;
};

PerGuestState<FoundationGuestState> gFoundationGuest;

void *HookUIDeviceIdentifierForVendor(void *self, void *sel)
{
    GuestX18Guard guard;
    auto &fg = gFoundationGuest.current();
    if (fg.origIdentifierForVendor) {
        using OrigFn = void *(*)(void *, void *);
        SyncCurrentGuestX18();
        if (void *res = reinterpret_cast<OrigFn>(fg.origIdentifierForVendor)(self, sel)) {
            return res;
        }
    }
    if (fg.cachedVendorUuid) {
        return fg.cachedVendorUuid;
    }
    GuestSceneCalls calls;
    // Derive a deterministic RFC 4122 v4-formatted UUID from the guest bundle ID
    // so apps receive a stable non-nil identifierForVendor across launches.
    std::string seed = "fun.oboard.harmonios.guest";
    if (void *bundleCls = calls.getClass("NSBundle")) {
        if (void *mainBundle = calls.callObject(bundleCls, "mainBundle")) {
            if (void *bid = calls.callObject(mainBundle, "bundleIdentifier")) {
                std::string s = GuestStringToUtf8(calls, bid);
                if (!s.empty()) seed = s;
            }
        }
    }
    uint64_t h1 = 0xcbf29ce484222325ULL;
    uint64_t h2 = 0x84222325cbf29ce4ULL;
    for (unsigned char c : seed) {
        h1 ^= c;
        h1 *= 0x100000001b3ULL;
        h2 ^= static_cast<uint64_t>(c) * 31ULL;
        h2 *= 0x9e3779b97f4a7c15ULL;
    }
    uint32_t d1 = static_cast<uint32_t>(h1 >> 32);
    uint16_t d2 = static_cast<uint16_t>((h1 >> 16) & 0xffffU);
    uint16_t d3 = static_cast<uint16_t>((h1 & 0x0fffU) | 0x4000U);
    uint16_t d4 = static_cast<uint16_t>(((h2 >> 48) & 0x3fffU) | 0x8000U);
    uint64_t d5 = h2 & 0x0000ffffffffffffULL;
    char uuidBuf[40] {};
    std::snprintf(uuidBuf, sizeof(uuidBuf), "%08X-%04X-%04X-%04X-%012llX",
        d1, d2, d3, d4, static_cast<unsigned long long>(d5));

    void *uuidCls = calls.getClass("NSUUID");
    void *uuidStr = Utf8ToGuestString(calls, uuidBuf);
    if (!uuidCls || !uuidStr) return nullptr;
    void *allocObj = calls.callObject(uuidCls, "alloc");
    if (!allocObj) return nullptr;
    using InitUuidFn = void *(*)(void *, void *, void *);
    void *imp = calls.lookup(allocObj, "initWithUUIDString:");
    if (!imp) return nullptr;
    void *uuidObj = reinterpret_cast<InitUuidFn>(imp)(
        allocObj, calls.selector("initWithUUIDString:"), uuidStr);
    if (uuidObj) {
        fg.cachedVendorUuid = uuidObj; // already +1 retained from alloc/init
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
            "Synthesized UIDevice.identifierForVendor=%{public}s for %{public}s",
            uuidBuf, seed.c_str());
    }
    return uuidObj;
}

void *HookAppearanceTintColor(void *self, void *sel)
{
    GuestX18Guard guard;
    if (void *orig = gFoundationGuest.current().origAppearanceTintColor) {
        using OrigFn = void *(*)(void *, void *);
        SyncCurrentGuestX18();
        if (void *res = reinterpret_cast<OrigFn>(orig)(self, sel)) return res;
    }
    GuestSceneCalls calls;
    if (void *colorCls = calls.getClass("UIColor")) {
        if (void *c = calls.callObject(colorCls, "systemTealColor")) return c;
        if (void *c = calls.callObject(colorCls, "systemBlueColor")) return c;
    }
    return nullptr;
}

void *HookNumberFormatterNumberFromString(void *self, void *sel, void *strObj)
{
    GuestX18Guard guard;
    void *orig = gFoundationGuest.current().origNumberFromString;
    if (orig) {
        using OrigFn = void *(*)(void *, void *, void *);
        SyncCurrentGuestX18();
        void *res = reinterpret_cast<OrigFn>(orig)(self, sel, strObj);
        if (res) return res;
    }
    if (!strObj) return nullptr;
    GuestSceneCalls calls;
    std::string s = GuestStringToUtf8(calls, strObj);
    // Trim leading/trailing whitespace
    size_t start = 0;
    while (start < s.size() && (s[start] == ' ' || s[start] == '\t' || s[start] == '\n' || s[start] == '\r')) ++start;
    size_t end = s.size();
    while (end > start && (s[end - 1] == ' ' || s[end - 1] == '\t' || s[end - 1] == '\n' || s[end - 1] == '\r')) --end;
    if (start >= end) return nullptr;
    std::string trimmed = s.substr(start, end - start);
    void *numCls = calls.getClass("NSNumber");
    if (!numCls) return nullptr;
    char *endPtr = nullptr;
    if (trimmed.find('.') == std::string::npos && trimmed.find('e') == std::string::npos && trimmed.find('E') == std::string::npos) {
        long long iv = std::strtoll(trimmed.c_str(), &endPtr, 10);
        if (endPtr && *endPtr == '\0') {
            using NumLLFn = void *(*)(void *, void *, long long);
            if (void *imp = calls.lookup(numCls, "numberWithLongLong:")) {
                return reinterpret_cast<NumLLFn>(imp)(numCls, calls.selector("numberWithLongLong:"), iv);
            }
        }
    }
    endPtr = nullptr;
    double dv = std::strtod(trimmed.c_str(), &endPtr);
    if (endPtr && *endPtr == '\0') {
        using NumDblFn = void *(*)(void *, void *, double);
        if (void *imp = calls.lookup(numCls, "numberWithDouble:")) {
            return reinterpret_cast<NumDblFn>(imp)(numCls, calls.selector("numberWithDouble:"), dv);
        }
    }
    return nullptr;
}

void *HookCtCarrierNumericCode(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    static int logged = 0;
    if (++logged <= 2) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
            "CTCarrier numeric code hook called -> 65535");
    }
    // Match iOS 16+ deprecated CTCarrier placeholder ("65535") so callers passing
    // mobileCountryCode/mobileNetworkCode to NSNumberFormatter always get a valid NSNumber.
    return Utf8ToGuestString(calls, "65535");
}

void *HookCtCarrierIsoCode(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    return Utf8ToGuestString(calls, "--");
}

bool HookCtCarrierAllowsVoip(void *, void *)
{
    GuestX18Guard guard;
    return true;
}

void *HookCtSubscriberCellularProvider(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    auto &fg = gFoundationGuest.current();
    if (fg.stubCtCarrier) return fg.stubCtCarrier;
    void *obj = nullptr;
    if (void *ctCls = calls.getClass("CTCarrier")) {
        obj = calls.callObject(calls.callObject(ctCls, "alloc"), "init");
    }
    if (!obj) {
        void *stubCls = calls.getClass("HMStubCTCarrier");
        if (!stubCls) {
            using AllocClsFn = void *(*)(void *, const char *, size_t);
            using AddMethodFn = bool (*)(void *, void *, void *, const char *);
            using RegClsFn = void (*)(void *);
            const auto allocCls = reinterpret_cast<AllocClsFn>(GuestObjcRuntimeSymbol("_objc_allocateClassPair"));
            const auto addMethod = reinterpret_cast<AddMethodFn>(GuestObjcRuntimeSymbol("_class_addMethod"));
            const auto regCls = reinterpret_cast<RegClsFn>(GuestObjcRuntimeSymbol("_objc_registerClassPair"));
            if (allocCls && addMethod && regCls) {
                stubCls = allocCls(calls.getClass("NSObject"), "HMStubCTCarrier", 0);
                if (stubCls) {
                    addMethod(stubCls, calls.selector("mobileCountryCode"), reinterpret_cast<void *>(&HookCtCarrierNumericCode), "@@:");
                    addMethod(stubCls, calls.selector("mobileNetworkCode"), reinterpret_cast<void *>(&HookCtCarrierNumericCode), "@@:");
                    addMethod(stubCls, calls.selector("isoCountryCode"), reinterpret_cast<void *>(&HookCtCarrierIsoCode), "@@:");
                    addMethod(stubCls, calls.selector("carrierName"), reinterpret_cast<void *>(&HookCtCarrierIsoCode), "@@:");
                    addMethod(stubCls, calls.selector("allowsVOIP"), reinterpret_cast<void *>(&HookCtCarrierAllowsVoip), "B@:");
                    regCls(stubCls);
                }
            }
        }
        if (stubCls) {
            obj = calls.callObject(calls.callObject(stubCls, "alloc"), "init");
        }
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
        "CTTelephonyNetworkInfo.subscriberCellularProvider -> %{public}p", obj);
    if (obj) {
        fg.stubCtCarrier = obj;
    }
    return obj;
}

void *HookCtTelephonyInit(void *self, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    if (void *nsObj = calls.getClass("NSObject")) {
        void *sel = calls.selector("init");
        using GetMethodFn = void *(*)(void *, void *);
        using GetImpFn = void *(*)(void *);
        const auto getMethod = reinterpret_cast<GetMethodFn>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
        const auto getImp = reinterpret_cast<GetImpFn>(GuestObjcRuntimeSymbol("_method_getImplementation"));
        if (getMethod && getImp) {
            if (void *m = getMethod(nsObj, sel)) {
                if (void *imp = getImp(m)) {
                    using InitFn = void *(*)(void *, void *);
                    SyncCurrentGuestX18();
                    return reinterpret_cast<InitFn>(imp)(self, sel);
                }
            }
        }
    }
    return self;
}

void *HookCtTelephonyNil(void *, void *) { return nullptr; }
void HookCtTelephonyNoop(void *, void *, void *) {}

void *HookCtServiceSubscriberCellularProviders(void *, void *)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    void *carrier = HookCtSubscriberCellularProvider(nullptr, nullptr);
    if (!carrier) return nullptr;
    void *dictCls = calls.getClass("NSDictionary");
    void *key = Utf8ToGuestString(calls, "0000000100000001");
    if (!dictCls || !key) return nullptr;
    using DictWithObjKeyFn = void *(*)(void *, void *, void *, void *);
    if (void *imp = calls.lookup(dictCls, "dictionaryWithObject:forKey:")) {
        return reinterpret_cast<DictWithObjKeyFn>(imp)(
            dictCls, calls.selector("dictionaryWithObject:forKey:"), carrier, key);
    }
    return nullptr;
}
std::recursive_mutex gUserDefaultsMutex;
thread_local int gUserDefaultsBridgeDepth = 0;
thread_local int gUserDefaultsMutateOrigDepth = 0;

struct UserDefaultsDepthGuard {
    UserDefaultsDepthGuard() { ++gUserDefaultsBridgeDepth; }
    ~UserDefaultsDepthGuard() { --gUserDefaultsBridgeDepth; }
};

struct UserDefaultsMutateOrigGuard {
    UserDefaultsMutateOrigGuard() { ++gUserDefaultsMutateOrigDepth; }
    ~UserDefaultsMutateOrigGuard() { --gUserDefaultsMutateOrigDepth; }
};

template <typename Fn>
void WithSigSafeUserDefaultsLock(Fn &&fn)
{
    gUserDefaultsMutex.lock();
    const int savedDepth = gUserDefaultsBridgeDepth;
    sigjmp_buf guardJump {};
    auto *savedProbe = activeProbe;
    activeProbe = &guardJump;
    if (sigsetjmp(guardJump, 1) == 0) {
        fn();
        activeProbe = savedProbe;
        gUserDefaultsBridgeDepth = savedDepth;
        gUserDefaultsMutex.unlock();
    } else {
        activeProbe = savedProbe;
        gUserDefaultsBridgeDepth = savedDepth;
        gUserDefaultsMutex.unlock();
        if (savedProbe) siglongjmp(*savedProbe, 1);
    }
}

// CFPreferences XPC daemon (cfprefsd) is disabled in the guest container, so
// standard NSUserDefaults writes are dropped on read-back. Mirror writes into
// a per-suite guest NSMutableDictionary persisted as a plist under
// /var/mobile/Library/Preferences/<suite>.plist while still forwarding to
// original NSUserDefaults methods for KVO (@AppStorage) and registerDefaults:.

std::string ResolveUserDefaultsSuiteKey(const GuestSceneCalls &calls, void *self)
{
    std::string raw = "standard";
    if (self && calls.lookup(self, "_identifier")) {
        if (void *ident = calls.callObject(self, "_identifier")) {
            std::string s = GuestStringToUtf8(calls, ident);
            if (!s.empty()) raw = s;
        }
    }
    std::string safe;
    safe.reserve(raw.size());
    for (unsigned char c : raw) {
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
            (c >= '0' && c <= '9') || c == '.' || c == '_' || c == '-') {
            safe.push_back(static_cast<char>(c));
        } else {
            safe.push_back('_');
        }
    }
    return safe.empty() ? std::string("standard") : safe;
}

UserDefaultsSuiteStore &GetOrLoadUserDefaultsSuiteLocked(const GuestSceneCalls &calls, void *self)
{
    UserDefaultsDepthGuard depth;
    const std::string key = ResolveUserDefaultsSuiteKey(calls, self);
    auto &suites = gFoundationGuest.current().userDefaultsSuites;
    auto it = suites.find(key);
    if (it != suites.end()) return it->second;

    UserDefaultsSuiteStore store;
    if (const auto *guest = CurrentSession().g_activeGuest; guest && !guest->dataRoot.empty()) {
        std::string libDir = guest->dataRoot + "/Library";
        std::string prefDir = libDir + "/Preferences";
        mkdir(libDir.c_str(), 0700);
        mkdir(prefDir.c_str(), 0700);
        store.guestPlistPath = "/var/mobile/Library/Preferences/hm_defaults_" + key + ".plist";
    }

    if (!store.guestPlistPath.empty()) {
        if (void *nsDictCls = calls.getClass("NSDictionary")) {
            if (void *pathStr = Utf8ToGuestString(calls, store.guestPlistPath.c_str())) {
                if (void *loaded = calls.callObjects(nsDictCls, "dictionaryWithContentsOfFile:", pathStr)) {
                    store.dict = calls.callObject(loaded, "mutableCopy");
                }
            }
        }
    }
    if (!store.dict) {
        if (void *mutCls = calls.getClass("NSMutableDictionary")) {
            if (void *allocObj = calls.callObject(mutCls, "alloc")) {
                store.dict = calls.callObject(allocObj, "init");
            }
        }
    }
    auto [inserted, _] = suites.emplace(key, std::move(store));
    return inserted->second;
}

void PersistUserDefaultsSuiteLocked(const GuestSceneCalls &calls, const UserDefaultsSuiteStore &store)
{
    if (!store.dict || store.guestPlistPath.empty()) return;
    UserDefaultsDepthGuard depth;
    void *pathStr = Utf8ToGuestString(calls, store.guestPlistPath.c_str());
    if (!pathStr) return;
    void *imp = calls.lookup(store.dict, "writeToFile:atomically:");
    if (!imp) return;
    using WriteFn = bool (*)(void *, void *, void *, bool);
    reinterpret_cast<WriteFn>(imp)(store.dict, calls.selector("writeToFile:atomically:"), pathStr, true);
}

bool LookupUserDefaultsLocal(const GuestSceneCalls &calls, void *self, void *key, void **valueOut, bool *removedOut)
{
    *valueOut = nullptr;
    *removedOut = false;
    bool found = false;
    WithSigSafeUserDefaultsLock([&]() {
        auto &suite = GetOrLoadUserDefaultsSuiteLocked(calls, self);
        if (suite.dict) {
            UserDefaultsDepthGuard depth;
            if (void *val = calls.callObjects(suite.dict, "objectForKey:", key)) {
                calls.callObject(val, "retain");
                calls.callObject(val, "autorelease");
                *valueOut = val;
                found = true;
                return;
            }
        }
        if (calls.lookup(key, "UTF8String")) {
            const std::string keyUtf8 = GuestStringToUtf8(calls, key);
            if (!keyUtf8.empty() && suite.removedKeys.count(keyUtf8)) {
                *removedOut = true;
                found = true;
                return;
            }
        }
    });
    return found;
}

void *HookUserDefaultsObjectForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = void *(*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsObjectForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : nullptr;
    }

    GuestSceneCalls calls;
    if (hm_liquidGlassEnabled.load(std::memory_order_relaxed) &&
        !hm_sysctl_is_watchos() &&
        calls.lookup(key, "UTF8String")) {
        if (GuestStringToUtf8(calls, key) == "com.apple.SwiftUI.IgnoreSolariumHardwareCheck") {
            return calls.callObjects(calls.getClass("NSNumber"), "numberWithBool:", reinterpret_cast<void *>(1));
        }
    }
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        return removed ? nullptr : val;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return nullptr;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return nullptr;
}

bool HookUserDefaultsBoolForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = bool (*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsBoolForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : false;
    }
    GuestSceneCalls calls;
    if (hm_liquidGlassEnabled.load(std::memory_order_relaxed) &&
        !hm_sysctl_is_watchos() &&
        calls.lookup(key, "UTF8String")) {
        if (GuestStringToUtf8(calls, key) == "com.apple.SwiftUI.IgnoreSolariumHardwareCheck") {
            return true;
        }
    }
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return false;
        UserDefaultsDepthGuard depth;
        if (calls.lookup(val, "boolValue")) {
            return (calls.callCount(val, "boolValue") & 0xff) != 0;
        }
        return false;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return false;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return false;
}

int64_t HookUserDefaultsIntegerForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = int64_t (*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsIntegerForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : 0;
    }
    GuestSceneCalls calls;
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return 0;
        UserDefaultsDepthGuard depth;
        if (calls.lookup(val, "integerValue")) {
            return static_cast<int64_t>(calls.callCount(val, "integerValue"));
        }
        return 0;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return 0;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return 0;
}

double HookUserDefaultsDoubleForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = double (*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsDoubleForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : 0.0;
    }
    GuestSceneCalls calls;
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return 0.0;
        UserDefaultsDepthGuard depth;
        if (void *imp = calls.lookup(val, "doubleValue")) {
            using Fn = double (*)(void *, void *);
            return reinterpret_cast<Fn>(imp)(val, calls.selector("doubleValue"));
        }
        return 0.0;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return 0.0;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return 0.0;
}

float HookUserDefaultsFloatForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = float (*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsFloatForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : 0.0f;
    }
    GuestSceneCalls calls;
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return 0.0f;
        UserDefaultsDepthGuard depth;
        if (void *imp = calls.lookup(val, "floatValue")) {
            using Fn = float (*)(void *, void *);
            return reinterpret_cast<Fn>(imp)(val, calls.selector("floatValue"));
        }
        return 0.0f;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return 0.0f;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return 0.0f;
}

void *HookUserDefaultsStringForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = void *(*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsStringForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : nullptr;
    }
    GuestSceneCalls calls;
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return nullptr;
        UserDefaultsDepthGuard depth;
        if (void *strCls = calls.getClass("NSString");
            strCls && calls.callObjects(val, "isKindOfClass:", strCls) != nullptr) {
            return val;
        }
        if (void *numCls = calls.getClass("NSNumber");
            numCls && calls.callObjects(val, "isKindOfClass:", numCls) != nullptr &&
            calls.lookup(val, "stringValue")) {
            return calls.callObject(val, "stringValue");
        }
        return nullptr;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return nullptr;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return nullptr;
}

void *HookUserDefaultsKindChecked(void *self, void *cmd, void *key, void *origImp, const char *className)
{
    GuestX18Guard guard;
    using OrigFn = void *(*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(origImp);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        SyncCurrentGuestX18();
        return orig ? orig(self, cmd, key) : nullptr;
    }
    GuestSceneCalls calls;
    void *val = nullptr;
    bool removed = false;
    if (LookupUserDefaultsLocal(calls, self, key, &val, &removed)) {
        if (removed || !val) return nullptr;
        UserDefaultsDepthGuard depth;
        if (void *cls = calls.getClass(className);
            cls && calls.callObjects(val, "isKindOfClass:", cls) != nullptr) {
            return val;
        }
        return nullptr;
    }
    if (gUserDefaultsMutateOrigDepth > 0) {
        return nullptr;
    }
    if (orig) {
        SyncCurrentGuestX18();
        return orig(self, cmd, key);
    }
    return nullptr;
}

void *HookUserDefaultsArrayForKey(void *self, void *cmd, void *key)
{
    return HookUserDefaultsKindChecked(self, cmd, key, gFoundationGuest.current().origUserDefaultsArrayForKey, "NSArray");
}

void *HookUserDefaultsDictionaryForKey(void *self, void *cmd, void *key)
{
    return HookUserDefaultsKindChecked(self, cmd, key, gFoundationGuest.current().origUserDefaultsDictionaryForKey, "NSDictionary");
}

void *HookUserDefaultsDataForKey(void *self, void *cmd, void *key)
{
    return HookUserDefaultsKindChecked(self, cmd, key, gFoundationGuest.current().origUserDefaultsDataForKey, "NSData");
}

void *HookUserDefaultsStringArrayForKey(void *self, void *cmd, void *key)
{
    return HookUserDefaultsKindChecked(self, cmd, key, gFoundationGuest.current().origUserDefaultsStringArrayForKey, "NSArray");
}

void HookUserDefaultsSetObjectForKey(void *self, void *cmd, void *value, void *key)
{
    GuestX18Guard guard;
    using OrigFn = void (*)(void *, void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsSetObjectForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        if (orig) {
            SyncCurrentGuestX18();
            orig(self, cmd, value, key);
        }
        return;
    }

    GuestSceneCalls calls;
    WithSigSafeUserDefaultsLock([&]() {
        auto &suite = GetOrLoadUserDefaultsSuiteLocked(calls, self);
        std::string keyUtf8;
        if (calls.lookup(key, "UTF8String")) keyUtf8 = GuestStringToUtf8(calls, key);
        if (suite.dict) {
            UserDefaultsDepthGuard depth;
            if (value) {
                if (!keyUtf8.empty()) suite.removedKeys.erase(keyUtf8);
                calls.callObjects(suite.dict, "setObject:forKey:", value, key);
            } else {
                if (!keyUtf8.empty()) suite.removedKeys.insert(keyUtf8);
                calls.callObjects(suite.dict, "removeObjectForKey:", key);
            }
            PersistUserDefaultsSuiteLocked(calls, suite);
        }
        static std::atomic<int> setLogs {0};
        if (setLogs.fetch_add(1, std::memory_order_relaxed) < 20) {
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
                "NSUserDefaults setObject:%{public}p forKey:%{public}s",
                value, keyUtf8.c_str());
        }
    });
    if (orig) {
        UserDefaultsMutateOrigGuard mutateGuard;
        SyncCurrentGuestX18();
        orig(self, cmd, value, key);
    }
}

void HookUserDefaultsRemoveObjectForKey(void *self, void *cmd, void *key)
{
    GuestX18Guard guard;
    using OrigFn = void (*)(void *, void *, void *);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origUserDefaultsRemoveObjectForKey);
    if (!key || gUserDefaultsBridgeDepth > 0) {
        if (orig) {
            SyncCurrentGuestX18();
            orig(self, cmd, key);
        }
        return;
    }

    GuestSceneCalls calls;
    WithSigSafeUserDefaultsLock([&]() {
        auto &suite = GetOrLoadUserDefaultsSuiteLocked(calls, self);
        if (calls.lookup(key, "UTF8String")) {
            const std::string keyUtf8 = GuestStringToUtf8(calls, key);
            if (!keyUtf8.empty()) suite.removedKeys.insert(keyUtf8);
        }
        if (suite.dict) {
            UserDefaultsDepthGuard depth;
            calls.callObjects(suite.dict, "removeObjectForKey:", key);
            PersistUserDefaultsSuiteLocked(calls, suite);
        }
    });
    if (orig) {
        UserDefaultsMutateOrigGuard mutateGuard;
        SyncCurrentGuestX18();
        orig(self, cmd, key);
    }
}

// ============================================================================
// 13. NSFileCoordinator Local In-Process Bridge
// ============================================================================
// Without com.apple.FileCoordination daemon, NSFileCoordinator blocks forever
// on an XPC semaphore waiting for filecoordinationd. Execute accessor blocks
// locally without holding a host mutex across guest code (a worker fault/siglongjmp
// inside the accessor would otherwise leak the host lock and deadlock the app).

void HookFileCoordSingleURL(void *, void *, void *url, uint64_t, void **errorOut, void *accessor)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    if (!accessor) return;
    InvokeBlockVoidPtr(accessor, url);
}

void HookFileCoordTwoURLs(void *, void *, void *url1, uint64_t, void *url2, uint64_t, void **errorOut, void *accessor)
{
    GuestX18Guard guard;
    if (errorOut) *errorOut = nullptr;
    if (!accessor) return;
    InvokeBlockTwoPtrs(accessor, url1, url2);
}

void HookFileCoordIntents(void *, void *, void *, void *, void *accessor)
{
    GuestX18Guard guard;
    if (!accessor) return;
    InvokeBlockVoidPtr(accessor, nullptr);
}

// ============================================================================
// 14. Synthetic embedded.mobileprovision for Unsigned IPAs
// ============================================================================
// Unsigned GitHub-release IPAs (e.g. SideStore) omit embedded.mobileprovision,
// which real iOS sideloaders inject at install time. When absent, synthesize a
// standards-compliant XML provisioning profile plist in the staged .app bundle
// (and any PlugIns/*.appex bundles) so bundle validators read valid metadata.

void WriteSyntheticMobileprovision(const std::string &filePath, const std::string &bundleId,
    const std::string &appName, const std::string &groupId, const std::string &uuid)
{
    if (FILE *existing = std::fopen(filePath.c_str(), "rb")) {
        char head[6] {};
        const size_t n = std::fread(head, 1, 5, existing);
        std::fclose(existing);
        // Keep real CMS-wrapped provisioning profiles; overwrite our older
        // unprefixed XML-at-offset-0 placeholder so NSScanner.scanUpTo("<?xml") succeeds.
        if (!(n == 5 && std::memcmp(head, "<?xml", 5) == 0)) return;
    }
    FILE *fp = std::fopen(filePath.c_str(), "wb");
    if (!fp) return;
    // Non-empty ASCII prefix before <?xml so NSScanner.scanUpToString("<?xml")
    // returns a non-nil prefix string (matching CMS-wrapped .mobileprovision).
    std::fprintf(fp,
        "HARMONIOS-CMS-WRAPPER\n"
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n"
        "<plist version=\"1.0\">\n"
        "<dict>\n"
        "\t<key>AppIDName</key>\n\t<string>%s</string>\n"
        "\t<key>ApplicationIdentifierPrefix</key>\n\t<array>\n\t\t<string>HARMONIOS1</string>\n\t</array>\n"
        "\t<key>CreationDate</key>\n\t<date>2026-12-01T00:00:00Z</date>\n"
        "\t<key>DeveloperCertificates</key>\n\t<array/>\n"
        "\t<key>Entitlements</key>\n\t<dict>\n"
        "\t\t<key>application-identifier</key>\n\t\t<string>HARMONIOS1.%s</string>\n"
        "\t\t<key>com.apple.developer.team-identifier</key>\n\t\t<string>HARMONIOS1</string>\n"
        "\t\t<key>get-task-allow</key>\n\t\t<true/>\n"
        "\t\t<key>keychain-access-groups</key>\n\t\t<array>\n\t\t\t<string>HARMONIOS1.*</string>\n\t\t</array>\n"
        "\t\t<key>com.apple.security.application-groups</key>\n\t\t<array>\n\t\t\t<string>%s</string>\n\t\t</array>\n"
        "\t</dict>\n"
        "\t<key>ExpirationDate</key>\n\t<date>2027-12-01T00:00:00Z</date>\n"
        "\t<key>Name</key>\n\t<string>%s Profile</string>\n"
        "\t<key>ProvisionedDevices</key>\n\t<array>\n\t\t<string>00000000-0000-0000-0000-000000000000</string>\n\t</array>\n"
        "\t<key>TeamIdentifier</key>\n\t<array>\n\t\t<string>HARMONIOS1</string>\n\t</array>\n"
        "\t<key>TeamName</key>\n\t<string>Harmonios</string>\n"
        "\t<key>TimeToLive</key>\n\t<integer>365</integer>\n"
        "\t<key>UUID</key>\n\t<string>%s</string>\n"
        "\t<key>Version</key>\n\t<integer>1</integer>\n"
        "</dict>\n"
        "</plist>\n",
        appName.c_str(), bundleId.c_str(), groupId.c_str(), appName.c_str(), uuid.c_str());
    std::fclose(fp);
}

void EnsureSyntheticProvisioningProfiles(const GuestSceneCalls &calls)
{
    const auto *guest = CurrentSession().g_activeGuest;
    if (!guest || !guest->executable || !*guest->executable) return;
    std::string exePath(guest->executable);
    const auto slash = exePath.rfind('/');
    if (slash == std::string::npos) return;
    const std::string appDir = exePath.substr(0, slash);
    std::string bundleId;
    std::string appName;
    if (void *bundleCls = calls.getClass("NSBundle")) {
        if (void *mainBundle = calls.callObject(bundleCls, "mainBundle")) {
            if (void *bid = calls.callObject(mainBundle, "bundleIdentifier")) {
                bundleId = GuestStringToUtf8(calls, bid);
            }
            if (void *info = calls.callObject(mainBundle, "infoDictionary")) {
                if (void *nameKey = Utf8ToGuestString(calls, "CFBundleName")) {
                    if (void *n = calls.callObjects(info, "objectForKey:", nameKey)) {
                        if (calls.lookup(n, "UTF8String")) appName = GuestStringToUtf8(calls, n);
                    }
                }
            }
        }
    }
    if (bundleId.empty()) return;
    if (appName.empty()) appName = bundleId;
    const std::string groupId = "group." + bundleId;
    WriteSyntheticMobileprovision(appDir + "/embedded.mobileprovision", bundleId, appName, groupId,
        "11111111-2222-4333-8444-555555555555");

    const std::string pluginsDir = appDir + "/PlugIns";
    if (DIR *dir = opendir(pluginsDir.c_str())) {
        unsigned extIdx = 1;
        while (struct dirent *ent = readdir(dir)) {
            std::string name(ent->d_name);
            if (name.size() <= 6 || name.substr(name.size() - 6) != ".appex") continue;
            const std::string extPath = pluginsDir + "/" + name;
            std::string extBundleId = bundleId + "." + name.substr(0, name.size() - 6);
            if (void *bundleCls = calls.getClass("NSBundle")) {
                if (void *nsExtPath = Utf8ToGuestString(calls, extPath.c_str())) {
                    if (void *extBundle = calls.callObjects(bundleCls, "bundleWithPath:", nsExtPath)) {
                        if (void *ebid = calls.callObject(extBundle, "bundleIdentifier")) {
                            std::string s = GuestStringToUtf8(calls, ebid);
                            if (!s.empty()) extBundleId = s;
                        }
                    }
                }
            }
            char uuidBuf[64];
            std::snprintf(uuidBuf, sizeof(uuidBuf), "11111111-2222-4333-8444-55555555%04u", extIdx++);
            WriteSyntheticMobileprovision(extPath + "/embedded.mobileprovision", extBundleId,
                name.substr(0, name.size() - 6), groupId, uuidBuf);
        }
        closedir(dir);
    }
}



void *HookContentsOfDirectoryAtURL(
    void *self, void *cmd, void *url, void *keys, uint64_t mask, void **errorOut)
{
    GuestX18Guard guard;
    using OrigFn = void *(*)(void *, void *, void *, void *, uint64_t, void **);
    auto orig = reinterpret_cast<OrigFn>(gFoundationGuest.current().origContentsOfDirAtUrl);
    void *origErr = nullptr;
    void *result = nullptr;
    if (orig) {
        SyncCurrentGuestX18();
        result = orig(self, cmd, url, keys, mask, &origErr);
    }
    if (result) {
        GuestSceneCalls calls;
        if (calls.callCount(result, "count") > 0) {
            if (errorOut) *errorOut = nullptr;
            return result;
        }
    }
    // Fallback when CFURLEnumerator's getattrlistbulk/fgetattrlist returns ENOTSUP
    // (producing nil or an empty array) on a real readable directory: enumerate via
    // contentsOfDirectoryAtPath:error: and wrap each child name into a file URL.
    if (url) {
        GuestSceneCalls calls;
        void *path = calls.lookup(url, "path") ? calls.callObject(url, "path") : nullptr;
        void *dirPathImp = path ? calls.lookup(self, "contentsOfDirectoryAtPath:error:") : nullptr;
        if (path && dirPathImp) {
            using DirPathFn = void *(*)(void *, void *, void *, void **);
            void *pathErr = nullptr;
            SyncCurrentGuestX18();
            void *names = reinterpret_cast<DirPathFn>(dirPathImp)(
                self, calls.selector("contentsOfDirectoryAtPath:error:"), path, &pathErr);
            if (names) {
                const uint64_t count = calls.callCount(names, "count");
                void *arrCls = calls.getClass("NSMutableArray");
                void *outArr = arrCls ? calls.callObject(calls.callObject(arrCls, "alloc"), "init") : nullptr;
                if (outArr) {
                    const bool skipHidden = (mask & 4) != 0; // NSDirectoryEnumerationSkipsHiddenFiles
                    for (uint64_t i = 0; i < count; ++i) {
                        void *name = calls.callObjects(names, "objectAtIndex:", reinterpret_cast<void *>(i));
                        if (!name) continue;
                        if (skipHidden) {
                            const std::string utf8 = GuestStringToUtf8(calls, name);
                            if (!utf8.empty() && utf8[0] == '.') continue;
                        }
                        if (void *childUrl = calls.callObjects(url, "URLByAppendingPathComponent:", name)) {
                            calls.callObjects(outArr, "addObject:", childUrl);
                        }
                    }
                    calls.callObject(outArr, "autorelease");
                    if (errorOut) *errorOut = nullptr;
                    return outArr;
                }
            }
        }
    }
    if (result) {
        if (errorOut) *errorOut = nullptr;
        return result;
    }
    if (errorOut) *errorOut = origErr;
    return nullptr;
}

bool HookEnumIsPostOrder(void *, void *) { return false; }
uint64_t HookEnumLevel(void *, void *) { return 1; }
void HookEnumSkipDescendants(void *, void *) {}
void *HookEnumNilAttrs(void *, void *) { return nullptr; }

void *HookEnumeratorAtURL(
    void *self, void *cmd, void *url, void *keys, uint64_t mask, void *errorHandler)
{
    GuestX18Guard guard;
    if (url) {
        GuestSceneCalls calls;
        void *rootPath = calls.lookup(url, "path") ? calls.callObject(url, "path") : nullptr;
        void *dirPathImp = rootPath ? calls.lookup(self, "contentsOfDirectoryAtPath:error:") : nullptr;
        void *arrCls = calls.getClass("NSMutableArray");
        void *outArr = (dirPathImp && arrCls)
            ? calls.callObject(calls.callObject(arrCls, "alloc"), "init") : nullptr;
        if (outArr) {
            using DirPathFn = void *(*)(void *, void *, void *, void **);
            auto dirPathFn = reinterpret_cast<DirPathFn>(dirPathImp);
            void *dirPathSel = calls.selector("contentsOfDirectoryAtPath:error:");
            const bool skipSubdirs = (mask & 1) != 0; // NSDirectoryEnumerationSkipsSubdirectoryDescendants
            const bool skipHidden = (mask & 4) != 0;  // NSDirectoryEnumerationSkipsHiddenFiles
            struct DirEntry { void *dirUrl; void *dirPath; int depth; };
            std::vector<DirEntry> queue;
            std::unordered_set<std::string> visited;
            queue.push_back({url, rootPath, 0});
            visited.insert(GuestStringToUtf8(calls, rootPath));
            for (size_t qi = 0; qi < queue.size(); ++qi) {
                const DirEntry cur = queue[qi];
                void *pathErr = nullptr;
                SyncCurrentGuestX18();
                void *names = dirPathFn(self, dirPathSel, cur.dirPath, &pathErr);
                if (!names) continue;
                const uint64_t count = calls.callCount(names, "count");
                for (uint64_t i = 0; i < count; ++i) {
                    void *name = calls.callObjects(names, "objectAtIndex:", reinterpret_cast<void *>(i));
                    if (!name) continue;
                    const std::string utf8 = GuestStringToUtf8(calls, name);
                    if (utf8.empty() || utf8 == "." || utf8 == "..") continue;
                    if (skipHidden && utf8[0] == '.') continue;
                    void *childUrl = calls.callObjects(cur.dirUrl, "URLByAppendingPathComponent:", name);
                    if (!childUrl) continue;
                    calls.callObjects(outArr, "addObject:", childUrl);
                    if (!skipSubdirs && cur.depth < 16) {
                        void *childPath = calls.lookup(childUrl, "path") ? calls.callObject(childUrl, "path") : nullptr;
                        if (childPath) {
                            const std::string childUtf8 = GuestStringToUtf8(calls, childPath);
                            if (!childUtf8.empty() && visited.insert(childUtf8).second) {
                                queue.push_back({childUrl, childPath, cur.depth + 1});
                            }
                        }
                    }
                }
            }
            void *enumerator = calls.callObject(outArr, "objectEnumerator");
            calls.callObject(outArr, "autorelease");
            if (enumerator) return enumerator;
        }
    }
    using OrigFn = void *(*)(void *, void *, void *, void *, uint64_t, void *);
    if (void *origEnum = gFoundationGuest.current().origEnumeratorAtUrl) {
        SyncCurrentGuestX18();
        return reinterpret_cast<OrigFn>(origEnum)(self, cmd, url, keys, mask, errorHandler);
    }
    return nullptr;
}

static std::mutex gAttMutex;

void *CopyAttBlock(void *block)
{
    if (!block) return nullptr;
    using CopyFn = void *(*)(const void *);
    auto &fg = gFoundationGuest.current();
    if (!fg.blockCopyLookedUp) {
        fg.blockCopyLookedUp = true;
        fg.blockCopyFn = reinterpret_cast<void *>(GuestObjcRuntimeSymbol("__Block_copy"));
        if (!fg.blockCopyFn) fg.blockCopyFn = reinterpret_cast<void *>(GuestObjcRuntimeSymbol("_Block_copy"));
    }
    auto blockCopy = reinterpret_cast<CopyFn>(fg.blockCopyFn);
    return blockCopy ? blockCopy(block) : block;
}

void ReleaseAttBlock(void *block)
{
    if (!block) return;
    using RelFn = void (*)(const void *);
    auto &fg = gFoundationGuest.current();
    if (!fg.blockReleaseLookedUp) {
        fg.blockReleaseLookedUp = true;
        fg.blockReleaseFn = reinterpret_cast<void *>(GuestObjcRuntimeSymbol("__Block_release"));
        if (!fg.blockReleaseFn) fg.blockReleaseFn = reinterpret_cast<void *>(GuestObjcRuntimeSymbol("_Block_release"));
    }
    auto blockRel = reinterpret_cast<RelFn>(fg.blockReleaseFn);
    if (blockRel) blockRel(block);
}

int64_t HookAttTrackingStatus(void *, void *)
{
    return 2; // ATTrackingManagerAuthorizationStatusDenied
}

void HookAttRequestTracking(void *, void *, void *handler)
{
    GuestX18Guard guard;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosATT",
        "ATTrackingManager requestTrackingAuthorizationWithCompletionHandler -> Denied(2) handler=%{public}p",
        handler);
    if (handler) {
        SyncCurrentGuestX18();
        InvokeBlockInt64(handler, 2);
    }
}

struct UtTypeEntry {
    const char *ext;
    const char *uti;
    const char *mime;
    const char *parent;
};

constexpr UtTypeEntry kUtTypeTable[] = {
    // Images
    {"png", "public.png", "image/png", "public.image"},
    {"jpg", "public.jpeg", "image/jpeg", "public.image"},
    {"jpeg", "public.jpeg", "image/jpeg", "public.image"},
    {"gif", "com.compuserve.gif", "image/gif", "public.image"},
    {"webp", "org.webmproject.webp", "image/webp", "public.image"},
    {"heic", "public.heic", "image/heic", "public.image"},
    {"heif", "public.heif", "image/heif", "public.image"},
    {"bmp", "com.microsoft.bmp", "image/bmp", "public.image"},
    {"tif", "public.tiff", "image/tiff", "public.image"},
    {"tiff", "public.tiff", "image/tiff", "public.image"},
    {"ico", "com.microsoft.ico", "image/x-icon", "public.image"},
    {"svg", "public.svg-image", "image/svg+xml", "public.image"},
    {"icns", "com.apple.icns", "image/icns", "public.image"},
    // Audio
    {"mp3", "public.mp3", "audio/mpeg", "public.audio"},
    {"m4a", "public.mpeg-4-audio", "audio/mp4", "public.audio"},
    {"aac", "public.aac-audio", "audio/aac", "public.audio"},
    {"wav", "com.microsoft.waveform-audio", "audio/wav", "public.audio"},
    {"aiff", "public.aiff-audio", "audio/aiff", "public.audio"},
    {"aif", "public.aiff-audio", "audio/aiff", "public.audio"},
    {"flac", "org.xiph.flac", "audio/flac", "public.audio"},
    {"ogg", "org.xiph.ogg-audio", "audio/ogg", "public.audio"},
    {"caf", "com.apple.coreaudio-format", "audio/x-caf", "public.audio"},
    {"mid", "public.midi-audio", "audio/midi", "public.audio"},
    {"midi", "public.midi-audio", "audio/midi", "public.audio"},
    // Video / Movie
    {"mp4", "public.mpeg-4", "video/mp4", "public.movie"},
    {"m4v", "com.apple.m4v-video", "video/x-m4v", "public.movie"},
    {"mov", "com.apple.quicktime-movie", "video/quicktime", "public.movie"},
    {"qt", "com.apple.quicktime-movie", "video/quicktime", "public.movie"},
    {"avi", "public.avi", "video/x-msvideo", "public.movie"},
    {"mkv", "org.matroska.mkv", "video/x-matroska", "public.movie"},
    {"webm", "org.webmproject.webm", "video/webm", "public.movie"},
    {"mpg", "public.mpeg", "video/mpeg", "public.movie"},
    {"mpeg", "public.mpeg", "video/mpeg", "public.movie"},
    {"3gp", "public.3gpp", "video/3gpp", "public.movie"},
    // Text, Markup, Documents, Source Code
    {"txt", "public.plain-text", "text/plain", "public.text"},
    {"text", "public.plain-text", "text/plain", "public.text"},
    {"log", "public.plain-text", "text/plain", "public.text"},
    {"ini", "public.plain-text", "text/plain", "public.text"},
    {"cfg", "public.plain-text", "text/plain", "public.text"},
    {"conf", "public.plain-text", "text/plain", "public.text"},
    {"strings", "public.plain-text", "text/plain", "public.text"},
    {"json", "public.json", "application/json", "public.text"},
    {"xml", "public.xml", "application/xml", "public.text"},
    {"html", "public.html", "text/html", "public.text"},
    {"htm", "public.html", "text/html", "public.text"},
    {"css", "public.css", "text/css", "public.text"},
    {"js", "com.netscape.javascript-source", "application/javascript", "public.source-code"},
    {"mjs", "com.netscape.javascript-source", "application/javascript", "public.source-code"},
    {"ts", "public.typescript-source", "application/typescript", "public.source-code"},
    {"md", "net.daringfireball.markdown", "text/markdown", "public.plain-text"},
    {"markdown", "net.daringfireball.markdown", "text/markdown", "public.plain-text"},
    {"csv", "public.comma-separated-values-text", "text/csv", "public.plain-text"},
    {"yaml", "public.yaml", "application/x-yaml", "public.text"},
    {"yml", "public.yaml", "application/x-yaml", "public.text"},
    {"plist", "com.apple.property-list", "application/x-plist", "public.data"},
    {"rtf", "public.rtf", "text/rtf", "public.text"},
    {"pdf", "com.adobe.pdf", "application/pdf", "public.data"},
    {"c", "public.c-source", "text/x-c", "public.source-code"},
    {"h", "public.c-header", "text/x-c", "public.source-code"},
    {"cpp", "public.c-plus-plus-source", "text/x-c++", "public.source-code"},
    {"cc", "public.c-plus-plus-source", "text/x-c++", "public.source-code"},
    {"cxx", "public.c-plus-plus-source", "text/x-c++", "public.source-code"},
    {"mm", "public.objective-c-plus-plus-source", "text/x-c++", "public.source-code"},
    {"m", "public.objective-c-source", "text/x-objcsrc", "public.source-code"},
    {"swift", "public.swift-source", "text/x-swift", "public.source-code"},
    {"py", "public.python-script", "text/x-python", "public.source-code"},
    {"sh", "public.shell-script", "application/x-sh", "public.source-code"},
    {"bash", "public.shell-script", "application/x-sh", "public.source-code"},
    {"zsh", "public.shell-script", "application/x-sh", "public.source-code"},
    {"rb", "public.ruby-script", "text/x-ruby", "public.source-code"},
    {"php", "public.php-script", "application/x-httpd-php", "public.source-code"},
    {"java", "com.sun.java-source", "text/x-java-source", "public.source-code"},
    {"rs", "public.rust-source", "text/x-rust", "public.source-code"},
    {"go", "public.go-source", "text/x-go", "public.source-code"},
    {"sql", "public.sql", "application/sql", "public.plain-text"},
    // Archives & Packages
    {"zip", "public.zip-archive", "application/zip", "public.archive"},
    {"gz", "org.gnu.gnu-zip-archive", "application/gzip", "public.archive"},
    {"gzip", "org.gnu.gnu-zip-archive", "application/gzip", "public.archive"},
    {"tar", "public.tar-archive", "application/x-tar", "public.archive"},
    {"bz2", "public.bzip2-archive", "application/x-bzip2", "public.archive"},
    {"xz", "org.tukaani.xz-archive", "application/x-xz", "public.archive"},
    {"7z", "org.7-zip.7-zip-archive", "application/x-7z-compressed", "public.archive"},
    {"rar", "com.rarlab.rar-archive", "application/vnd.rar", "public.archive"},
    {"ipa", "com.apple.itunes.ipa", "application/octet-stream", "public.zip-archive"},
    {"tipa", "com.apple.itunes.ipa", "application/octet-stream", "public.zip-archive"},
    {"deb", "org.debian.deb-archive", "application/vnd.debian.binary-package", "public.archive"},
    {"dmg", "com.apple.disk-image-udif", "application/x-apple-diskimage", "public.data"},
    // Office, Databases, Fonts, Binary
    {"doc", "com.microsoft.word.doc", "application/msword", "public.data"},
    {"docx", "org.openxmlformats.wordprocessingml.document", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "public.data"},
    {"xls", "com.microsoft.excel.xls", "application/vnd.ms-excel", "public.data"},
    {"xlsx", "org.openxmlformats.spreadsheetml.sheet", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "public.data"},
    {"ppt", "com.microsoft.powerpoint.ppt", "application/vnd.ms-powerpoint", "public.data"},
    {"pptx", "org.openxmlformats.presentationml.presentation", "application/vnd.openxmlformats-officedocument.presentationml.presentation", "public.data"},
    {"db", "public.database", "application/x-sqlite3", "public.data"},
    {"sqlite", "public.database", "application/x-sqlite3", "public.data"},
    {"sqlite3", "public.database", "application/x-sqlite3", "public.data"},
    {"ttf", "public.truetype-ttf-font", "font/ttf", "public.font"},
    {"otf", "public.opentype-font", "font/otf", "public.font"},
    {"dylib", "com.apple.mach-o-binary", "application/octet-stream", "public.data"},
    {"so", "public.data", "application/octet-stream", "public.item"},
    {"bin", "public.data", "application/octet-stream", "public.item"},
    {"dat", "public.data", "application/octet-stream", "public.item"},
};

std::string UtLowerAscii(std::string s)
{
    for (char &c : s) {
        c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
    }
    return s;
}

void *AllocRetainedGuestString(GuestSceneCalls &calls, const std::string &utf8)
{
    void *strCls = calls.getClass("NSString");
    if (!strCls) return nullptr;
    void *allocObj = calls.callObject(strCls, "alloc");
    if (!allocObj) return nullptr;
    using InitUtf8Fn = void *(*)(void *, void *, const char *);
    void *imp = calls.lookup(allocObj, "initWithUTF8String:");
    if (!imp) return nullptr;
    SyncCurrentGuestX18();
    return reinterpret_cast<InitUtf8Fn>(imp)(
        allocObj, calls.selector("initWithUTF8String:"), utf8.c_str());
}

void *AllocRetainedGuestSingleStringArray(GuestSceneCalls &calls, const std::string &utf8)
{
    void *strObj = AllocRetainedGuestString(calls, utf8);
    if (!strObj) return nullptr;
    void *arrCls = calls.getClass("NSArray");
    void *arrObj = nullptr;
    if (arrCls) {
        if (void *allocArr = calls.callObject(arrCls, "alloc")) {
            using InitObjsFn = void *(*)(void *, void *, void **, unsigned long);
            if (void *imp = calls.lookup(allocArr, "initWithObjects:count:")) {
                void *elems[1] = {strObj};
                SyncCurrentGuestX18();
                arrObj = reinterpret_cast<InitObjsFn>(imp)(
                    allocArr, calls.selector("initWithObjects:count:"), elems, 1);
            }
        }
    }
    calls.callObject(strObj, "release");
    return arrObj;
}

std::string ResolvePreferredUtiForTag(const std::string &tagClass, const std::string &rawTag,
    const std::string &conformingTo)
{
    std::string tag = UtLowerAscii(rawTag);
    if (tagClass == "public.filename-extension") {
        while (!tag.empty() && tag.front() == '.') {
            tag.erase(tag.begin());
        }
        if (!tag.empty()) {
            for (const auto &entry : kUtTypeTable) {
                if (tag == entry.ext) {
                    return entry.uti;
                }
            }
        }
    } else if (tagClass == "public.mime-type") {
        if (!tag.empty()) {
            for (const auto &entry : kUtTypeTable) {
                if (tag == entry.mime) {
                    return entry.uti;
                }
            }
            if (tag.rfind("image/", 0) == 0) return "public.image";
            if (tag.rfind("audio/", 0) == 0) return "public.audio";
            if (tag.rfind("video/", 0) == 0) return "public.movie";
            if (tag.rfind("text/", 0) == 0) return "public.plain-text";
        }
    }
    if (!conformingTo.empty()) {
        return conformingTo;
    }
    return "public.data";
}

const char *ResolveUtParent(const std::string &uti)
{
    for (const auto &entry : kUtTypeTable) {
        if (uti == entry.uti) {
            return entry.parent;
        }
    }
    if (uti == "public.source-code") return "public.plain-text";
    if (uti == "public.plain-text") return "public.text";
    if (uti == "public.text") return "public.data";
    if (uti == "public.image") return "public.data";
    if (uti == "public.audio") return "public.audiovisual-content";
    if (uti == "public.movie") return "public.video";
    if (uti == "public.video") return "public.audiovisual-content";
    if (uti == "public.audiovisual-content") return "public.data";
    if (uti == "public.archive") return "public.data";
    if (uti == "public.font") return "public.data";
    if (uti == "public.data") return "public.item";
    if (uti == "public.content") return "public.item";
    if (uti == "public.folder") return "public.directory";
    if (uti == "public.directory") return "public.item";
    if (uti == "public.zip-archive") return "public.archive";
    return nullptr;
}

void *HookUTTypeCreatePreferredIdentifierForTag(void *inTagClass, void *inTag, void *inConformingToUTI)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    const std::string tagClass = UtLowerAscii(GuestStringToUtf8(calls, inTagClass));
    const std::string tag = GuestStringToUtf8(calls, inTag);
    const std::string conformingTo = GuestStringToUtf8(calls, inConformingToUTI);
    const std::string uti = ResolvePreferredUtiForTag(tagClass, tag, conformingTo);
    return AllocRetainedGuestString(calls, uti);
}

void *HookUTTypeCopyPreferredTagWithClass(void *inUTI, void *inTagClass)
{
    GuestX18Guard guard;
    if (!inUTI || !inTagClass) return nullptr;
    GuestSceneCalls calls;
    const std::string uti = UtLowerAscii(GuestStringToUtf8(calls, inUTI));
    const std::string tagClass = UtLowerAscii(GuestStringToUtf8(calls, inTagClass));
    if (uti.empty()) return nullptr;
    if (tagClass == "public.mime-type") {
        for (const auto &entry : kUtTypeTable) {
            if (uti == entry.uti) {
                return AllocRetainedGuestString(calls, entry.mime);
            }
        }
        if (uti == "public.plain-text" || uti == "public.text") {
            return AllocRetainedGuestString(calls, "text/plain");
        }
        if (uti == "public.data" || uti == "public.item") {
            return AllocRetainedGuestString(calls, "application/octet-stream");
        }
        return nullptr;
    }
    if (tagClass == "public.filename-extension") {
        for (const auto &entry : kUtTypeTable) {
            if (uti == entry.uti) {
                return AllocRetainedGuestString(calls, entry.ext);
            }
        }
        return nullptr;
    }
    return nullptr;
}

uint8_t HookUTTypeConformsTo(void *inUTI, void *inConformsToUTI)
{
    GuestX18Guard guard;
    if (!inUTI || !inConformsToUTI) return 0;
    GuestSceneCalls calls;
    std::string cur = UtLowerAscii(GuestStringToUtf8(calls, inUTI));
    const std::string target = UtLowerAscii(GuestStringToUtf8(calls, inConformsToUTI));
    if (cur.empty() || target.empty()) return 0;
    for (int depth = 0; depth < 12; ++depth) {
        if (cur == target) return 1;
        if (target == "public.content" &&
            (cur == "public.text" || cur == "public.image" ||
             cur == "public.audiovisual-content" || cur == "com.adobe.pdf")) {
            return 1;
        }
        const char *parent = ResolveUtParent(cur);
        if (!parent) break;
        cur = parent;
    }
    return 0;
}

uint8_t HookUTTypeEqual(void *inUTI1, void *inUTI2)
{
    GuestX18Guard guard;
    if (!inUTI1 || !inUTI2) return 0;
    GuestSceneCalls calls;
    return UtLowerAscii(GuestStringToUtf8(calls, inUTI1)) ==
        UtLowerAscii(GuestStringToUtf8(calls, inUTI2)) ? 1 : 0;
}

void *HookUTTypeCreateAllIdentifiersForTag(void *inTagClass, void *inTag, void *inConformingToUTI)
{
    GuestX18Guard guard;
    GuestSceneCalls calls;
    const std::string tagClass = UtLowerAscii(GuestStringToUtf8(calls, inTagClass));
    const std::string tag = GuestStringToUtf8(calls, inTag);
    const std::string conformingTo = GuestStringToUtf8(calls, inConformingToUTI);
    const std::string uti = ResolvePreferredUtiForTag(tagClass, tag, conformingTo);
    return AllocRetainedGuestSingleStringArray(calls, uti);
}

void *HookUTTypeCopyAllTagsWithClass(void *inUTI, void *inTagClass)
{
    GuestX18Guard guard;
    void *tag = HookUTTypeCopyPreferredTagWithClass(inUTI, inTagClass);
    if (!tag) return nullptr;
    GuestSceneCalls calls;
    void *arrCls = calls.getClass("NSArray");
    void *arrObj = nullptr;
    if (arrCls) {
        if (void *allocArr = calls.callObject(arrCls, "alloc")) {
            using InitObjsFn = void *(*)(void *, void *, void **, unsigned long);
            if (void *imp = calls.lookup(allocArr, "initWithObjects:count:")) {
                void *elems[1] = {tag};
                SyncCurrentGuestX18();
                arrObj = reinterpret_cast<InitObjsFn>(imp)(
                    allocArr, calls.selector("initWithObjects:count:"), elems, 1);
            }
        }
    }
    calls.callObject(tag, "release");
    return arrObj;
}

struct UtMachHeader64 {
    uint32_t magic;
    uint32_t cputype;
    uint32_t cpusubtype;
    uint32_t filetype;
    uint32_t ncmds;
    uint32_t sizeofcmds;
    uint32_t flags;
    uint32_t reserved;
};
struct UtLoadCommand { uint32_t cmd; uint32_t cmdsize; };
struct UtSegmentCommand64 {
    uint32_t cmd; uint32_t cmdsize; char segname[16];
    uint64_t vmaddr; uint64_t vmsize; uint64_t fileoff; uint64_t filesize;
    uint32_t maxprot; uint32_t initprot; uint32_t nsects; uint32_t flags;
};
struct UtSection64 {
    char sectname[16]; char segname[16];
    uint64_t addr; uint64_t size; uint32_t offset; uint32_t align;
    uint32_t reloff; uint32_t nreloc; uint32_t flags;
    uint32_t reserved1; uint32_t reserved2; uint32_t reserved3;
};
struct UtSymtabCommand {
    uint32_t cmd; uint32_t cmdsize;
    uint32_t symoff; uint32_t nsyms; uint32_t stroff; uint32_t strsize;
};
struct UtDysymtabCommand {
    uint32_t cmd; uint32_t cmdsize;
    uint32_t ilocalsym; uint32_t nlocalsym; uint32_t iextdefsym; uint32_t nextdefsym;
    uint32_t iundefsym; uint32_t nundefsym; uint32_t tocoff; uint32_t ntoc;
    uint32_t modtaboff; uint32_t nmodtab; uint32_t extrefsymoff; uint32_t nextrefsyms;
    uint32_t indirectsymoff; uint32_t nindirectsyms; uint32_t extreloff; uint32_t nextrel;
    uint32_t locreloff; uint32_t nlocrel;
};
struct UtNlist64 {
    uint32_t n_strx; uint8_t n_type; uint8_t n_sect; uint16_t n_desc; uint64_t n_value;
};

struct UtTypeTarget {
    const char *symName;
    uint64_t resolvedAddr;
    uint64_t replacement;
};

int PatchUtTypeGotInImage(uint64_t imageBase, const char *imageName,
    const UtTypeTarget *targets, size_t targetCount)
{
    if (!imageBase) return 0;
    const auto *hdr = reinterpret_cast<const UtMachHeader64 *>(imageBase);
    if (hdr->magic != 0xfeedfacfU) return 0;
    const uint8_t *cursor = reinterpret_cast<const uint8_t *>(hdr + 1);
    int64_t slide = 0;
    const UtSegmentCommand64 *linkeditSeg = nullptr;
    const UtSymtabCommand *symtabCmd = nullptr;
    const UtDysymtabCommand *dysymtabCmd = nullptr;
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const UtLoadCommand *>(cursor);
        if (lc->cmd == 0x19U) {
            const auto *seg = reinterpret_cast<const UtSegmentCommand64 *>(cursor);
            if (std::strncmp(seg->segname, "__TEXT", 6) == 0) {
                slide = static_cast<int64_t>(imageBase) - static_cast<int64_t>(seg->vmaddr);
            } else if (std::strncmp(seg->segname, "__LINKEDIT", 10) == 0) {
                linkeditSeg = seg;
            }
        } else if (lc->cmd == 0x2U) {
            symtabCmd = reinterpret_cast<const UtSymtabCommand *>(cursor);
        } else if (lc->cmd == 0xbU) {
            dysymtabCmd = reinterpret_cast<const UtDysymtabCommand *>(cursor);
        }
        cursor += lc->cmdsize;
    }

    const UtNlist64 *symtab = nullptr;
    const char *strtab = nullptr;
    const uint32_t *indirectSyms = nullptr;
    uint32_t nsyms = 0;
    uint32_t strsize = 0;
    uint32_t nindirectsyms = 0;
    if (linkeditSeg && symtabCmd && dysymtabCmd &&
        linkeditSeg->vmsize > 0 && linkeditSeg->filesize > 0 &&
        symtabCmd->symoff >= linkeditSeg->fileoff &&
        symtabCmd->stroff >= linkeditSeg->fileoff &&
        dysymtabCmd->indirectsymoff >= linkeditSeg->fileoff) {
        const uint64_t linkeditEnd = linkeditSeg->fileoff + linkeditSeg->filesize;
        const uint64_t symEnd = static_cast<uint64_t>(symtabCmd->symoff) +
            static_cast<uint64_t>(symtabCmd->nsyms) * sizeof(UtNlist64);
        const uint64_t strEnd = static_cast<uint64_t>(symtabCmd->stroff) +
            static_cast<uint64_t>(symtabCmd->strsize);
        const uint64_t indEnd = static_cast<uint64_t>(dysymtabCmd->indirectsymoff) +
            static_cast<uint64_t>(dysymtabCmd->nindirectsyms) * sizeof(uint32_t);
        if (symEnd <= linkeditEnd && strEnd <= linkeditEnd && indEnd <= linkeditEnd) {
            const uint64_t linkeditBase =
                static_cast<uint64_t>(static_cast<int64_t>(linkeditSeg->vmaddr) + slide) -
                linkeditSeg->fileoff;
            symtab = reinterpret_cast<const UtNlist64 *>(linkeditBase + symtabCmd->symoff);
            strtab = reinterpret_cast<const char *>(linkeditBase + symtabCmd->stroff);
            indirectSyms = reinterpret_cast<const uint32_t *>(linkeditBase + dysymtabCmd->indirectsymoff);
            nsyms = symtabCmd->nsyms;
            strsize = symtabCmd->strsize;
            nindirectsyms = dysymtabCmd->nindirectsyms;
        }
    }

    cursor = reinterpret_cast<const uint8_t *>(hdr + 1);
    const size_t pageSize = static_cast<size_t>(sysconf(_SC_PAGESIZE));
    int patched = 0;
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const UtLoadCommand *>(cursor);
        if (lc->cmd == 0x19U) {
            const auto *seg = reinterpret_cast<const UtSegmentCommand64 *>(cursor);
            const auto *sects = reinterpret_cast<const UtSection64 *>(seg + 1);
            for (uint32_t s = 0; s < seg->nsects; ++s) {
                const uint32_t sectType = sects[s].flags & 0xffU;
                const bool isIndirectSymSect = (sectType == 6U || sectType == 7U);
                const bool isPtrSect = isIndirectSymSect ||
                    std::strncmp(sects[s].sectname, "__got", 5) == 0 ||
                    std::strncmp(sects[s].sectname, "__la_symbol_ptr", 15) == 0 ||
                    std::strncmp(sects[s].sectname, "__auth_got", 10) == 0;
                if (!isPtrSect || sects[s].size < 8) continue;
                const uint64_t sectAddr = static_cast<uint64_t>(static_cast<int64_t>(sects[s].addr) + slide);
                const size_t count = sects[s].size / sizeof(uint64_t);
                auto *slots = reinterpret_cast<uint64_t *>(sectAddr);
                for (size_t k = 0; k < count; ++k) {
                    uint64_t replacement = 0;
                    if (isIndirectSymSect && symtab && strtab && indirectSyms) {
                        const uint64_t indIdx = static_cast<uint64_t>(sects[s].reserved1) + k;
                        if (indIdx < nindirectsyms) {
                            const uint32_t symIdx = indirectSyms[indIdx];
                            if ((symIdx & 0xc0000000U) == 0 && symIdx < nsyms) {
                                const uint32_t strx = symtab[symIdx].n_strx;
                                if (strx < strsize) {
                                    const char *symName = strtab + strx;
                                    for (size_t t = 0; t < targetCount; ++t) {
                                        if (std::strcmp(symName, targets[t].symName) == 0) {
                                            replacement = targets[t].replacement;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if (!replacement) {
                        const uint64_t stripped = hm_pac_strip_instruction(slots[k]);
                        for (size_t t = 0; t < targetCount; ++t) {
                            if (targets[t].resolvedAddr && stripped == targets[t].resolvedAddr) {
                                replacement = targets[t].replacement;
                                break;
                            }
                        }
                    }
                    if (!replacement) continue;
                    const uintptr_t page = reinterpret_cast<uintptr_t>(&slots[k]) & ~(pageSize - 1);
                    mprotect(reinterpret_cast<void *>(page), pageSize, PROT_READ | PROT_WRITE);
                    slots[k] = replacement;
                    ++patched;
                }
            }
        }
        cursor += lc->cmdsize;
    }
    if (patched > 0) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
            "Patched %{public}d UTType GOT/lazy entries in %{public}s",
            patched, imageName ? imageName : "unknown");
    }
    return patched;
}

bool InstallUtTypeHooks()
{
    using DlsymFn = void *(*)(void *, const char *);
    using ImageCountFn = uint32_t (*)();
    using ImageHeaderFn = const void *(*)(uint32_t);
    using ImageNameFn = const char *(*)(uint32_t);

    const auto dlsym = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsym) return false;
    auto *global = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
    auto resolve = [&](const char *sym) -> uint64_t {
        SyncCurrentGuestX18();
        void *p = dlsym(global, sym);
        return p ? hm_pac_strip_instruction(reinterpret_cast<uint64_t>(p)) : 0;
    };

    const auto imageCount = reinterpret_cast<ImageCountFn>(
        hm_pac_sign_pointer(resolve("_dyld_image_count"), 0, 0));
    const auto imageHeader = reinterpret_cast<ImageHeaderFn>(
        hm_pac_sign_pointer(resolve("_dyld_get_image_header"), 0, 0));
    const auto imageName = reinterpret_cast<ImageNameFn>(
        hm_pac_sign_pointer(resolve("_dyld_get_image_name"), 0, 0));
    if (!imageCount || !imageHeader || !imageName) return false;

    const UtTypeTarget targets[] = {
        {"_UTTypeCreatePreferredIdentifierForTag", resolve("UTTypeCreatePreferredIdentifierForTag"),
            reinterpret_cast<uint64_t>(&HookUTTypeCreatePreferredIdentifierForTag)},
        {"_UTTypeCopyPreferredTagWithClass", resolve("UTTypeCopyPreferredTagWithClass"),
            reinterpret_cast<uint64_t>(&HookUTTypeCopyPreferredTagWithClass)},
        {"_UTTypeConformsTo", resolve("UTTypeConformsTo"),
            reinterpret_cast<uint64_t>(&HookUTTypeConformsTo)},
        {"_UTTypeEqual", resolve("UTTypeEqual"),
            reinterpret_cast<uint64_t>(&HookUTTypeEqual)},
        {"_UTTypeCreateAllIdentifiersForTag", resolve("UTTypeCreateAllIdentifiersForTag"),
            reinterpret_cast<uint64_t>(&HookUTTypeCreateAllIdentifiersForTag)},
        {"_UTTypeCopyAllTagsWithClass", resolve("UTTypeCopyAllTagsWithClass"),
            reinterpret_cast<uint64_t>(&HookUTTypeCopyAllTagsWithClass)},
    };

    SyncCurrentGuestX18();
    const uint32_t count = imageCount();
    int totalPatched = 0;
    for (uint32_t i = 0; i < count; ++i) {
        SyncCurrentGuestX18();
        const void *hdr = imageHeader(i);
        const char *name = imageName(i);
        if (!hdr || !name) continue;
        if (std::strncmp(name, "/System/", 8) == 0 ||
            std::strncmp(name, "/usr/lib/", 9) == 0) {
            continue;
        }
        totalPatched += PatchUtTypeGotInImage(
            reinterpret_cast<uint64_t>(hdr), name, targets, sizeof(targets) / sizeof(targets[0]));
    }
    (void)totalPatched;
    return true;
}

} // namespace

void ResetFoundationKit()
{
    std::lock_guard<std::recursive_mutex> udLock(gUserDefaultsMutex);
    std::lock_guard<std::mutex> attLock(gAttMutex);
    gFoundationGuest.eraseCurrent();
}

int InstallFoundationKit(GuestSceneCalls &calls)
{
    auto &fg = gFoundationGuest.current();
    int installed = 0;
    if (!fg.userDefaultsInstalled) {
        if (void *cls = calls.getClass("NSUserDefaults")) {
            fg.origUserDefaultsObjectForKey = SwizzleInstanceMethod(
                calls, cls, "objectForKey:", reinterpret_cast<void *>(HookUserDefaultsObjectForKey));
            fg.origUserDefaultsSetObjectForKey = SwizzleInstanceMethod(
                calls, cls, "setObject:forKey:", reinterpret_cast<void *>(HookUserDefaultsSetObjectForKey));
            fg.origUserDefaultsRemoveObjectForKey = SwizzleInstanceMethod(
                calls, cls, "removeObjectForKey:", reinterpret_cast<void *>(HookUserDefaultsRemoveObjectForKey));
            fg.origUserDefaultsBoolForKey = SwizzleInstanceMethod(
                calls, cls, "boolForKey:", reinterpret_cast<void *>(HookUserDefaultsBoolForKey));
            fg.origUserDefaultsIntegerForKey = SwizzleInstanceMethod(
                calls, cls, "integerForKey:", reinterpret_cast<void *>(HookUserDefaultsIntegerForKey));
            fg.origUserDefaultsDoubleForKey = SwizzleInstanceMethod(
                calls, cls, "doubleForKey:", reinterpret_cast<void *>(HookUserDefaultsDoubleForKey));
            fg.origUserDefaultsFloatForKey = SwizzleInstanceMethod(
                calls, cls, "floatForKey:", reinterpret_cast<void *>(HookUserDefaultsFloatForKey));
            fg.origUserDefaultsStringForKey = SwizzleInstanceMethod(
                calls, cls, "stringForKey:", reinterpret_cast<void *>(HookUserDefaultsStringForKey));
            fg.origUserDefaultsArrayForKey = SwizzleInstanceMethod(
                calls, cls, "arrayForKey:", reinterpret_cast<void *>(HookUserDefaultsArrayForKey));
            fg.origUserDefaultsDictionaryForKey = SwizzleInstanceMethod(
                calls, cls, "dictionaryForKey:", reinterpret_cast<void *>(HookUserDefaultsDictionaryForKey));
            fg.origUserDefaultsDataForKey = SwizzleInstanceMethod(
                calls, cls, "dataForKey:", reinterpret_cast<void *>(HookUserDefaultsDataForKey));
            fg.origUserDefaultsStringArrayForKey = SwizzleInstanceMethod(
                calls, cls, "stringArrayForKey:", reinterpret_cast<void *>(HookUserDefaultsStringArrayForKey));
            fg.userDefaultsInstalled = true;
            ++installed;
        }
    }
    if (!fg.fileManagerDirUrlInstalled) {
        if (void *fmCls = calls.getClass("NSFileManager")) {
            fg.origContentsOfDirAtUrl = SwizzleInstanceMethod(
                calls, fmCls, "contentsOfDirectoryAtURL:includingPropertiesForKeys:options:error:",
                reinterpret_cast<void *>(HookContentsOfDirectoryAtURL));
            fg.origEnumeratorAtUrl = SwizzleInstanceMethod(
                calls, fmCls, "enumeratorAtURL:includingPropertiesForKeys:options:errorHandler:",
                reinterpret_cast<void *>(HookEnumeratorAtURL));
            if (void *enumCls = calls.getClass("NSEnumerator")) {
                using AddMethodFn = bool (*)(void *, void *, void *, const char *);
                if (auto addMethod = reinterpret_cast<AddMethodFn>(GuestObjcRuntimeSymbol("_class_addMethod"))) {
                    SyncCurrentGuestX18();
                    addMethod(enumCls, calls.selector("isEnumeratingDirectoryPostOrder"),
                        reinterpret_cast<void *>(HookEnumIsPostOrder), "B@:");
                    addMethod(enumCls, calls.selector("level"),
                        reinterpret_cast<void *>(HookEnumLevel), "Q@:");
                    addMethod(enumCls, calls.selector("skipDescendants"),
                        reinterpret_cast<void *>(HookEnumSkipDescendants), "v@:");
                    addMethod(enumCls, calls.selector("skipDescendents"),
                        reinterpret_cast<void *>(HookEnumSkipDescendants), "v@:");
                    addMethod(enumCls, calls.selector("fileAttributes"),
                        reinterpret_cast<void *>(HookEnumNilAttrs), "@@:");
                    addMethod(enumCls, calls.selector("directoryAttributes"),
                        reinterpret_cast<void *>(HookEnumNilAttrs), "@@:");
                }
            }
            fg.fileManagerDirUrlInstalled = true;
            ++installed;
        }
    }
    if (!fg.fileCoordInstalled) {
        if (void *cls = calls.getClass("NSFileCoordinator")) {
            SwizzleInstanceMethod(calls, cls, "coordinateReadingItemAtURL:options:error:byAccessor:",
                reinterpret_cast<void *>(HookFileCoordSingleURL));
            SwizzleInstanceMethod(calls, cls, "coordinateWritingItemAtURL:options:error:byAccessor:",
                reinterpret_cast<void *>(HookFileCoordSingleURL));
            SwizzleInstanceMethod(calls, cls, "coordinateReadingItemAtURL:options:writingItemAtURL:options:error:byAccessor:",
                reinterpret_cast<void *>(HookFileCoordTwoURLs));
            SwizzleInstanceMethod(calls, cls, "coordinateWritingItemAtURL:options:writingItemAtURL:options:error:byAccessor:",
                reinterpret_cast<void *>(HookFileCoordTwoURLs));
            SwizzleInstanceMethod(calls, cls, "coordinateAccessWithIntents:queue:byAccessor:",
                reinterpret_cast<void *>(HookFileCoordIntents));
            fg.fileCoordInstalled = true;
            ++installed;
        }
    }
    if (!fg.attInstalled) {
        if (void *attCls = calls.getClass("ATTrackingManager")) {
            SwizzleClassMethod(calls, attCls, "trackingAuthorizationStatus",
                reinterpret_cast<void *>(HookAttTrackingStatus));
            SwizzleClassMethod(calls, attCls, "requestTrackingAuthorizationWithCompletionHandler:",
                reinterpret_cast<void *>(HookAttRequestTracking));
            fg.attInstalled = true;
            ++installed;
        }
    }
    if (InstallTelephonyKit(calls)) {
        ++installed;
    }
    if (!fg.numberFormatterInstalled) {
        if (void *nfCls = calls.getClass("NSNumberFormatter")) {
            fg.origNumberFromString = SwizzleInstanceMethod(calls, nfCls, "numberFromString:",
                reinterpret_cast<void *>(HookNumberFormatterNumberFromString));
            fg.numberFormatterInstalled = true;
            ++installed;
        }
    }
    if (!fg.appearanceTintInstalled) {
        if (void *appCls = calls.getClass("_UIAppearance")) {
            void *orig = SwizzleInstanceMethod(calls, appCls, "tintColor",
                reinterpret_cast<void *>(HookAppearanceTintColor));
            if (orig) {
                fg.origAppearanceTintColor = orig;
            } else {
                using AddMethodFn = bool (*)(void *, void *, void *, const char *);
                if (auto addMethod = reinterpret_cast<AddMethodFn>(GuestObjcRuntimeSymbol("_class_addMethod"))) {
                    SyncCurrentGuestX18();
                    addMethod(appCls, calls.selector("tintColor"),
                        reinterpret_cast<void *>(HookAppearanceTintColor), "@@:");
                }
            }
            fg.appearanceTintInstalled = true;
            ++installed;
        }
    }
    if (!fg.deviceIdInstalled) {
        if (void *devCls = calls.getClass("UIDevice")) {
            fg.origIdentifierForVendor = SwizzleInstanceMethod(calls, devCls, "identifierForVendor",
                reinterpret_cast<void *>(HookUIDeviceIdentifierForVendor));
            fg.deviceIdInstalled = true;
            ++installed;
        }
    }
    if (!fg.utTypeInstalled) {
        if (InstallUtTypeHooks()) {
            fg.utTypeInstalled = true;
            ++installed;
        }
    }
    if (!fg.provisioningInstalled) {
        EnsureSyntheticProvisioningProfiles(calls);
        fg.provisioningInstalled = true;
    }
    return installed;
}

bool InstallAppTrackingKit(GuestSceneCalls &calls)
{
    auto &fg = gFoundationGuest.current();
    if (fg.attInstalled) return false;
    void *attCls = calls.getClass("ATTrackingManager");
    if (!attCls) return false;
    SwizzleClassMethod(calls, attCls, "trackingAuthorizationStatus",
        reinterpret_cast<void *>(HookAttTrackingStatus));
    SwizzleClassMethod(calls, attCls, "requestTrackingAuthorizationWithCompletionHandler:",
        reinterpret_cast<void *>(HookAttRequestTracking));
    fg.attInstalled = true;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosATT",
        "Installed ATTrackingManager bridge cls=%{public}p", attCls);
    return true;
}

bool DispatchFoundationEvents(GuestSceneCalls &)
{
    auto &fg = gFoundationGuest.current();
    bool delivered = false;
    std::vector<void *> handlers;
    {
        std::lock_guard<std::mutex> lock(gAttMutex);
        if (!fg.pendingAttHandlers.empty()) {
            handlers.swap(fg.pendingAttHandlers);
        }
    }
    for (void *h : handlers) {
        InvokeBlockInt64(h, 2);
        ReleaseAttBlock(h);
        delivered = true;
    }
    // Drain libdispatch main queue in case CFRunLoop did not service the main-queue Mach port.
    using MainQDrainFn = void (*)(void *);
    if (!fg.mainQueueDrainLookedUp) {
        fg.mainQueueDrainLookedUp = true;
        using DlsymFn = void *(*)(void *, const char *);
        if (auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"))) {
            void *sym = dlsymFn(reinterpret_cast<void *>(static_cast<intptr_t>(-2)),
                "_dispatch_main_queue_callback_4CF");
            if (sym) {
                fg.mainQueueDrainFn = reinterpret_cast<void *>(
                    hm_pac_strip_instruction(reinterpret_cast<uint64_t>(sym)));
                OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosATT",
                    "Resolved _dispatch_main_queue_callback_4CF=%{public}p", fg.mainQueueDrainFn);
            }
        }
    }
    if (fg.mainQueueDrainFn) {
        uint64_t dummyMsg[8] {};
        SyncCurrentGuestX18();
        reinterpret_cast<MainQDrainFn>(fg.mainQueueDrainFn)(dummyMsg);
    }
    return delivered;
}

bool InstallTelephonyKit(GuestSceneCalls &calls)
{
    auto &fg = gFoundationGuest.current();
    if (fg.ctCarrierInstalled) return false;
    bool installed = false;
    if (void *ctCls = calls.getClass("CTCarrier")) {
        SwizzleInstanceMethod(calls, ctCls, "mobileCountryCode",
            reinterpret_cast<void *>(HookCtCarrierNumericCode));
        SwizzleInstanceMethod(calls, ctCls, "mobileNetworkCode",
            reinterpret_cast<void *>(HookCtCarrierNumericCode));
        SwizzleInstanceMethod(calls, ctCls, "isoCountryCode",
            reinterpret_cast<void *>(HookCtCarrierIsoCode));
        SwizzleInstanceMethod(calls, ctCls, "carrierName",
            reinterpret_cast<void *>(HookCtCarrierIsoCode));
        if (void *netInfoCls = calls.getClass("CTTelephonyNetworkInfo")) {
            SwizzleInstanceMethod(calls, netInfoCls, "init",
                reinterpret_cast<void *>(HookCtTelephonyInit));
            SwizzleInstanceMethod(calls, netInfoCls, "subscriberCellularProvider",
                reinterpret_cast<void *>(HookCtSubscriberCellularProvider));
            SwizzleInstanceMethod(calls, netInfoCls, "serviceSubscriberCellularProviders",
                reinterpret_cast<void *>(HookCtServiceSubscriberCellularProviders));
            SwizzleInstanceMethod(calls, netInfoCls, "currentRadioAccessTechnology",
                reinterpret_cast<void *>(HookCtTelephonyNil));
            SwizzleInstanceMethod(calls, netInfoCls, "serviceCurrentRadioAccessTechnology",
                reinterpret_cast<void *>(HookCtTelephonyNil));
            SwizzleInstanceMethod(calls, netInfoCls, "dataServiceIdentifier",
                reinterpret_cast<void *>(HookCtTelephonyNil));
            SwizzleInstanceMethod(calls, netInfoCls, "setDelegate:",
                reinterpret_cast<void *>(HookCtTelephonyNoop));
            SwizzleInstanceMethod(calls, netInfoCls, "setSubscriberCellularProviderDidUpdateNotifier:",
                reinterpret_cast<void *>(HookCtTelephonyNoop));
            SwizzleInstanceMethod(calls, netInfoCls, "setServiceSubscriberCellularProvidersDidUpdateNotifier:",
                reinterpret_cast<void *>(HookCtTelephonyNoop));
        }
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
            "Swizzled CTCarrier + CTTelephonyNetworkInfo for pid=%{public}llu",
            static_cast<unsigned long long>(CurrentSession().logicalPid));
        fg.ctCarrierInstalled = true;
        installed = true;
    }
    return installed;
}

} // namespace hm::probe::kits
#endif
