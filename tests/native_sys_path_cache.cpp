#include "sys_path_cache.h"

#include <cassert>
#include <cstdio>
#include <string>

int main() {
    using hm::SysPathCache;

    // 1. Prefix classification matches iOS immutable system prefixes.
    assert(SysPathCache::IsCacheableSystemPath("/System/Library/Frameworks/UIKit.framework/UIKit"));
    assert(SysPathCache::IsCacheableSystemPath("/usr/lib/dyld"));
    assert(SysPathCache::IsCacheableSystemPath("/bin/sh"));
    assert(SysPathCache::IsCacheableSystemPath("/sbin/launchd"));

    // Mutable / excluded prefixes must never be cached.
    assert(!SysPathCache::IsCacheableSystemPath("/System/Library/Caches/com.apple.dyld"));
    assert(!SysPathCache::IsCacheableSystemPath("/System/Volumes/Data/var"));
    assert(!SysPathCache::IsCacheableSystemPath("/usr/local/bin/foo"));
    assert(!SysPathCache::IsCacheableSystemPath("/private/var/mobile/Library"));
    assert(!SysPathCache::IsCacheableSystemPath("/var/tmp/test"));
    assert(!SysPathCache::IsCacheableSystemPath("/System/Library/../var"));
    assert(!SysPathCache::IsCacheableSystemPath("/System//Library/CoreServices"));

    SysPathCache cache;
    const std::string rootA = "/data/storage/el2/base/ios-root";
    const std::string rootB = "/data/storage/el2/base/vms/watch/ios-root";
    const std::string guest = "/System/Library/CoreServices/SystemVersion.plist";
    const std::string hostA = rootA + guest;
    const std::string hostB = rootB + guest;

    std::string outHost;
    std::string outGuest;
    assert(!cache.Lookup(rootA, guest, outHost, outGuest));

    // 2. Store & hit under rootA, isolated from rootB.
    cache.Store(rootA, guest, hostA);
    assert(cache.Lookup(rootA, guest, outHost, outGuest));
    assert(outHost == hostA);
    assert(outGuest == guest);
    assert(!cache.Lookup(rootB, guest, outHost, outGuest));

    cache.Store(rootB, guest, hostB);
    assert(cache.Lookup(rootB, guest, outHost, outGuest));
    assert(outHost == hostB);

    // 3. Mutating a non-system path must not invalidate system cache.
    const uint32_t genBefore = cache.Generation();
    cache.InvalidateIfCacheable("/private/var/mobile/test.plist");
    cache.InvalidateIfCacheable("/System/Library/Caches/foo");
    assert(cache.Generation() == genBefore);
    assert(cache.Lookup(rootB, guest, outHost, outGuest));

    // 4. Mutating a system path invalidates all cached entries immediately.
    cache.InvalidateIfCacheable("/System/Library/Fonts/New.ttf");
    assert(cache.Generation() == genBefore + 1);
    assert(!cache.Lookup(rootA, guest, outHost, outGuest));
    assert(!cache.Lookup(rootB, guest, outHost, outGuest));

    std::printf("native_sys_path_cache: all tests passed\n");
    return 0;
}
