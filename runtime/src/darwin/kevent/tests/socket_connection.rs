use super::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

fn fresh_stream(family: i32) -> OwnedFd {
    let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
    assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn guest(process: &Process, fd: &impl AsRawFd) -> u32 {
    process.files.insert_socket(fd.as_raw_fd()).unwrap()
}

fn addresses() -> [(i32, IpAddr); 2] {
    [
        (libc::AF_INET, Ipv4Addr::LOCALHOST.into()),
        (libc::AF_INET6, Ipv6Addr::LOCALHOST.into()),
    ]
}

fn note_fresh(family: i32, addr: IpAddr) {
    let mut observed = Vec::new();
    {
        let mut memory = Memory(vec![0; 0x600]);
        let process = process(&mut memory);
        let tcp = fresh_stream(family);
        let udp = UdpSocket::bind(SocketAddr::new(addr, 0)).unwrap();
        let listener = TcpListener::bind(SocketAddr::new(addr, 0)).unwrap();
        for (kind, descriptor) in [
            ("fresh TCP", guest(&process, &tcp)),
            ("unconnected UDP", guest(&process, &udp)),
            ("listener", guest(&process, &listener)),
        ] {
            observed.push((kind, poll_sock_fd(&process, descriptor, NOTE_CONNECTED, 0)));
        }
    }
    assert_eq!(
        observed,
        vec![
            ("fresh TCP", None),
            ("unconnected UDP", None),
            ("listener", None)
        ],
        "family {family}"
    );
}

#[test]
fn socket_connection_note_fresh_ipv4() {
    let (family, addr) = addresses()[0];
    note_fresh(family, addr);
}
#[test]
fn socket_connection_note_fresh_ipv6() {
    let (family, addr) = addresses()[1];
    note_fresh(family, addr);
}

#[test]
fn socket_connection_note_tracks_connected_peers() {
    for (_, addr) in addresses() {
        let mut memory = Memory(vec![0; 0x600]);
        let process = process(&mut memory);
        let listener = TcpListener::bind(SocketAddr::new(addr, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        for descriptor in [guest(&process, &client), guest(&process, &server)] {
            assert_eq!(
                poll_sock_fd(&process, descriptor, NOTE_CONNECTED, 0),
                Some((NOTE_CONNECTED, false))
            );
            assert_eq!(
                poll_sock_fd(&process, descriptor, NOTE_CONNECTED, NOTE_CONNECTED),
                None
            );
        }
        let udp = UdpSocket::bind(SocketAddr::new(addr, 0)).unwrap();
        let peer = UdpSocket::bind(SocketAddr::new(addr, 0)).unwrap();
        udp.connect(peer.local_addr().unwrap()).unwrap();
        assert_eq!(
            poll_sock_fd(&process, guest(&process, &udp), NOTE_CONNECTED, 0),
            Some((NOTE_CONNECTED, false))
        );
    }
}

fn note_refused(family: i32, addr: IpAddr) {
    {
        let mut memory = Memory(vec![0; 0x600]);
        let process = process(&mut memory);
        // Keep an exclusively bound, non-listening TCP endpoint alive so
        // no competing local process can take the target port.
        let reserved = fresh_stream(family);
        let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let size = if family == libc::AF_INET {
            let a = unsafe { &mut *(&mut address as *mut _ as *mut libc::sockaddr_in) };
            a.sin_family = family as _;
            #[cfg(target_os = "macos")]
            {
                a.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
            }
            let IpAddr::V4(addr) = addr else {
                unreachable!()
            };
            a.sin_addr.s_addr = u32::from_ne_bytes(addr.octets());
            std::mem::size_of::<libc::sockaddr_in>()
        } else {
            let a = unsafe { &mut *(&mut address as *mut _ as *mut libc::sockaddr_in6) };
            a.sin6_family = family as _;
            #[cfg(target_os = "macos")]
            {
                a.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
            }
            let IpAddr::V6(addr) = addr else {
                unreachable!()
            };
            a.sin6_addr.s6_addr = addr.octets();
            std::mem::size_of::<libc::sockaddr_in6>()
        };
        let mut size = size as libc::socklen_t;
        let address = (&mut address as *mut libc::sockaddr_storage).cast();
        assert_eq!(
            unsafe { libc::bind(reserved.as_raw_fd(), address, size) },
            0
        );
        assert_eq!(
            unsafe { libc::getsockname(reserved.as_raw_fd(), address, &mut size) },
            0
        );
        let client = fresh_stream(family);
        assert_eq!(
            unsafe { libc::fcntl(client.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        assert_eq!(
            unsafe { libc::connect(client.as_raw_fd(), address, size) },
            -1
        );
        let connect_error = std::io::Error::last_os_error().raw_os_error();
        // Linux must exercise asynchronous error retention. Darwin may return
        // refusal synchronously; then there is no pending SO_ERROR to preserve.
        #[cfg(target_os = "macos")]
        if connect_error == Some(libc::ECONNREFUSED) {
            assert_eq!(
                poll_sock_fd(&process, guest(&process, &client), NOTE_CONNECTED, 0),
                None
            );
            return;
        }
        assert_eq!(connect_error, Some(libc::EINPROGRESS));
        let mut poll = libc::pollfd {
            fd: client.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 2000) }, 1);
        let duplicate = unsafe { libc::dup(client.as_raw_fd()) };
        assert!(duplicate >= 0);
        let duplicate = unsafe { OwnedFd::from_raw_fd(duplicate) };
        let original_guest = guest(&process, &client);
        let alias_guest = process
            .files
            .insert_from_with_ofd(
                3,
                duplicate.as_raw_fd(),
                b"",
                crate::vfs::DescriptorKind::Socket,
                process.files.ofd_id(original_guest).unwrap(),
            )
            .unwrap();

        for descriptor in [original_guest, alias_guest] {
            assert_eq!(poll_sock_fd(&process, descriptor, NOTE_CONNECTED, 0), None);
        }
        let (mut error, mut length) = (0i32, std::mem::size_of::<i32>() as libc::socklen_t);
        let status = unsafe {
            libc::getsockopt(
                duplicate.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&mut error as *mut i32).cast(),
                &mut length,
            )
        };
        assert_eq!(status, 0);
        assert_eq!(
            error,
            libc::ECONNREFUSED,
            "readiness must leave pending SO_ERROR for the caller"
        );
        for descriptor in [original_guest, alias_guest] {
            assert_eq!(
                poll_sock_fd(&process, descriptor, NOTE_CONNECTED, 0),
                None,
                "consuming error is not establishing a peer"
            );
        }
    }
}

#[test]
fn socket_connection_note_refused_ipv4() {
    let (family, addr) = addresses()[0];
    note_refused(family, addr);
}
#[test]
fn socket_connection_note_refused_ipv6() {
    let (family, addr) = addresses()[1];
    note_refused(family, addr);
}

#[test]
fn socket_connection_note_workloop_reports_nonblocking_success_once() {
    for (family, addr) in addresses() {
        let mut memory = Memory(vec![0; 0x600]);
        let process = process(&mut memory);
        let listener = TcpListener::bind(SocketAddr::new(addr, 0)).unwrap();
        let client = fresh_stream(family);
        let descriptor = guest(&process, &client);
        let workloop = 0x6000_0000_0000_9abcu64;
        let mut note = manager_note(EV_ADD | EV_ENABLE | EV_UDATA_SPECIFIC, NOTE_CONNECTED);
        note.filter = EVFILT_SOCK;
        note.ident = u64::from(descriptor);
        note.udata = 0x999;
        write_event(&mut memory, 0, note);
        let mut t1 = frame(BASE, 1, 0, 0, 0x403);
        t1.number = 375;
        t1.arguments[0] = workloop;
        assert!(process.dispatch(&mut t1));
        assert_eq!(t1.nzcv & crate::darwin::CARRY, 0);
        assert_eq!(
            process.workqueue.next_machport_workloop(&process),
            0,
            "fresh socket must not fire a workloop"
        );
        let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of_val(&address) as libc::socklen_t;
        let address = (&mut address as *mut libc::sockaddr_storage).cast();
        assert_eq!(
            unsafe { libc::getsockname(listener.as_raw_fd(), address, &mut length) },
            0
        );
        assert_eq!(
            unsafe { libc::fcntl(client.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        let connected = unsafe { libc::connect(client.as_raw_fd(), address, length) };
        if connected != 0 {
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::EINPROGRESS)
            );
        }
        let mut host_poll = libc::pollfd {
            fd: client.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut host_poll, 1, 2000) }, 1);
        // Completed connect must emit exactly one guest workloop event.
        assert_eq!(process.workqueue.next_machport_workloop(&process), workloop);
        let mut output = [0u8; KEVENT_QOS_SIZE];
        assert!(process.workqueue.pop_machport(
            &process,
            workloop,
            output.as_mut_ptr(),
            0,
            0,
            None
        ));
        assert_eq!(
            i16::from_le_bytes(output[8..10].try_into().unwrap()),
            EVFILT_SOCK
        );
        assert_eq!(
            u32::from_le_bytes(output[24..28].try_into().unwrap()),
            NOTE_CONNECTED
        );
        assert_eq!(process.workqueue.next_machport_workloop(&process), 0);
    }
}
