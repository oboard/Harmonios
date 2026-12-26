#pragma once

#include <cstddef>
#include <cstdint>

namespace hm::vpm {

inline constexpr uint64_t kHostMemLowMb = 1024;
inline constexpr uint64_t kBackgroundRssMb = 3600;
inline constexpr size_t kBackgroundVmas = 48000;

// A legacy guest launch can map several GiB of file pages. Do not evict
// suspended apps on RSS alone when those pages dominate the sample. Keep
// the existing policy for unknown counters and for high non-file RSS.
constexpr bool FileDominatedLegacyRss(bool sharedText, uint64_t rssMb, uint64_t fileMb,
    uint64_t availableMb, size_t vmas) {
    return !sharedText && availableMb >= kHostMemLowMb && vmas > 0 && vmas < kBackgroundVmas &&
        rssMb >= kBackgroundRssMb && fileMb <= rssMb && fileMb > rssMb / 2 &&
        rssMb - fileMb < kBackgroundRssMb;
}

} // namespace hm::vpm