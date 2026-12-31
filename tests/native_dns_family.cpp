#include "dns_resolution.h"

#include <cassert>
#include <cstdio>
#include <netinet/in.h>
#include <vector>

using hm::probe::kits::HostDnsFamily;
using hm::probe::kits::ResolveDnsWithRetry;

namespace {

struct Call {
    int family, flags, socktype, protocol;
};
struct Step {
    int rc;
    bool result;
};
std::vector<Call> calls;
std::vector<Step> steps;
std::vector<useconds_t> pauses;
int releases = 0;
struct addrinfo fakeResult {};

int FakeResolve(const char *, const char *, const struct addrinfo *hints, struct addrinfo **result)
{
    assert(calls.size() < steps.size());
    const Step step = steps[calls.size()];
    calls.push_back({hints->ai_family, hints->ai_flags, hints->ai_socktype, hints->ai_protocol});
    assert(!*result);
    if (step.result) {
        fakeResult.ai_family = hints->ai_family;
        *result = &fakeResult;
    }
    return step.rc;
}

void FakeFree(struct addrinfo *result)
{
    assert(result == &fakeResult);
    ++releases;
}

int FakeDelay(useconds_t delay)
{
    pauses.push_back(delay);
    return 0;
}

void CheckRetry(int family, const std::vector<Step> &script, const std::vector<int> &families,
    int expectedRc, int expectedReleases)
{
    calls.clear();
    steps = script;
    pauses.clear();
    releases = 0;

    struct addrinfo hints {};
    hints.ai_family = family;
    hints.ai_flags = AI_ADDRCONFIG | AI_CANONNAME;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    struct addrinfo *result = nullptr;
    const int rc = ResolveDnsWithRetry("fixture.invalid", "12345", hints, &result,
        FakeResolve, FakeFree, FakeDelay);

    assert(rc == expectedRc);
    assert((result != nullptr) == script.back().result);
    assert(calls.size() == families.size());
    assert(pauses.size() + 1 == families.size());
    assert(releases == expectedReleases);
    for (size_t i = 0; i < calls.size(); ++i) {
        assert(calls[i].family == families[i]);
        assert(calls[i].flags == (i ? AI_CANONNAME : (AI_ADDRCONFIG | AI_CANONNAME)));
        assert(calls[i].socktype == SOCK_STREAM);
        assert(calls[i].protocol == IPPROTO_TCP);
        if (i) assert(pauses[i - 1] == i * 40000);
    }
    assert(hints.ai_family == family);
    assert(hints.ai_flags == (AI_ADDRCONFIG | AI_CANONNAME));
    if (result) FakeFree(result);
}

void CheckNumeric(const int *darwinFamily, const char *address, int expected)
{
    struct addrinfo hints {};
    hints.ai_family = HostDnsFamily(darwinFamily);
    hints.ai_flags = AI_NUMERICHOST | AI_NUMERICSERV;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo *result = nullptr;
    assert(ResolveDnsWithRetry(address, "12345", hints, &result) == 0 && result);
    for (auto *item = result; item; item = item->ai_next) {
        assert(item->ai_family == expected);
    }
    ::freeaddrinfo(result);
}

} // namespace

int main()
{
    const int unspec = 0, inet = 2, inet6 = 30, unsupported = 255;
    assert(HostDnsFamily(nullptr) == AF_UNSPEC);
    assert(HostDnsFamily(&unspec) == AF_UNSPEC);
    assert(HostDnsFamily(&inet) == AF_INET);
    assert(HostDnsFamily(&inet6) == AF_INET6);
    assert(HostDnsFamily(&unsupported) == unsupported);

    CheckRetry(AF_INET6, {{0, true}}, {AF_INET6}, 0, 0);
    CheckRetry(AF_INET6,
        {{EAI_AGAIN, false}, {EAI_FAIL, false}, {EAI_NONAME, false}, {EAI_AGAIN, false}},
        {AF_INET6, AF_INET6, AF_INET6, AF_INET6}, EAI_AGAIN, 0);
    CheckRetry(AF_INET6, {{EAI_AGAIN, true}, {EAI_AGAIN, false}, {0, true}},
        {AF_INET6, AF_INET6, AF_INET6}, 0, 1);
    CheckRetry(AF_UNSPEC, {{EAI_AGAIN, false}, {0, true}}, {AF_UNSPEC, AF_UNSPEC}, 0, 0);
    CheckRetry(AF_UNSPEC, {{EAI_AGAIN, false}, {EAI_FAIL, true}, {0, true}},
        {AF_UNSPEC, AF_UNSPEC, AF_INET}, 0, 1);
    CheckRetry(AF_INET, {{EAI_AGAIN, false}, {EAI_FAIL, false}, {0, true}},
        {AF_INET, AF_INET, AF_INET}, 0, 0);
    CheckRetry(unsupported, {{EAI_FAMILY, false}}, {unsupported}, EAI_FAMILY, 0);

    CheckNumeric(nullptr, "::1", AF_INET6);
    CheckNumeric(&unspec, "::1", AF_INET6);
    CheckNumeric(&unspec, "127.0.0.1", AF_INET);
    CheckNumeric(&inet6, "::1", AF_INET6);
    CheckNumeric(&inet, "127.0.0.1", AF_INET);
    std::puts("DNS family: 7 scripted retries and 5 numeric libc resolutions PASS");
}
