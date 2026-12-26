#include "ios_boot_loader.h"
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <fcntl.h>
#include <mutex>
#include <unistd.h>

#if defined(HM_HAS_BOOT_DYLD)
#include "packed_dyld.h"
#endif
#if defined(HM_HAS_OBJC_AOT)
#include "objc_trampolines.h"
#endif

namespace {

void *OpenCandidateLibrary(const char *const *candidates, size_t count, int flags)
{
    for (size_t i = 0; i < count; ++i) {
        if (void *handle = dlopen(candidates[i], flags)) {
            return handle;
        }
    }
    return nullptr;
}

} // namespace

bool hm_resolve_ios_cache(HmResolvedIosCache &out, std::string &error)
{
#if defined(__ANDROID__)
    error = "use-android-wx-loader";
    return false;
#elif defined(HM_HAS_IOS_CACHE)
    static std::once_flag once;
    static HmResolvedIosCache cached {};
    static std::string cachedErr;
    std::call_once(once, [] {
        void *handle = nullptr;
        const char *envSlot = std::getenv("HM_VM_SLOT");
        if (!envSlot || !envSlot[0]) {
            envSlot = std::getenv("HM_IOS_CACHE_SLOT");
        }
        const bool hasSlot = envSlot && envSlot[0];
        if (hasSlot) {
            const std::string soname = std::string("libhm_ioscache_") + envSlot + ".so";
            const std::string absPath = std::string("/data/storage/el1/bundle/libs/arm64/") + soname;
            const char *cands[] = { soname.c_str(), absPath.c_str() };
            handle = OpenCandidateLibrary(cands, 2, RTLD_NOW | RTLD_GLOBAL);
            if (!handle) {
                const char *dlErr = dlerror();
                cachedErr = std::string("dlopen-ioscache-scoped-failed(") + soname + "):" +
                    (dlErr && dlErr[0] ? dlErr : "unknown");
                return;
            }
        } else {
            static const char *const kCacheCandidates[] = {
                "libhm_ioscache.so",
                "/data/storage/el1/bundle/libs/arm64/libhm_ioscache.so",
                "/data/storage/el1/bundle/ioscache/libs/arm64/libhm_ioscache.so",
            };
            handle = OpenCandidateLibrary(kCacheCandidates, sizeof(kCacheCandidates) / sizeof(kCacheCandidates[0]),
                RTLD_NOW | RTLD_GLOBAL);
        }
        if (!handle) {
            const char *dlErr = dlerror();
            cachedErr = dlErr && dlErr[0] ? std::string("dlopen-ioscache-failed:") + dlErr : "dlopen-ioscache-failed";
            return;
        }
        auto *base = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_base"));
        auto *descriptor = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_descriptor"));
        auto *descriptorEnd = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_descriptor_end"));
        auto *data = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_data"));
        auto *dataEnd = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_cache_data_end"));
        auto *pacModePtr = static_cast<const uint64_t *>(dlsym(handle, "hm_ios_cache_pac_mode"));
        auto *partCountPtr = static_cast<const uint64_t *>(dlsym(handle, "hm_ios_cache_part_count"));
        if (!base || !descriptor || !descriptorEnd || !data || !dataEnd) {
            cachedErr = "ioscache-symbols-missing";
            return;
        }
        const uint64_t partCount = (partCountPtr && *partCountPtr >= 1) ? *partCountPtr : 1ULL;
        if (partCount > 64) {
            cachedErr = "ioscache-ext-invalid-part-count";
            return;
        }
        std::vector<HmIosCacheExtPart> extParts;
        if (partCount > 1) {
            extParts.reserve(static_cast<size_t>(partCount - 1));
            for (uint64_t k = 2; k <= partCount; ++k) {
                const std::string extMod = hasSlot
                    ? (std::string("hm") + std::to_string(k) + "_" + envSlot)
                    : (std::string("ioscach") + std::to_string(k));
                const std::string soname = hasSlot
                    ? (std::string("libhm_ioscache_") + envSlot + "_p" + std::to_string(k) + ".so")
                    : (std::string("libhm_ioscache_p") + std::to_string(k) + ".so");
                const std::string absFlat = std::string("/data/storage/el1/bundle/libs/arm64/") + soname;
                const std::string absMod = std::string("/data/storage/el1/bundle/") + extMod + "/libs/arm64/" + soname;
                const char *extCands[] = { soname.c_str(), absFlat.c_str(), absMod.c_str() };
                void *extHandle = OpenCandidateLibrary(extCands, 3, RTLD_NOW | RTLD_LOCAL);
                if (!extHandle) {
                    const char *dlErr = dlerror();
                    for (auto &p : extParts) {
                        if (p.fd >= 0) close(p.fd);
                    }
                    cachedErr = std::string("ioscache-ext-missing(") + soname + "):" +
                        (dlErr && dlErr[0] ? dlErr : "unknown");
                    return;
                }
                auto *extHeader = static_cast<const HmCacheExtHeaderV1 *>(dlsym(extHandle, "hm_ios_cache_ext_v1"));
                if (!extHeader) {
                    for (auto &p : extParts) {
                        if (p.fd >= 0) close(p.fd);
                    }
                    cachedErr = std::string("ioscache-ext-missing(") + soname + "):hm_ios_cache_ext_v1";
                    return;
                }
                if (extHeader->magic != kHmCacheExtMagicV1 ||
                    extHeader->version != 1 ||
                    extHeader->partIndex != static_cast<uint32_t>(k) ||
                    extHeader->count > (1ULL << 20)) {
                    for (auto &p : extParts) {
                        if (p.fd >= 0) close(p.fd);
                    }
                    cachedErr = std::string("ioscache-ext-invalid-header(") + soname + ")";
                    return;
                }
                if (base != nullptr && std::memcmp(extHeader->primaryUuid, base + 88, 16) != 0) {
                    for (auto &p : extParts) {
                        if (p.fd >= 0) close(p.fd);
                    }
                    cachedErr = std::string("ioscache-ext-uuid-mismatch(") + soname + ")";
                    return;
                }
                Dl_info extInfo {};
                std::string extPath;
                if (dladdr(extHeader, &extInfo) && extInfo.dli_fname && extInfo.dli_fname[0]) {
                    extPath = extInfo.dli_fname;
                }
                int extFd = !extPath.empty() ? open(extPath.c_str(), O_RDONLY | O_CLOEXEC) : -1;
                if (extFd < 0) {
                    for (const char *cand : extCands) {
                        if (cand[0] != '/') continue;
                        extFd = open(cand, O_RDONLY | O_CLOEXEC);
                        if (extFd >= 0) {
                            extPath = cand;
                            break;
                        }
                    }
                }
                if (extFd < 0) {
                    for (auto &p : extParts) {
                        if (p.fd >= 0) close(p.fd);
                    }
                    cachedErr = std::string("ioscache-ext-missing(") + soname + "):open-failed";
                    return;
                }
                HmIosCacheExtPart part {};
                part.filePath = std::move(extPath);
                part.fd = extFd;
                part.header = extHeader;
                extParts.push_back(std::move(part));
            }
        }
        cached.base = base;
        cached.descriptor = descriptor;
        cached.descriptorEnd = descriptorEnd;
        cached.data = data;
        cached.dataEnd = dataEnd;
        cached.pacMode = pacModePtr ? *pacModePtr : 0ULL;
        cached.partCount = partCount;
        cached.extParts = std::move(extParts);
    });
    if (!cachedErr.empty()) {
        error = cachedErr;
        return false;
    }
    if (!cached.base) {
        error = "ioscache-unresolved";
        return false;
    }
    out = cached;
    return true;
#else
    error = "ios-cache-not-enabled";
    return false;
#endif
}

const HmResolvedIosBoot *hm_resolve_ios_boot(std::string &error)
{
    static std::once_flag once;
    static HmResolvedIosBoot cached;
    static bool valid = false;
    static std::string cachedErr;

    std::call_once(once, [] {
#if defined(HM_HAS_BOOT_DYLD)
        cached.elfBase = hm_dyld_image;
        cached.dyldImage = hm_dyld_image;
        cached.dyldOriginal = hm_dyld_original;
        cached.dyldSpan = HM_DYLD_SPAN;
        cached.dyldEntryOffset = HM_DYLD_ENTRY_OFFSET;
        cached.dyldOriginalSize = HM_DYLD_ORIGINAL_SIZE;
        cached.dyldWitnessLocation = HM_DYLD_WITNESS_LOCATION;
        cached.dyldWitnessTarget = HM_DYLD_WITNESS_TARGET;
        for (const auto &s : HM_DYLD_SEGMENTS) {
            cached.dyldSegments.push_back({s.offset, s.size, s.protection});
        }
#if defined(HM_HAS_OBJC_AOT)
        cached.objcImage = hm_objc_image;
        cached.objcSource = hm_objc_source;
        cached.objcFileSize = HM_OBJC_FILESIZE;
        cached.objcTextSize = HM_OBJC_TEXTSIZE;
        cached.objcSpan = HM_OBJC_SPAN;
        cached.objcSignatureOffset = HM_OBJC_SIGNATUREOFFSET;
        cached.objcSignatureSize = HM_OBJC_SIGNATURESIZE;
        cached.objcCodeEnd = HM_OBJC_CODEEND;
        for (size_t i = 0; i < HM_OBJC_POOL_COUNT; ++i) {
            cached.objcPools.push_back(HM_OBJC_POOLS[i]);
        }
#endif
        valid = true;
#elif defined(HM_HAS_DYNAMIC_IOS_BOOT)
        void *handle = nullptr;
#if defined(__ANDROID__)
        if (const char *sysroot = std::getenv("HM_SYSROOT"); sysroot && sysroot[0]) {
            const std::string localBoot = std::string(sysroot) + "/libhm_iosboot.so";
            handle = dlopen(localBoot.c_str(), RTLD_NOW | RTLD_LOCAL);
        }
        if (!handle) {
            handle = dlopen("libhm_iosboot.so", RTLD_NOW | RTLD_LOCAL);
        }
#else
        const char *envSlot = std::getenv("HM_VM_SLOT");
        if (envSlot && envSlot[0]) {
            const std::string soname = std::string("libhm_iosboot_") + envSlot + ".so";
            const std::string absPath = std::string("/data/storage/el1/bundle/libs/arm64/") + soname;
            const char *cands[] = { soname.c_str(), absPath.c_str() };
            handle = OpenCandidateLibrary(cands, 2, RTLD_NOW | RTLD_LOCAL);
        } else {
            static const char *const kBootCandidates[] = {
                "libhm_iosboot.so",
                "/data/storage/el1/bundle/libs/arm64/libhm_iosboot.so",
                "/data/storage/el1/bundle/ioscache/libs/arm64/libhm_iosboot.so",
                "/data/storage/el1/bundle/iossystm/libs/arm64/libhm_iosboot.so",
            };
            handle = OpenCandidateLibrary(kBootCandidates, sizeof(kBootCandidates) / sizeof(kBootCandidates[0]),
                RTLD_NOW | RTLD_LOCAL);
        }
#endif
        if (!handle) {
            const char *dlErr = dlerror();
            cachedErr = dlErr && dlErr[0] ? std::string("dlopen-iosboot-failed:") + dlErr : "dlopen-iosboot-failed";
            return;
        }
        auto *desc = static_cast<const HmIosBootDescriptorV1 *>(dlsym(handle, "hm_ios_boot_descriptor_v1"));
        auto *elfBase = static_cast<const uint8_t *>(dlsym(handle, "hm_ios_boot_base"));
        if (!elfBase && desc) {
            // Note: musl ldso's find_sym() skips non-TLS symbols with st_value == 0,
            // so `dladdr(desc, &info)` is the canonical way to obtain ELF vaddr 0 (`dli_fbase`).
            Dl_info info {};
            if (dladdr(desc, &info) && info.dli_fbase) {
                elfBase = static_cast<const uint8_t *>(info.dli_fbase);
            }
        }
        if (!elfBase || !desc) {
            cachedErr = !desc ? "iosboot-desc-missing" : "iosboot-base-missing";
            return;
        }
        if (desc->magic != HM_IOS_BOOT_DESCRIPTOR_MAGIC ||
            desc->abiVersion != HM_IOS_BOOT_DESCRIPTOR_ABI_VERSION ||
            desc->structSize < sizeof(HmIosBootDescriptorV1)) {
            cachedErr = "iosboot-invalid-descriptor";
            return;
        }
        if (desc->dyldSpan == 0 || desc->dyldSegmentCount == 0 || desc->dyldSegmentCount > 32 ||
            desc->dyldOriginalSize == 0 || desc->objcSpan == 0 || desc->objcFileSize == 0 ||
            desc->objcPoolCount == 0 || desc->objcPoolCount > 64) {
            cachedErr = "iosboot-invalid-layout";
            return;
        }
        cached.elfBase = elfBase;
        cached.dyldImage = elfBase + desc->dyldImageOffset;
        cached.dyldOriginal = elfBase + desc->dyldOriginalOffset;
        cached.dyldSpan = desc->dyldSpan;
        cached.dyldEntryOffset = desc->dyldEntryOffset;
        cached.dyldOriginalSize = desc->dyldOriginalSize;
        cached.dyldWitnessLocation = desc->dyldWitnessLocation;
        cached.dyldWitnessTarget = desc->dyldWitnessTarget;
        const auto *segs = reinterpret_cast<const HmIosBootSegment *>(elfBase + desc->dyldSegmentsOffset);
        cached.dyldSegments.assign(segs, segs + desc->dyldSegmentCount);

        cached.objcImage = elfBase + desc->objcImageOffset;
        cached.objcSource = elfBase + desc->objcSourceOffset;
        cached.objcFileSize = desc->objcFileSize;
        cached.objcTextSize = desc->objcTextSize;
        cached.objcSpan = desc->objcSpan;
        cached.objcSignatureOffset = desc->objcSignatureOffset;
        cached.objcSignatureSize = desc->objcSignatureSize;
        cached.objcCodeEnd = desc->objcCodeEnd;
        const auto *poolOffsets = reinterpret_cast<const uint64_t *>(elfBase + desc->objcPoolOffsetsOffset);
        cached.objcPools.reserve(static_cast<size_t>(desc->objcPoolCount));
        for (uint64_t i = 0; i < desc->objcPoolCount; ++i) {
            cached.objcPools.push_back(const_cast<uint8_t *>(elfBase + poolOffsets[i]));
        }
        valid = true;
#else
        cachedErr = "iosboot-not-enabled";
#endif
    });

    if (!valid) {
        error = cachedErr.empty() ? "iosboot-unresolved" : cachedErr;
        return nullptr;
    }
    return &cached;
}
