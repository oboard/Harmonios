#pragma once

#include "signed_guest_view.h"

namespace hm::vpm {

inline constexpr uint64_t kHostMemLowMb = 1024;
inline constexpr uint64_t kBackgroundRssMb = 3600;
inline constexpr size_t kBackgroundVmas = 48000;
// HarmonyOS can kill the host around 5 GB of total RSS, including file pages.
inline constexpr uint64_t kMaxDeferredRssMb = 4096;

constexpr bool FileDominatedRss(uint64_t rssMb, uint64_t fileMb, size_t vmas) {
    return rssMb >= kBackgroundRssMb && rssMb < kMaxDeferredRssMb &&
        vmas > 0 && vmas < kBackgroundVmas && fileMb <= rssMb && fileMb > rssMb / 2;
}

// File reclamation cannot free a VA reservation. Even below the process
// threshold, a smaller arena or concurrent launch may consume the reserve.
constexpr bool CanDeferAppReclaim(const HmVaSlotCapacity &cap, bool legacySlotPressure, uint64_t availMb) {
    return availMb >= kHostMemLowMb && !cap.sharedTextActive && !legacySlotPressure &&
        cap.legacyArenaUsed < cap.legacyArenaSlots &&
        cap.legacyArenaSlots - cap.legacyArenaUsed > kArenaForegroundReserve;
}

} // namespace hm::vpm
