#include "guest_network.h"
#include <arpa/inet.h>
#include <cassert>
#include <cerrno>
#include <cstring>
#include <iostream>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>
#include <fcntl.h>

#if defined(__linux__) && (!defined(POLLRDHUP) || !defined(SO_PROTOCOL) || !defined(SO_DOMAIN))
#error "Linux half-close fixture requires the native observation APIs"
#endif

namespace {
constexpr uint32_t kRead = 1, kWrite = 4, kErr = 8, kHup = 16;
constexpr uint32_t kWantReadShutdown = 0x484d0001, kReadShutdown = 1;
struct Address {
    sockaddr_storage storage {};
    socklen_t length {};
    explicit Address(int af) {
        if (af == AF_INET) {
            auto *addr = reinterpret_cast<sockaddr_in *>(&storage);
            addr->sin_family = AF_INET;
            addr->sin_addr.s_addr = htonl(INADDR_LOOPBACK);
            length = sizeof(*addr);
        } else {
            auto *addr = reinterpret_cast<sockaddr_in6 *>(&storage);
            addr->sin6_family = AF_INET6;
            addr->sin6_addr = in6addr_loopback;
            length = sizeof(*addr);
        }
    }
    sockaddr *ptr() { return reinterpret_cast<sockaddr *>(&storage); }
};
HmNetPollFd sample(int fd, uint32_t events, bool optin = true) {
    HmNetPollFd rec{fd,events,0,optin ? kWantReadShutdown : 0,0};
    uint32_t ready = 0;
    assert(hm_guest_net_poll(nullptr,&rec,1,0,&ready)==0);
    assert(ready == static_cast<uint32_t>(rec.revents != 0));
    return rec;
}
void test(int af) {
    Address address(af);
    int server = socket(af,SOCK_STREAM,IPPROTO_TCP);
    assert(server>=0 && bind(server,address.ptr(),address.length)==0);
    assert(getsockname(server,address.ptr(),&address.length)==0);
    // Bound but never listening: guarantee local refusal until listen below.
    int refused=socket(af,SOCK_STREAM,IPPROTO_TCP); assert(refused>=0);
    assert(fcntl(refused,F_SETFL,O_NONBLOCK)==0);
    int rc=connect(refused,address.ptr(),address.length);
    assert(rc<0 && (errno==EINPROGRESS || errno==ECONNREFUSED));
    pollfd wait{refused,POLLOUT,0}; assert(poll(&wait,1,1000)>0);
    int refused_alias=dup(refused); assert(refused_alias>=0);
    assert(sample(refused_alias,kRead).reserved==0);
    int32_t error=0;
    assert(hm_guest_net_socket_error(nullptr,refused_alias,&error)==0 && error==61);
    assert(hm_guest_net_socket_error(nullptr,refused,&error)==0 && error==0);
    assert(sample(refused,kRead).reserved==0);
    close(refused_alias);close(refused);
    assert(listen(server,2)==0);
    assert(sample(server,kRead).reserved==0);
    int client=socket(af,SOCK_STREAM,IPPROTO_TCP); assert(client>=0);
    assert(sample(client,kRead).reserved==0);
    assert(connect(client,address.ptr(),address.length)==0);
    assert(sample(server,kRead).reserved==0);
    int peer=accept(server,nullptr,nullptr); assert(peer>=0);
    int alias=dup(client);assert(alias>=0);
    assert(sample(alias,kRead).reserved==0);
    assert(write(peer,"abc",3)==3);
    assert(shutdown(peer,SHUT_WR)==0);
#if defined(POLLRDHUP)
    pollfd readable{client,static_cast<short>(POLLIN|POLLRDHUP),0};
    assert(poll(&readable,1,1000)>0);
    // Data may become readable just ahead of FIN. Wait for FIN with RDHUP-only.
    readable.events=POLLRDHUP;
    assert(poll(&readable,1,1000)>0 && (readable.revents&POLLRDHUP));
    auto normal=sample(alias,kRead,false);
    assert(normal.reserved==0 && (normal.revents&kRead) && normal.data==3);
    auto read=sample(alias,kRead);
    assert((read.revents&kRead) && !(read.revents&(kErr|kHup)) && read.data==3);
    assert(read.reserved==kReadShutdown);
    assert(sample(client,kWrite).reserved==0);
    char buf[3]; assert(recv(client,buf,sizeof(buf),0)==3 && memcmp(buf,"abc",3)==0);
    read=sample(alias,kRead);
    assert(read.reserved==kReadShutdown && read.data==0);
    assert(recv(client,buf,1,0)==0);
    assert(sample(client,kRead).reserved==kReadShutdown);
    assert(write(client,"x",1)==1 && recv(peer,buf,1,0)==1 && buf[0]=='x');
#endif
    close(alias);close(client);close(peer);
    // Reset must still expose one pending SO_ERROR through either alias.
    int reset=socket(af,SOCK_STREAM,IPPROTO_TCP);assert(reset>=0);
    assert(connect(reset,address.ptr(),address.length)==0);
    int reset_peer=accept(server,nullptr,nullptr);assert(reset_peer>=0);
    linger abortive{1,0};
    assert(setsockopt(reset_peer,SOL_SOCKET,SO_LINGER,&abortive,sizeof(abortive))==0);
    close(reset_peer);
    pollfd reset_wait{reset,POLLIN,0};assert(poll(&reset_wait,1,1000)>0);
    int reset_alias=dup(reset);assert(reset_alias>=0);
    auto reset_sample=sample(reset_alias,kRead);
    assert(reset_sample.reserved==0 && (reset_sample.revents&(kErr|kHup)));
    assert(hm_guest_net_socket_error(nullptr,reset_alias,&error)==0 && error==54);
    assert(hm_guest_net_socket_error(nullptr,reset,&error)==0 && error==0);
    assert(sample(reset,kRead).reserved==0);
    close(reset_alias);close(reset);close(server);

    int udp=socket(af,SOCK_DGRAM,IPPROTO_UDP);assert(udp>=0);
    Address udp_addr(af);
    assert(bind(udp,udp_addr.ptr(),udp_addr.length)==0);
    assert(getsockname(udp,udp_addr.ptr(),&udp_addr.length)==0);
    int writer=socket(af,SOCK_DGRAM,IPPROTO_UDP);assert(writer>=0);
    assert(sendto(writer,"",0,0,udp_addr.ptr(),udp_addr.length)==0);
    auto empty=sample(udp,kRead);
    assert((empty.revents&kRead) && empty.data==0 && empty.reserved==0);
    close(writer);close(udp);
    int fds[2];assert(pipe(fds)==0);close(fds[1]);
    assert(sample(fds[0],kRead).reserved==0);
    close(fds[0]);
    std::cout<<"half-close family "<<af<<" PASS\n";
}
}
int main(){test(AF_INET);test(AF_INET6);}
