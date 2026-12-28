#include "rootfs_pack.h"

#include <algorithm>
#include <array>
#include <cerrno>
#include <cstring>
#include <dirent.h>
#include <fcntl.h>
#include <memory>
#include <mutex>
#include <shared_mutex>
#include <sys/mman.h>
#include <unistd.h>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#if defined(__OHOS__)
#include <hilog/log.h>
#endif

namespace {

constexpr uint32_t kErofsMagicV1 = 0xE0F5E1E2u;
constexpr uint64_t kErofsSuperOffset = 1024;
constexpr size_t kErofsDirentSize = 12;

constexpr uint8_t kErofsFtRegFile = 1;
constexpr uint8_t kErofsFtDir = 2;
constexpr uint8_t kErofsFtSymlink = 7;

struct __attribute__((packed)) ErofsSuperBlock {
    uint32_t magic;
    uint32_t checksum;
    uint32_t featureCompat;
    uint8_t blkszbits;
    uint8_t sbExtslots;
    uint16_t rootNid;
    uint64_t inos;
    uint64_t buildTime;
    uint32_t buildTimeNsec;
    uint32_t blocks;
    uint32_t metaBlkaddr;
    uint32_t xattrBlkaddr;
    uint8_t uuid[16];
    uint8_t volumeName[16];
    uint32_t featureIncompat;
    uint8_t reserved[44];
};
static_assert(sizeof(ErofsSuperBlock) == 128, "ErofsSuperBlock must be 128 bytes");

struct __attribute__((packed)) ErofsInodeCompact {
    uint16_t iFormat;
    uint16_t iXattrIcount;
    uint16_t iMode;
    uint16_t iNlink;
    uint32_t iSize;
    uint32_t iReserved;
    uint32_t iRawBlkaddr;
    uint32_t iIno;
    uint16_t iUid;
    uint16_t iGid;
    uint32_t iReserved2;
};
static_assert(sizeof(ErofsInodeCompact) == 32, "ErofsInodeCompact must be 32 bytes");

struct __attribute__((packed)) ErofsInodeExtended {
    uint16_t iFormat;
    uint16_t iXattrIcount;
    uint16_t iMode;
    uint16_t iReserved;
    uint64_t iSize;
    uint32_t iRawBlkaddr;
    uint32_t iIno;
    uint32_t iUid;
    uint32_t iGid;
    uint64_t iMtime;
    uint32_t iMtimeNsec;
    uint32_t iNlink;
    uint8_t iReserved2[16];
};
static_assert(sizeof(ErofsInodeExtended) == 64, "ErofsInodeExtended must be 64 bytes");

struct __attribute__((packed)) ErofsDirent {
    uint64_t nid;
    uint16_t nameoff;
    uint8_t fileType;
    uint8_t reserved;
};
static_assert(sizeof(ErofsDirent) == kErofsDirentSize, "ErofsDirent must be 12 bytes");

struct ParsedInode {
    uint64_t nid = 0;
    uint32_t ino = 0;
    uint16_t mode = 0;
    uint32_t nlink = 1;
    uint64_t size = 0;
    uint64_t mtime = 0;
    uint64_t dataOff = 0;     // file offset of full-block data (raw_blkaddr * blksz)
    uint64_t inlineOff = 0;   // file offset of inline tail (when FLAT_INLINE)
    bool isFlatInline = false;
};

struct MountedErofs {
    std::string iosRoot;
    int fd = -1;
    uint64_t fileSize = 0;
    uint32_t blkSize = 4096;
    uint64_t metaBaseOff = 0;
    uint64_t rootNid = 0;
    uint64_t buildTime = 0;
    uint64_t totalInos = 0;

    // Optional mmap covering [metaBaseOff .. fileSize) for fast zero-syscall inode reads.
    void *metaMap = nullptr;
    size_t metaMapLen = 0;
    uint64_t metaMapFileOff = 0;

    // 16-shard read-only path cache (positive + negative ENOENT). EROFS is
    // immutable once mounted, so cached entries never go stale.
    struct PathCacheEntry {
        uint32_t err = 2;
        ParsedInode inode {};
        std::string canonical;
    };
    struct PathCacheShard {
        mutable std::shared_mutex mu;
        std::unordered_map<std::string, PathCacheEntry> map;
    };
    static constexpr size_t kPathCacheShards = 16;
    static constexpr size_t kMaxEntriesPerShard = 2048;
    mutable std::array<PathCacheShard, kPathCacheShards> pathCache;

    ~MountedErofs() {
        if (metaMap && metaMap != MAP_FAILED) {
            munmap(metaMap, metaMapLen);
        }
        if (fd >= 0) {
            close(fd);
        }
    }

    bool ReadInode(uint64_t nid, ParsedInode &out) const {
        const uint64_t off = metaBaseOff + (nid << 5);
        if (off + 32 > fileSize) return false;
        uint8_t raw[64] {};
        if (metaMap && off >= metaMapFileOff && off + 32 <= metaMapFileOff + metaMapLen) {
            const size_t avail = std::min<size_t>(64, static_cast<size_t>(metaMapFileOff + metaMapLen - off));
            std::memcpy(raw, static_cast<const uint8_t *>(metaMap) + (off - metaMapFileOff), avail);
        } else {
            const size_t toRead = static_cast<size_t>(std::min<uint64_t>(64, fileSize - off));
            if (pread(fd, raw, toRead, static_cast<off_t>(off)) < 32) return false;
        }
        uint16_t fmt = 0;
        std::memcpy(&fmt, raw, 2);
        const bool extended = (fmt & 1u) != 0;
        const uint16_t datalayout = (fmt >> 1) & 7u;
        // Support standard EROFS FLAT_PLAIN (0) and FLAT_INLINE (2).
        if (datalayout != 0 && datalayout != 2) return false;

        out.nid = nid;
        out.isFlatInline = (datalayout == 2);
        uint32_t xattrBytes = 0;
        if (extended) {
            if (off + 64 > fileSize) return false;
            ErofsInodeExtended e {};
            std::memcpy(&e, raw, sizeof(e));
            out.mode = e.iMode;
            out.size = e.iSize;
            out.ino = e.iIno ? e.iIno : static_cast<uint32_t>(nid + 1);
            out.nlink = e.iNlink ? e.iNlink : 1;
            out.mtime = e.iMtime;
            out.dataOff = static_cast<uint64_t>(e.iRawBlkaddr) * blkSize;
            if (e.iXattrIcount > 0) {
                xattrBytes = 12 + static_cast<uint32_t>(e.iXattrIcount - 1) * 4;
            }
            out.inlineOff = off + 64 + xattrBytes;
        } else {
            ErofsInodeCompact c {};
            std::memcpy(&c, raw, sizeof(c));
            out.mode = c.iMode;
            out.size = c.iSize;
            out.ino = c.iIno ? c.iIno : static_cast<uint32_t>(nid + 1);
            out.nlink = c.iNlink ? c.iNlink : 1;
            out.mtime = buildTime;
            out.dataOff = static_cast<uint64_t>(c.iRawBlkaddr) * blkSize;
            if (c.iXattrIcount > 0) {
                xattrBytes = 12 + static_cast<uint32_t>(c.iXattrIcount - 1) * 4;
            }
            out.inlineOff = off + 32 + xattrBytes;
        }
        return true;
    }

    ssize_t ReadRawAt(uint64_t fileOff, uint8_t *dst, size_t len) const {
        if (metaMap && fileOff >= metaMapFileOff &&
            fileOff + len <= metaMapFileOff + metaMapLen) {
            std::memcpy(dst, static_cast<const uint8_t *>(metaMap) + (fileOff - metaMapFileOff), len);
            return static_cast<ssize_t>(len);
        }
        return pread(fd, dst, len, static_cast<off_t>(fileOff));
    }

    ssize_t ReadInodeBytes(const ParsedInode &inode, uint64_t offset, uint8_t *dst, size_t len) const {
        if (offset >= inode.size || len == 0) return 0;
        const size_t total = static_cast<size_t>(std::min<uint64_t>(len, inode.size - offset));
        const uint64_t tailSize = inode.isFlatInline ? (inode.size % blkSize) : 0;
        const uint64_t fullSize = inode.size - tailSize;
        size_t done = 0;
        if (offset < fullSize) {
            const size_t part = static_cast<size_t>(std::min<uint64_t>(total, fullSize - offset));
            const ssize_t n = ReadRawAt(inode.dataOff + offset, dst, part);
            if (n < 0) return -1;
            done += static_cast<size_t>(n);
            if (done < part) return static_cast<ssize_t>(done);
        }
        if (done < total && inode.isFlatInline) {
            const uint64_t tailOff = (offset + done) - fullSize;
            const size_t part = total - done;
            const ssize_t n = ReadRawAt(inode.inlineOff + tailOff, dst + done, part);
            if (n < 0) return done > 0 ? static_cast<ssize_t>(done) : -1;
            done += static_cast<size_t>(n);
        }
        return static_cast<ssize_t>(done);
    }

    // Lookup a direct child `name` inside directory `dirInode` using EROFS sorted blocks.
    bool LookupInDir(const ParsedInode &dirInode, std::string_view name, uint64_t &outNid) const {
        if (!S_ISDIR(dirInode.mode) || dirInode.size < kErofsDirentSize) return false;
        const uint64_t numBlocks = (dirInode.size + blkSize - 1) / blkSize;
        uint8_t stackBlk[4096];
        std::vector<uint8_t> heapBlk;
        uint8_t *blkData = stackBlk;
        if (blkSize > sizeof(stackBlk)) {
            heapBlk.resize(blkSize);
            blkData = heapBlk.data();
        }

        auto readDirBlock = [&](uint64_t blkIdx, size_t &validLen) -> bool {
            const uint64_t off = blkIdx * blkSize;
            const size_t want = static_cast<size_t>(std::min<uint64_t>(blkSize, dirInode.size - off));
            const ssize_t n = ReadInodeBytes(dirInode, off, blkData, want);
            if (n < static_cast<ssize_t>(kErofsDirentSize)) return false;
            validLen = static_cast<size_t>(n);
            return true;
        };

        auto entryNameInBlock = [&](size_t validLen, size_t count, size_t idx) -> std::string_view {
            ErofsDirent cur {};
            std::memcpy(&cur, blkData + idx * kErofsDirentSize, sizeof(cur));
            size_t start = cur.nameoff;
            size_t end = validLen;
            if (idx + 1 < count) {
                ErofsDirent nxt {};
                std::memcpy(&nxt, blkData + (idx + 1) * kErofsDirentSize, sizeof(nxt));
                end = std::min<size_t>(validLen, nxt.nameoff);
            }
            if (start >= end) return {};
            while (end > start && blkData[end - 1] == 0) --end;
            return std::string_view(reinterpret_cast<const char *>(blkData + start), end - start);
        };

        // Binary search across directory blocks first, then binary search within target block.
        uint64_t loBlk = 0;
        uint64_t hiBlk = numBlocks;
        uint64_t targetBlk = 0;
        if (numBlocks > 1) {
            while (loBlk < hiBlk) {
                const uint64_t mid = loBlk + ((hiBlk - loBlk) >> 1);
                size_t validLen = 0;
                if (!readDirBlock(mid, validLen)) return false;
                uint16_t nameoff0 = 0;
                std::memcpy(&nameoff0, blkData + 8, 2);
                const size_t count = nameoff0 / kErofsDirentSize;
                if (count == 0) return false;
                const std::string_view first = entryNameInBlock(validLen, count, 0);
                if (name < first) {
                    hiBlk = mid;
                } else {
                    targetBlk = mid;
                    loBlk = mid + 1;
                }
            }
        }

        size_t validLen = 0;
        if (!readDirBlock(targetBlk, validLen)) return false;
        uint16_t nameoff0 = 0;
        std::memcpy(&nameoff0, blkData + 8, 2);
        const size_t count = nameoff0 / kErofsDirentSize;
        if (count == 0 || static_cast<size_t>(nameoff0) > validLen) return false;

        size_t lo = 0;
        size_t hi = count;
        while (lo < hi) {
            const size_t mid = lo + ((hi - lo) >> 1);
            const std::string_view curName = entryNameInBlock(validLen, count, mid);
            const int cmp = curName.compare(name);
            if (cmp == 0) {
                ErofsDirent d {};
                std::memcpy(&d, blkData + mid * kErofsDirentSize, sizeof(d));
                outNid = d.nid;
                return true;
            }
            if (cmp < 0) lo = mid + 1;
            else hi = mid;
        }
        return false;
    }
};

struct MergedDirEntry {
    uint64_t ino;
    uint8_t dtype;
    std::string name;
};

struct PackOpenFile {
    std::shared_ptr<MountedErofs> fs;
    ParsedInode inode {};
    std::string canonicalGuest;
    bool isDir = false;
    int64_t cursor = 0;
    bool dirLoaded = false;
    std::string hostOverlayDir;
    std::vector<MergedDirEntry> dirEntries;
};

std::mutex gMountMutex;
std::unordered_map<std::string, std::shared_ptr<MountedErofs>> gMounted;
std::unordered_set<std::string> gMissingRoots;

std::mutex gFdMutex;
std::unordered_map<int32_t, std::shared_ptr<PackOpenFile>> gPackFds;
int32_t gNextPackFd = kHmRootfsPackFdBase;

std::shared_ptr<MountedErofs> GetMountedErofs(const char *iosRoot) {
    if (!iosRoot || !iosRoot[0]) return nullptr;

    thread_local std::string tlLastRoot;
    thread_local std::shared_ptr<MountedErofs> tlLastMounted;
    thread_local bool tlLastMissing = false;
    if (!tlLastRoot.empty() && std::strcmp(iosRoot, tlLastRoot.c_str()) == 0) {
        return tlLastMissing ? nullptr : tlLastMounted;
    }

    std::string root(iosRoot);
    while (root.size() > 1 && root.back() == '/') root.pop_back();

    std::lock_guard<std::mutex> lock(gMountMutex);
    auto it = gMounted.find(root);
    if (it != gMounted.end()) {
        tlLastRoot = iosRoot;
        tlLastMounted = it->second;
        tlLastMissing = false;
        return it->second;
    }
    if (gMissingRoots.count(root)) {
        tlLastRoot = iosRoot;
        tlLastMounted.reset();
        tlLastMissing = true;
        return nullptr;
    }

    const std::string erofsPath = root + "/rootfs.erofs";
    const int fd = open(erofsPath.c_str(), O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        gMissingRoots.insert(root);
        return nullptr;
    }
    struct stat st {};
    if (fstat(fd, &st) != 0 || st.st_size < static_cast<off_t>(kErofsSuperOffset + sizeof(ErofsSuperBlock))) {
        close(fd);
        gMissingRoots.insert(root);
        return nullptr;
    }
    ErofsSuperBlock sb {};
    if (pread(fd, &sb, sizeof(sb), static_cast<off_t>(kErofsSuperOffset)) != static_cast<ssize_t>(sizeof(sb)) ||
        sb.magic != kErofsMagicV1 || sb.blkszbits < 9 || sb.blkszbits > 16) {
        close(fd);
        gMissingRoots.insert(root);
        return nullptr;
    }

    auto mounted = std::make_shared<MountedErofs>();
    mounted->iosRoot = root;
    mounted->fd = fd;
    mounted->fileSize = static_cast<uint64_t>(st.st_size);
    mounted->blkSize = 1u << sb.blkszbits;
    mounted->metaBaseOff = static_cast<uint64_t>(sb.metaBlkaddr) * mounted->blkSize;
    mounted->rootNid = sb.rootNid;
    mounted->buildTime = sb.buildTime;
    mounted->totalInos = sb.inos;

    const uint64_t expectedBytes = static_cast<uint64_t>(sb.blocks) * mounted->blkSize;
    if (mounted->metaBaseOff >= mounted->fileSize ||
        (expectedBytes > 0 && mounted->fileSize < expectedBytes)) {
#if defined(__OHOS__)
        OH_LOG_Print(LOG_APP, LOG_ERROR, 0x484d, "HarmoniosFiles",
            "Truncated EROFS image: %{public}s size=%{public}llu expected=%{public}llu metaOff=%{public}llu",
            erofsPath.c_str(),
            static_cast<unsigned long long>(mounted->fileSize),
            static_cast<unsigned long long>(expectedBytes),
            static_cast<unsigned long long>(mounted->metaBaseOff));
#endif
        gMissingRoots.insert(root);
        return nullptr;
    }

    if (mounted->metaBaseOff < mounted->fileSize) {
        const uint64_t pageMask = static_cast<uint64_t>(std::max<long>(4096L, sysconf(_SC_PAGESIZE))) - 1;
        const uint64_t mapOff = mounted->metaBaseOff & ~pageMask;
        const size_t mapLen = static_cast<size_t>(mounted->fileSize - mapOff);
        void *m = mmap(nullptr, mapLen, PROT_READ, MAP_PRIVATE, fd, static_cast<off_t>(mapOff));
        if (m != MAP_FAILED) {
            mounted->metaMap = m;
            mounted->metaMapLen = mapLen;
            mounted->metaMapFileOff = mapOff;
        }
    }

    gMounted.emplace(root, mounted);
#if defined(__OHOS__)
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosFiles",
        "Mounted standard EROFS: %{public}s inos=%{public}llu blk=%{public}u size=%{public}lluMB",
        erofsPath.c_str(),
        static_cast<unsigned long long>(mounted->totalInos),
        mounted->blkSize,
        static_cast<unsigned long long>(mounted->fileSize >> 20));
#endif
    return mounted;
}

std::string NormalizePath(std::string_view raw) {
    std::vector<std::string_view> parts;
    size_t pos = 0;
    while (pos < raw.size()) {
        while (pos < raw.size() && raw[pos] == '/') ++pos;
        if (pos >= raw.size()) break;
        size_t end = raw.find('/', pos);
        if (end == std::string_view::npos) end = raw.size();
        const std::string_view seg = raw.substr(pos, end - pos);
        if (seg == "..") {
            if (!parts.empty()) parts.pop_back();
        } else if (seg != "." && !seg.empty()) {
            parts.push_back(seg);
        }
        pos = end;
    }
    if (parts.empty()) return "/";
    std::string out;
    for (auto s : parts) {
        out.push_back('/');
        out.append(s.data(), s.size());
    }
    return out;
}

uint32_t ResolveInErofsUncached(
    const MountedErofs &fs,
    std::string_view guestPath,
    bool followFinal,
    ParsedInode &outInode,
    std::string &outCanonical)
{
    std::string current = NormalizePath(guestPath);
    for (int depth = 0; depth < 16; ++depth) {
        ParsedInode cur {};
        if (!fs.ReadInode(fs.rootNid, cur)) return 2;
        if (current == "/") {
            outInode = cur;
            outCanonical = "/";
            return 0;
        }
        std::string prefix;
        size_t pos = 1;
        bool restarted = false;
        while (pos <= current.size()) {
            size_t slash = current.find('/', pos);
            const bool isLast = (slash == std::string::npos);
            const size_t end = isLast ? current.size() : slash;
            const std::string_view seg(current.data() + pos, end - pos);
            prefix.push_back('/');
            prefix.append(seg.data(), seg.size());

            uint64_t nextNid = 0;
            if (!fs.LookupInDir(cur, seg, nextNid) || !fs.ReadInode(nextNid, cur)) {
                return 2; // ENOENT
            }
            if (S_ISLNK(cur.mode) && (!isLast || followFinal)) {
                std::string target(static_cast<size_t>(std::min<uint64_t>(cur.size, 1024)), '\0');
                const ssize_t n = fs.ReadInodeBytes(cur, 0, reinterpret_cast<uint8_t *>(target.data()), target.size());
                if (n < 0) return 5;
                target.resize(static_cast<size_t>(n));
                std::string nextPath;
                if (!target.empty() && target[0] == '/') {
                    nextPath = target;
                } else {
                    const size_t pSlash = prefix.rfind('/');
                    if (pSlash != std::string::npos && pSlash > 0) {
                        nextPath.assign(prefix.data(), pSlash);
                    }
                    nextPath.push_back('/');
                    nextPath.append(target);
                }
                if (!isLast) {
                    nextPath.append(current.data() + slash, current.size() - slash);
                }
                current = NormalizePath(nextPath);
                restarted = true;
                break;
            }
            if (isLast) {
                outInode = cur;
                outCanonical = std::move(prefix);
                return 0;
            }
            pos = slash + 1;
        }
        if (!restarted) break;
    }
    return 62; // Darwin ELOOP
}

uint32_t ResolveInErofs(
    const MountedErofs &fs,
    std::string_view guestPath,
    bool followFinal,
    ParsedInode &outInode,
    std::string &outCanonical)
{
    std::string key;
    key.reserve(guestPath.size() + 2);
    key.push_back(followFinal ? 'F' : 'L');
    key.append(guestPath.data(), guestPath.size());
    const size_t shardIdx = std::hash<std::string>{}(key) & (MountedErofs::kPathCacheShards - 1);
    auto &shard = fs.pathCache[shardIdx];
    {
        std::shared_lock<std::shared_mutex> rlock(shard.mu);
        auto it = shard.map.find(key);
        if (it != shard.map.end()) {
            if (it->second.err == 0) {
                outInode = it->second.inode;
                outCanonical = it->second.canonical;
            }
            return it->second.err;
        }
    }
    ParsedInode resolved {};
    std::string canon;
    const uint32_t err = ResolveInErofsUncached(fs, guestPath, followFinal, resolved, canon);
    if (err == 0 || err == 2) {
        std::unique_lock<std::shared_mutex> wlock(shard.mu);
        if (shard.map.size() < MountedErofs::kMaxEntriesPerShard) {
            MountedErofs::PathCacheEntry entry;
            entry.err = err;
            if (err == 0) {
                entry.inode = resolved;
                entry.canonical = canon;
            }
            shard.map.emplace(std::move(key), std::move(entry));
        }
    }
    if (err == 0) {
        outInode = resolved;
        outCanonical = std::move(canon);
    }
    return err;
}

void FillStatFromInode(const ParsedInode &in, struct stat &st) {
    std::memset(&st, 0, sizeof(st));
    st.st_ino = 0x40000000u | in.ino;
    st.st_mode = static_cast<mode_t>(in.mode);
    st.st_nlink = in.nlink;
    st.st_uid = 0;
    st.st_gid = 0;
    st.st_size = static_cast<off_t>(in.size);
    st.st_blksize = 4096;
    st.st_blocks = (st.st_size + 511) / 512;
    st.st_mtime = static_cast<time_t>(in.mtime);
    st.st_atime = st.st_mtime;
    st.st_ctime = st.st_mtime;
}

uint8_t ErofsFtToDtype(uint8_t ft) {
    if (ft == kErofsFtDir) return DT_DIR;
    if (ft == kErofsFtRegFile) return DT_REG;
    if (ft == kErofsFtSymlink) return DT_LNK;
    return DT_UNKNOWN;
}

template <typename T>
void StoreLe(uint8_t *base, size_t offset, T value) {
    std::memcpy(base + offset, &value, sizeof(T));
}

bool EnsureParentDirs(const std::string &path) {
    const size_t slash = path.rfind('/');
    if (slash == std::string::npos || slash == 0) return true;
    const std::string dir = path.substr(0, slash);
    struct stat st {};
    if (stat(dir.c_str(), &st) == 0 && S_ISDIR(st.st_mode)) return true;
    if (!EnsureParentDirs(dir)) return false;
    return mkdir(dir.c_str(), 0755) == 0 || errno == EEXIST;
}

} // namespace

bool hm_rootfs_pack_ensure_mounted(const char *iosRoot) {
    return GetMountedErofs(iosRoot) != nullptr;
}

uint32_t hm_rootfs_pack_stat(
    const char *iosRoot,
    std::string_view guestPath,
    bool followFinal,
    struct stat &outStat,
    std::string &outCanonicalGuest)
{
    auto fs = GetMountedErofs(iosRoot);
    if (!fs) return 2;
    ParsedInode inode {};
    const uint32_t err = ResolveInErofs(*fs, guestPath, followFinal, inode, outCanonicalGuest);
    if (err != 0) return err;
    FillStatFromInode(inode, outStat);
    return 0;
}

uint32_t hm_rootfs_pack_readlink(
    const char *iosRoot,
    std::string_view guestPath,
    std::string &outTarget)
{
    auto fs = GetMountedErofs(iosRoot);
    if (!fs) return 2;
    ParsedInode inode {};
    std::string canon;
    const uint32_t err = ResolveInErofs(*fs, guestPath, false, inode, canon);
    if (err != 0) return err;
    if (!S_ISLNK(inode.mode)) return 22;
    std::string target(static_cast<size_t>(std::min<uint64_t>(inode.size, 1024)), '\0');
    const ssize_t n = fs->ReadInodeBytes(inode, 0, reinterpret_cast<uint8_t *>(target.data()), target.size());
    if (n < 0) return 5;
    target.resize(static_cast<size_t>(n));
    outTarget = std::move(target);
    return 0;
}

uint32_t hm_rootfs_pack_open(
    const char *iosRoot,
    std::string_view guestPath,
    uint32_t darwinFlags,
    const char *hostOverlayDir,
    int32_t *outFd)
{
    if (!outFd) return 22;
    auto fs = GetMountedErofs(iosRoot);
    if (!fs) return 2;
    const bool openSymlink = (darwinFlags & 0x00200000U) != 0;
    const bool noFollow = openSymlink || (darwinFlags & (0x0100U | 0x20000000U)) != 0;
    ParsedInode inode {};
    std::string canon;
    const uint32_t err = ResolveInErofs(*fs, guestPath, !noFollow, inode, canon);
    if (err != 0) return err;
    if (S_ISLNK(inode.mode) && !openSymlink) return 62;
    const bool isDir = S_ISDIR(inode.mode);
    if ((darwinFlags & 0x00100000U) && !isDir) return 20;

    auto state = std::make_shared<PackOpenFile>();
    state->fs = std::move(fs);
    state->inode = inode;
    state->canonicalGuest = std::move(canon);
    state->isDir = isDir;
    state->cursor = 0;
    if (isDir && hostOverlayDir && hostOverlayDir[0]) {
        state->hostOverlayDir = hostOverlayDir;
    }

    std::lock_guard<std::mutex> lock(gFdMutex);
    int32_t fd = gNextPackFd++;
    if (gNextPackFd < kHmRootfsPackFdBase) gNextPackFd = kHmRootfsPackFdBase;
    while (gPackFds.count(fd)) {
        fd = gNextPackFd++;
        if (gNextPackFd < kHmRootfsPackFdBase) gNextPackFd = kHmRootfsPackFdBase;
    }
    gPackFds.emplace(fd, std::move(state));
    *outFd = fd;
    return 0;
}

bool hm_rootfs_pack_materialize(
    const char *iosRoot,
    std::string_view guestPath,
    const std::string &hostDstPath)
{
    auto fs = GetMountedErofs(iosRoot);
    if (!fs) return false;
    ParsedInode inode {};
    std::string canon;
    if (ResolveInErofs(*fs, guestPath, true, inode, canon) != 0) return false;
    if (!S_ISREG(inode.mode)) return false;
    if (!EnsureParentDirs(hostDstPath)) return false;
    const int dstFd = open(hostDstPath.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (dstFd < 0) return false;
    std::vector<uint8_t> buf(65536);
    uint64_t off = 0;
    bool ok = true;
    while (off < inode.size) {
        const size_t chunk = static_cast<size_t>(std::min<uint64_t>(inode.size - off, buf.size()));
        const ssize_t r = fs->ReadInodeBytes(inode, off, buf.data(), chunk);
        if (r <= 0) {
            ok = false;
            break;
        }
        if (write(dstFd, buf.data(), static_cast<size_t>(r)) != r) {
            ok = false;
            break;
        }
        off += static_cast<uint64_t>(r);
    }
    close(dstFd);
    return ok;
}

uint32_t hm_rootfs_pack_close(int32_t fd) {
    std::lock_guard<std::mutex> lock(gFdMutex);
    return gPackFds.erase(fd) > 0 ? 0 : 9;
}

uint32_t hm_rootfs_pack_dup(int32_t fd, int32_t *outFd) {
    if (!outFd) return 22;
    std::lock_guard<std::mutex> lock(gFdMutex);
    auto it = gPackFds.find(fd);
    if (it == gPackFds.end()) return 9;
    int32_t newFd = gNextPackFd++;
    if (gNextPackFd < kHmRootfsPackFdBase) gNextPackFd = kHmRootfsPackFdBase;
    while (gPackFds.count(newFd)) {
        newFd = gNextPackFd++;
        if (gNextPackFd < kHmRootfsPackFdBase) gNextPackFd = kHmRootfsPackFdBase;
    }
    gPackFds.emplace(newFd, it->second);
    *outFd = newFd;
    return 0;
}

uint32_t hm_rootfs_pack_fstat(int32_t fd, struct stat &outStat, std::string &outCanonicalGuest) {
    std::shared_ptr<PackOpenFile> state;
    {
        std::lock_guard<std::mutex> lock(gFdMutex);
        auto it = gPackFds.find(fd);
        if (it == gPackFds.end()) return 9;
        state = it->second;
    }
    FillStatFromInode(state->inode, outStat);
    outCanonicalGuest = state->canonicalGuest;
    return 0;
}

uint32_t hm_rootfs_pack_read(int32_t fd, uint8_t *output, size_t size, int64_t offset, size_t *count) {
    if (!count || (!output && size)) return 14;
    if (offset < -1) return 22;
    std::shared_ptr<PackOpenFile> state;
    {
        std::lock_guard<std::mutex> lock(gFdMutex);
        auto it = gPackFds.find(fd);
        if (it == gPackFds.end()) return 9;
        state = it->second;
    }
    if (state->isDir) return 21;
    const uint64_t readOff = (offset == -1)
        ? static_cast<uint64_t>(std::max<int64_t>(0, state->cursor))
        : static_cast<uint64_t>(offset);
    const ssize_t n = state->fs->ReadInodeBytes(state->inode, readOff, output, size);
    if (n < 0) return 5;
    if (offset == -1) {
        state->cursor = static_cast<int64_t>(readOff + static_cast<uint64_t>(n));
    }
    *count = static_cast<size_t>(n);
    return 0;
}

uint32_t hm_rootfs_pack_seek(int32_t fd, int64_t offset, uint32_t whence, int64_t *position) {
    if (!position) return 14;
    if (whence > 2) return 22;
    std::shared_ptr<PackOpenFile> state;
    {
        std::lock_guard<std::mutex> lock(gFdMutex);
        auto it = gPackFds.find(fd);
        if (it == gPackFds.end()) return 9;
        state = it->second;
    }
    const int64_t limit = static_cast<int64_t>(state->inode.size);
    int64_t base = (whence == 0) ? 0 : (whence == 1 ? state->cursor : limit);
    const int64_t next = base + offset;
    if (next < 0) return 22;
    state->cursor = next;
    *position = next;
    return 0;
}

uint32_t hm_rootfs_pack_readdir(
    int32_t fd,
    uint8_t *output,
    size_t capacity,
    size_t *count,
    int64_t *position)
{
    if (!count || !position || (!output && capacity)) return 14;
    if (capacity < 32) return 22;
    std::shared_ptr<PackOpenFile> state;
    {
        std::lock_guard<std::mutex> lock(gFdMutex);
        auto it = gPackFds.find(fd);
        if (it == gPackFds.end()) return 9;
        state = it->second;
    }
    if (!state->isDir) return 20;

    if (!state->dirLoaded) {
        const auto &fs = *state->fs;
        std::unordered_set<std::string> seen;

        // First include host overlay entries (upperdir wins on collision).
        if (!state->hostOverlayDir.empty()) {
            if (DIR *d = opendir(state->hostOverlayDir.c_str())) {
                while (struct dirent *ent = readdir(d)) {
                    const std::string name(ent->d_name);
                    if (seen.insert(name).second) {
                        state->dirEntries.push_back({ent->d_ino, ent->d_type, name});
                    }
                }
                closedir(d);
            }
        }

        // Then append standard EROFS directory entries across all directory blocks.
        const uint64_t numBlocks = (state->inode.size + fs.blkSize - 1) / fs.blkSize;
        std::vector<uint8_t> blk(fs.blkSize);
        for (uint64_t b = 0; b < numBlocks; ++b) {
            const uint64_t off = b * fs.blkSize;
            const size_t want = static_cast<size_t>(std::min<uint64_t>(fs.blkSize, state->inode.size - off));
            const ssize_t n = fs.ReadInodeBytes(state->inode, off, blk.data(), want);
            if (n < static_cast<ssize_t>(kErofsDirentSize)) break;
            const size_t validLen = static_cast<size_t>(n);
            uint16_t nameoff0 = 0;
            std::memcpy(&nameoff0, blk.data() + 8, 2);
            const size_t cnt = nameoff0 / kErofsDirentSize;
            if (cnt == 0 || static_cast<size_t>(nameoff0) > validLen) break;
            for (size_t i = 0; i < cnt; ++i) {
                ErofsDirent cur {};
                std::memcpy(&cur, blk.data() + i * kErofsDirentSize, sizeof(cur));
                size_t start = cur.nameoff;
                size_t end = validLen;
                if (i + 1 < cnt) {
                    ErofsDirent nxt {};
                    std::memcpy(&nxt, blk.data() + (i + 1) * kErofsDirentSize, sizeof(nxt));
                    end = std::min<size_t>(validLen, nxt.nameoff);
                }
                if (start >= end) continue;
                while (end > start && blk[end - 1] == 0) --end;
                if (start >= end) continue;
                std::string name(reinterpret_cast<const char *>(blk.data() + start), end - start);
                if (seen.insert(name).second) {
                    const uint64_t ino = 0x40000000ULL | (cur.nid + 1);
                    state->dirEntries.push_back({ino, ErofsFtToDtype(cur.fileType), std::move(name)});
                }
            }
        }
        state->dirLoaded = true;
    }

    *count = 0;
    size_t idx = static_cast<size_t>(std::max<int64_t>(0, state->cursor));
    while (idx < state->dirEntries.size()) {
        const auto &ent = state->dirEntries[idx];
        const size_t nameSize = ent.name.size();
        const size_t recordSize = (25 + nameSize + 7) & ~size_t(7);
        if (recordSize > capacity - *count) {
            if (*count == 0) return 22;
            break;
        }
        uint8_t *dst = output + *count;
        std::memset(dst, 0, recordSize);
        const int64_t nextCookie = static_cast<int64_t>(idx + 1);
        StoreLe<uint64_t>(dst, 0, ent.ino);
        StoreLe<int64_t>(dst, 8, nextCookie);
        StoreLe<uint16_t>(dst, 16, static_cast<uint16_t>(recordSize));
        StoreLe<uint16_t>(dst, 18, static_cast<uint16_t>(nameSize));
        dst[20] = ent.dtype;
        std::memcpy(dst + 21, ent.name.data(), nameSize);
        *count += recordSize;
        ++idx;
    }
    state->cursor = static_cast<int64_t>(idx);
    *position = state->cursor;
    return 0;
}

bool hm_rootfs_pack_get_extent(
    int32_t fd,
    int *outBackingFd,
    uint64_t *outDataOff,
    uint64_t *outDataLen)
{
    std::shared_ptr<PackOpenFile> state;
    {
        std::lock_guard<std::mutex> lock(gFdMutex);
        auto it = gPackFds.find(fd);
        if (it == gPackFds.end()) return false;
        state = it->second;
    }
    if (state->isDir || state->inode.isFlatInline) return false;
    if (outBackingFd) *outBackingFd = state->fs->fd;
    if (outDataOff) *outDataOff = state->inode.dataOff;
    if (outDataLen) *outDataLen = state->inode.size;
    return true;
}
