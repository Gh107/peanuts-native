// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The descriptor range, the choice of the receiving socket and the queue limits follow seedds/nxnative (MIT, commit 72047f1a).
//! The game's own UDP sockets while the host is offline (`DM_NET_LOOPBACK`, `host_os/net.rs`, `host_os/offline.rs`): IPv4 datagrams that never leave the
//! process. CryEngine 3 wakes its network thread through one on 127.0.0.1 and starts no level without it (Crysis 3 Remastered). No socket of the
//! system is opened, and an address outside 127.0.0.0/8 fails with ENETDOWN.
//!
//! The table has its own lock. Waiting stays in C, under the eventfds' lock, so Poll and Select wait on both kinds at once
//! ([`crate::eventfd`] asks this module about descriptors that are not its own). Error numbers are Linux's, as Horizon's bsd service has them.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use crate::eventfd::{
    PN_EFD_BASE, PN_EFD_MAX, PN_SK_F_GETFL, PN_SK_F_SETFL, PN_SK_NONE, PN_SK_O_NONBLOCK,
    PN_SK_POLLIN, PN_SK_POLLOUT,
};

/// How many there are. Their descriptors follow the eventfds', below Select's 1024.
pub const PN_UDP_MAX: usize = 64;
const FD_BASE: i32 = PN_EFD_BASE + PN_EFD_MAX as i32;

/// Nothing to receive yet: wait [`PnUdpWait::left_ms`], then ask again.
pub const PN_UDP_WAIT: i64 = -1001;

const EBADF: i32 = 9;
const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;
const EMFILE: i32 = 24;
const EDESTADDRREQ: i32 = 89;
const EMSGSIZE: i32 = 90;
const EADDRINUSE: i32 = 98;
const ENETDOWN: i32 = 100;
const ENOTCONN: i32 = 107;

const LOCALHOST: u32 = 0x7f00_0001;
const DATAGRAM_MAX: usize = 65507;
const QUEUE_BYTES: usize = 256 * 1024;
const QUEUE_PACKETS: usize = 256;

/// An IPv4 address and port, both in host byte order.
type Addr = (u32, u16);

struct Packet {
    from: Addr,
    data: Box<[u8]>,
}

struct Socket {
    /// Differs for each socket, so a blocked receive sees that its descriptor was closed and given out again.
    id: u64,
    local: Addr,
    peer: Option<Addr>,
    nonblock: bool,
    reuse: bool,
    /// 0: a blocking receive waits without a limit.
    recv_timeout_ms: i64,
    queue: VecDeque<Packet>,
    queued: usize,
}

struct Table {
    sockets: [Option<Socket>; PN_UDP_MAX],
    last_id: u64,
    next_port: u16,
}

fn in_range(fd: i32) -> bool {
    (FD_BASE..FD_BASE + PN_UDP_MAX as i32).contains(&fd)
}

/// Reads a `sockaddr_in`: length, family, port, address. The length byte is ignored, as a BSD kernel sets it from the call's size: CryEngine 3
/// binds with that byte uninitialised.
fn read_addr(b: &[u8]) -> Result<Addr, i32> {
    if b.len() < 16 || b[1] != 2 {
        return Err(EINVAL);
    }
    let addr = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
    if addr != 0 && addr >> 24 != 127 {
        return Err(ENETDOWN);
    }
    Ok((addr, u16::from_be_bytes([b[2], b[3]])))
}

fn addr_bytes((addr, port): Addr) -> [u8; 16] {
    let mut b = [0; 16];
    b[..2].copy_from_slice(&[16, 2]);
    b[2..4].copy_from_slice(&port.to_be_bytes());
    b[4..8].copy_from_slice(&addr.to_be_bytes());
    b
}

fn or_localhost(addr: u32) -> u32 {
    if addr == 0 { LOCALHOST } else { addr }
}

impl Table {
    const fn new() -> Self {
        Table {
            sockets: [const { None }; PN_UDP_MAX],
            last_id: 0,
            next_port: 49152,
        }
    }

    fn get(&mut self, fd: i32) -> Result<&mut Socket, i32> {
        if !in_range(fd) {
            return Err(EBADF);
        }
        self.sockets[(fd - FD_BASE) as usize].as_mut().ok_or(EBADF)
    }

    fn open(&mut self, nonblock: bool) -> Result<i32, i32> {
        let slot = self
            .sockets
            .iter()
            .position(Option::is_none)
            .ok_or(EMFILE)?;
        self.last_id += 1;
        self.sockets[slot] = Some(Socket {
            id: self.last_id,
            local: (0, 0),
            peer: None,
            nonblock,
            reuse: false,
            recv_timeout_ms: 0,
            queue: VecDeque::new(),
            queued: 0,
        });
        Ok(FD_BASE + slot as i32)
    }

    fn close(&mut self, fd: i32) -> Result<(), i32> {
        self.get(fd)?;
        self.sockets[(fd - FD_BASE) as usize] = None;
        Ok(())
    }

    fn port_free(&self, fd: i32, (addr, port): Addr, reuse: bool) -> bool {
        self.sockets.iter().enumerate().all(|(i, s)| match s {
            Some(s) if i as i32 + FD_BASE != fd && s.local.1 == port => {
                (addr != 0 && s.local.0 != 0 && addr != s.local.0) || (reuse && s.reuse)
            }
            _ => true,
        })
    }

    fn bind(&mut self, fd: i32, (addr, mut port): Addr) -> Result<(), i32> {
        let s = self.get(fd)?;
        let reuse = s.reuse;
        if s.local.1 != 0 {
            return Err(EINVAL);
        }
        if port == 0 {
            // more ports than there are sockets, so one of them is free
            for _ in 0..=PN_UDP_MAX {
                port = self.next_port;
                self.next_port = if port == u16::MAX { 49152 } else { port + 1 };
                if self.port_free(fd, (addr, port), false) {
                    break;
                }
            }
        } else if !self.port_free(fd, (addr, port), reuse) {
            return Err(EADDRINUSE);
        }
        self.get(fd)?.local = (addr, port);
        Ok(())
    }

    /// `None` dissolves the connection.
    fn connect(&mut self, fd: i32, peer: Option<Addr>) -> Result<(), i32> {
        if peer.is_some_and(|p| p.1 == 0) {
            return Err(EINVAL);
        }
        if self.get(fd)?.local.1 == 0 {
            self.bind(fd, (0, 0))?;
        }
        self.get(fd)?.peer = peer.map(|(a, p)| (or_localhost(a), p));
        Ok(())
    }

    fn local(&mut self, fd: i32) -> Result<Addr, i32> {
        Ok(self.get(fd)?.local)
    }

    fn peer(&mut self, fd: i32) -> Result<Addr, i32> {
        self.get(fd)?.peer.ok_or(ENOTCONN)
    }

    /// Queues the datagram on the socket it is for. As on a network, one that nobody listens for or that finds a full queue is lost and
    /// the send still succeeds; true for the full queue, which the log names.
    fn send(&mut self, fd: i32, data: &[u8], to: Option<Addr>) -> Result<(usize, bool), i32> {
        let s = self.get(fd)?;
        let to = to.or(s.peer).ok_or(EDESTADDRREQ)?;
        if data.len() > DATAGRAM_MAX {
            return Err(EMSGSIZE);
        }
        if to.1 == 0 {
            return Err(EINVAL);
        }
        if s.local.1 == 0 {
            self.bind(fd, (0, 0))?;
        }
        let local = self.get(fd)?.local;
        let (from, to) = ((or_localhost(local.0), local.1), (or_localhost(to.0), to.1));
        // a connected socket before a bound one, a specific address before 0.0.0.0
        let target = self
            .sockets
            .iter_mut()
            .flatten()
            .filter(|t| {
                t.local.1 == to.1
                    && (t.local.0 == 0 || t.local.0 == to.0)
                    && t.peer.is_none_or(|p| p == from)
            })
            .max_by_key(|t| (t.peer.is_some(), t.local.0 != 0));
        let mut full = false;
        if let Some(t) = target {
            full = t.queue.len() >= QUEUE_PACKETS || t.queued + data.len() > QUEUE_BYTES;
            if !full {
                t.queued += data.len();
                t.queue.push_back(Packet {
                    from,
                    data: data.into(),
                });
            }
        }
        Ok((data.len(), full))
    }

    /// Takes (or with `peek` only reads) the first datagram; what does not fit in `out` is lost. EAGAIN: none is waiting.
    fn recv(&mut self, fd: i32, out: &mut [u8], peek: bool) -> Result<(usize, Addr), i32> {
        let s = self.get(fd)?;
        let p = s.queue.front().ok_or(EAGAIN)?;
        let (n, from) = (out.len().min(p.data.len()), p.from);
        out[..n].copy_from_slice(&p.data[..n]);
        if !peek {
            s.queued -= p.data.len();
            s.queue.pop_front();
        }
        Ok((n, from))
    }

    fn id(&mut self, fd: i32) -> Option<u64> {
        self.get(fd).ok().map(|s| s.id)
    }

    /// Size of the first waiting datagram.
    fn waiting(&mut self, fd: i32) -> Option<usize> {
        self.get(fd).ok()?.queue.front().map(|p| p.data.len())
    }

    fn nonblock(&mut self, fd: i32) -> Result<bool, i32> {
        Ok(self.get(fd)?.nonblock)
    }

    fn set_nonblock(&mut self, fd: i32, on: bool) -> Result<(), i32> {
        self.get(fd)?.nonblock = on;
        Ok(())
    }

    fn set_reuse(&mut self, fd: i32, on: bool) -> Result<(), i32> {
        self.get(fd)?.reuse = on;
        Ok(())
    }

    fn recv_timeout_ms(&mut self, fd: i32) -> Result<i64, i32> {
        Ok(self.get(fd)?.recv_timeout_ms)
    }

    fn set_recv_timeout_ms(&mut self, fd: i32, ms: i64) -> Result<(), i32> {
        self.get(fd)?.recv_timeout_ms = ms;
        Ok(())
    }
}

static TABLE: Mutex<Table> = Mutex::new(Table::new());
/// A local socket was made in this run. Until then every caller answers exactly as without the switch.
static USED: AtomicBool = AtomicBool::new(false);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn table() -> MutexGuard<'static, Table> {
    TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What C gets: the value, an error below 0, or [`PN_SK_NONE`] for a descriptor out of the range, and for every one while no socket was made.
fn answer(fd: i32, f: impl FnOnce(&mut Table) -> Result<i64, i32>) -> i64 {
    if !in_range(fd) || !pn_hz_udp_used() {
        return PN_SK_NONE;
    }
    f(&mut table()).unwrap_or_else(|e| -i64::from(e))
}

/// The poll events of `events` that `fd` has now, 0 for a descriptor that is no local socket.
pub(crate) fn events(fd: i32, events: i16) -> i16 {
    if !is(fd) {
        return 0;
    }
    let readable = if table().waiting(fd).is_some() {
        PN_SK_POLLIN | 0x40
    } else {
        0
    };
    events & (readable | PN_SK_POLLOUT)
}

pub(crate) fn is(fd: i32) -> bool {
    in_range(fd) && table().id(fd).is_some()
}

pub(crate) fn close(fd: i32) -> bool {
    in_range(fd) && table().close(fd).is_ok()
}

/// # Safety
/// `a` is NULL or has `n` bytes.
unsafe fn guest_addr(a: *const c_void, n: u32) -> Result<Addr, i32> {
    if a.is_null() || n < 16 {
        return Err(EINVAL);
    }
    // SAFETY: 16 bytes by the contract, at any alignment.
    read_addr(&unsafe { a.cast::<[u8; 16]>().read_unaligned() })
}

/// # Safety
/// `n` is NULL or a length, and `a` is NULL or has that many bytes.
unsafe fn put_addr(a: *mut c_void, n: *mut u32, addr: Addr) {
    if a.is_null() || n.is_null() {
        return;
    }
    let b = addr_bytes(addr);
    // SAFETY: no more than the caller's length.
    unsafe {
        std::ptr::copy_nonoverlapping(
            b.as_ptr(),
            a.cast(),
            (n.read_unaligned() as usize).min(b.len()),
        );
        n.write_unaligned(b.len() as u32);
    }
}

/// Whether a local socket was made in this run.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_udp_used() -> bool {
    USED.load(Ordering::Acquire)
}

/// Socket: a descriptor, or [`PN_SK_NONE`] when `switch` (`DM_NET_LOOPBACK`) is not `1` or the game asks for something else than IPv4 UDP.
///
/// # Safety
/// `switch` is NULL or a string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_open(
    switch: *const c_char,
    family: i32,
    kind: i32,
    protocol: i32,
) -> i64 {
    const NONBLOCK: i32 = 0x2000_0000;
    const CLOEXEC: i32 = 0x1000_0000;
    // SAFETY: by the contract.
    let on = !switch.is_null() && unsafe { CStr::from_ptr(switch) }.to_bytes() == b"1";
    if !on || family != 2 || kind & !(NONBLOCK | CLOEXEC) != 2 || !matches!(protocol, 0 | 17) {
        return PN_SK_NONE;
    }
    USED.store(true, Ordering::Release);
    table()
        .open(kind & NONBLOCK != 0)
        .map_or_else(|e| -i64::from(e), i64::from)
}

/// # Safety
/// `a` is NULL or has `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_bind(fd: i32, a: *const c_void, n: u32) -> i64 {
    // SAFETY: by the contract.
    answer(fd, |t| t.bind(fd, unsafe { guest_addr(a, n) }?).map(|()| 0))
}

/// Connect: the default destination, and the only sender heard. Family 0 (AF_UNSPEC) ends it.
///
/// # Safety
/// `a` is NULL or has `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_connect(fd: i32, a: *const c_void, n: u32) -> i64 {
    answer(fd, |t| {
        // SAFETY: by the contract.
        let ends = !a.is_null() && n >= 2 && unsafe { a.cast::<u8>().add(1).read() } == 0;
        // SAFETY: by the contract.
        let to = if ends {
            None
        } else {
            Some(unsafe { guest_addr(a, n) }?)
        };
        t.connect(fd, to).map(|()| 0)
    })
}

/// GetSockName, or GetPeerName with `peer`.
///
/// # Safety
/// `n` is NULL or a length, and `a` is NULL or has that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_name(fd: i32, a: *mut c_void, n: *mut u32, peer: bool) -> i64 {
    answer(fd, |t| {
        let addr = if peer { t.peer(fd) } else { t.local(fd) }?;
        // SAFETY: by the contract.
        unsafe { put_addr(a, n, addr) };
        Ok(0)
    })
}

/// SetSockOpt: SO_REUSEADDR, SO_REUSEPORT and SO_RCVTIMEO count here. Every other option is taken and has nothing to do in one process: CryEngine 3
/// gives up its network when one is refused.
///
/// # Safety
/// `v` is NULL or has `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_setsockopt(
    fd: i32,
    level: i32,
    option: i32,
    v: *const c_void,
    n: u32,
) -> i64 {
    answer(fd, |t| {
        if v.is_null() {
            return Err(EINVAL);
        }
        match (level, option) {
            // SAFETY: at least 4 bytes.
            (0xffff, 0x4 | 0x200) if n >= 4 => {
                t.set_reuse(fd, unsafe { v.cast::<i32>().read_unaligned() } != 0)
            }
            (0xffff, 0x1006) if n >= 16 => {
                // SAFETY: at least 16 bytes.
                let [sec, us] = unsafe { v.cast::<[i64; 2]>().read_unaligned() };
                // under a millisecond is one, as 0 waits without a limit
                let ms = us.max(0).saturating_add(999) / 1000;
                t.set_recv_timeout_ms(fd, sec.max(0).saturating_mul(1000).saturating_add(ms))
            }
            _ => t.nonblock(fd).map(|_| ()),
        }
        .map(|()| 0)
    })
}

/// GetSockOpt: SO_TYPE is a datagram socket's, the buffer sizes are the queue's; others, SO_ERROR with them, read 0.
///
/// # Safety
/// `n` is NULL or a length, and `v` is NULL or has that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_getsockopt(
    fd: i32,
    level: i32,
    option: i32,
    v: *mut c_void,
    n: *mut u32,
) -> i64 {
    answer(fd, |t| {
        t.nonblock(fd)?;
        // SAFETY: by the contract.
        if v.is_null() || n.is_null() || unsafe { n.read_unaligned() } < 4 {
            return Err(EINVAL);
        }
        let value: i32 = match (level, option) {
            (0xffff, 0x1008) => 2,
            (0xffff, 0x1001 | 0x1002) => QUEUE_BYTES as i32,
            _ => 0,
        };
        // SAFETY: at least 4 bytes.
        unsafe {
            v.cast::<i32>().write_unaligned(value);
            n.write_unaligned(4);
        }
        Ok(0)
    })
}

/// Fcntl: O_NONBLOCK as Horizon numbers it (0x800), and FreeBSD's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_udp_fcntl(fd: i32, command: i32, arg: i64) -> i64 {
    const NONBLOCK: i64 = 0x800;
    answer(fd, |t| {
        let on = t.nonblock(fd)?;
        match command {
            PN_SK_F_GETFL => return Ok(if on { NONBLOCK } else { 0 }),
            PN_SK_F_SETFL => {
                t.set_nonblock(fd, arg & (NONBLOCK | i64::from(PN_SK_O_NONBLOCK)) != 0)?
            }
            1 | 2 => {} // close-on-exec
            _ => return Err(EINVAL),
        }
        Ok(0)
    })
}

/// Shutdown: nothing to send off first.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_udp_shutdown(fd: i32) -> i64 {
    answer(fd, |t| t.nonblock(fd).map(|_| 0))
}

/// Ioctl: FIONBIO, and FIONREAD, the size of the next datagram.
///
/// # Safety
/// `d` is NULL or an int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_ioctl(fd: i32, request: u32, d: *mut c_void) -> i64 {
    answer(fd, |t| {
        t.nonblock(fd)?;
        match request {
            _ if d.is_null() => return Err(EINVAL),
            // SAFETY: an int, by the contract.
            0x8004_667e => t.set_nonblock(fd, unsafe { d.cast::<i32>().read_unaligned() } != 0)?,
            0x4004_667f => {
                let size = t.waiting(fd).unwrap_or(0) as i32;
                // SAFETY: an int, by the contract.
                unsafe { d.cast::<i32>().write_unaligned(size) };
            }
            _ => return Err(EINVAL),
        }
        Ok(0)
    })
}

/// SendTo, or Send with `a` NULL. `full` is set when the receiver's queue had no room and the datagram is lost.
///
/// # Safety
/// `b` is NULL or has `n` bytes, `a` is NULL or has `an`, and `full` is a bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_send(
    fd: i32,
    b: *const c_void,
    n: u64,
    a: *const c_void,
    an: u32,
    full: *mut bool,
) -> i64 {
    answer(fd, |t| {
        // SAFETY: by the contract.
        let to = if a.is_null() {
            None
        } else {
            Some(unsafe { guest_addr(a, an) }?)
        };
        if n > DATAGRAM_MAX as u64 {
            return Err(EMSGSIZE);
        }
        // SAFETY: `n` bytes, by the contract.
        let data = if b.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(b.cast::<u8>(), n as usize) }
        };
        let (sent, lost) = t.send(fd, data, to)?;
        // SAFETY: by the contract.
        unsafe { full.write(lost) };
        Ok(sent as i64)
    })
}

/// A receive that waits: zeroed at first, then the same one again until the answer is not [`PN_UDP_WAIT`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnUdpWait {
    /// The socket it began on: its descriptor may be closed and given out again meanwhile.
    id: u64,
    since_ms: i64,
    /// How long to wait at most, below 0 without a limit.
    pub left_ms: i64,
}

/// RecvFrom, or Recv with `a` NULL.
///
/// # Safety
/// `b` is NULL or has `n` bytes, `an` is NULL or a length, and `a` is NULL or has that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_udp_recv(
    wait: &mut PnUdpWait,
    fd: i32,
    b: *mut c_void,
    n: u64,
    flags: i32,
    a: *mut c_void,
    an: *mut u32,
) -> i64 {
    const PEEK: i32 = 2;
    const DONTWAIT: i32 = 0x80;
    answer(fd, |t| {
        let id = t.id(fd).ok_or(EBADF)?;
        let now = START.elapsed().as_millis() as i64;
        if wait.id == 0 {
            (wait.id, wait.since_ms) = (id, now);
        } else if wait.id != id {
            return Err(EBADF);
        }
        // no datagram is longer, so a game's count above that is not trusted
        let room = n.min(DATAGRAM_MAX as u64) as usize;
        // SAFETY: at most `n` bytes, by the contract.
        let out = if b.is_null() {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(b.cast::<u8>(), room) }
        };
        match t.recv(fd, out, flags & PEEK != 0) {
            Ok((got, from)) => {
                // SAFETY: by the contract.
                unsafe { put_addr(a, an, from) };
                Ok(got as i64)
            }
            Err(EAGAIN) if flags & DONTWAIT == 0 && !t.nonblock(fd)? => {
                let limit = t.recv_timeout_ms(fd)?;
                wait.left_ms = if limit > 0 {
                    limit - (now - wait.since_ms)
                } else {
                    -1
                };
                if limit > 0 && wait.left_ms <= 0 {
                    Err(EAGAIN)
                } else {
                    Ok(PN_UDP_WAIT)
                }
            }
            Err(e) => Err(e),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LO: u32 = LOCALHOST;

    #[test]
    fn a_socket_wakes_itself_the_way_cryengine_does() {
        let mut t = Table::new();
        let (read, write) = (t.open(false).unwrap(), t.open(false).unwrap());
        t.bind(read, (LO, 1025)).unwrap();
        t.bind(write, (0, 0)).unwrap();
        assert_eq!(t.waiting(read), None);
        assert_eq!(t.send(write, b"wake", Some((LO, 1025))), Ok((4, false)));
        assert_eq!(t.send(read, b"self", Some((LO, 1025))), Ok((4, false)));
        assert_eq!(t.waiting(read), Some(4));
        let from = (LO, t.local(write).unwrap().1);
        let mut b = [0; 16];
        assert_eq!(t.recv(read, &mut b, true), Ok((4, from)));
        assert_eq!(t.recv(read, &mut b, false), Ok((4, from)));
        assert_eq!(&b[..4], b"wake");
        assert_eq!(t.recv(read, &mut b, false), Ok((4, (LO, 1025))));
        assert_eq!(t.recv(read, &mut b, false), Err(EAGAIN));
    }

    #[test]
    fn only_this_machine_is_reachable() {
        assert_eq!(read_addr(&addr_bytes((0x0808_0808, 53))), Err(ENETDOWN));
        assert_eq!(read_addr(&addr_bytes((0xffff_ffff, 53))), Err(ENETDOWN));
        assert_eq!(read_addr(&addr_bytes((LO, 64087))), Ok((LO, 64087)));
        assert_eq!(
            read_addr(&[0x9c, 2, 0xfa, 0x57, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Ok((0, 64087)),
            "a length byte left uninitialised"
        );
        assert_eq!(read_addr(&addr_bytes((LO, 1))[..8]), Err(EINVAL));
        assert_eq!(
            read_addr(&[16, 28, 0, 1, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(EINVAL),
            "IPv6 family"
        );
    }

    #[test]
    fn a_port_belongs_to_one_socket_unless_both_share_it() {
        let mut t = Table::new();
        let (a, b, c) = (
            t.open(false).unwrap(),
            t.open(false).unwrap(),
            t.open(false).unwrap(),
        );
        t.bind(a, (0, 5000)).unwrap();
        assert_eq!(t.bind(b, (LO, 5000)), Err(EADDRINUSE));
        assert_eq!(t.bind(a, (0, 5001)), Err(EINVAL), "bound already");
        t.set_reuse(a, true).unwrap();
        assert_eq!(
            t.bind(b, (LO, 5000)),
            Err(EADDRINUSE),
            "only one side shares"
        );
        t.set_reuse(b, true).unwrap();
        t.bind(b, (LO, 5000)).unwrap();
        t.bind(c, (0, 0)).unwrap();
        assert!(t.local(c).unwrap().1 >= 49152);
        t.send(c, b"x", Some((LO, 5000))).unwrap();
        assert_eq!(
            (t.waiting(a), t.waiting(b)),
            (None, Some(1)),
            "the specific address wins"
        );
    }

    #[test]
    fn a_connected_socket_hears_its_peer_only() {
        let mut t = Table::new();
        let (a, b, c) = (
            t.open(false).unwrap(),
            t.open(false).unwrap(),
            t.open(false).unwrap(),
        );
        for (fd, port) in [(a, 1), (b, 2), (c, 3)] {
            t.bind(fd, (LO, port)).unwrap();
        }
        assert_eq!(t.send(a, b"x", None), Err(EDESTADDRREQ));
        assert_eq!(t.peer(a), Err(ENOTCONN));
        t.connect(a, Some((0, 2))).unwrap();
        assert_eq!(t.peer(a), Ok((LO, 2)));
        t.send(c, b"no", Some((LO, 1))).unwrap();
        assert_eq!(t.waiting(a), None);
        t.send(b, b"yes", Some((LO, 1))).unwrap();
        assert_eq!(t.waiting(a), Some(3));
        t.send(a, b"back", None).unwrap();
        assert_eq!(t.waiting(b), Some(4));
    }

    #[test]
    fn a_full_queue_drops_and_a_short_buffer_truncates() {
        let mut t = Table::new();
        let fd = t.open(true).unwrap();
        t.bind(fd, (LO, 7)).unwrap();
        for i in 0..QUEUE_PACKETS + 5 {
            assert_eq!(
                t.send(fd, b"abcdef", Some((LO, 7))),
                Ok((6, i >= QUEUE_PACKETS))
            );
        }
        let mut b = [0; 2];
        for _ in 0..QUEUE_PACKETS {
            assert_eq!(t.recv(fd, &mut b, false), Ok((2, (LO, 7))));
        }
        assert_eq!(t.recv(fd, &mut b, false), Err(EAGAIN));
        for _ in 0..10 {
            t.send(fd, &[0; DATAGRAM_MAX], Some((LO, 7))).unwrap();
        }
        assert_eq!(t.get(fd).unwrap().queue.len(), 4, "256 KB of datagrams");
        assert_eq!(
            t.send(fd, &[0; DATAGRAM_MAX + 1], Some((LO, 7))),
            Err(EMSGSIZE)
        );
    }

    #[test]
    fn a_closed_descriptor_is_bad_and_its_number_is_a_new_socket() {
        let mut t = Table::new();
        let fd = t.open(false).unwrap();
        let id = t.id(fd);
        t.close(fd).unwrap();
        assert_eq!((t.close(fd), t.id(fd)), (Err(EBADF), None));
        assert_eq!(t.open(false), Ok(fd));
        assert_ne!(t.id(fd), id);
        assert_eq!(
            (1..PN_UDP_MAX).filter(|_| t.open(false).is_ok()).count(),
            PN_UDP_MAX - 1
        );
        assert_eq!(t.open(false), Err(EMFILE));
        assert_eq!(t.close(FD_BASE - 1), Err(EBADF));
    }

    /// Through the C entries and the one table, as `host_os/net.rs` uses them.
    #[test]
    fn the_c_side() {
        let open = |switch: Option<&CStr>, kind| unsafe {
            pn_hz_udp_open(switch.map_or(std::ptr::null(), CStr::as_ptr), 2, kind, 17)
        };
        assert_eq!(
            (open(None, 2), open(Some(c"0"), 2), open(Some(c"1"), 1)),
            (PN_SK_NONE, PN_SK_NONE, PN_SK_NONE),
            "off, off, TCP"
        );
        assert!(!pn_hz_udp_used());
        let mut efds: crate::eventfd::PnEventFds = unsafe { std::mem::zeroed() };
        assert_eq!(pn_hz_udp_shutdown(FD_BASE), PN_SK_NONE, "no socket yet");
        assert_eq!(
            pn_hz_udp_shutdown(FD_BASE - 1),
            PN_SK_NONE,
            "an eventfd's number"
        );
        let fd = open(Some(c"1"), 2) as i32;
        assert!(in_range(fd) && pn_hz_udp_used() && crate::eventfd::pn_hz_efd_is(&efds, fd));

        let to = addr_bytes((LO, 6000));
        assert_eq!(unsafe { pn_hz_udp_bind(fd, to.as_ptr().cast(), 16) }, 0);
        let (mut name, mut len) = ([0u8; 16], 16);
        assert_eq!(
            unsafe { pn_hz_udp_name(fd, name.as_mut_ptr().cast(), &mut len, false) },
            0
        );
        assert_eq!((name, len), (to, 16));
        assert_eq!(
            unsafe { pn_hz_udp_name(fd, name.as_mut_ptr().cast(), &mut len, true) },
            -i64::from(ENOTCONN)
        );

        let recv = |wait: &mut PnUdpWait, flags| {
            let mut b = [0u8; 8];
            let r = unsafe {
                pn_hz_udp_recv(
                    wait,
                    fd,
                    b.as_mut_ptr().cast(),
                    8,
                    flags,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            (r, b)
        };
        let mut wait = PnUdpWait::default();
        assert_eq!(
            (recv(&mut wait, 0x80).0, recv(&mut wait, 0).0, wait.left_ms),
            (-i64::from(EAGAIN), PN_UDP_WAIT, -1)
        );
        let two_ms = [0i64, 1500];
        assert_eq!(
            unsafe { pn_hz_udp_setsockopt(fd, 0xffff, 0x1006, two_ms.as_ptr().cast(), 16) },
            0
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(
            recv(&mut wait, 0).0,
            -i64::from(EAGAIN),
            "SO_RCVTIMEO is over"
        );
        assert_eq!(
            unsafe { pn_hz_udp_setsockopt(fd, 0, 0x4000, two_ms.as_ptr().cast(), 4) },
            0,
            "CryEngine 3's"
        );

        let both = PN_SK_POLLIN | PN_SK_POLLOUT;
        assert_eq!(
            crate::eventfd::pn_hz_efd_events(&efds, fd, both),
            PN_SK_POLLOUT
        );
        let mut full = true;
        assert_eq!(
            unsafe {
                pn_hz_udp_send(
                    fd,
                    c"wake".as_ptr().cast(),
                    4,
                    to.as_ptr().cast(),
                    16,
                    &mut full,
                )
            },
            4
        );
        assert!(!full);
        assert_eq!(crate::eventfd::pn_hz_efd_events(&efds, fd, both), both);
        let mut size = 0i32;
        assert_eq!(
            (
                unsafe { pn_hz_udp_ioctl(fd, 0x4004_667f, (&raw mut size).cast()) },
                size
            ),
            (0, 4)
        );
        assert_eq!(recv(&mut PnUdpWait::default(), 0), (4, *b"wake\0\0\0\0"));
        assert_eq!(
            (
                crate::eventfd::pn_hz_efd_fcntl(&mut efds, fd, PN_SK_F_SETFL, 0x800),
                pn_hz_udp_fcntl(fd, PN_SK_F_GETFL, 0)
            ),
            (0, 0x800)
        );

        assert!(
            crate::eventfd::pn_hz_efd_close(&mut efds, fd)
                && !crate::eventfd::pn_hz_efd_close(&mut efds, fd)
        );
        assert_eq!(
            recv(&mut wait, 0).0,
            -i64::from(EBADF),
            "closed under a receive"
        );
        assert_eq!(open(Some(c"1"), 2), i64::from(fd));
        assert_eq!(
            recv(&mut wait, 0).0,
            -i64::from(EBADF),
            "and its number is another socket"
        );
        assert!(close(fd));
    }
}
