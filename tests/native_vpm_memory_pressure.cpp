#include "vpm_memory_pressure.h"

using hm::vpm::CanDeferAppReclaim;
using hm::vpm::FileDominatedRss;

// Reproduce the file mix seen during Calendar launch and the reported
// host kill. A large file share alone cannot protect against total RSS.
static_assert(FileDominatedRss(4052, 3306, 45406));
static_assert(FileDominatedRss(3937, 2980, 45403));
static_assert(FileDominatedRss(4095, 3306, 45406));
static_assert(!FileDominatedRss(4096, 3306, 45406));
static_assert(!FileDominatedRss(5012, 4000, 45406));
static_assert(!FileDominatedRss(3599, 3000, 45406));
static_assert(!FileDominatedRss(3600, 1800, 45406));
static_assert(FileDominatedRss(3600, 1801, 47999));
static_assert(!FileDominatedRss(3600, 1801, 48000));
static_assert(!FileDominatedRss(4052, 3306, 0));
static_assert(!FileDominatedRss(4052, 0, 45406));
static_assert(!FileDominatedRss(4052, 4053, 45406));

constexpr HmVaSlotCapacity arena(size_t slots, size_t used, bool shared = false) {
    HmVaSlotCapacity cap {};
    cap.legacyArenaSlots = slots;
    cap.legacyArenaUsed = used;
    cap.sharedTextActive = shared;
    return cap;
}

static_assert(CanDeferAppReclaim(arena(56, 51), false, 1024));
static_assert(!CanDeferAppReclaim(arena(56, 51), false, 1023));
static_assert(!CanDeferAppReclaim(arena(56, 51), false, 0));
static_assert(!CanDeferAppReclaim(arena(56, 51, true), false, 1827));
static_assert(!CanDeferAppReclaim(arena(68, 52), true, 1827));
static_assert(!CanDeferAppReclaim(arena(56, 52), false, 1827));
static_assert(!CanDeferAppReclaim(arena(56, 56), false, 1827));
static_assert(!CanDeferAppReclaim(arena(56, 57), false, 1827));
static_assert(!CanDeferAppReclaim(arena(0, 0), false, 1827));

int main() { return 0; }
