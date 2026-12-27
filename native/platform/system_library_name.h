#pragma once

#include <string>
#include <string_view>

namespace hm {

// Keep target overlay selection in sync with the installer's per-VM HSP names.
inline std::string SystemLibraryName(const std::string &name, const char *slot)
{
    constexpr std::string_view prefix = "libhm_sys_";
    if (!slot || !*slot || name.rfind(prefix, 0) != 0) return name;
    return std::string("libhm_") + slot + "_sys_" + name.substr(prefix.size());
}

inline bool IsBackboardTarget(std::string_view path, const char *slot)
{
    const auto name = path.substr(path.rfind('/') + 1);
    return name == SystemLibraryName("libhm_sys_backboardd.so", slot);
}

} // namespace hm
