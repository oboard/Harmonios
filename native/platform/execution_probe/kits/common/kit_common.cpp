#include "kit_common.h"

#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
namespace hm::probe::kits {


std::string GuestStringToUtf8(const GuestSceneCalls &calls, void *nsStr)
{
    if (!nsStr) return {};
    const auto *utf8 = reinterpret_cast<const char *>(calls.callObject(nsStr, "UTF8String"));
    return utf8 ? std::string(utf8) : std::string();
}

void *Utf8ToGuestString(const GuestSceneCalls &calls, const char *str)
{
    if (!str) return nullptr;
    void *cls = calls.getClass("NSString");
    if (!cls) return nullptr;
    void *imp = calls.lookup(cls, "stringWithUTF8String:");
    if (!imp) return nullptr;
    using Fn = void *(*)(void *, void *, const char *);
    return reinterpret_cast<Fn>(imp)(cls, calls.selector("stringWithUTF8String:"), str);
}

void *CreateGuestNSError(const GuestSceneCalls &calls, const char *domain, int64_t code)
{
    void *cls = calls.getClass("NSError");
    if (!cls) return nullptr;
    void *imp = calls.lookup(cls, "errorWithDomain:code:userInfo:");
    if (!imp) return nullptr;
    using Fn = void *(*)(void *, void *, void *, int64_t, void *);
    void *domStr = Utf8ToGuestString(calls, domain);
    return reinterpret_cast<Fn>(imp)(cls, calls.selector("errorWithDomain:code:userInfo:"), domStr, code, nullptr);
}

void *CreateGuestEmptyArray(const GuestSceneCalls &calls)
{
    void *cls = calls.getClass("NSArray");
    return cls ? calls.callObject(cls, "array") : nullptr;
}

void *OverrideInstanceMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp)
{
    if (!cls || !selName || !newImp) return nullptr;
    using GetMethod = void *(*)(void *, void *);
    using GetImp = void *(*)(void *);
    using GetTypes = const char *(*)(void *);
    using Replace = void *(*)(void *, void *, void *, const char *);
    const auto getMethod = reinterpret_cast<GetMethod>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
    const auto getImp = reinterpret_cast<GetImp>(GuestObjcRuntimeSymbol("_method_getImplementation"));
    const auto getTypes = reinterpret_cast<GetTypes>(GuestObjcRuntimeSymbol("_method_getTypeEncoding"));
    const auto replace = reinterpret_cast<Replace>(GuestObjcRuntimeSymbol("_class_replaceMethod"));
    if (!getMethod || !getImp || !getTypes || !replace) return nullptr;
    void *sel = calls.selector(selName);
    if (!sel) return nullptr;
    SyncCurrentGuestX18();
    void *method = getMethod(cls, sel);
    if (!method) return nullptr;
    const char *types = getTypes(method);
    void *inherited = getImp(method);
    if (!types || !inherited) return nullptr;

    // The lookup may have returned a superclass Method. Replace on the target
    // class only. Adding an override returns nil, so keep the inherited IMP.
    SyncCurrentGuestX18();
    void *previous = replace(cls, sel, newImp, types);
    return reinterpret_cast<void *>(hm_pac_strip_instruction(
        reinterpret_cast<uint64_t>(previous ? previous : inherited)));
}

void *SwizzleInstanceMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp)
{
    if (!cls || !selName || !newImp) return nullptr;
    using GetMethod = void *(*)(void *, void *);
    using SetImp = void *(*)(void *, void *);
    const auto getMethod = reinterpret_cast<GetMethod>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
    const auto setImp = reinterpret_cast<SetImp>(GuestObjcRuntimeSymbol("_method_setImplementation"));
    if (!getMethod || !setImp) return nullptr;
    void *sel = calls.selector(selName);
    if (!sel) return nullptr;
    void *m = getMethod(cls, sel);
    if (!m) return nullptr;
    SyncCurrentGuestX18();
    void *orig = setImp(m, newImp);
    return reinterpret_cast<void *>(hm_pac_strip_instruction(reinterpret_cast<uint64_t>(orig)));
}

void *SwizzleClassMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp)
{
    if (!cls || !selName || !newImp) return nullptr;
    using GetObjCls = void *(*)(void *);
    using GetMethod = void *(*)(void *, void *);
    using SetImp = void *(*)(void *, void *);
    const auto getObjCls = reinterpret_cast<GetObjCls>(GuestObjcRuntimeSymbol("_object_getClass"));
    const auto getInstMethod = reinterpret_cast<GetMethod>(GuestObjcRuntimeSymbol("_class_getInstanceMethod"));
    const auto getClsMethod = reinterpret_cast<GetMethod>(GuestObjcRuntimeSymbol("_class_getClassMethod"));
    const auto setImp = reinterpret_cast<SetImp>(GuestObjcRuntimeSymbol("_method_setImplementation"));
    if (!setImp) return nullptr;
    void *sel = calls.selector(selName);
    if (!sel) return nullptr;
    SyncCurrentGuestX18();
    void *m = nullptr;
    if (getObjCls && getInstMethod) {
        if (void *meta = getObjCls(cls)) {
            m = getInstMethod(meta, sel);
        }
    }
    if (!m && getClsMethod) {
        m = getClsMethod(cls, sel);
    }
    if (!m) return nullptr;
    void *orig = setImp(m, newImp);
    return reinterpret_cast<void *>(hm_pac_strip_instruction(reinterpret_cast<uint64_t>(orig)));
}

void InvokeVoidBlock(void *block)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *);
    reinterpret_cast<Fn>(fnAddr)(block);
}

void InvokeBlockVoidPtr(void *block, void *arg1)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, void *);
    reinterpret_cast<Fn>(fnAddr)(block, arg1);
}

void InvokeBlockTwoPtrs(void *block, void *arg1, void *arg2)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, void *, void *);
    reinterpret_cast<Fn>(fnAddr)(block, arg1, arg2);
}

void InvokeBlockBoolPtr(void *block, bool arg1, void *arg2)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, bool, void *);
    reinterpret_cast<Fn>(fnAddr)(block, arg1, arg2);
}

void InvokeBlockInt64Ptr(void *block, int64_t arg1, void *arg2)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, int64_t, void *);
    reinterpret_cast<Fn>(fnAddr)(block, arg1, arg2);
}

void InvokeBlockInt64(void *block, int64_t arg1)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, int64_t);
    reinterpret_cast<Fn>(fnAddr)(block, arg1);
}


void InvokeBlockThreePtrs(void *block, void *arg1, void *arg2, void *arg3)
{
    if (!block) return;
    auto *lit = static_cast<GuestBlockLiteral *>(block);
    uint64_t fnAddr = hm_pac_strip_instruction(reinterpret_cast<uint64_t>(lit->invoke));
    if (!fnAddr) return;
    SyncCurrentGuestX18();
    using Fn = void (*)(void *, void *, void *, void *);
    reinterpret_cast<Fn>(fnAddr)(block, arg1, arg2, arg3);
}

void CallNSObjectDealloc(void *self)
{
    GuestSceneCalls calls;
    if (void *nsObj = calls.getClass("NSObject")) {
        if (void *imp = calls.lookup(nsObj, "dealloc")) {
            using Fn = void (*)(void *, void *);
            reinterpret_cast<Fn>(imp)(self, calls.selector("dealloc"));
        }
    }
}

void HookNoopVoid(void *, void *)
{
    GuestX18Guard guard;
}

void HookNoopArg(void *, void *, void *)
{
    GuestX18Guard guard;
}

bool HookReturnFalse(void *, void *)
{
    GuestX18Guard guard;
    return false;
}

} // namespace hm::probe::kits
#endif
