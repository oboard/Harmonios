#include "vpm_memory_pressure.h"

using hm::vpm::FileDominatedLegacyRss;

// Pura X Max during Calendar launch (MiB, except the VMA count).
static_assert(FileDominatedLegacyRss(false, 4052, 3306, 1827, 45406));
static_assert(FileDominatedLegacyRss(false, 3937, 2980, 1442, 45403));
static_assert(!FileDominatedLegacyRss(true, 4052, 3306, 1827, 45406));

// Do not weaken the existing low-memory or mapping-count thresholds.
static_assert(FileDominatedLegacyRss(false, 3600, 1801, 1024, 47999));
static_assert(!FileDominatedLegacyRss(false, 3600, 1801, 1023, 47999));
static_assert(!FileDominatedLegacyRss(false, 4052, 3306, 639, 45406));
static_assert(!FileDominatedLegacyRss(false, 4052, 3306, 1827, 48000));
static_assert(!FileDominatedLegacyRss(false, 4052, 3306, 1827, 50000));

// Missing or contradictory samples, and pressure beyond file pages.
static_assert(!FileDominatedLegacyRss(false, 4052, 3306, 0, 45406));
static_assert(!FileDominatedLegacyRss(false, 4052, 3306, 1827, 0));
static_assert(!FileDominatedLegacyRss(false, 4052, 0, 1827, 45406));
static_assert(!FileDominatedLegacyRss(false, 4052, 4053, 1827, 45406));
static_assert(!FileDominatedLegacyRss(false, 3600, 1800, 1827, 45406));
static_assert(!FileDominatedLegacyRss(false, 8000, 4400, 1827, 45406));
static_assert(!FileDominatedLegacyRss(false, 3599, 3000, 1827, 45406));

int main() { return 0; }