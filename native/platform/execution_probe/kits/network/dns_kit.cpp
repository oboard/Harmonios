#include "dns_kit.h"

#include <arpa/inet.h>
#include <atomic>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>
#include <unordered_set>

#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
namespace hm::probe::kits {
namespace {

constexpr int kDarwinAfInet = 2;
constexpr int kDarwinAfInet6 = 30;

struct DarwinAddrinfo {
    int ai_flags;
    int ai_family;
    int ai_socktype;
    int ai_protocol;
    uint32_t ai_addrlen;
    char *ai_canonname;
    void *ai_addr;
    DarwinAddrinfo *ai_next;
};

struct DarwinSockaddrIn {
    uint8_t sin_len;
    uint8_t sin_family;
    uint16_t sin_port;
    uint32_t sin_addr;
    uint8_t sin_zero[8];
};

struct DarwinSockaddrIn6 {
    uint8_t sin6_len;
    uint8_t sin6_family;
    uint16_t sin6_port;
    uint32_t sin6_flowinfo;
    uint8_t sin6_addr[16];
    uint32_t sin6_scope_id;
};

struct MachHeader64 {
    uint32_t magic;
    uint32_t cputype;
    uint32_t cpusubtype;
    uint32_t filetype;
    uint32_t ncmds;
    uint32_t sizeofcmds;
    uint32_t flags;
    uint32_t reserved;
};

struct LoadCommand {
    uint32_t cmd;
    uint32_t cmdsize;
};

struct SegmentCommand64 {
    uint32_t cmd;
    uint32_t cmdsize;
    char segname[16];
    uint64_t vmaddr;
    uint64_t vmsize;
    uint64_t fileoff;
    uint64_t filesize;
    uint32_t maxprot;
    uint32_t initprot;
    uint32_t nsects;
    uint32_t flags;
};

struct Section64 {
    char sectname[16];
    char segname[16];
    uint64_t addr;
    uint64_t size;
    uint32_t offset;
    uint32_t align;
    uint32_t reloff;
    uint32_t nreloc;
    uint32_t flags;
    uint32_t reserved1;
    uint32_t reserved2;
    uint32_t reserved3;
};

struct SymtabCommand {
    uint32_t cmd;
    uint32_t cmdsize;
    uint32_t symoff;
    uint32_t nsyms;
    uint32_t stroff;
    uint32_t strsize;
};

struct DysymtabCommand {
    uint32_t cmd;
    uint32_t cmdsize;
    uint32_t ilocalsym;
    uint32_t nlocalsym;
    uint32_t iextdefsym;
    uint32_t nextdefsym;
    uint32_t iundefsym;
    uint32_t nundefsym;
    uint32_t tocoff;
    uint32_t ntoc;
    uint32_t modtaboff;
    uint32_t nmodtab;
    uint32_t extrefsymoff;
    uint32_t nextrefsyms;
    uint32_t indirectsymoff;
    uint32_t nindirectsyms;
    uint32_t extreloff;
    uint32_t nextrel;
    uint32_t locreloff;
    uint32_t nlocrel;
};

struct Nlist64 {
    uint32_t n_strx;
    uint8_t n_type;
    uint8_t n_sect;
    uint16_t n_desc;
    uint64_t n_value;
};

struct DnsGuestState {
    bool installed = false;
    void *origFreeaddrinfo = nullptr;
};
PerGuestState<DnsGuestState> gDnsGuest;
std::mutex gAllocMutex;
std::unordered_set<void *> gOwnedHeads;
std::atomic<unsigned> gDnsLogs {0};

int DarwinFamilyToLinux(int fam)
{
    if (fam == 0) return AF_UNSPEC;
    if (fam == kDarwinAfInet) return AF_INET;
    if (fam == kDarwinAfInet6) return AF_INET6;
    return fam;
}

int LinuxFamilyToDarwin(int fam)
{
    if (fam == AF_INET) return kDarwinAfInet;
    if (fam == AF_INET6) return kDarwinAfInet6;
    return fam;
}

int DarwinFlagsToLinux(int dflags)
{
    int lflags = 0;
    if (dflags & 0x0001) lflags |= AI_PASSIVE;
    if (dflags & 0x0002) lflags |= AI_CANONNAME;
    if (dflags & 0x0004) lflags |= AI_NUMERICHOST;
    if (dflags & 0x1000) lflags |= AI_NUMERICSERV;
    if (dflags & 0x0400) lflags |= AI_ADDRCONFIG;
    return lflags;
}

int LinuxEaiToDarwin(int rc)
{
    if (rc == 0) return 0;
    switch (rc) {
        case EAI_AGAIN: return 2;
        case EAI_BADFLAGS: return 3;
        case EAI_FAIL: return 4;
        case EAI_FAMILY: return 5;
        case EAI_MEMORY: return 6;
        case EAI_NONAME: return 8;
        case EAI_SERVICE: return 9;
        case EAI_SOCKTYPE: return 10;
        case EAI_SYSTEM: return 11;
        default: return 8; // EAI_NONAME
    }
}

void FreeDarwinList(DarwinAddrinfo *head)
{
    while (head) {
        DarwinAddrinfo *next = head->ai_next;
        std::free(head->ai_addr);
        std::free(head->ai_canonname);
        std::free(head);
        head = next;
    }
}

extern "C" bool hm_graphics_wait_leave();
extern "C" void hm_graphics_wait_enter();

int HookDarwinGetaddrinfo(const char *node, const char *service,
    const DarwinAddrinfo *hints, DarwinAddrinfo **res)
{
    GuestX18Guard guard;
    if (!res) return 4; // EAI_FAIL
    *res = nullptr;

    struct addrinfo linuxHints {};
    linuxHints.ai_family = AF_INET;
    if (hints) {
        linuxHints.ai_flags = DarwinFlagsToLinux(hints->ai_flags);
        linuxHints.ai_family = (hints->ai_family == 0) ? AF_INET : DarwinFamilyToLinux(hints->ai_family);
        linuxHints.ai_socktype = hints->ai_socktype;
        linuxHints.ai_protocol = hints->ai_protocol;
    }

    struct addrinfo *linuxRes = nullptr;
    {
        // Save live guest SP and callee-saved registers before releasing the
        // execution gate across blocking ::getaddrinfo so Boehm/IL2CPP GC
        // scans this thread's live stack if GC runs concurrently.
        HmProcess *proc = CurrentSession().g_activeProcess;
        if (proc) {
            HmDynamicThreadState saved {};
            uint64_t curSp = 0, curFp = 0, curLr = 0;
            uint64_t r19 = 0, r20 = 0, r21 = 0, r22 = 0, r23 = 0;
            uint64_t r24 = 0, r25 = 0, r26 = 0, r27 = 0, r28 = 0;
            asm volatile(
                "mov %0, sp\n"
                "mov %1, x29\n"
                "mov %2, x30\n"
                "mov %3, x19\n"
                "mov %4, x20\n"
                "mov %5, x21\n"
                "mov %6, x22\n"
                "mov %7, x23\n"
                "mov %8, x24\n"
                "mov %9, x25\n"
                "mov %10, x26\n"
                "mov %11, x27\n"
                "mov %12, x28\n"
                : "=r"(curSp), "=r"(curFp), "=r"(curLr),
                  "=r"(r19), "=r"(r20), "=r"(r21), "=r"(r22), "=r"(r23),
                  "=r"(r24), "=r"(r25), "=r"(r26), "=r"(r27), "=r"(r28));
            saved.sp = curSp;
            saved.fp = curFp;
            saved.lr = curLr;
            saved.pc = curLr;
            saved.x[19] = r19; saved.x[20] = r20; saved.x[21] = r21; saved.x[22] = r22;
            saved.x[23] = r23; saved.x[24] = r24; saved.x[25] = r25; saved.x[26] = r26;
            saved.x[27] = r27; saved.x[28] = r28;
            hm_process_save_current_thread_state(proc, &saved);
        }
    }
    const bool leftGate = hm_graphics_wait_leave();
    int rc = ::getaddrinfo(node, service, &linuxHints, &linuxRes);
    if (rc != 0 && (rc == EAI_AGAIN || rc == EAI_FAIL || rc == EAI_NONAME)) {
        struct addrinfo retryHints = linuxHints;
        retryHints.ai_flags &= ~AI_ADDRCONFIG;
        for (int attempt = 0; attempt < 3 && (rc != 0 || !linuxRes); ++attempt) {
            if (linuxRes) {
                ::freeaddrinfo(linuxRes);
                linuxRes = nullptr;
            }
            if (attempt >= 1 && retryHints.ai_family != AF_INET) {
                retryHints.ai_family = AF_INET;
            }
            usleep(static_cast<useconds_t>((attempt + 1) * 40000));
            rc = ::getaddrinfo(node, service, &retryHints, &linuxRes);
        }
    }
    if (leftGate) hm_graphics_wait_enter();
    if (rc != 0 || !linuxRes) {
        if (gDnsLogs.fetch_add(1, std::memory_order_relaxed) < 24) {
            OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosDns",
                "getaddrinfo(%{public}s, %{public}s) failed linuxRc=%{public}d fam=%{public}d flags=0x%{public}x",
                node ? node : "null", service ? service : "null", rc,
                linuxHints.ai_family, linuxHints.ai_flags);
        }
        if (linuxRes) ::freeaddrinfo(linuxRes);
        return LinuxEaiToDarwin(rc);
    }

    DarwinAddrinfo *head = nullptr;
    DarwinAddrinfo *tail = nullptr;
    int count = 0;
    for (struct addrinfo *cur = linuxRes; cur != nullptr; cur = cur->ai_next) {
        if (!cur->ai_addr) continue;
        if (cur->ai_family != AF_INET && cur->ai_family != AF_INET6) continue;

        auto *d = static_cast<DarwinAddrinfo *>(std::calloc(1, sizeof(DarwinAddrinfo)));
        if (!d) {
            FreeDarwinList(head);
            ::freeaddrinfo(linuxRes);
            return 6; // EAI_MEMORY
        }
        d->ai_flags = 0;
        d->ai_family = LinuxFamilyToDarwin(cur->ai_family);
        d->ai_socktype = cur->ai_socktype;
        d->ai_protocol = cur->ai_protocol;

        if (cur->ai_family == AF_INET && cur->ai_addrlen >= sizeof(struct sockaddr_in)) {
            const auto *in = reinterpret_cast<const struct sockaddr_in *>(cur->ai_addr);
            auto *din = static_cast<DarwinSockaddrIn *>(std::calloc(1, sizeof(DarwinSockaddrIn)));
            din->sin_len = sizeof(DarwinSockaddrIn);
            din->sin_family = kDarwinAfInet;
            din->sin_port = in->sin_port;
            din->sin_addr = in->sin_addr.s_addr;
            d->ai_addr = din;
            d->ai_addrlen = sizeof(DarwinSockaddrIn);
        } else if (cur->ai_family == AF_INET6 && cur->ai_addrlen >= sizeof(struct sockaddr_in6)) {
            const auto *in6 = reinterpret_cast<const struct sockaddr_in6 *>(cur->ai_addr);
            auto *din6 = static_cast<DarwinSockaddrIn6 *>(std::calloc(1, sizeof(DarwinSockaddrIn6)));
            din6->sin6_len = sizeof(DarwinSockaddrIn6);
            din6->sin6_family = kDarwinAfInet6;
            din6->sin6_port = in6->sin6_port;
            din6->sin6_flowinfo = in6->sin6_flowinfo;
            std::memcpy(din6->sin6_addr, &in6->sin6_addr, 16);
            din6->sin6_scope_id = in6->sin6_scope_id;
            d->ai_addr = din6;
            d->ai_addrlen = sizeof(DarwinSockaddrIn6);
        } else {
            std::free(d);
            continue;
        }

        if (cur->ai_canonname) {
            d->ai_canonname = strdup(cur->ai_canonname);
        }
        if (!head) head = tail = d;
        else { tail->ai_next = d; tail = d; }
        ++count;
    }
    ::freeaddrinfo(linuxRes);

    if (!head) return 8; // EAI_NONAME
    {
        std::lock_guard<std::mutex> lock(gAllocMutex);
        gOwnedHeads.insert(head);
    }
    *res = head;
    if (gDnsLogs.fetch_add(1, std::memory_order_relaxed) < 24) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosDns",
            "getaddrinfo(%{public}s, %{public}s) -> ok count=%{public}d",
            node ? node : "null", service ? service : "null", count);
    }
    return 0;
}

void HookDarwinFreeaddrinfo(DarwinAddrinfo *res)
{
    GuestX18Guard guard;
    if (!res) return;
    bool owned = false;
    {
        std::lock_guard<std::mutex> lock(gAllocMutex);
        auto it = gOwnedHeads.find(res);
        if (it != gOwnedHeads.end()) {
            gOwnedHeads.erase(it);
            owned = true;
        }
    }
    if (owned) {
        FreeDarwinList(res);
        return;
    }
    if (void *origFree = gDnsGuest.current().origFreeaddrinfo) {
        using OrigFreeFn = void (*)(DarwinAddrinfo *);
        SyncCurrentGuestX18();
        reinterpret_cast<OrigFreeFn>(origFree)(res);
    }
}

void PatchGotInImage(uint64_t imageBase, const char *imageName,
    uint64_t targetGetaddrinfo, uint64_t targetFreeaddrinfo)
{
    if (!imageBase) return;
    const auto *hdr = reinterpret_cast<const MachHeader64 *>(imageBase);
    if (hdr->magic != 0xfeedfacfU) return;
    const uint8_t *cursor = reinterpret_cast<const uint8_t *>(hdr + 1);
    int64_t slide = 0;
    const SegmentCommand64 *linkeditSeg = nullptr;
    const SymtabCommand *symtabCmd = nullptr;
    const DysymtabCommand *dysymtabCmd = nullptr;
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const LoadCommand *>(cursor);
        if (lc->cmd == 0x19U) {
            const auto *seg = reinterpret_cast<const SegmentCommand64 *>(cursor);
            if (std::strncmp(seg->segname, "__TEXT", 6) == 0) {
                slide = static_cast<int64_t>(imageBase) - static_cast<int64_t>(seg->vmaddr);
            } else if (std::strncmp(seg->segname, "__LINKEDIT", 10) == 0) {
                linkeditSeg = seg;
            }
        } else if (lc->cmd == 0x2U) {
            symtabCmd = reinterpret_cast<const SymtabCommand *>(cursor);
        } else if (lc->cmd == 0xbU) {
            dysymtabCmd = reinterpret_cast<const DysymtabCommand *>(cursor);
        }
        cursor += lc->cmdsize;
    }

    const Nlist64 *symtab = nullptr;
    const char *strtab = nullptr;
    const uint32_t *indirectSyms = nullptr;
    uint32_t nsyms = 0;
    uint32_t strsize = 0;
    uint32_t nindirectsyms = 0;
    if (linkeditSeg && symtabCmd && dysymtabCmd &&
        linkeditSeg->vmsize > 0 && linkeditSeg->filesize > 0 &&
        symtabCmd->symoff >= linkeditSeg->fileoff &&
        symtabCmd->stroff >= linkeditSeg->fileoff &&
        dysymtabCmd->indirectsymoff >= linkeditSeg->fileoff) {
        const uint64_t linkeditEnd = linkeditSeg->fileoff + linkeditSeg->filesize;
        const uint64_t symEnd = static_cast<uint64_t>(symtabCmd->symoff) +
            static_cast<uint64_t>(symtabCmd->nsyms) * sizeof(Nlist64);
        const uint64_t strEnd = static_cast<uint64_t>(symtabCmd->stroff) +
            static_cast<uint64_t>(symtabCmd->strsize);
        const uint64_t indEnd = static_cast<uint64_t>(dysymtabCmd->indirectsymoff) +
            static_cast<uint64_t>(dysymtabCmd->nindirectsyms) * sizeof(uint32_t);
        if (symEnd <= linkeditEnd && strEnd <= linkeditEnd && indEnd <= linkeditEnd) {
            const uint64_t linkeditBase =
                static_cast<uint64_t>(static_cast<int64_t>(linkeditSeg->vmaddr) + slide) -
                linkeditSeg->fileoff;
            symtab = reinterpret_cast<const Nlist64 *>(linkeditBase + symtabCmd->symoff);
            strtab = reinterpret_cast<const char *>(linkeditBase + symtabCmd->stroff);
            indirectSyms = reinterpret_cast<const uint32_t *>(linkeditBase + dysymtabCmd->indirectsymoff);
            nsyms = symtabCmd->nsyms;
            strsize = symtabCmd->strsize;
            nindirectsyms = dysymtabCmd->nindirectsyms;
        }
    }

    cursor = reinterpret_cast<const uint8_t *>(hdr + 1);
    const size_t pageSize = static_cast<size_t>(sysconf(_SC_PAGESIZE));
    int patched = 0;
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const LoadCommand *>(cursor);
        if (lc->cmd == 0x19U) {
            const auto *seg = reinterpret_cast<const SegmentCommand64 *>(cursor);
            const auto *sects = reinterpret_cast<const Section64 *>(seg + 1);
            for (uint32_t s = 0; s < seg->nsects; ++s) {
                const uint32_t sectType = sects[s].flags & 0xffU;
                const bool isIndirectSymSect = (sectType == 6U || sectType == 7U);
                const bool isPtrSect = isIndirectSymSect ||
                    std::strncmp(sects[s].sectname, "__got", 5) == 0 ||
                    std::strncmp(sects[s].sectname, "__la_symbol_ptr", 15) == 0 ||
                    std::strncmp(sects[s].sectname, "__auth_got", 10) == 0;
                if (!isPtrSect || sects[s].size < 8) continue;
                const uint64_t sectAddr = static_cast<uint64_t>(static_cast<int64_t>(sects[s].addr) + slide);
                const size_t count = sects[s].size / sizeof(uint64_t);
                auto *slots = reinterpret_cast<uint64_t *>(sectAddr);
                for (size_t k = 0; k < count; ++k) {
                    uint64_t replacement = 0;
                    // First match via Mach-O indirect symbol table so unbound
                    // __la_symbol_ptr (lazy stubs) are also hooked before first call.
                    if (isIndirectSymSect && symtab && strtab && indirectSyms) {
                        const uint64_t indIdx = static_cast<uint64_t>(sects[s].reserved1) + k;
                        if (indIdx < nindirectsyms) {
                            const uint32_t symIdx = indirectSyms[indIdx];
                            if ((symIdx & 0xc0000000U) == 0 && symIdx < nsyms) {
                                const uint32_t strx = symtab[symIdx].n_strx;
                                if (strx < strsize) {
                                    const char *symName = strtab + strx;
                                    if (std::strcmp(symName, "_getaddrinfo") == 0) {
                                        replacement = reinterpret_cast<uint64_t>(&HookDarwinGetaddrinfo);
                                    } else if (std::strcmp(symName, "_freeaddrinfo") == 0) {
                                        replacement = reinterpret_cast<uint64_t>(&HookDarwinFreeaddrinfo);
                                    }
                                }
                            }
                        }
                    }
                    if (!replacement) {
                        const uint64_t stripped = hm_pac_strip_instruction(slots[k]);
                        if (targetGetaddrinfo && stripped == targetGetaddrinfo) {
                            replacement = reinterpret_cast<uint64_t>(&HookDarwinGetaddrinfo);
                        } else if (targetFreeaddrinfo && stripped == targetFreeaddrinfo) {
                            replacement = reinterpret_cast<uint64_t>(&HookDarwinFreeaddrinfo);
                        }
                    }
                    if (!replacement) continue;
                    const uintptr_t page = reinterpret_cast<uintptr_t>(&slots[k]) & ~(pageSize - 1);
                    mprotect(reinterpret_cast<void *>(page), pageSize, PROT_READ | PROT_WRITE);
                    slots[k] = replacement;
                    ++patched;
                }
            }
        }
        cursor += lc->cmdsize;
    }
    if (patched > 0) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosDns",
            "Patched %{public}d getaddrinfo/freeaddrinfo GOT entries in %{public}s",
            patched, imageName ? imageName : "unknown");
    }
}

} // namespace

void ResetDnsKit()
{
    gDnsGuest.eraseCurrent();
}

bool InstallDnsKit(GuestSceneCalls &)
{
    auto &dg = gDnsGuest.current();
    if (dg.installed) return false;
    using DlsymFn = void *(*)(void *, const char *);
    using ImageCountFn = uint32_t (*)();
    using ImageHeaderFn = const void *(*)(uint32_t);
    using ImageNameFn = const char *(*)(uint32_t);

    const auto dlsym = reinterpret_cast<DlsymFn>(HmGuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsym) return false;
    auto *global = reinterpret_cast<void *>(static_cast<intptr_t>(-2));

    auto resolve = [&](const char *sym) -> uint64_t {
        SyncCurrentGuestX18();
        void *p = dlsym(global, sym);
        return p ? hm_pac_strip_instruction(reinterpret_cast<uint64_t>(p)) : 0;
    };

    const uint64_t targetGet = resolve("getaddrinfo");
    const uint64_t targetFree = resolve("freeaddrinfo");
    if (!targetGet) return false;
    if (targetFree) dg.origFreeaddrinfo = reinterpret_cast<void *>(hm_pac_sign_pointer(targetFree, 0, 0));

    const auto imageCount = reinterpret_cast<ImageCountFn>(
        hm_pac_sign_pointer(resolve("_dyld_image_count"), 0, 0));
    const auto imageHeader = reinterpret_cast<ImageHeaderFn>(
        hm_pac_sign_pointer(resolve("_dyld_get_image_header"), 0, 0));
    const auto imageName = reinterpret_cast<ImageNameFn>(
        hm_pac_sign_pointer(resolve("_dyld_get_image_name"), 0, 0));
    if (!imageCount || !imageHeader || !imageName) return false;

    SyncCurrentGuestX18();
    const uint32_t count = imageCount();
    for (uint32_t i = 0; i < count; ++i) {
        SyncCurrentGuestX18();
        const void *hdr = imageHeader(i);
        const char *name = imageName(i);
        if (!hdr || !name) continue;
        // Skip Apple system frameworks/dylibs in the dyld shared cache; patch the
        // guest app executable and any bundled frameworks/dylibs.
        if (std::strncmp(name, "/System/", 8) == 0 ||
            std::strncmp(name, "/usr/lib/", 9) == 0) {
            continue;
        }
        const uint64_t addr = reinterpret_cast<uint64_t>(hdr);
        PatchGotInImage(addr, name, targetGet, targetFree);
    }
    dg.installed = true;
    return true;
}

} // namespace hm::probe::kits
#else
namespace hm::probe::kits {
void ResetDnsKit() {}
bool InstallDnsKit(GuestSceneCalls &) { return false; }
} // namespace hm::probe::kits
#endif
