#include "../native/platform/system_library_name.h"
#include <cassert>

int main()
{
    using namespace hm;
    assert(IsBackboardTarget("libhm_sys_backboardd.so", nullptr));
    assert(IsBackboardTarget("/libs/arm64/libhm_sys_backboardd.so", ""));
    for (const auto *slot : {"0cbc", "e663", "future"}) {
        const auto name = SystemLibraryName("libhm_sys_backboardd.so", slot);
        assert(name == std::string("libhm_") + slot + "_sys_backboardd.so");
        assert(IsBackboardTarget("/bundle/libs/arm64/" + name, slot));
        assert(!IsBackboardTarget(name + ".bak", slot));
        assert(!IsBackboardTarget(name, "other"));
        assert(!IsBackboardTarget(SystemLibraryName("libhm_sys_launchd.so", slot), slot));
        assert(SystemLibraryName("libhm_target_example.so", slot) == "libhm_target_example.so");
    }
}
