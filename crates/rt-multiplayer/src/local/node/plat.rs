// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Sockets, the clock and randomness for the co-op transport. Every socket is non-blocking.

use std::ffi::c_int;
use std::io::{self, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd as _, RawFd};
use std::time::Duration;

/// Bytes a link's kernel buffer may hold unsent: four of the biggest frames a game datagram makes (5 + 12 + 4,096 bytes), eleven of
/// Mario Kart 8 Deluxe's. Without it Android lets a stalled link's send buffer grow to megabytes, about a second of stale datagrams
/// that the transport can no longer drop (`DGRAM_TX_MAX` drops them while they wait in the link's own buffer). Bytes already in
/// flight are not limited, unlike a small `SO_SNDBUF`, so a link's speed stays the network's.
const NOTSENT_LOWAT: c_int = 16 << 10;
#[cfg(target_vendor = "apple")]
const TCP_NOTSENT_LOWAT: c_int = 0x201;
#[cfg(not(target_vendor = "apple"))]
const TCP_NOTSENT_LOWAT: c_int = 25;

/// What a read or a write on a link did.
#[derive(Debug, PartialEq, Eq)]
pub enum Io {
    /// So many bytes; 0 of a read: closed by the peer.
    Done(usize),
    Wait,
    Failed,
}

/// What a UDP socket gave.
pub enum Packet {
    From {
        len: usize,
        ip: u32,
        port: u16,
    },
    /// Nothing more to read now.
    End,
    /// An ICMP report, or no IPv4.
    Junk,
}

fn would_block(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EAGAIN | libc::EINPROGRESS | libc::EINTR)
    )
}

fn io(result: io::Result<usize>) -> Io {
    match result {
        Ok(n) => Io::Done(n),
        Err(e) if would_block(&e) => Io::Wait,
        Err(_) => Io::Failed,
    }
}

fn set_int(fd: RawFd, level: c_int, option: c_int, value: c_int) {
    // SAFETY: an int and its size; an option the system does not take changes nothing.
    unsafe {
        libc::setsockopt(
            fd,
            level,
            option,
            (&raw const value).cast(),
            size_of::<c_int>() as libc::socklen_t,
        );
    }
}

fn tcp_options(s: &TcpStream) {
    let _ = s.set_nodelay(true);
    #[cfg(target_vendor = "apple")]
    set_int(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_NOSIGPIPE, 1);
    set_int(
        s.as_raw_fd(),
        libc::IPPROTO_TCP,
        TCP_NOTSENT_LOWAT,
        NOTSENT_LOWAT,
    );
    let _ = s.set_nonblocking(true);
}

fn at(ip: u32, port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(ip), port)
}

/// A UDP socket and the port it got.
pub fn udp_open(ip: u32, port: u16) -> Option<(UdpSocket, u16)> {
    let s = UdpSocket::bind(at(ip, port)).ok()?;
    for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        set_int(s.as_raw_fd(), libc::SOL_SOCKET, option, 1 << 20);
    }
    let _ = s.set_nonblocking(true);
    let port = s.local_addr().map_or(0, |a| a.port());
    Some((s, port))
}

/// A listener and the port it got. `std` sets `SO_REUSEADDR`: a restarted host rebinds while old links sit in TIME_WAIT.
pub fn tcp_listen(ip: u32, port: u16) -> Option<(TcpListener, u16)> {
    let s = TcpListener::bind(at(ip, port)).ok()?;
    // SAFETY: a listening socket: this only makes its backlog the 8 links the transport is built for.
    if unsafe { libc::listen(s.as_raw_fd(), 8) } != 0 {
        return None;
    }
    let _ = s.set_nonblocking(true);
    let port = s.local_addr().map_or(0, |a| a.port());
    Some((s, port))
}

/// A link that waits at the listener, with its IPv4 address (0 when it has none) and port.
pub fn tcp_accept(l: &TcpListener) -> Option<(TcpStream, u32, u16)> {
    let (s, from) = l.accept().ok()?;
    tcp_options(&s);
    Some(match from {
        SocketAddr::V4(a) => (s, u32::from(*a.ip()), a.port()),
        SocketAddr::V6(_) => (s, 0, 0),
    })
}

/// Starts a connection; [`connected`] tells how it went once the socket is writable.
pub fn tcp_connect(ip: u32, port: u16) -> Option<TcpStream> {
    // SAFETY: numbers only.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, libc::IPPROTO_TCP) };
    if fd < 0 {
        return None;
    }
    // SAFETY: opened above, and nobody else's.
    let s = unsafe { TcpStream::from_raw_fd(fd) };
    tcp_options(&s);
    // SAFETY: plain numbers, for which zero is a value.
    let mut a: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    a.sin_family = libc::AF_INET as libc::sa_family_t;
    a.sin_port = port.to_be();
    a.sin_addr.s_addr = ip.to_be();
    // SAFETY: an IPv4 address and its size.
    let r = unsafe {
        libc::connect(
            fd,
            (&raw const a).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    (r == 0 || would_block(&io::Error::last_os_error())).then_some(s)
}

pub fn connected(s: &TcpStream) -> bool {
    matches!(s.take_error(), Ok(None))
}

/// `std` sends with `MSG_NOSIGNAL`.
pub fn send(mut s: &TcpStream, b: &[u8]) -> Io {
    io(s.write(b))
}

pub fn recv(mut s: &TcpStream, b: &mut [u8]) -> Io {
    io(s.read(b))
}

/// A datagram the system does not take is lost, as any may be.
pub fn send_to(s: &UdpSocket, b: &[u8], ip: u32, port: u16) {
    let _ = s.send_to(b, at(ip, port));
}

pub fn recv_from(s: &UdpSocket, b: &mut [u8]) -> Packet {
    match s.recv_from(b) {
        Ok((len, SocketAddr::V4(a))) => Packet::From {
            len,
            ip: u32::from(*a.ip()),
            port: a.port(),
        },
        Ok(_) => Packet::Junk,
        Err(e) if e.raw_os_error() == Some(libc::ECONNREFUSED) => Packet::Junk,
        Err(_) => Packet::End,
    }
}

/// Milliseconds of the monotonic clock.
pub fn now_ms() -> i64 {
    // SAFETY: plain numbers, for which zero is a value.
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: a timespec to fill.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as i64 * 1000 + t.tv_nsec as i64 / 1_000_000
}

pub fn sleep_ns(ns: i64) {
    std::thread::sleep(Duration::from_nanos(ns.max(0) as u64));
}

/// The system's random bytes.
///
/// # Safety
/// `p` is writable for `n` bytes, at most 256.
pub unsafe extern "C" fn random_c(p: *mut std::ffi::c_void, n: usize) {
    // SAFETY: the caller's; up to 256 bytes come whole
    #[cfg(target_os = "linux")]
    let got = unsafe { libc::getrandom(p, n, 0) };
    // keys and tokens must not go out as zeroes
    #[cfg(target_os = "linux")]
    assert_eq!(usize::try_from(got), Ok(n), "getrandom");
    // SAFETY: the caller's
    #[cfg(not(target_os = "linux"))]
    unsafe {
        libc::arc4random_buf(p, n);
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    const { assert!(N <= 256) };
    let mut b = [0; N];
    // SAFETY: b's own bytes
    unsafe { random_c(b.as_mut_ptr().cast(), N) };
    b
}

/// What `poll` says of one socket.
#[derive(Clone, Copy, Debug)]
pub struct Got {
    /// Readable: a hang-up reads as end of stream.
    pub read: bool,
    pub write: bool,
    pub error: bool,
}

/// The sockets of one wait, each with what it is.
pub struct PollSet<T> {
    fds: Vec<libc::pollfd>,
    tags: Vec<T>,
}

impl<T: Copy> PollSet<T> {
    pub fn new() -> Self {
        Self {
            fds: Vec::new(),
            tags: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.fds.clear();
        self.tags.clear();
    }

    pub fn add(&mut self, tag: T, fd: RawFd, read: bool, write: bool) {
        let events = if read { libc::POLLIN } else { 0 } | if write { libc::POLLOUT } else { 0 };
        self.fds.push(libc::pollfd {
            fd,
            events,
            revents: 0,
        });
        self.tags.push(tag);
    }

    pub fn wait(&mut self, ms: c_int) {
        // SAFETY: the list and its length.
        let k = unsafe { libc::poll(self.fds.as_mut_ptr(), self.fds.len() as libc::nfds_t, ms) };
        if k < 0 {
            self.fds.iter_mut().for_each(|p| p.revents = 0);
        }
    }

    /// The sockets something happened on.
    pub fn ready(&self) -> impl Iterator<Item = (T, RawFd, Got)> + '_ {
        self.fds.iter().zip(&self.tags).filter_map(|(p, &tag)| {
            let has = |bits| p.revents & bits != 0;
            let got = Got {
                read: has(libc::POLLIN | libc::POLLHUP),
                write: has(libc::POLLOUT),
                error: has(libc::POLLERR | libc::POLLNVAL),
            };
            (got.read || got.write || got.error).then_some((tag, p.fd, got))
        })
    }
}
