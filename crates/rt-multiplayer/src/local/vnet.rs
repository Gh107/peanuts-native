// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ported from pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE, credited in app/NOTICE.md) and Peanuts Native's extensions.
//! Peanuts Co-op virtual network (vnet): the game's UDP sockets on the virtual `169.254.S.0/24`.
//! Descriptors `0x100` and up, per node.
//!
//! No host port is used: `Bind` only records the port, so instances on one machine all bind the
//! same game port. The node's lock, timed wait loops and star routing are `node/`'s;
//! this module owns the socket table, bounded per-socket datagram queues, BSD option/fcntl/ioctl
//! state, poll/select evaluation, datagram delivery filtering and formatted diagnostic log lines.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::fmt::{self, Write as _};
use std::ptr;
use std::slice;

/// First virtual socket descriptor per node (`COOP_FD_BASE`).
pub const PN_VNET_FD_BASE: i32 = 0x100;
/// Maximum simultaneous virtual sockets per node (`COOP_FD_MAX`).
pub const PN_VNET_FD_MAX: usize = 32;
/// Maximum payload bytes in a virtual UDP datagram (`COOP_DGRAM_MAX`).
pub const PN_VNET_DGRAM_MAX: usize = 4096;
/// Maximum queued datagrams per socket before the oldest is dropped (`COOP_QUEUE_MAX`).
pub const PN_VNET_QUEUE_MAX: usize = 256;
/// Returned by [`pn_hz_vnet_recvfrom_try`] when a blocking socket has no datagram queued yet.
pub const PN_VNET_WAIT: i64 = -1001;

// FreeBSD errnos (Horizon's nn::socket values).
const EBADF: i32 = 9;
const EINVAL: i32 = 22;
const EMFILE: i32 = 24;
const ENOTTY: i32 = 25;
const EAGAIN: i32 = 35;
const EDESTADDRREQ: i32 = 39;
const EMSGSIZE: i32 = 40;
const EADDRINUSE: i32 = 48;
const EADDRNOTAVAIL: i32 = 49;
const ENETDOWN: i32 = 50;
const ENETUNREACH: i32 = 51;
const ENOTCONN: i32 = 57;

// nn::socket flags and option numbers (FreeBSD, except fcntl's O_NONBLOCK which is Linux's 0x800).
const V_SOCK_NONBLOCK: i32 = 0x2000_0000;
const V_SOL_SOCKET: i32 = 0xffff;
const V_SO_BROADCAST: i32 = 0x20;
const V_SO_SNDBUF: i32 = 0x1001;
const V_SO_RCVBUF: i32 = 0x1002;
const V_SO_RCVTIMEO: i32 = 0x1006;
const V_SO_ERROR: i32 = 0x1007;
const V_SO_TYPE: i32 = 0x1008;
const V_BUF_DEFAULT: u32 = 0x10000;
const V_MSG_PEEK: i32 = 0x2;
const V_MSG_TRUNC: i32 = 0x10;
const V_MSG_DONTWAIT: i32 = 0x80;
const V_F_GETFL: i32 = 3;
const V_F_SETFL: i32 = 4;
const V_O_NONBLOCK: i32 = 0x800;
const V_O_NONBLOCK_BSD: i32 = 4;
const V_FIONREAD: u32 = 0x4004_667F;
const V_FIONBIO: u32 = 0x8004_667E;
const POLLIN: i16 = 0x1;
const POLLOUT: i16 = 0x4;
const POLLNVAL: i16 = 0x20;
const POLLRDNORM: i16 = 0x40;

const EPH_PORT_MIN: u16 = 49152;
const V_LOG_FIRST: u64 = 8;
const V_LOG_EVERY: u64 = 500;
const HEX_PREVIEW_MAX: usize = 192;

/// Callback receiving one NUL-terminated log line without a trailing newline.
pub type PnCoopLog = Option<unsafe extern "C" fn(user: *mut c_void, line: *const c_char)>;

/// Poll descriptor matching `coop_pollfd` and POSIX `struct pollfd`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnCoopPollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

/// Resolved source port and destination endpoint produced by [`pn_hz_vnet_sendto_prep`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnCoopSendTarget {
    pub src_port: u16,
    pub dst_port: u16,
    pub dst_ip: u32,
}

struct Datagram {
    src_ip: u32,
    src_port: u16,
    data: Box<[u8]>,
}

#[derive(Default)]
struct Vsock {
    nonblock: bool,
    bcast: bool,
    bound: bool,
    bind_ip: u32,
    port: u16,
    connected: bool,
    peer_ip: u32,
    peer_port: u16,
    /// `SO_RCVTIMEO` in milliseconds; 0 means a blocking read waits until data arrives.
    rcvtimeo_ms: i64,
    /// The `O_NONBLOCK` bit `F_SETFL` enabled (`0x800` or `4`), echoed back by `F_GETFL`.
    nbflag: i32,
    rcvbuf: u32,
    sndbuf: u32,
    queue: VecDeque<Datagram>,
    sends: u64,
    recvs: u64,
    drops: u64,
    bsends: u64,
}

impl Vsock {
    fn poll_events(&self, want: i16) -> i16 {
        let mut r = want & POLLOUT;
        if !self.queue.is_empty() {
            r |= want & (POLLIN | POLLRDNORM);
        }
        r
    }
}

/// Per-node virtual UDP socket table owned behind an opaque pointer by `coop_node`.
pub struct PnCoopVnet {
    slots: [Option<Vsock>; PN_VNET_FD_MAX],
    next_eph: u16,
    log_dgrams: u64,
    log_cb: PnCoopLog,
    log_user: *mut c_void,
}
// SAFETY: the log hook and its user may be used from any thread while the table lives (pn_hz_vnet_new).
unsafe impl Send for PnCoopVnet {}

/// Matches C `printf("%#x", v)`: `"0"` for zero, `"0x..."` otherwise.
struct CHex(u32);
impl fmt::Display for CHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            f.write_str("0")
        } else {
            write!(f, "0x{:x}", self.0)
        }
    }
}

struct IpStr(u32);
impl fmt::Display for IpStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0.to_be_bytes();
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

struct HexPreview<'a>(&'a [u8]);
impl fmt::Display for HexPreview<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HX: &[u8; 16] = b"0123456789abcdef";
        for &b in &self.0[..self.0.len().min(HEX_PREVIEW_MAX)] {
            f.write_char(HX[(b >> 4) as usize] as char)?;
            f.write_char(HX[(b & 0x0F) as usize] as char)?;
        }
        Ok(())
    }
}

fn want_log(k: u64) -> bool {
    k < V_LOG_FIRST || k % V_LOG_EVERY == 0
}

fn vip_is_bcast(subnet: u32, ip: u32) -> bool {
    ip == 0xFFFF_FFFF || (subnet != 0 && ip == (subnet | 0xFF))
}

unsafe fn sa_put(sa: *mut c_void, salen: *mut u32, ip: u32, port: u16) {
    if sa.is_null() || salen.is_null() {
        return;
    }
    let mut b = [0u8; 16];
    b[0] = 16;
    b[1] = 2;
    b[2..4].copy_from_slice(&port.to_be_bytes());
    b[4..8].copy_from_slice(&ip.to_be_bytes());
    // SAFETY: `salen` and `sa` (for `*salen` bytes) are valid per caller contract.
    unsafe {
        let cur = (*salen as usize).min(16);
        if cur > 0 {
            ptr::copy_nonoverlapping(b.as_ptr(), sa.cast::<u8>(), cur);
        }
        *salen = 16;
    }
}

unsafe fn read_sa(sa: *const c_void, len: u32) -> Option<[u8; 8]> {
    if sa.is_null() || len < 8 {
        return None;
    }
    let mut a = [0u8; 8];
    // SAFETY: `sa` is non-null and readable for at least 8 bytes.
    unsafe { ptr::copy_nonoverlapping(sa.cast::<u8>(), a.as_mut_ptr(), 8) };
    Some(a)
}

fn sa_ip_port(a: [u8; 8]) -> (u32, u16) {
    (
        u32::from_be_bytes([a[4], a[5], a[6], a[7]]),
        u16::from_be_bytes([a[2], a[3]]),
    )
}

unsafe fn slot_mut<'a>(v: *mut PnCoopVnet, fd: i32) -> Option<(&'a mut PnCoopVnet, usize)> {
    let v = unsafe { v.as_mut() }?;
    let idx = PnCoopVnet::slot_index(fd)?;
    v.slots[idx].is_some().then_some((v, idx))
}

impl PnCoopVnet {
    fn new(log_cb: PnCoopLog, log_user: *mut c_void) -> Self {
        Self {
            slots: [const { None }; PN_VNET_FD_MAX],
            next_eph: EPH_PORT_MIN,
            log_dgrams: 0,
            log_cb,
            log_user,
        }
    }

    fn slot_index(fd: i32) -> Option<usize> {
        (PN_VNET_FD_BASE..PN_VNET_FD_BASE + PN_VNET_FD_MAX as i32)
            .contains(&fd)
            .then_some((fd - PN_VNET_FD_BASE) as usize)
    }

    fn get(&self, fd: i32) -> Option<&Vsock> {
        self.slots[Self::slot_index(fd)?].as_ref()
    }

    fn port_used(&self, port: u16) -> bool {
        self.slots
            .iter()
            .flatten()
            .any(|s| s.bound && s.port == port)
    }

    fn autobind(&mut self, idx: usize) {
        let port = loop {
            let p = self.next_eph;
            self.next_eph = self.next_eph.wrapping_add(1);
            if self.next_eph < EPH_PORT_MIN {
                self.next_eph = EPH_PORT_MIN;
            }
            if !self.port_used(p) {
                break p;
            }
        };
        let s = self.slots[idx].as_mut().unwrap();
        s.port = port;
        s.bound = true;
        s.bind_ip = 0;
    }

    fn log(&self, args: fmt::Arguments<'_>) {
        let Some(cb) = self.log_cb else { return };
        let mut line = String::new();
        let _ = line.write_fmt(args);
        line.push('\0');
        // SAFETY: `log_cb` and `log_user` outlive `PnCoopVnet` per `coop_node` lifetime.
        unsafe { cb(self.log_user, line.as_ptr().cast::<c_char>()) };
    }
}

/// Allocates a virtual socket table (`next_eph = 49152`) bound to the node's log hook.
///
/// # Safety
/// `log_user` must remain valid for any `log_cb` invocation until [`pn_hz_vnet_free`] is called.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_new(
    log_cb: PnCoopLog,
    log_user: *mut c_void,
) -> *mut PnCoopVnet {
    Box::into_raw(Box::new(PnCoopVnet::new(log_cb, log_user)))
}

/// Frees a table from [`pn_hz_vnet_new`]; `NULL` is a no-op.
///
/// # Safety
/// `v` is `NULL` or a live pointer returned by [`pn_hz_vnet_new`].
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_free(v: *mut PnCoopVnet) {
    if !v.is_null() {
        // SAFETY: `v` came from `Box::into_raw` in `pn_hz_vnet_new`.
        drop(unsafe { Box::from_raw(v) });
    }
}

/// Returns `1` when `fd` names an open virtual socket in `v`, else `0`.
///
/// # Safety
/// `v` is `NULL` or a valid pointer from [`pn_hz_vnet_new`].
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_is(v: *const PnCoopVnet, fd: i32) -> i32 {
    unsafe { v.as_ref() }.map_or(0, |v| i32::from(v.get(fd).is_some()))
}

/// Opens a virtual `AF_INET` / `SOCK_DGRAM` socket when LDN is active.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_socket(
    v: *mut PnCoopVnet,
    ldn_active: bool,
    family: i32,
    sock_type: i32,
    proto: i32,
) -> i32 {
    if family != 2 || (sock_type & 0xffff) != 2 || (proto != 0 && proto != 17) || !ldn_active {
        return -ENETDOWN;
    }
    let Some(v) = (unsafe { v.as_mut() }) else {
        return -ENETDOWN;
    };
    let Some(idx) = v.slots.iter().position(Option::is_none) else {
        return -EMFILE;
    };
    let nonblock = (sock_type & V_SOCK_NONBLOCK) != 0;
    v.slots[idx] = Some(Vsock {
        nonblock,
        ..Vsock::default()
    });
    let fd = PN_VNET_FD_BASE + idx as i32;
    let nb = if nonblock { " (non-blocking)" } else { "" };
    v.log(format_args!(
        "sock: Socket({family}, {}, {proto}) -> virtual {}{nb}",
        CHex(sock_type as u32),
        CHex(fd as u32)
    ));
    fd
}

/// Binds a virtual socket to a local port and optional virtual interface address.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `sa`, when non-null, is readable for `len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_bind(
    v: *mut PnCoopVnet,
    fd: i32,
    sa: *const c_void,
    len: u32,
    subnet: u32,
    own_ip: u32,
) -> i32 {
    let Some(a) = (unsafe { read_sa(sa, len) }) else {
        return -EINVAL;
    };
    let (ip, port) = sa_ip_port(a);
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    let r = if v.slots[idx].as_ref().unwrap().bound {
        -EINVAL
    } else if ip != 0 && !(subnet != 0 && ip == own_ip) {
        -EADDRNOTAVAIL
    } else if port != 0 && v.port_used(port) {
        -EADDRINUSE
    } else if port == 0 {
        v.autobind(idx);
        v.slots[idx].as_mut().unwrap().bind_ip = ip;
        0
    } else {
        let s = v.slots[idx].as_mut().unwrap();
        (s.port, s.bind_ip, s.bound) = (port, ip, true);
        0
    };
    let shown_port = v.slots[idx].as_ref().unwrap().port;
    v.log(format_args!(
        "sock: Bind({}, {}:{shown_port}) -> {r}",
        CHex(fd as u32),
        IpStr(ip)
    ));
    r
}

/// Closes a virtual socket, logging its counters and dropping queued datagrams.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_close(v: *mut PnCoopVnet, fd: i32) -> i32 {
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    let s = v.slots[idx].take().unwrap();
    v.log(format_args!(
        "sock: Close({}): {} sent ({} broadcast), {} received, {} dropped by a full queue",
        CHex(fd as u32),
        s.sends,
        s.bsends,
        s.recvs,
        s.drops
    ));
    0
}

/// Applies `SOL_SOCKET` options (`SO_BROADCAST`, `SO_RCVBUF`, `SO_SNDBUF`, `SO_RCVTIMEO`).
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `val`, when non-null, is readable for `len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_setsockopt(
    v: *mut PnCoopVnet,
    fd: i32,
    level: i32,
    opt: i32,
    val: *const c_void,
    len: u32,
) -> i32 {
    let mut xb = [0u8; 4];
    if !val.is_null() && len > 0 {
        // SAFETY: `val` is readable for `len` bytes.
        unsafe {
            ptr::copy_nonoverlapping(val.cast::<u8>(), xb.as_mut_ptr(), (len as usize).min(4))
        };
    }
    let x = u32::from_ne_bytes(xb);
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    let s = v.slots[idx].as_mut().unwrap();
    if level == V_SOL_SOCKET {
        match opt {
            V_SO_BROADCAST => s.bcast = x != 0,
            V_SO_RCVBUF => s.rcvbuf = x,
            V_SO_SNDBUF => s.sndbuf = x,
            V_SO_RCVTIMEO if !val.is_null() && len >= 16 => {
                let mut tb = [0u8; 16];
                // SAFETY: `val` is readable for at least 16 bytes.
                unsafe { ptr::copy_nonoverlapping(val.cast::<u8>(), tb.as_mut_ptr(), 16) };
                let sec = i64::from_ne_bytes(tb[0..8].try_into().unwrap());
                let usec = i64::from_ne_bytes(tb[8..16].try_into().unwrap());
                s.rcvtimeo_ms = if sec < 0 || usec < 0 {
                    0
                } else {
                    sec.saturating_mul(1000)
                        .saturating_add(usec.saturating_add(999) / 1000)
                };
            }
            _ => {}
        }
    }
    let tag = if level == V_SOL_SOCKET && opt == V_SO_BROADCAST {
        ": SO_BROADCAST"
    } else {
        ""
    };
    v.log(format_args!(
        "sock: SetSockOpt({}, level {}, option {}, {len} bytes, {}){tag}",
        CHex(fd as u32),
        CHex(level as u32),
        CHex(opt as u32),
        CHex(x)
    ));
    0
}

/// Reads `SOL_SOCKET` options (`SO_RCVTIMEO`, `SO_BROADCAST`, `SO_RCVBUF`, `SO_SNDBUF`, `SO_TYPE`, `SO_ERROR`).
///
/// # Safety
/// `v` is `NULL` or valid; when both `val` and `len` are non-null, `val` is writable for `*len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_getsockopt(
    v: *const PnCoopVnet,
    fd: i32,
    level: i32,
    opt: i32,
    val: *mut c_void,
    len: *mut u32,
) -> i32 {
    let Some(s) = (unsafe { v.as_ref() }).and_then(|v| v.get(fd)) else {
        return -EBADF;
    };
    if !val.is_null() && !len.is_null() {
        // SAFETY: `len` is non-null and `val` is writable for `*len` bytes.
        unsafe {
            let cur = *len as usize;
            if level == V_SOL_SOCKET && opt == V_SO_RCVTIMEO && cur >= 16 {
                let mut tb = [0u8; 16];
                tb[0..8].copy_from_slice(&(s.rcvtimeo_ms / 1000).to_ne_bytes());
                tb[8..16].copy_from_slice(&((s.rcvtimeo_ms % 1000) * 1000).to_ne_bytes());
                ptr::write_bytes(val.cast::<u8>(), 0, cur);
                ptr::copy_nonoverlapping(tb.as_ptr(), val.cast::<u8>(), 16);
                *len = 16;
                return 0;
            }
            let x = match (level == V_SOL_SOCKET, opt) {
                (true, V_SO_BROADCAST) => u32::from(s.bcast),
                (true, V_SO_RCVBUF) => {
                    if s.rcvbuf != 0 {
                        s.rcvbuf
                    } else {
                        V_BUF_DEFAULT
                    }
                }
                (true, V_SO_SNDBUF) => {
                    if s.sndbuf != 0 {
                        s.sndbuf
                    } else {
                        V_BUF_DEFAULT
                    }
                }
                (true, V_SO_TYPE) => 2,
                (true, V_SO_ERROR) => 0,
                _ => 0,
            };
            if cur > 0 {
                ptr::write_bytes(val.cast::<u8>(), 0, cur);
                ptr::copy_nonoverlapping(x.to_ne_bytes().as_ptr(), val.cast::<u8>(), cur.min(4));
            }
            if cur > 4 {
                *len = 4;
            }
        }
    }
    0
}

/// Writes the local `sockaddr_in` of a virtual socket.
///
/// # Safety
/// `v` is `NULL` or valid; when both `sa` and `len` are non-null, `sa` is writable for `*len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_getsockname(
    v: *const PnCoopVnet,
    fd: i32,
    sa: *mut c_void,
    len: *mut u32,
) -> i32 {
    let Some(s) = (unsafe { v.as_ref() }).and_then(|v| v.get(fd)) else {
        return -EBADF;
    };
    unsafe { sa_put(sa, len, s.bind_ip, if s.bound { s.port } else { 0 }) };
    0
}

/// Implements `F_GETFL` and `F_SETFL`, preserving whichever `O_NONBLOCK` bit (`0x800` or `4`) the game used.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_fcntl(v: *mut PnCoopVnet, fd: i32, cmd: i32, val: i32) -> i32 {
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    let s = v.slots[idx].as_mut().unwrap();
    match cmd {
        V_F_GETFL => {
            let nb = if !s.nonblock {
                0
            } else if s.nbflag != 0 {
                s.nbflag
            } else {
                V_O_NONBLOCK
            };
            2 | nb
        }
        V_F_SETFL => {
            s.nbflag = if (val & V_O_NONBLOCK) != 0 {
                V_O_NONBLOCK
            } else if (val & V_O_NONBLOCK_BSD) != 0 {
                V_O_NONBLOCK_BSD
            } else {
                0
            };
            s.nonblock = s.nbflag != 0;
            v.log(format_args!(
                "sock: Fcntl({}, F_SETFL, {})",
                CHex(fd as u32),
                CHex(val as u32)
            ));
            0
        }
        _ => 0,
    }
}

/// Sets or clears (`AF_UNSPEC`) the default destination and source filter of a virtual UDP socket.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `sa`, when non-null, is readable for `len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_connect(
    v: *mut PnCoopVnet,
    fd: i32,
    sa: *const c_void,
    len: u32,
) -> i32 {
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    if !sa.is_null() && len >= 2 && unsafe { *sa.cast::<u8>().add(1) } == 0 {
        v.slots[idx].as_mut().unwrap().connected = false;
        return 0;
    }
    let Some(a) = (unsafe { read_sa(sa, len) }) else {
        return -EINVAL;
    };
    if a[1] != 2 {
        return -EINVAL;
    }
    let (peer_ip, peer_port) = sa_ip_port(a);
    let s = v.slots[idx].as_mut().unwrap();
    (s.peer_ip, s.peer_port, s.connected) = (peer_ip, peer_port, true);
    if !s.bound {
        v.autobind(idx);
    }
    v.log(format_args!(
        "sock: Connect({}, {}:{peer_port})",
        CHex(fd as u32),
        IpStr(peer_ip)
    ));
    0
}

/// Writes the connected peer's `sockaddr_in`, or `-ENOTCONN` when unconnected.
///
/// # Safety
/// `v` is `NULL` or valid; when both `sa` and `len` are non-null, `sa` is writable for `*len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_getpeername(
    v: *const PnCoopVnet,
    fd: i32,
    sa: *mut c_void,
    len: *mut u32,
) -> i32 {
    let Some(s) = (unsafe { v.as_ref() }).and_then(|v| v.get(fd)) else {
        return -EBADF;
    };
    if !s.connected {
        return -ENOTCONN;
    }
    unsafe { sa_put(sa, len, s.peer_ip, s.peer_port) };
    0
}

/// Handles `FIONREAD` (next datagram size) and `FIONBIO`, returning `-ENOTTY` otherwise.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `data`, when non-null, is valid for 4 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_ioctl(
    v: *mut PnCoopVnet,
    fd: i32,
    request: u32,
    data: *mut c_void,
) -> i32 {
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -EBADF;
    };
    let s = v.slots[idx].as_mut().unwrap();
    match request {
        V_FIONREAD => {
            let avail = s.queue.front().map_or(0i32, |d| d.data.len() as i32);
            if !data.is_null() {
                // SAFETY: `data` is writable for 4 bytes.
                unsafe { ptr::copy_nonoverlapping(avail.to_ne_bytes().as_ptr(), data.cast(), 4) };
            }
            0
        }
        V_FIONBIO => {
            let mut b = [0u8; 4];
            if !data.is_null() {
                // SAFETY: `data` is readable for 4 bytes.
                unsafe { ptr::copy_nonoverlapping(data.cast::<u8>(), b.as_mut_ptr(), 4) };
            }
            s.nonblock = i32::from_ne_bytes(b) != 0;
            0
        }
        _ => -ENOTTY,
    }
}

/// Validates and prepares a virtual `sendto`, autobinding, updating counters and logging.
/// On success returns `len` as `i64` and fills `out_target` for the routing.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `buf` (`len > 0`), `sa` (`salen` bytes) and `out_target` are valid when non-null.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_sendto_prep(
    v: *mut PnCoopVnet,
    fd: i32,
    ldn_ready: bool,
    subnet: u32,
    buf: *const c_void,
    len: u64,
    sa: *const c_void,
    salen: u32,
    out_target: *mut PnCoopSendTarget,
) -> i64 {
    if len > PN_VNET_DGRAM_MAX as u64 {
        return -i64::from(EMSGSIZE);
    }
    let addr = unsafe { read_sa(sa, salen) };
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -i64::from(EBADF);
    };
    let s_ref = v.slots[idx].as_ref().unwrap();
    let (dst, dport) = if let Some(a) = addr {
        sa_ip_port(a)
    } else if s_ref.connected {
        (s_ref.peer_ip, s_ref.peer_port)
    } else {
        return -i64::from(EDESTADDRREQ);
    };
    let bc = vip_is_bcast(subnet, dst);
    if !ldn_ready || subnet == 0 || (!bc && (dst & 0xFFFF_FF00) != subnet) {
        if want_log(s_ref.sends) {
            v.log(format_args!(
                "sock: SendTo({}, {len} bytes, {}:{dport}) -> -{ENETUNREACH}",
                CHex(fd as u32),
                IpStr(dst)
            ));
        }
        return -i64::from(ENETUNREACH);
    }
    if !s_ref.bound {
        v.autobind(idx);
    }
    let payload: &[u8] = if len == 0 || buf.is_null() {
        &[]
    } else {
        // SAFETY: `len <= PN_VNET_DGRAM_MAX` and `buf` is non-null and readable for `len` bytes.
        unsafe { slice::from_raw_parts(buf.cast::<u8>(), len as usize) }
    };
    let s = v.slots[idx].as_mut().unwrap();
    let (src_port, bcast_set, k) = (s.port, s.bcast, s.sends);
    s.sends += 1;
    let b = if bc {
        let cur = s.bsends;
        s.bsends += 1;
        cur
    } else {
        0
    };
    if bc && want_log(b) {
        // in KTGL's broadcast-relay mode the first 4 bytes name the destination node
        let n = if b < V_LOG_FIRST {
            payload.len()
        } else {
            payload.len().min(4)
        };
        let warn = if bcast_set {
            ""
        } else {
            " (SO_BROADCAST not set)"
        };
        v.log(format_args!(
            "sock: broadcast #{b} on {}, {len} bytes to {}:{dport}{warn}: {}",
            CHex(fd as u32),
            IpStr(dst),
            HexPreview(&payload[..n])
        ));
    } else if !bc && want_log(k) {
        let sep = if k < V_LOG_FIRST { ": " } else { "" };
        let hex = HexPreview(if k < V_LOG_FIRST { payload } else { &[] });
        v.log(format_args!(
            "sock: send #{k} on {}, {len} bytes to {}:{dport}{sep}{hex}",
            CHex(fd as u32),
            IpStr(dst)
        ));
    }
    if !out_target.is_null() {
        let t = PnCoopSendTarget {
            src_port,
            dst_port: dport,
            dst_ip: dst,
        };
        // SAFETY: `out_target` is writable.
        unsafe { ptr::write(out_target, t) };
    }
    len as i64
}

/// Attempts one non-blocking receive; returns bytes/`MSG_TRUNC` full len, `-EBADF`/`-EAGAIN`, or [`PN_VNET_WAIT`].
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `buf`, `sa`/`salen` and `out_rcvtimeo_ms` are writable when non-null.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_recvfrom_try(
    v: *mut PnCoopVnet,
    fd: i32,
    io_on: bool,
    buf: *mut c_void,
    len: u64,
    flags: i32,
    sa: *mut c_void,
    salen: *mut u32,
    out_rcvtimeo_ms: *mut i64,
) -> i64 {
    let Some((v, idx)) = (unsafe { slot_mut(v, fd) }) else {
        return -i64::from(EBADF);
    };
    let s = v.slots[idx].as_mut().unwrap();
    if let Some(d) = s.queue.front() {
        let full = d.data.len() as u64;
        let copy_len = full.min(len);
        if copy_len > 0 && !buf.is_null() {
            // SAFETY: `buf` is writable for `copy_len` bytes (`<= len`).
            unsafe { ptr::copy_nonoverlapping(d.data.as_ptr(), buf.cast(), copy_len as usize) };
        }
        let (src_ip, src_port) = (d.src_ip, d.src_port);
        unsafe { sa_put(sa, salen, src_ip, src_port) };
        if (flags & V_MSG_PEEK) == 0 {
            let k = s.recvs;
            s.queue.pop_front();
            s.recvs += 1;
            if want_log(k) {
                v.log(format_args!(
                    "sock: received #{k} on {}: {full} bytes from {}:{src_port}",
                    CHex(fd as u32),
                    IpStr(src_ip)
                ));
            }
        }
        return if (flags & V_MSG_TRUNC) != 0 {
            full as i64
        } else {
            copy_len as i64
        };
    }
    if s.nonblock || (flags & V_MSG_DONTWAIT) != 0 || !io_on {
        return -i64::from(EAGAIN);
    }
    if !out_rcvtimeo_ms.is_null() {
        // SAFETY: `out_rcvtimeo_ms` is writable.
        unsafe { ptr::write(out_rcvtimeo_ms, s.rcvtimeo_ms) };
    }
    PN_VNET_WAIT
}

/// Evaluates one `poll` pass across `nfds` entries, updating `revents` and returning the ready count.
///
/// # Safety
/// `v` is `NULL` or valid; when `nfds > 0`, `fds` points to `nfds` valid [`PnCoopPollFd`] structs.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_poll_once(
    v: *const PnCoopVnet,
    fds: *mut PnCoopPollFd,
    nfds: u64,
) -> i32 {
    if nfds == 0 || fds.is_null() {
        return 0;
    }
    let count = usize::try_from(nfds).unwrap_or(0);
    let table = unsafe { v.as_ref() };
    let mut ready = 0i32;
    for i in 0..count {
        // SAFETY: `fds` points to `count` entries.
        let p = unsafe { fds.add(i) };
        let (fd, events) = unsafe { ((*p).fd, (*p).events) };
        let revents = if fd < 0 {
            0
        } else if let Some(s) = table.and_then(|t| t.get(fd)) {
            s.poll_events(events)
        } else {
            POLLNVAL
        };
        unsafe { (*p).revents = revents };
        ready += i32::from(revents != 0);
    }
    ready
}

/// Evaluates one `select` pass over up to 1024 descriptors; returns ready count, `-EINVAL`, or `-EBADF`.
///
/// # Safety
/// `v` is `NULL` or valid; non-null `*_in`/`*_out` pointers cover `(min(nfds, 1024) + 63) / 64` `u64` words.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_select_once(
    v: *const PnCoopVnet,
    nfds: i32,
    rd_in: *const u64,
    wr_in: *const u64,
    ex_in: *const u64,
    rd_out: *mut u64,
    wr_out: *mut u64,
    ex_out: *mut u64,
) -> i32 {
    if nfds < 0 {
        return -EINVAL;
    }
    let nfds = nfds.min(1024);
    let words = ((nfds + 63) / 64) as usize;
    let (ins, outs) = ([rd_in, wr_in, ex_in], [rd_out, wr_out, ex_out]);
    for &out in &outs {
        if !out.is_null() && words > 0 {
            // SAFETY: `out` is writable for `words` `u64` entries.
            unsafe { ptr::write_bytes(out, 0, words) };
        }
    }
    let table = unsafe { v.as_ref() };
    let mut ready = 0i32;
    for fd in 0..nfds {
        let (word, bit) = ((fd >> 6) as usize, 1u64 << (fd & 63));
        for k in 0..3 {
            if ins[k].is_null() || (unsafe { ptr::read(ins[k].add(word)) } & bit) == 0 {
                continue;
            }
            let Some(s) = table.and_then(|t| t.get(fd)) else {
                return -EBADF;
            };
            let ok = match k {
                0 => !s.queue.is_empty(),
                1 => true,
                _ => false,
            };
            if ok {
                if !outs[k].is_null() {
                    // SAFETY: `outs[k]` covers `words` `u64` entries.
                    unsafe {
                        let slot = outs[k].add(word);
                        ptr::write(slot, ptr::read(slot) | bit);
                    }
                }
                ready += 1;
            }
        }
    }
    ready
}

/// Delivers an inbound virtual UDP datagram to the first matching bound socket in `v`.
///
/// # Safety
/// `v` is `NULL` or valid with exclusive access; `data` is readable for `len` bytes when `len > 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_hz_vnet_deliver(
    v: *mut PnCoopVnet,
    src_ip: u32,
    src_port: u16,
    dst_ip: u32,
    dst_port: u16,
    data: *const u8,
    len: usize,
) {
    if len > PN_VNET_DGRAM_MAX || (len > 0 && data.is_null()) {
        return;
    }
    let Some(v) = (unsafe { v.as_mut() }) else {
        return;
    };
    let payload: &[u8] = if len == 0 {
        &[]
    } else {
        // SAFETY: `len <= PN_VNET_DGRAM_MAX` and `data` is non-null and readable for `len` bytes.
        unsafe { slice::from_raw_parts(data, len) }
    };
    let Some(idx) = v.slots.iter().position(|slot| {
        slot.as_ref().is_some_and(|s| {
            s.bound && s.port == dst_port && (s.bind_ip == 0 || s.bind_ip == dst_ip)
        })
    }) else {
        return;
    };
    let s = v.slots[idx].as_mut().unwrap();
    // A connected socket accepts datagrams only from its connected peer.
    if s.connected && (src_ip != s.peer_ip || src_port != s.peer_port) {
        return;
    }
    if s.queue.len() == PN_VNET_QUEUE_MAX {
        s.queue.pop_front();
        s.drops += 1;
    }
    s.queue.push_back(Datagram {
        src_ip,
        src_port,
        data: Box::from(payload),
    });
    let k = v.log_dgrams;
    v.log_dgrams += 1;
    if want_log(k) {
        let fd = PN_VNET_FD_BASE + idx as i32;
        let sep = if k < V_LOG_FIRST { ": " } else { "" };
        let hex = HexPreview(if k < V_LOG_FIRST { payload } else { &[] });
        v.log(format_args!(
            "sock: delivered #{k} to {}: {len} bytes from {}:{src_port} to {}:{dst_port}{sep}{hex}",
            CHex(fd as u32),
            IpStr(src_ip),
            IpStr(dst_ip)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    fn make_sa(family: u8, ip: u32, port: u16) -> [u8; 16] {
        let mut b = [0u8; 16];
        (b[0], b[1]) = (16, family);
        b[2..4].copy_from_slice(&port.to_be_bytes());
        b[4..8].copy_from_slice(&ip.to_be_bytes());
        b
    }

    unsafe extern "C" fn capture_log(user: *mut c_void, line: *const c_char) {
        let logs = unsafe { &mut *user.cast::<Vec<String>>() };
        logs.push(unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned());
    }

    struct VnetGuard {
        ptr: *mut PnCoopVnet,
        logs: *mut Vec<String>,
    }

    impl VnetGuard {
        fn new() -> Self {
            let logs = Box::into_raw(Box::new(Vec::<String>::new()));
            let ptr = unsafe { pn_hz_vnet_new(Some(capture_log), logs.cast()) };
            Self { ptr, logs }
        }
        fn last_log(&self) -> &str {
            unsafe { &*self.logs }.last().map(String::as_str).unwrap()
        }
        fn socket(&self, ldn: bool, fam: i32, ty: i32, proto: i32) -> i32 {
            unsafe { pn_hz_vnet_socket(self.ptr, ldn, fam, ty, proto) }
        }
        fn open(&self) -> i32 {
            self.socket(true, 2, 2, 17)
        }
        fn bind(&self, fd: i32, sa: &[u8], sub: u32, ip: u32) -> i32 {
            let (p, n) = (sa.as_ptr().cast(), sa.len() as u32);
            unsafe { pn_hz_vnet_bind(self.ptr, fd, p, n, sub, ip) }
        }
        fn sockname(&self, fd: i32, sa: &mut [u8], len: &mut u32) -> i32 {
            unsafe { pn_hz_vnet_getsockname(self.ptr, fd, sa.as_mut_ptr().cast(), len) }
        }
        fn peername(&self, fd: i32, sa: &mut [u8], len: &mut u32) -> i32 {
            unsafe { pn_hz_vnet_getpeername(self.ptr, fd, sa.as_mut_ptr().cast(), len) }
        }
        fn setopt(&self, fd: i32, opt: i32, b: &[u8]) -> i32 {
            let (p, n) = (b.as_ptr().cast(), b.len() as u32);
            unsafe { pn_hz_vnet_setsockopt(self.ptr, fd, V_SOL_SOCKET, opt, p, n) }
        }
        fn getopt(&self, fd: i32, opt: i32, out: &mut [u8], len: &mut u32) -> i32 {
            let p = out.as_mut_ptr().cast();
            unsafe { pn_hz_vnet_getsockopt(self.ptr, fd, V_SOL_SOCKET, opt, p, len) }
        }
        fn fcntl(&self, fd: i32, cmd: i32, val: i32) -> i32 {
            unsafe { pn_hz_vnet_fcntl(self.ptr, fd, cmd, val) }
        }
        fn ioctl(&self, fd: i32, req: u32, arg: &mut i32) -> i32 {
            unsafe { pn_hz_vnet_ioctl(self.ptr, fd, req, (arg as *mut i32).cast()) }
        }
        fn connect(&self, fd: i32, sa: &[u8]) -> i32 {
            let (p, n) = (sa.as_ptr().cast(), sa.len() as u32);
            unsafe { pn_hz_vnet_connect(self.ptr, fd, p, n) }
        }
        fn sendto(
            &self,
            fd: i32,
            sub: u32,
            d: &[u8],
            sa: Option<&[u8]>,
            t: &mut PnCoopSendTarget,
        ) -> i64 {
            let (sp, sl) = sa.map_or((ptr::null(), 0), |s| (s.as_ptr().cast(), s.len() as u32));
            let (dp, dl) = (d.as_ptr().cast(), d.len() as u64);
            unsafe { pn_hz_vnet_sendto_prep(self.ptr, fd, true, sub, dp, dl, sp, sl, t) }
        }
        fn deliver(&self, sip: u32, sp: u16, dip: u32, dp: u16, d: &[u8]) {
            unsafe { pn_hz_vnet_deliver(self.ptr, sip, sp, dip, dp, d.as_ptr(), d.len()) };
        }
        fn recv(&self, fd: i32, io: bool, buf: &mut [u8], fl: i32, tm: &mut i64) -> i64 {
            let (bp, bl) = (buf.as_mut_ptr().cast(), buf.len() as u64);
            unsafe {
                pn_hz_vnet_recvfrom_try(
                    self.ptr,
                    fd,
                    io,
                    bp,
                    bl,
                    fl,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    tm,
                )
            }
        }
    }

    impl Drop for VnetGuard {
        fn drop(&mut self) {
            unsafe {
                pn_hz_vnet_free(self.ptr);
                drop(Box::from_raw(self.logs));
            }
        }
    }

    #[test]
    fn socket_open_validation_limits_and_close() {
        let v = VnetGuard::new();
        assert_eq!(v.socket(false, 2, 2, 17), -ENETDOWN);
        assert_eq!(v.socket(true, 10, 2, 17), -ENETDOWN);
        assert_eq!(v.socket(true, 2, 1, 6), -ENETDOWN);
        assert_eq!(v.socket(true, 2, 2, 6), -ENETDOWN);
        assert_eq!(unsafe { pn_hz_vnet_is(v.ptr, PN_VNET_FD_BASE) }, 0);
        assert_eq!(unsafe { pn_hz_vnet_is(ptr::null(), PN_VNET_FD_BASE) }, 0);

        let fd0 = v.socket(true, 2, 2 | V_SOCK_NONBLOCK, 0);
        assert_eq!(fd0, PN_VNET_FD_BASE);
        assert_eq!(unsafe { pn_hz_vnet_is(v.ptr, fd0) }, 1);
        assert_eq!(
            v.last_log(),
            "sock: Socket(2, 0x20000002, 0) -> virtual 0x100 (non-blocking)"
        );

        for i in 1..PN_VNET_FD_MAX {
            assert_eq!(v.open(), PN_VNET_FD_BASE + i as i32);
        }
        assert_eq!(v.open(), -EMFILE);
        assert_eq!(unsafe { pn_hz_vnet_close(v.ptr, fd0) }, 0);
        let expect =
            "sock: Close(0x100): 0 sent (0 broadcast), 0 received, 0 dropped by a full queue";
        assert_eq!(v.last_log(), expect);
        assert_eq!(unsafe { pn_hz_vnet_is(v.ptr, fd0) }, 0);
        assert_eq!(unsafe { pn_hz_vnet_close(v.ptr, fd0) }, -EBADF);
        assert_eq!(v.open(), PN_VNET_FD_BASE);
    }

    #[test]
    fn bind_validation_ephemeral_wrap_and_collision() {
        let v = VnetGuard::new();
        let (sub, own, other) = (0xA9FE_0500u32, 0xA9FE_0501u32, 0xA9FE_0502u32);
        let (fd1, fd2) = (v.open(), v.open());
        let sa = make_sa(2, own, 5000);

        assert_eq!(
            unsafe { pn_hz_vnet_bind(v.ptr, fd1, ptr::null(), 16, sub, own) },
            -EINVAL
        );
        assert_eq!(v.bind(fd1, &sa[..7], sub, own), -EINVAL);
        assert_eq!(
            v.bind(fd1, &make_sa(2, other, 5000), sub, own),
            -EADDRNOTAVAIL
        );
        assert_eq!(v.bind(fd1, &sa, sub, own), 0);
        assert_eq!(v.last_log(), "sock: Bind(0x100, 169.254.5.1:5000) -> 0");
        assert_eq!(v.bind(fd1, &sa, sub, own), -EINVAL);
        assert_eq!(v.bind(fd2, &make_sa(2, 0, 5000), sub, own), -EADDRINUSE);

        // Force ephemeral wrap at 65535 and collision with 49152.
        let fd3 = v.open();
        assert_eq!(v.bind(fd3, &make_sa(2, 0, 49152), sub, own), 0);
        unsafe { (*v.ptr).next_eph = 65535 };
        assert_eq!(v.bind(fd2, &make_sa(2, own, 0), sub, own), 0);
        let (mut got, mut gl) = ([0u8; 16], 16u32);
        assert_eq!(v.sockname(fd2, &mut got, &mut gl), 0);
        assert_eq!(sa_ip_port(got[..8].try_into().unwrap()), (own, 65535));

        // Next autobind wraps past 49152 (used by fd3) to 49153.
        let fd4 = v.open();
        assert_eq!(v.bind(fd4, &make_sa(2, 0, 0), sub, own), 0);
        gl = 16;
        assert_eq!(v.sockname(fd4, &mut got, &mut gl), 0);
        assert_eq!(u16::from_be_bytes([got[2], got[3]]), 49153);
    }

    #[test]
    fn sockopts_timeo_rounding_and_short_buffers() {
        let v = VnetGuard::new();
        let fd = v.open();
        let get_u32 = |opt| {
            let (mut b, mut l) = ([0u8; 4], 4u32);
            assert_eq!(v.getopt(fd, opt, &mut b, &mut l), 0);
            u32::from_ne_bytes(b)
        };
        assert_eq!(get_u32(V_SO_RCVBUF), V_BUF_DEFAULT);
        assert_eq!(get_u32(V_SO_SNDBUF), V_BUF_DEFAULT);
        assert_eq!((get_u32(V_SO_TYPE), get_u32(V_SO_ERROR)), (2, 0));

        assert_eq!(v.setopt(fd, V_SO_BROADCAST, &1u32.to_ne_bytes()), 0);
        let expect =
            "sock: SetSockOpt(0x100, level 0xffff, option 0x20, 4 bytes, 0x1): SO_BROADCAST";
        assert_eq!(v.last_log(), expect);
        let (mut big, mut bl) = ([0xAAu8; 8], 8u32);
        assert_eq!(v.getopt(fd, V_SO_BROADCAST, &mut big, &mut bl), 0);
        assert_eq!(
            (
                bl,
                u32::from_ne_bytes(big[..4].try_into().unwrap()),
                &big[4..]
            ),
            (4, 1, &[0; 4][..])
        );

        // SO_RCVTIMEO rounding: (usec + 999) / 1000.
        let mut tv = [0u8; 16];
        tv[..8].copy_from_slice(&1i64.to_ne_bytes());
        tv[8..].copy_from_slice(&1i64.to_ne_bytes());
        assert_eq!(v.setopt(fd, V_SO_RCVTIMEO, &tv), 0);
        let (mut out, mut tl) = ([0u8; 16], 16u32);
        assert_eq!(v.getopt(fd, V_SO_RCVTIMEO, &mut out, &mut tl), 0);
        let s0 = i64::from_ne_bytes(out[..8].try_into().unwrap());
        let u0 = i64::from_ne_bytes(out[8..].try_into().unwrap());
        assert_eq!((s0, u0), (1, 1000));

        // Negative timeval resets timeout to 0.
        tv[..8].copy_from_slice(&(-1i64).to_ne_bytes());
        tv[8..].copy_from_slice(&500i64.to_ne_bytes());
        assert_eq!(v.setopt(fd, V_SO_RCVTIMEO, &tv), 0);
        assert_eq!(v.getopt(fd, V_SO_RCVTIMEO, &mut out, &mut tl), 0);
        assert_eq!(out, [0u8; 16]);

        let mut zl = 0u32;
        assert_eq!(v.getopt(fd, V_SO_TYPE, &mut big, &mut zl), 0);
        assert_eq!(zl, 0);
    }

    #[test]
    fn fcntl_and_ioctl_semantics() {
        let v = VnetGuard::new();
        let fd = v.open();
        assert_eq!(v.fcntl(fd, V_F_GETFL, 0), 2);
        assert_eq!(v.fcntl(fd, V_F_SETFL, V_O_NONBLOCK), 0);
        assert_eq!(v.last_log(), "sock: Fcntl(0x100, F_SETFL, 0x800)");
        assert_eq!(v.fcntl(fd, V_F_GETFL, 0), 2 | V_O_NONBLOCK);
        assert_eq!(v.fcntl(fd, V_F_SETFL, 2 | V_O_NONBLOCK_BSD), 0);
        assert_eq!(v.fcntl(fd, V_F_GETFL, 0), 2 | V_O_NONBLOCK_BSD);
        assert_eq!(v.fcntl(fd, V_F_SETFL, 2), 0);
        assert_eq!(v.fcntl(fd, V_F_GETFL, 0), 2);

        let (mut on, mut avail) = (1i32, -1i32);
        assert_eq!(v.ioctl(fd, V_FIONBIO, &mut on), 0);
        assert_eq!(v.fcntl(fd, V_F_GETFL, 0), 2 | V_O_NONBLOCK);
        assert_eq!(v.ioctl(fd, V_FIONREAD, &mut avail), 0);
        assert_eq!(avail, 0);
        assert_eq!(v.ioctl(fd, 0x1234_5678, &mut avail), -ENOTTY);
    }

    #[test]
    fn connect_disconnect_peer_filtering_and_sendto_prep() {
        let v = VnetGuard::new();
        let (sub, peer_ip, self_ip) = (0xA9FE_0700u32, 0xA9FE_0701u32, 0xA9FE_0702u32);
        let fd = v.open();
        let (mut peer, mut pl, mut t) = ([0u8; 16], 16u32, PnCoopSendTarget::default());

        assert_eq!(v.peername(fd, &mut peer, &mut pl), -ENOTCONN);
        assert_eq!(
            v.sendto(fd, sub, b"x", None, &mut t),
            -i64::from(EDESTADDRREQ)
        );
        let over = (PN_VNET_DGRAM_MAX + 1) as u64;
        assert_eq!(
            unsafe {
                pn_hz_vnet_sendto_prep(
                    v.ptr,
                    fd,
                    true,
                    sub,
                    ptr::null(),
                    over,
                    ptr::null(),
                    0,
                    &mut t,
                )
            },
            -i64::from(EMSGSIZE)
        );

        let sa = make_sa(2, peer_ip, 5000);
        assert_eq!(v.connect(fd, &sa), 0);
        assert_eq!(v.last_log(), "sock: Connect(0x100, 169.254.7.1:5000)");
        pl = 16;
        assert_eq!(v.peername(fd, &mut peer, &mut pl), 0);
        assert_eq!(&peer[2..8], &sa[2..8]);

        assert_eq!(v.sendto(fd, sub, b"hi", None, &mut t), 2);
        assert_eq!((t.src_port, t.dst_ip, t.dst_port), (49152, peer_ip, 5000));
        assert_eq!(
            v.last_log(),
            "sock: send #0 on 0x100, 2 bytes to 169.254.7.1:5000: 6869"
        );

        let outside = make_sa(2, 0x0808_0808, 5000);
        assert_eq!(
            v.sendto(fd, sub, b"hi", Some(&outside), &mut t),
            -i64::from(ENETUNREACH)
        );
        assert_eq!(
            v.last_log(),
            "sock: SendTo(0x100, 2 bytes, 8.8.8.8:5000) -> -51"
        );

        let bc = make_sa(2, 0xFFFF_FFFF, 5000);
        assert_eq!(v.sendto(fd, sub, b"\xDE\xAD", Some(&bc), &mut t), 2);
        let expect_bc = "sock: broadcast #0 on 0x100, 2 bytes to 255.255.255.255:5000 (SO_BROADCAST not set): dead";
        assert_eq!(v.last_log(), expect_bc);

        // Connected socket filters out non-peer sources.
        v.deliver(peer_ip, 5001, self_ip, 49152, b"nope");
        v.deliver(peer_ip, 5000, self_ip, 49152, b"yes");
        let expect_dl = "sock: delivered #0 to 0x100: 3 bytes from 169.254.7.1:5000 to 169.254.7.2:49152: 796573";
        assert_eq!(v.last_log(), expect_dl);
        let (mut buf, mut tm) = ([0u8; 8], 0i64);
        assert_eq!(v.recv(fd, true, &mut buf, V_MSG_DONTWAIT, &mut tm), 3);
        assert_eq!(&buf[..3], b"yes");
        assert_eq!(
            v.recv(fd, true, &mut buf, V_MSG_DONTWAIT, &mut tm),
            -i64::from(EAGAIN)
        );

        assert_eq!(v.connect(fd, &make_sa(0, 0, 0)), 0);
        assert_eq!(v.peername(fd, &mut peer, &mut pl), -ENOTCONN);
    }

    #[test]
    fn recv_peek_trunc_zero_len_wait_and_queue_overflow() {
        let v = VnetGuard::new();
        let (sub, src, dst) = (0xA9FE_0900u32, 0xA9FE_0901u32, 0xA9FE_0902u32);
        let fd = v.open();
        let sa = make_sa(2, 0, 6000);
        assert_eq!(v.bind(fd, &sa, sub, dst), 0);
        let mut tv = [0u8; 16];
        tv[8..].copy_from_slice(&200_000i64.to_ne_bytes());
        assert_eq!(v.setopt(fd, V_SO_RCVTIMEO, &tv), 0);

        let mut tm = 0i64;
        let (nil, nl) = (ptr::null_mut(), ptr::null_mut());
        unsafe {
            assert_eq!(
                pn_hz_vnet_recvfrom_try(v.ptr, fd, true, nil, 0, 0, nil, nl, &mut tm),
                PN_VNET_WAIT
            );
            assert_eq!(tm, 200);
            assert_eq!(
                pn_hz_vnet_recvfrom_try(v.ptr, fd, false, nil, 0, 0, nil, nl, &mut tm),
                -i64::from(EAGAIN)
            );
        }

        for i in 0..(PN_VNET_QUEUE_MAX + 2) {
            v.deliver(src, 7000, dst, 6000, &(i as u16).to_be_bytes());
        }
        assert_eq!(unsafe { (*v.ptr).get(fd).unwrap().drops }, 2);

        let (mut small, mut from, mut fl) = ([0u8; 1], [0u8; 16], 16u32);
        let flags = V_MSG_PEEK | V_MSG_TRUNC;
        let r = unsafe {
            pn_hz_vnet_recvfrom_try(
                v.ptr,
                fd,
                true,
                small.as_mut_ptr().cast(),
                1,
                flags,
                from.as_mut_ptr().cast(),
                &mut fl,
                &mut tm,
            )
        };
        assert_eq!(
            (r, small[0], u16::from_be_bytes([from[2], from[3]])),
            (2, 0, 7000)
        );
        let mut two = [0u8; 2];
        assert_eq!(v.recv(fd, true, &mut two, 0, &mut tm), 2);
        assert_eq!(u16::from_be_bytes(two), 2);

        // Zero-length datagram with NULL buf is sound.
        let v2 = VnetGuard::new();
        let fd2 = v2.open();
        assert_eq!(v2.bind(fd2, &sa, sub, dst), 0);
        unsafe {
            pn_hz_vnet_deliver(v2.ptr, src, 7000, dst, 6000, ptr::null(), 0);
            assert_eq!(
                pn_hz_vnet_recvfrom_try(v2.ptr, fd2, true, nil, 0, 0, nil, nl, &mut tm),
                0
            );
        }
    }

    #[test]
    fn poll_and_select_once_semantics() {
        let v = VnetGuard::new();
        let sub = 0xA9FE_0300u32;
        let fd = v.open();
        assert_eq!(v.bind(fd, &make_sa(2, 0, 8000), sub, sub | 1), 0);

        let mut pfds = [
            PnCoopPollFd {
                fd,
                events: POLLIN | POLLRDNORM | POLLOUT,
                revents: 0,
            },
            PnCoopPollFd {
                fd: -1,
                events: POLLIN,
                revents: 0x77,
            },
            PnCoopPollFd {
                fd: 0x105,
                events: POLLIN,
                revents: 0,
            },
        ];
        assert_eq!(
            unsafe { pn_hz_vnet_poll_once(v.ptr, pfds.as_mut_ptr(), 3) },
            2
        );
        assert_eq!(
            (pfds[0].revents, pfds[1].revents, pfds[2].revents),
            (POLLOUT, 0, POLLNVAL)
        );

        v.deliver(sub | 2, 9000, sub | 1, 8000, b"ok");
        assert_eq!(
            unsafe { pn_hz_vnet_poll_once(v.ptr, pfds.as_mut_ptr(), 1) },
            1
        );
        assert_eq!(pfds[0].revents, POLLIN | POLLRDNORM | POLLOUT);

        let (mut rd_i, mut wr_i, mut ex_i) = ([0u64; 16], [0u64; 16], [0u64; 16]);
        let (mut rd_o, mut wr_o, mut ex_o) = ([0u64; 16], [0u64; 16], [0u64; 16]);
        let (word, bit) = ((fd >> 6) as usize, 1u64 << (fd & 63));
        (rd_i[word], wr_i[word], ex_i[word]) = (bit, bit, bit);
        let r = unsafe {
            pn_hz_vnet_select_once(
                v.ptr,
                fd + 1,
                rd_i.as_ptr(),
                wr_i.as_ptr(),
                ex_i.as_ptr(),
                rd_o.as_mut_ptr(),
                wr_o.as_mut_ptr(),
                ex_o.as_mut_ptr(),
            )
        };
        assert_eq!((r, rd_o[word], wr_o[word], ex_o[word]), (2, bit, bit, 0));

        rd_i[0] |= 1;
        let (n0, n1) = (ptr::null(), ptr::null_mut());
        unsafe {
            assert_eq!(
                pn_hz_vnet_select_once(
                    v.ptr,
                    fd + 1,
                    rd_i.as_ptr(),
                    n0,
                    n0,
                    rd_o.as_mut_ptr(),
                    n1,
                    n1
                ),
                -EBADF
            );
            assert_eq!(
                pn_hz_vnet_select_once(v.ptr, -1, n0, n0, n0, n1, n1, n1),
                -EINVAL
            );
        }
    }

    #[test]
    fn deliver_hex_preview_truncates_at_192_bytes() {
        let v = VnetGuard::new();
        let sub = 0xA9FE_0400u32;
        let fd = v.open();
        assert_eq!(v.bind(fd, &make_sa(2, 0, 7777), sub, sub | 1), 0);
        v.deliver(sub | 2, 7778, sub | 1, 7777, &[0xABu8; 250]);
        let pfx =
            "sock: delivered #0 to 0x100: 250 bytes from 169.254.4.2:7778 to 169.254.4.1:7777: ";
        assert!(
            v.last_log().starts_with(pfx),
            "unexpected log: {}",
            v.last_log()
        );
        let hex = &v.last_log()[pfx.len()..];
        assert_eq!(hex.len(), HEX_PREVIEW_MAX * 2);
        assert!(hex.bytes().all(|b| b == b'a' || b == b'b'));
    }
}
