#pragma once

#include <netdb.h>
#include <sys/socket.h>
#include <unistd.h>

namespace hm::probe::kits {

inline int HostDnsFamily(const int *darwinFamily)
{
    if (!darwinFamily || *darwinFamily == 0) return AF_UNSPEC;
    if (*darwinFamily == 2) return AF_INET;
    if (*darwinFamily == 30) return AF_INET6;
    return *darwinFamily;
}

inline int ResolveDnsWithRetry(const char *node, const char *service,
    const struct addrinfo &hints, struct addrinfo **result,
    int (*resolve)(const char *, const char *, const struct addrinfo *, struct addrinfo **) = ::getaddrinfo,
    void (*release)(struct addrinfo *) = ::freeaddrinfo,
    int (*delay)(useconds_t) = ::usleep)
{
    int rc = resolve(node, service, &hints, result);
    if (rc != 0 && (rc == EAI_AGAIN || rc == EAI_FAIL || rc == EAI_NONAME)) {
        struct addrinfo retryHints = hints;
        retryHints.ai_flags &= ~AI_ADDRCONFIG;
        for (int attempt = 0; attempt < 3 && (rc != 0 || !*result); ++attempt) {
            if (*result) {
                release(*result);
                *result = nullptr;
            }
            // IPv4 is a valid fallback only when the caller permits any family.
            if (attempt >= 1 && hints.ai_family == AF_UNSPEC) {
                retryHints.ai_family = AF_INET;
            }
            delay(static_cast<useconds_t>((attempt + 1) * 40000));
            rc = resolve(node, service, &retryHints, result);
        }
    }
    return rc;
}

} // namespace hm::probe::kits
