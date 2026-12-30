// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The `nn::socket` calls on the virtual network: the game's UDP sockets on 169.254.S.0/24, descriptors 0x100 and up, per node.
//!
//! FreeBSD values throughout (Horizon's); results are 0 or more, or -errno. No host port is used: Bind only records the port, so
//! instances on one machine all bind the game's. A datagram to a station's address, the host's, 169.254.S.255 or 255.255.255.255 enters
//! the star ([`State::route`]); broadcasts reach every other node and never the sender. Anything outside the /24 is unreachable, so the
//! game reaches only session members. The socket table is [`crate::local::vnet`]'s; here are the lock, the waits and the routing.

use std::ffi::{c_int, c_void};
use std::ptr::{null_mut, slice_from_raw_parts};

use super::plat::now_ms;
use super::wire::Route;
use super::{CoopNode, State};
use crate::local::vnet::*;

const EINVAL: c_int = 22;
const EAGAIN: i64 = 35;
const ENETDOWN: c_int = 50;

impl State {
    /// The node's table for one of vnet's calls; null before the first socket.
    fn table(&mut self) -> *mut PnCoopVnet {
        self.vnet.as_mut().map_or(null_mut(), |v| &raw mut **v)
    }
}

/// When a wait of `ms` ends; a negative one takes 100 ms, as the host's idle wait.
fn deadline(ms: c_int) -> i64 {
    now_ms() + if ms < 0 { 100 } else { i64::from(ms) }
}

/// Whether `fd` is an open virtual socket.
///
/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_is(n: *const CoopNode, fd: c_int) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_is((*n).hold().table(), fd) }
}

/// Only AF_INET datagram sockets made while nn::ldn is initialized are virtual: -ENETDOWN for anything else.
///
/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_socket(
    n: *const CoopNode,
    family: c_int,
    kind: c_int,
    proto: c_int,
) -> c_int {
    if family != 2 || kind & 0xffff != 2 || (proto != 0 && proto != 17) {
        return -ENETDOWN;
    }
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    let on = s.ls != super::COOP_LS_NONE;
    if on && s.vnet.is_none() {
        // SAFETY: the log hook outlives the node, which owns the table; it comes as a box.
        s.vnet = Some(unsafe { Box::from_raw(pn_hz_vnet_new(s.hooks.log, s.hooks.user)) });
    }
    // SAFETY: the table under its lock
    unsafe { pn_hz_vnet_socket(s.table(), on, family, kind, proto) }
}

/// # Safety
/// `n` is a live node; `sa` is null or readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_bind(
    n: *const CoopNode,
    fd: c_int,
    sa: *const c_void,
    len: u32,
) -> c_int {
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    let (subnet, own) = (s.subnet, s.vip(s.self_id));
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_bind(s.table(), fd, sa, len, subnet, own) }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_close(n: *const CoopNode, fd: c_int) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_close((*n).hold().table(), fd) }
}

/// # Safety
/// `n` is a live node; `v` is null or readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_setsockopt(
    n: *const CoopNode,
    fd: c_int,
    level: c_int,
    opt: c_int,
    v: *const c_void,
    len: u32,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_setsockopt((*n).hold().table(), fd, level, opt, v, len) }
}

/// # Safety
/// `n` is a live node; `v` and `len` are null, or `v` is writable for `*len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_getsockopt(
    n: *const CoopNode,
    fd: c_int,
    level: c_int,
    opt: c_int,
    v: *mut c_void,
    len: *mut u32,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_getsockopt((*n).hold().table(), fd, level, opt, v, len) }
}

/// # Safety
/// `n` is a live node; `sa` and `len` are null, or `sa` is writable for `*len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_getsockname(
    n: *const CoopNode,
    fd: c_int,
    sa: *mut c_void,
    len: *mut u32,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_getsockname((*n).hold().table(), fd, sa, len) }
}

/// The default destination (AF_UNSPEC: none); only its datagrams are received.
///
/// # Safety
/// `n` is a live node; `sa` is null or readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_connect(
    n: *const CoopNode,
    fd: c_int,
    sa: *const c_void,
    len: u32,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_connect((*n).hold().table(), fd, sa, len) }
}

/// # Safety
/// `n` is a live node; `sa` and `len` are null, or `sa` is writable for `*len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_getpeername(
    n: *const CoopNode,
    fd: c_int,
    sa: *mut c_void,
    len: *mut u32,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_getpeername((*n).hold().table(), fd, sa, len) }
}

/// FIONREAD (the next datagram's size) and FIONBIO.
///
/// # Safety
/// `n` is a live node; `data` is null or an int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_ioctl(
    n: *const CoopNode,
    fd: c_int,
    request: u32,
    data: *mut c_void,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_ioctl((*n).hold().table(), fd, request, data) }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_fcntl(
    n: *const CoopNode,
    fd: c_int,
    cmd: c_int,
    v: c_int,
) -> c_int {
    // SAFETY: the caller's; the table under its lock
    unsafe { pn_hz_vnet_fcntl((*n).hold().table(), fd, cmd, v) }
}

/// # Safety
/// `n` is a live node; `buf` is readable for `len` bytes, `sa` is null or readable for `salen`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_sendto(
    n: *const CoopNode,
    fd: c_int,
    buf: *const c_void,
    len: u64,
    _flags: c_int,
    sa: *const c_void,
    salen: u32,
) -> i64 {
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    let (ready, subnet) = (s.on_network(), s.subnet);
    let mut to = PnCoopSendTarget::default();
    // SAFETY: the caller's; the table under its lock
    let r = unsafe {
        pn_hz_vnet_sendto_prep(s.table(), fd, ready, subnet, buf, len, sa, salen, &mut to)
    };
    if r >= 0 {
        let from = s.self_id;
        let route = Route {
            src_ip: s.vip(from),
            src_port: to.src_port,
            dst_ip: to.dst_ip,
            dst_port: to.dst_port,
        };
        let payload: &[u8] = if len == 0 || buf.is_null() {
            &[]
        } else {
            // SAFETY: the caller's; vnet refuses more than 4,096 bytes
            unsafe { &*slice_from_raw_parts(buf.cast(), len as usize) }
        };
        s.route(from, route, payload);
    }
    r
}

/// # Safety
/// `n` is a live node; `buf` is writable for `len` bytes; `sa` and `salen` are null, or `sa` is writable for `*salen`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_recvfrom(
    n: *const CoopNode,
    fd: c_int,
    buf: *mut c_void,
    len: u64,
    flags: c_int,
    sa: *mut c_void,
    salen: *mut u32,
) -> i64 {
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    let mut until = None; // SO_RCVTIMEO's end for a blocking read
    loop {
        let on = s.io_on;
        let mut timeout = 0;
        // SAFETY: the caller's; the table under its lock
        let r = unsafe {
            let t = &mut timeout;
            pn_hz_vnet_recvfrom_try(s.table(), fd, on, buf, len, flags, sa, salen, t)
        };
        if r != PN_VNET_WAIT {
            return r;
        }
        if timeout != 0 && until.is_none() {
            until = Some(now_ms().saturating_add(timeout));
        }
        if until.is_some_and(|until| now_ms() >= until) {
            return -EAGAIN; // as BSD: the timeout ends a blocking read with EAGAIN
        }
        s.wait(1_000_000); // a blocking socket: wait for data, 1 ms at a time
    }
}

/// Poll over virtual descriptors only (negative ones are ignored): POLLIN when a datagram is queued, POLLOUT always. Waits up to
/// `timeout_ms` (negative: 100 ms) through the sleep hook. The ready count, or -errno.
///
/// # Safety
/// `n` is a live node; `fds` has `nfds` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_poll(
    n: *const CoopNode,
    fds: *mut PnCoopPollFd,
    nfds: u64,
    timeout_ms: c_int,
) -> c_int {
    let until = deadline(timeout_ms);
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    loop {
        // SAFETY: the caller's; the table under its lock
        let ready = unsafe { pn_hz_vnet_poll_once(s.table(), fds, nfds) };
        if ready != 0 || now_ms() >= until {
            return ready;
        }
        s.wait(1_000_000);
    }
}

/// Select over Horizon's fd_set (1024 bits as u64 words); every descriptor set must be virtual. Rewrites the sets to the ready ones.
///
/// # Safety
/// `n` is a live node; each set is null or has `(min(nfds, 1024) + 63) / 64` words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_vnet_select(
    n: *const CoopNode,
    nfds: c_int,
    rd: *mut u64,
    wr: *mut u64,
    ex: *mut u64,
    timeout_ms: c_int,
) -> c_int {
    if nfds < 0 {
        return -EINVAL;
    }
    let nfds = nfds.min(1024);
    let words = (nfds as usize).div_ceil(64);
    let sets = [rd, wr, ex];
    let (mut asked, mut ready) = ([[0u64; 16]; 3], [[0u64; 16]; 3]);
    for (to, from) in asked
        .iter_mut()
        .zip(sets)
        .filter(|(_, from)| !from.is_null())
    {
        // SAFETY: the caller's; at most 16 words
        unsafe { to.as_mut_ptr().copy_from_nonoverlapping(from, words) };
    }
    let given = |k: usize| {
        if sets[k].is_null() {
            std::ptr::null()
        } else {
            asked[k].as_ptr()
        }
    };
    let until = deadline(timeout_ms);
    // SAFETY: the caller's
    let mut s = unsafe { &*n }.hold();
    loop {
        let [r, w, e] = &mut ready;
        let (r, w, e) = (r.as_mut_ptr(), w.as_mut_ptr(), e.as_mut_ptr());
        // SAFETY: six sets of 16 words; the table under its lock
        let k = unsafe {
            pn_hz_vnet_select_once(s.table(), nfds, given(0), given(1), given(2), r, w, e)
        };
        if k < 0 {
            return k;
        }
        if k > 0 || now_ms() >= until {
            for (from, to) in ready.iter().zip(sets).filter(|(_, to)| !to.is_null()) {
                // SAFETY: the caller's; at most 16 words
                unsafe { to.copy_from_nonoverlapping(from.as_ptr(), words) };
            }
            return k;
        }
        s.wait(1_000_000);
    }
}
