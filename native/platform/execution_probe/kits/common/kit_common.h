#pragma once

#include "../../scene.h"
#include "../../session_state.h"
#include "../../internal.h"
#include "../../../guest_registry.h"

#include <cstdint>
#include <mutex>
#include <string>
#include <unordered_map>

namespace hm::probe::kits {

struct GuestBlockLiteral {
    void *isa;
    int32_t flags;
    int32_t reserved;
    void *invoke;
    void *descriptor;
};

std::string GuestStringToUtf8(const GuestSceneCalls &calls, void *nsStr);
void *Utf8ToGuestString(const GuestSceneCalls &calls, const char *str);
void *CreateGuestNSError(const GuestSceneCalls &calls, const char *domain, int64_t code);
void *CreateGuestEmptyArray(const GuestSceneCalls &calls);

// Install an override only on cls, including for inherited methods.
void *OverrideInstanceMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp);
void *SwizzleInstanceMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp);
void *SwizzleClassMethod(GuestSceneCalls &calls, void *cls, const char *selName, void *newImp);

void InvokeVoidBlock(void *block);
void InvokeBlockVoidPtr(void *block, void *arg1);
void InvokeBlockTwoPtrs(void *block, void *arg1, void *arg2);
void InvokeBlockBoolPtr(void *block, bool arg1, void *arg2);
void InvokeBlockInt64Ptr(void *block, int64_t arg1, void *arg2);
void InvokeBlockInt64(void *block, int64_t arg1);
void InvokeBlockThreePtrs(void *block, void *arg1, void *arg2, void *arg3);

void CallNSObjectDealloc(void *self);
void HookNoopVoid(void *, void *);
void HookNoopArg(void *, void *, void *);
bool HookReturnFalse(void *, void *);

// Process-safe per-guest state map keyed by logicalPid (falling back to
// g_guestBegin when logicalPid is 0) so sequential or concurrent iOS guests
// sharing a host process or reusing a dyld cache base VA never clobber each
// other's swizzled original IMPs, stubs, or kit installation flags.
template <typename T>
class PerGuestState {
public:
    T &current()
    {
        const uint64_t key = currentKey();
        std::lock_guard<std::mutex> lock(mu_);
        return map_[key];
    }

    void eraseCurrent()
    {
        const uint64_t key = currentKey();
        std::lock_guard<std::mutex> lock(mu_);
        if (key) map_.erase(key);
        else map_.clear();
    }

private:
    static uint64_t currentKey()
    {
        const auto &session = CurrentSession();
        return session.logicalPid ? session.logicalPid : session.g_guestBegin;
    }

    std::mutex mu_;
    std::unordered_map<uint64_t, T> map_;
};

} // namespace hm::probe::kits
