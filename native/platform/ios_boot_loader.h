#pragma once
#include "ios_boot_descriptor.h"
#include <cstdint>
#include <string>
#include <vector>

constexpr uint64_t kHmCacheExtMagicV1 = 0x0031545845434d48ULL; // "HMCEXT1\0"

struct HmCacheExtEntryV1 {
    uint64_t cacheOffset;
    uint64_t fileOffset;
    uint64_t size;
};

struct HmCacheExtHeaderV1 {
    uint64_t magic;            // 0x0031545845434d48ULL ("HMCEXT1\0")
    uint32_t version;          // 1
    uint32_t partIndex;        // 2, 3, ...
    uint8_t  primaryUuid[16];  // must match primary dyld_shared_cache UUID at base + 88
    uint64_t count;
    HmCacheExtEntryV1 entries[];
};

struct HmIosCacheExtPart {
    std::string filePath;
    int fd = -1;
    const HmCacheExtHeaderV1 *header = nullptr;
};

struct HmResolvedIosCache {
    const uint8_t *base = nullptr;
    const uint8_t *descriptor = nullptr;
    const uint8_t *descriptorEnd = nullptr;
    const uint8_t *data = nullptr;
    const uint8_t *dataEnd = nullptr;
    uint64_t pacMode = 0;
    uint64_t partCount = 1;
    std::vector<HmIosCacheExtPart> extParts;
};

struct HmResolvedIosBoot {
    const uint8_t *elfBase = nullptr;

    const uint8_t *dyldImage = nullptr;
    const uint8_t *dyldOriginal = nullptr;
    uint64_t dyldSpan = 0;
    uint64_t dyldEntryOffset = 0;
    uint64_t dyldOriginalSize = 0;
    uint64_t dyldWitnessLocation = 0;
    uint64_t dyldWitnessTarget = 0;
    std::vector<HmIosBootSegment> dyldSegments;

    const uint8_t *objcImage = nullptr;
    const uint8_t *objcSource = nullptr;
    uint64_t objcFileSize = 0;
    uint64_t objcTextSize = 0;
    uint64_t objcSpan = 0;
    uint64_t objcSignatureOffset = 0;
    uint64_t objcSignatureSize = 0;
    uint64_t objcCodeEnd = 0;
    std::vector<uint8_t *> objcPools;
};

bool hm_resolve_ios_cache(HmResolvedIosCache &out, std::string &error);
const HmResolvedIosBoot *hm_resolve_ios_boot(std::string &error);
