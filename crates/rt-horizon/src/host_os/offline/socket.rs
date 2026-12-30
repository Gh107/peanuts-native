// SPDX-License-Identifier: GPL-3.0-only
//! nn::socket. Offline: initialization succeeds (the network library's global init depends on it), every later operation fails with ENETDOWN.
//! With a co-op node its virtual datagram sockets answer, and with `DM_NET_LOOPBACK` the game's own UDP sockets inside the process
//! ([`crate::udp_local`]).
//!
//! `PLAIN` are the overloads with sockaddr and int arguments (SDK 4's Select, SDK 11's, Big Brain Academy: Brain vs. Brain, through Pia): what
//! fails offline leaves the shared error code alone there. The others are [`super::super::net`]'s.

use super::super::coop::{Node, dm_coop_node, dm_coop_ret, dm_coop_vfd};
use super::super::net::wait::{answer, dm_sk_geterr, set_errors, udp_open, udp_receive, udp_send};
use crate::eventfd::PN_SK_NONE;
use crate::udp_local::{
    pn_hz_udp_bind, pn_hz_udp_connect, pn_hz_udp_fcntl, pn_hz_udp_getsockopt, pn_hz_udp_ioctl,
    pn_hz_udp_name, pn_hz_udp_setsockopt, pn_hz_udp_shutdown, pn_hz_udp_used,
};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};

/// ENETDOWN as Linux and Horizon number it, with a co-op node only, and FreeBSD's without one.
const NET_DOWN: c_int = 100;
const NET_DOWN_OFFLINE: c_int = 50;
const EAI_FAIL: c_int = 4;

type Data = *const c_void;
type Out = *mut c_void;

unsafe extern "C" {
    // pn_multiplayer.h
    fn coop_vnet_socket(node: Node, family: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn coop_vnet_bind(node: Node, fd: c_int, address: Data, len: u32) -> c_int;
    fn coop_vnet_connect(node: Node, fd: c_int, address: Data, len: u32) -> c_int;
    fn coop_vnet_getsockname(node: Node, fd: c_int, address: Out, len: *mut u32) -> c_int;
    fn coop_vnet_getsockopt(
        node: Node,
        fd: c_int,
        level: c_int,
        option: c_int,
        value: Out,
        len: *mut u32,
    ) -> c_int;
    fn coop_vnet_setsockopt(
        node: Node,
        fd: c_int,
        level: c_int,
        option: c_int,
        value: Data,
        len: u32,
    ) -> c_int;
    fn coop_vnet_fcntl(node: Node, fd: c_int, command: c_int, value: c_int) -> c_int;
    fn coop_vnet_ioctl(node: Node, fd: c_int, request: u32, data: Out) -> c_int;
    fn coop_vnet_sendto(
        node: Node,
        fd: c_int,
        data: Data,
        n: u64,
        flags: c_int,
        to: Data,
        len: u32,
    ) -> i64;
    fn coop_vnet_recvfrom(
        node: Node,
        fd: c_int,
        to: Out,
        n: u64,
        flags: c_int,
        from: Out,
        len: *mut u32,
    ) -> i64;
}

/// The answer of the game's own UDP sockets. Without any, offline: -1, and for a plain overload only with a co-op node the shared error code.
fn own<const PLAIN: bool>(result: i64) -> i64 {
    if !PLAIN || result != PN_SK_NONE || pn_hz_udp_used() {
        return answer(result);
    }
    if !dm_coop_node().is_null() {
        set_errors(NET_DOWN);
    }
    -1
}

/// The co-op module's answer for one of its virtual sockets, else the process's own.
pub fn on<const PLAIN: bool>(
    fd: c_int,
    coop: impl FnOnce(Node) -> i64,
    local: impl FnOnce() -> i64,
) -> i64 {
    if dm_coop_vfd(fd) != 0 {
        dm_coop_ret(coop(dm_coop_node())).into()
    } else {
        own::<PLAIN>(local())
    }
}

/// With a co-op node, or once the game has a local UDP socket, the shared error code; offline the legacy one, eventfds included.
pub extern "C" fn last_errno() -> c_int {
    if !dm_coop_node().is_null() || pn_hz_udp_used() {
        dm_sk_geterr()
    } else {
        NET_DOWN_OFFLINE
    }
}

pub extern "C" fn socket<const PLAIN: bool>(family: c_int, kind: c_int, protocol: c_int) -> c_int {
    let node = dm_coop_node();
    if !node.is_null() {
        // SAFETY: a live node.
        return dm_coop_ret(unsafe { coop_vnet_socket(node, family, kind, protocol) }.into());
    }
    own::<PLAIN>(udp_open(family, kind, protocol)) as c_int
}

pub extern "C" fn shutdown<const PLAIN: bool>(fd: c_int) -> c_int {
    on::<PLAIN>(fd, |_| 0, || pn_hz_udp_shutdown(fd)) as c_int
}

pub unsafe extern "C" fn bind<const PLAIN: bool>(fd: c_int, address: Data, len: u32) -> c_int {
    // SAFETY: a live node, and the game's address.
    let coop = |node| unsafe { coop_vnet_bind(node, fd, address, len) }.into();
    // SAFETY: as above.
    on::<PLAIN>(fd, coop, || unsafe { pn_hz_udp_bind(fd, address, len) }) as c_int
}

/// A co-op datagram socket's default destination.
pub unsafe extern "C" fn connect<const PLAIN: bool>(fd: c_int, address: Data, len: u32) -> c_int {
    // SAFETY: a live node, and the game's address.
    let coop = |node| unsafe { coop_vnet_connect(node, fd, address, len) }.into();
    // SAFETY: as above.
    on::<PLAIN>(fd, coop, || unsafe { pn_hz_udp_connect(fd, address, len) }) as c_int
}

pub extern "C" fn accept() -> c_int {
    own::<true>(PN_SK_NONE) as c_int
}

pub unsafe extern "C" fn send_to<const PLAIN: bool>(
    fd: c_int,
    data: Data,
    n: u64,
    flags: c_int,
    to: Data,
    len: u32,
) -> i64 {
    // SAFETY: a live node, and the game's buffer and address.
    let coop = |node| unsafe { coop_vnet_sendto(node, fd, data, n, flags, to, len) };
    // SAFETY: as above.
    on::<PLAIN>(fd, coop, || unsafe { udp_send(fd, data, n, to, len) })
}

pub unsafe extern "C" fn send<const PLAIN: bool>(
    fd: c_int,
    data: Data,
    n: u64,
    flags: c_int,
) -> i64 {
    // SAFETY: the game's buffer, and no address.
    unsafe { send_to::<PLAIN>(fd, data, n, flags, null(), 0) }
}

/// # Safety
/// The game's buffer, and its address or null.
pub unsafe fn take<const PLAIN: bool>(
    fd: c_int,
    to: Out,
    n: u64,
    flags: c_int,
    from: Out,
    len: *mut u32,
) -> i64 {
    // SAFETY: a live node, and the game's buffer and address.
    let coop = |node| unsafe { coop_vnet_recvfrom(node, fd, to, n, flags, from, len) };
    // SAFETY: as above.
    on::<PLAIN>(fd, coop, || unsafe {
        udp_receive(fd, to, n, flags, from, len)
    })
}

pub unsafe extern "C" fn receive_from(
    fd: c_int,
    to: Out,
    n: u64,
    flags: c_int,
    from: Out,
    len: *mut u32,
) -> i64 {
    // SAFETY: the game's buffer and address.
    unsafe { take::<true>(fd, to, n, flags, from, len) }
}

pub unsafe extern "C" fn receive(fd: c_int, to: Out, n: u64, flags: c_int) -> i64 {
    // SAFETY: the game's buffer, and no address.
    unsafe { take::<true>(fd, to, n, flags, null_mut(), null_mut()) }
}

pub unsafe extern "C" fn socket_name<const PLAIN: bool>(
    fd: c_int,
    address: Out,
    len: *mut u32,
) -> c_int {
    // SAFETY: a live node, and the game's address.
    let coop = |node| unsafe { coop_vnet_getsockname(node, fd, address, len) }.into();
    // SAFETY: as above.
    let local = || unsafe { pn_hz_udp_name(fd, address, len, false) };
    on::<PLAIN>(fd, coop, local) as c_int
}

pub unsafe extern "C" fn get_option<const PLAIN: bool>(
    fd: c_int,
    level: c_int,
    option: c_int,
    value: Out,
    len: *mut u32,
) -> c_int {
    // SAFETY: a live node, and the game's value.
    let coop = |node| unsafe { coop_vnet_getsockopt(node, fd, level, option, value, len) }.into();
    // SAFETY: as above.
    let local = || unsafe { pn_hz_udp_getsockopt(fd, level, option, value, len) };
    on::<PLAIN>(fd, coop, local) as c_int
}

pub unsafe extern "C" fn set_option<const PLAIN: bool>(
    fd: c_int,
    level: c_int,
    option: c_int,
    value: Data,
    len: u32,
) -> c_int {
    // SAFETY: a live node, and the game's value.
    let coop = |node| unsafe { coop_vnet_setsockopt(node, fd, level, option, value, len) }.into();
    // SAFETY: as above.
    let local = || unsafe { pn_hz_udp_setsockopt(fd, level, option, value, len) };
    on::<PLAIN>(fd, coop, local) as c_int
}

/// Variadic on the Switch, where the third argument comes in its register all the same.
pub extern "C" fn control(fd: c_int, command: c_int, value: i64) -> c_int {
    // SAFETY: a live node.
    let coop = |node| unsafe { coop_vnet_fcntl(node, fd, command, value as c_int) }.into();
    on::<true>(fd, coop, || pn_hz_udp_fcntl(fd, command, value)) as c_int
}

/// FIONREAD (the next datagram's size; Unreal Engine's socket layer asks it before it reads) and FIONBIO.
pub unsafe extern "C" fn ioctl(fd: c_int, request: u32, data: Out) -> c_int {
    // SAFETY: a live node, and the game's data.
    let coop = |node| unsafe { coop_vnet_ioctl(node, fd, request, data) }.into();
    // SAFETY: as above.
    let local = || unsafe { pn_hz_udp_ioctl(fd, request, data) };
    on::<true>(fd, coop, local) as c_int
}

/// Name resolution, also the C interface's, whose form with resolver options has them after the result.
pub unsafe extern "C" fn resolve(_host: Data, _service: Data, _hint: Data, out: *mut Out) -> c_int {
    // SAFETY: the game's result or null.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = null_mut();
    }
    EAI_FAIL
}

pub extern "C" fn resolver_error() -> *const c_char {
    c"network unavailable".as_ptr()
}

// ---------- The C interface (nnsocket*) ----------

pub extern "C" fn failed() -> c_int {
    -1
}

/// A co-op datagram socket succeeds, as nn::socket::Shutdown.
pub extern "C" fn c_shutdown(fd: c_int) -> c_int {
    if dm_coop_vfd(fd) != 0 { 0 } else { -1 }
}
