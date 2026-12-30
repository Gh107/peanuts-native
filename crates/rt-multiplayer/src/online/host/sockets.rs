// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's sockets on Android's: the descriptors, and `nn::socket`'s calls but Poll and Select ([`super::poll`]).
//!
//! Android's socket behind a game's is always non-blocking. Whether the game's blocks, and its receive and send timeouts, are kept
//! here, and a call that blocks waits for the socket in [`super::wait`]'s slices, so no thread ever blocks in Android's calls.
//!
//! The game's descriptors are 3 to 511, below the host's eventfds (512 to 575) and beside local wireless over IP's virtual sockets
//! ([`PN_VNET_FD_BASE`]), which are never handed out here, so each call tells the kinds apart by number. With both on, a datagram
//! socket the game makes while its LDN is open (an access point or a station, or after `SetLocalNetworkMode(true)`) is a virtual one,
//! as it is without online play; every other is Android's, on the internet. A game is in one of the two modes at a time: its local
//! play opens the LDN before it makes its sockets and closes it after.

use std::cell::Cell;
use std::ffi::{CStr, c_int, c_void};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, Ordering::SeqCst,
};

use libc::{
    EAGAIN, EBADF, EINPROGRESS, EINVAL, ENETDOWN, MSG_DONTWAIT, MSG_NOSIGNAL, POLLIN, POLLOUT,
    SOCK_CLOEXEC, SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM, sockaddr, sockaddr_in, sockaddr_storage,
    socklen_t,
};
use rt_config::log::{Hex, log};

use super::resolver::{log_ip, redirected_host};
use super::{Deadline, errno, error_text, first_times, guest_sym, lock, place, trace, wait_fd};
use crate::local::node::sockets as vnet;
use crate::local::node::{
    COOP_LS_AP, COOP_LS_AP_CREATED, COOP_LS_INITIALIZED, COOP_LS_STATION,
    COOP_LS_STATION_CONNECTED, CoopNode, calls::coop_ldn_state,
};
use crate::local::vnet::{PN_VNET_FD_BASE, PN_VNET_FD_MAX};
use crate::online::force::pn_upstream;
use crate::online::net::*;

unsafe extern "C" {
    // rt-horizon host_os/coop.rs: the node (null while DM_COOP is off), whether a descriptor is one of its open sockets, and a result of
    // its calls (FreeBSD's -errno) as -1 with the thread's socket error, Linux's number
    safe fn dm_coop_node() -> *const c_void;
    safe fn dm_coop_vfd(fd: c_int) -> c_int;
    safe fn dm_coop_ret(result: i64) -> c_int;
    /// `rt-horizon` `host_os/net/wait.rs`: the thread's socket error, as the offline calls set it.
    safe fn dm_sk_geterr() -> c_int;
}

// ---------- error numbers: Android's are the guest's (Linux's numbering) ----------

thread_local! {
    /// `nn::socket::GetLastErrno`.
    static ERROR: Cell<c_int> = const { Cell::new(0) };
    /// The game's call site of the entry being traced; only some entries set it.
    static CALLER: Cell<usize> = const { Cell::new(0) };
}

pub(super) extern "C" fn last_error() -> c_int {
    ERROR.get()
}

pub(super) extern "C" fn set_last_error(error: c_int) {
    ERROR.set(error);
}

pub(super) fn called_from(site: usize) {
    CALLER.set(site);
}

pub(super) fn caller() -> String {
    place(CALLER.get())
}

/// The error of a call for its trace line, 0 when it did not fail.
pub(super) fn error_of(result: i64) -> c_int {
    if result < 0 { ERROR.get() } else { 0 }
}

/// Sets the thread's socket error and the game's own `errno`, which gRPC reads. `at` is the call, for the log.
pub(super) fn set_error(error: c_int, at: &str) {
    type Location = unsafe extern "C" fn() -> *mut c_int;
    static LOCATION: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    ERROR.set(error);
    let mut location = LOCATION.load(SeqCst);
    if location.is_null() {
        // SAFETY: a literal.
        location = unsafe { guest_sym(c"__errno_location".as_ptr()) };
        LOCATION.store(location, SeqCst);
    }
    if !location.is_null() {
        // SAFETY: the C library's function of that name; it gives the thread's errno.
        unsafe { *std::mem::transmute::<*mut c_void, Location>(location)() = error };
    }
    if error != EAGAIN && error != EINPROGRESS && first_times!(64) {
        log(format_args!(
            "online: {at} failed: {} ({error})",
            error_text(error)
        ));
    }
}

/// -1, with the error set.
pub(super) fn fail(error: c_int, at: &str) -> c_int {
    set_error(error, at);
    -1
}

// ---------- descriptors: the game's numbers to Android's ----------

const FIRST: c_int = 3;
pub(super) const MAX: usize = 512;

struct Slot {
    /// Android's descriptor + 1; 0 when the number is free.
    host: AtomicI32,
    sent: AtomicU64,
    received: AtomicU64,
    /// The game's socket is non-blocking (`O_NONBLOCK`, `SOCK_NONBLOCK`).
    nonblocking: AtomicBool,
    stream: AtomicBool,
    /// `SO_RCVTIMEO` and `SO_SNDTIMEO` in ms; 0 waits for good.
    receive_ms: AtomicI64,
    send_ms: AtomicI64,
}

static SLOTS: [Slot; MAX] = [const {
    Slot {
        host: AtomicI32::new(0),
        sent: AtomicU64::new(0),
        received: AtomicU64::new(0),
        nonblocking: AtomicBool::new(false),
        stream: AtomicBool::new(false),
        receive_ms: AtomicI64::new(0),
        send_ms: AtomicI64::new(0),
    }
}; MAX];

/// The calls in flight on a slot, and Android's socket (+ 1) that the last of them closes.
///
/// A call on a game's socket holds its slot while it runs ([`Held`]). A Close that comes meanwhile frees the game's number at once
/// but only shuts Android's socket down: the calls in flight wake at its end, and the last of them closes it. Until then neither the
/// slot nor Android's number is handed out again, so a call that was waiting never reads or writes a socket that took the same
/// number (on Horizon, Close cancels the waiting call).
#[derive(Clone, Copy)]
struct Use {
    calls: u32,
    dead: c_int,
}
static USES: Mutex<[Use; MAX]> = Mutex::new([Use { calls: 0, dead: 0 }; MAX]);

/// The game's connects that failed this run, for the Online card.
static CONNECT_FAILED: AtomicU32 = AtomicU32::new(0);

pub(super) fn connect_failed() -> u32 {
    CONNECT_FAILED.load(SeqCst)
}

fn slot(g: c_int) -> &'static Slot {
    &SLOTS[g as usize]
}

/// Takes Android's new socket `h` in; it closes it when every number is taken.
fn new_fd(h: c_int, nonblocking: bool, stream: bool) -> c_int {
    let uses = lock(&USES);
    let on_the_internet =
        |g: &c_int| !(PN_VNET_FD_BASE..PN_VNET_FD_BASE + PN_VNET_FD_MAX as c_int).contains(g);
    for g in (FIRST..MAX as c_int).filter(on_the_internet) {
        let s = slot(g);
        let held = uses[g as usize];
        if s.host.load(SeqCst) == 0 && held.calls == 0 && held.dead == 0 {
            s.sent.store(0, SeqCst);
            s.received.store(0, SeqCst);
            s.nonblocking.store(nonblocking, SeqCst);
            s.stream.store(stream, SeqCst);
            s.receive_ms.store(0, SeqCst);
            s.send_ms.store(0, SeqCst);
            s.host.store(h + 1, SeqCst);
            return g;
        }
    }
    drop(uses);
    // SAFETY: a descriptor of ours that nobody else has.
    unsafe { libc::close(h) };
    log(format_args!(
        "[RED] online: more than {} sockets open",
        MAX as c_int - FIRST
    ));
    fail(libc::EMFILE, "fd_new")
}

/// Android's descriptor behind the game's socket, -1 when it is not one of ours.
pub(super) fn host_fd(g: c_int) -> c_int {
    if (FIRST..MAX as c_int).contains(&g) {
        slot(g).host.load(SeqCst) - 1
    } else {
        -1
    }
}

pub(super) fn is_nonblocking(g: c_int) -> bool {
    host_fd(g) >= 0 && slot(g).nonblocking.load(SeqCst)
}

/// A game's socket, held for one call.
pub(super) struct Held {
    pub(super) g: c_int,
    pub(super) host: c_int,
}

impl Held {
    pub(super) fn get(g: c_int) -> Option<Self> {
        let mut uses = lock(&USES);
        let host = host_fd(g);
        if host < 0 {
            return None;
        }
        uses[g as usize].calls += 1;
        Some(Self { g, host })
    }

    /// Whether the game closed the socket while this call waited on it.
    pub(super) fn gone(&self) -> bool {
        slot(self.g).host.load(SeqCst) != self.host + 1
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut uses = lock(&USES);
        let held = &mut uses[self.g as usize];
        held.calls -= 1;
        if held.calls != 0 || held.dead == 0 {
            return;
        }
        let dead = std::mem::take(&mut held.dead) - 1;
        drop(uses);
        // SAFETY: Close left it to the last call.
        unsafe { libc::close(dead) };
    }
}

// ---------- local wireless over IP beside online play ----------

fn node() -> *const CoopNode {
    dm_coop_node().cast()
}

/// `nn::nifm::SetLocalNetworkMode`.
pub(super) static LOCAL_MODE: AtomicBool = AtomicBool::new(false);

/// Whether the descriptor is one of the node's open sockets.
fn is_virtual(g: c_int) -> bool {
    host_fd(g) < 0 && dm_coop_vfd(g) != 0
}

/// What the node said: the error of a failed call is this thread's too.
fn virtual_result(result: i64) -> c_int {
    let result = dm_coop_ret(result);
    if result < 0 {
        ERROR.set(dm_sk_geterr());
    }
    result
}

/// The node's socket when the call is for one, `None` for Android's.
fn virtual_socket(family: c_int, kind: c_int, proto: c_int) -> Option<c_int> {
    let node = node();
    if node.is_null() || family != c_int::from(PN_ONET_AF_INET) || kind & 0xf != SOCK_DGRAM {
        return None;
    }
    // SAFETY: a live node, here and below.
    let state = unsafe { coop_ldn_state(node) };
    let open = matches!(
        state,
        COOP_LS_AP | COOP_LS_AP_CREATED | COOP_LS_STATION | COOP_LS_STATION_CONNECTED
    );
    if !open && !(state == COOP_LS_INITIALIZED && LOCAL_MODE.load(SeqCst)) {
        return None;
    }
    // SAFETY: as above.
    let made = unsafe { vnet::coop_vnet_socket(node, family, kind, proto) };
    let fd = virtual_result(made.into());
    if first_times!(16) {
        log(format_args!(
            "online: socket {fd} for local wireless over IP (the LDN is open, state {state})"
        ));
    }
    Some(fd)
}

// ---------- sockaddr ----------

/// The game's address as Android's.
///
/// # Safety
/// `address` is null or has `len` bytes.
unsafe fn address_in(address: *const c_void, len: u32) -> Result<sockaddr_in, c_int> {
    let (mut port, mut ip) = (0, 0);
    // SAFETY: the caller's.
    match unsafe { pn_mp_onet_sa_in(address, len, &mut port, &mut ip) } {
        PnOnetSaStatus::Ok => {}
        PnOnetSaStatus::InvalidLen => return Err(EINVAL),
        PnOnetSaStatus::UnsupportedFamily => return Err(libc::EAFNOSUPPORT),
    }
    // SAFETY: a structure of numbers.
    let mut to: sockaddr_in = unsafe { zeroed() };
    to.sin_family = libc::AF_INET as _;
    to.sin_port = port;
    to.sin_addr.s_addr = ip;
    Ok(to)
}

/// Android's address as the game's; one that is no IPv4 address becomes none.
///
/// # Safety
/// `address` and `len` are null, or `address` has room for `*len` bytes.
unsafe fn address_out(from: &sockaddr_storage, address: *mut c_void, len: *mut u32) {
    let ipv4 = c_int::from(from.ss_family) == libc::AF_INET;
    // SAFETY: any storage is a sockaddr_in's bytes; the game's room.
    unsafe {
        let from = &*(&raw const *from).cast::<sockaddr_in>();
        pn_mp_onet_sa_out(ipv4, from.sin_port, from.sin_addr.s_addr, address, len);
    }
}

const ADDRESS_LEN: socklen_t = size_of::<sockaddr_in>() as socklen_t;
const STORAGE_LEN: socklen_t = size_of::<sockaddr_storage>() as socklen_t;

// ---------- the calls ----------

/// The socket of a call, or its end with `EBADF`.
macro_rules! held {
    ($g:expr, $at:literal) => {
        match Held::get($g) {
            Some(held) => held,
            None => return fail(EBADF, $at).into(),
        }
    };
}

pub(super) extern "C" fn socket(family: c_int, kind: c_int, proto: c_int) -> c_int {
    if let Some(fd) = virtual_socket(family, kind, proto) {
        return fd;
    }
    if family != c_int::from(PN_ONET_AF_INET) {
        log(format_args!(
            "online: socket of family {family} refused (only IPv4)"
        ));
        return fail(libc::EAFNOSUPPORT, "sk_socket");
    }
    // the game asks for non-blocking: FreeBSD's SOCK_NONBLOCK bit, or Linux's (0x800, as O_NONBLOCK)
    let nonblocking = pn_mp_onet_sock_is_nonblock(kind);
    // SAFETY: it takes numbers.
    let h = unsafe {
        libc::socket(
            libc::AF_INET,
            (kind & 0xff) | SOCK_CLOEXEC | SOCK_NONBLOCK,
            proto,
        )
    };
    if h < 0 {
        return fail(errno(), "sk_socket");
    }
    let g = new_fd(h, nonblocking, kind & 0xf == SOCK_STREAM);
    if g >= 0 && first_times!(64) {
        let kind = match kind & 0xf {
            SOCK_DGRAM => "UDP",
            SOCK_STREAM => "TCP",
            _ => "raw",
        };
        log(format_args!(
            "online: socket {g} ({kind}, protocol {proto})"
        ));
    }
    g
}

/// Close under the name the game imports it by, for a descriptor that is the host's (an eventfd).
pub(super) fn close(g: c_int, name: &'static CStr) -> c_int {
    trace!(
        "Close({g}) via {}, from {}",
        name.to_string_lossy(),
        caller()
    );
    if is_virtual(g) {
        // SAFETY: a live node.
        return virtual_result(unsafe { vnet::coop_vnet_close(node(), g) }.into());
    }
    let mut uses = lock(&USES);
    let h = host_fd(g);
    let mut busy = false;
    if h >= 0 {
        slot(g).host.store(0, SeqCst);
        let held = &mut uses[g as usize];
        if held.calls != 0 {
            // A call still on it: the shutdown wakes it, and its end closes the socket. Under the lock (it never blocks), so that end
            // cannot come first and Android hand the number to a new socket, which a later shutdown would cut.
            held.dead = h + 1;
            busy = true;
            // SAFETY: the socket stays open while a call holds it.
            unsafe { libc::shutdown(h, libc::SHUT_RDWR) };
        }
    }
    drop(uses);
    if h >= 0 {
        log(format_args!(
            "online: close {g} (sent {}, received {} bytes){}",
            slot(g).sent.load(SeqCst),
            slot(g).received.load(SeqCst),
            if busy {
                "; a call on it is still waiting: it ends, then the socket closes"
            } else {
                ""
            }
        ));
        // SAFETY: no call holds it, and the game's number is free.
        if !busy && unsafe { libc::close(h) } != 0 {
            return fail(errno(), "sk_close");
        }
        return 0;
    }
    // SAFETY: a literal; the offline implementation of the same name.
    unsafe {
        let offline = pn_upstream(name.as_ptr());
        if offline.is_null() {
            return fail(EBADF, "sk_close");
        }
        std::mem::transmute::<*const c_void, extern "C" fn(c_int) -> c_int>(offline)(g)
    }
}

pub(super) unsafe extern "C" fn bind(g: c_int, address: *const c_void, len: u32) -> c_int {
    if is_virtual(g) {
        // SAFETY: a live node, and the game's address.
        let r = unsafe { vnet::coop_vnet_bind(node(), g, address, len) };
        return virtual_result(r.into());
    }
    let held = held!(g, "sk_bind");
    // SAFETY: the game's address.
    let to = match unsafe { address_in(address, len) } {
        Ok(to) => to,
        Err(error) => return fail(error, "sa_in"),
    };
    let ip = to.sin_addr.s_addr;
    log(format_args!(
        "online: bind {g} to {}:{}",
        if ip != 0 {
            log_ip(ip)
        } else {
            "any address".into()
        },
        u16::from_be(to.sin_port)
    ));
    // SAFETY: an address of its own length.
    if unsafe { libc::bind(held.host, (&raw const to).cast(), ADDRESS_LEN) } != 0 {
        return fail(errno(), "sk_bind");
    }
    0
}

/// # Safety
/// `address` has `len` bytes.
unsafe fn connect_socket(g: c_int, address: *const c_void, len: u32) -> c_int {
    const AT: &str = "sk_connect_";
    if is_virtual(g) {
        // a datagram socket's default destination
        // SAFETY: a live node, and the game's address.
        let r = unsafe { vnet::coop_vnet_connect(node(), g, address, len) };
        return virtual_result(r.into());
    }
    let held = held!(g, "sk_connect_");
    // SAFETY: the game's address.
    let to = match unsafe { address_in(address, len) } {
        Ok(to) => to,
        Err(error) => return fail(error, "sa_in"),
    };
    let ip = to.sin_addr.s_addr;
    let (mut for_, mut was) = ("", String::new());
    if let Some(host) = redirected_host(ip) {
        (for_, was) = (" for ", String::from_utf8_lossy(&host).into_owned());
    }
    log(format_args!(
        "online: connect {g} to {}:{}{for_}{was}",
        log_ip(ip),
        u16::from_be(to.sin_port)
    ));
    let failed = |error, line: std::fmt::Arguments| {
        log(format_args!("online: connect {g}: {line}"));
        CONNECT_FAILED.fetch_add(1, SeqCst);
        fail(error, AT)
    };
    // SAFETY: an address of its own length.
    if unsafe { libc::connect(held.host, (&raw const to).cast(), ADDRESS_LEN) } == 0 {
        return 0;
    }
    let error = errno();
    if error != EINPROGRESS {
        return failed(error, format_args!("{}", error_text(error)));
    }
    if slot(g).nonblocking.load(SeqCst) {
        return fail(error, AT); // EINPROGRESS, as the game expects of a non-blocking socket
    }
    // a blocking connect: wait for it (its timeout is SO_SNDTIMEO, as Linux's)
    let ms = slot(g).send_ms.load(SeqCst);
    let until = Deadline::after(if ms != 0 { ms } else { -1 });
    match wait_fd(held.host, POLLOUT, until) {
        Err(error) => {
            CONNECT_FAILED.fetch_add(1, SeqCst);
            return fail(error, AT);
        }
        Ok(0) => return failed(libc::ETIMEDOUT, format_args!("timed out after {ms} ms")),
        Ok(_) => {}
    }
    let mut error: c_int = 0;
    let mut n = size_of::<c_int>() as socklen_t;
    // SAFETY: room for the error.
    let asked = unsafe {
        libc::getsockopt(
            held.host,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&raw mut error).cast(),
            &mut n,
        )
    };
    if asked != 0 {
        return fail(errno(), AT);
    }
    if error != 0 {
        return failed(error, format_args!("{}", error_text(error)));
    }
    0
}

pub(super) unsafe extern "C" fn connect(g: c_int, address: *const c_void, len: u32) -> c_int {
    // SAFETY: the game's address.
    let r = unsafe { connect_socket(g, address, len) };
    trace!(
        "Connect({g}) = {r} errno {}, from {}",
        error_of(r.into()),
        caller()
    );
    r
}

pub(super) extern "C" fn listen(g: c_int, backlog: c_int) -> c_int {
    if is_virtual(g) {
        return fail(ENETDOWN, "sk_listen");
    }
    let held = held!(g, "sk_listen");
    // SAFETY: it takes numbers.
    if unsafe { libc::listen(held.host, backlog) } != 0 {
        return fail(errno(), "sk_listen");
    }
    0
}

pub(super) unsafe extern "C" fn accept(g: c_int, address: *mut c_void, len: *mut u32) -> c_int {
    const AT: &str = "sk_accept";
    if is_virtual(g) {
        return fail(ENETDOWN, AT); // virtual sockets are datagram sockets, as the offline calls answer them
    }
    let held = held!(g, "sk_accept");
    // SAFETY: a structure of numbers.
    let mut from: sockaddr_storage = unsafe { zeroed() };
    let until = timeout(&slot(g).receive_ms);
    loop {
        let mut n = STORAGE_LEN;
        // SAFETY: room for the address, by its length.
        let h = unsafe {
            let to = (&raw mut from).cast::<sockaddr>();
            libc::accept4(held.host, to, &mut n, SOCK_CLOEXEC | SOCK_NONBLOCK)
        };
        if h >= 0 {
            // SAFETY: the game's address.
            unsafe { address_out(&from, address, len) };
            return new_fd(h, false, true); // a new socket blocks until the game says otherwise
        }
        let error = errno();
        if !would_block(error) || slot(g).nonblocking.load(SeqCst) {
            return fail(error, AT);
        }
        match wait_fd(held.host, POLLIN, until) {
            Err(error) => return fail(error, AT),
            Ok(0) => return fail(EAGAIN, AT), // SO_RCVTIMEO passed
            Ok(_) if held.gone() => return fail(EBADF, AT),
            Ok(_) => {}
        }
    }
}

fn shutdown_socket(g: c_int, how: c_int) -> c_int {
    if is_virtual(g) {
        return 0;
    }
    let held = held!(g, "sk_shutdown_");
    // SAFETY: it takes numbers.
    if unsafe { libc::shutdown(held.host, how) } != 0 {
        return fail(errno(), "sk_shutdown_");
    }
    0
}

pub(super) extern "C" fn shutdown(g: c_int, how: c_int) -> c_int {
    let r = shutdown_socket(g, how);
    trace!("Shutdown({g}, {how}) = {r} errno {}", error_of(r.into()));
    r
}

/// The address of the socket, or of its peer.
///
/// # Safety
/// `address` has room for `*len` bytes.
unsafe fn name<const PEER: bool>(g: c_int, address: *mut c_void, len: *mut u32) -> c_int {
    if is_virtual(g) {
        let ask = if PEER {
            vnet::coop_vnet_getpeername
        } else {
            vnet::coop_vnet_getsockname
        };
        // SAFETY: a live node, and the game's address.
        return virtual_result(unsafe { ask(node(), g, address, len) }.into());
    }
    let held = held!(g, "sk_name");
    // SAFETY: a structure of numbers, with room for the address; the game's address.
    unsafe {
        let mut from: sockaddr_storage = zeroed();
        let mut n = STORAGE_LEN;
        let ask = if PEER {
            libc::getpeername
        } else {
            libc::getsockname
        };
        if ask(held.host, (&raw mut from).cast(), &mut n) != 0 {
            return fail(errno(), "sk_name");
        }
        address_out(&from, address, len);
    }
    0
}

pub(super) unsafe extern "C" fn peer_name(g: c_int, a: *mut c_void, len: *mut u32) -> c_int {
    // SAFETY: the game's address.
    unsafe { name::<true>(g, a, len) }
}

pub(super) unsafe extern "C" fn socket_name(g: c_int, a: *mut c_void, len: *mut u32) -> c_int {
    // SAFETY: the game's address.
    unsafe { name::<false>(g, a, len) }
}

// Socket options: FreeBSD's levels and names to Linux's (`map_sockopt_linux`).

/// # Safety
/// `value` has `len` bytes.
unsafe fn set_socket_option(
    g: c_int,
    level: c_int,
    option: c_int,
    value: *const c_void,
    len: u32,
) -> c_int {
    if is_virtual(g) {
        let node = node();
        // SAFETY: a live node, and the game's value.
        let r = unsafe { vnet::coop_vnet_setsockopt(node, g, level, option, value, len) };
        return virtual_result(r.into());
    }
    let held = held!(g, "sk_setsockopt_");
    // SO_SNDTIMEO and SO_RCVTIMEO: a timeval, kept for the waits here
    let timeout = match (level, option) {
        (0xffff, 0x1005) => Some(&slot(g).send_ms),
        (0xffff, 0x1006) => Some(&slot(g).receive_ms),
        _ => None,
    };
    let mut ms = 0;
    // SAFETY: the game's value.
    if let Some(timeout) = timeout
        // SAFETY: as above.
        && unsafe { pn_mp_onet_sockopt_timeout_ms(value, len, &mut ms) }
    {
        timeout.store(ms, SeqCst);
    }
    // an option the phone has no counterpart for is taken as set: failing would hurt more than a missing tweak
    let Some((host_level, host_option)) = map_sockopt_linux(level, option) else {
        if first_times!(16) {
            log(format_args!(
                "online: SetSockOpt level {} option {} on {g}: no Android counterpart, taken as set",
                hex(level),
                hex(option)
            ));
        }
        return 0;
    };
    // SAFETY: the game's value.
    if unsafe { libc::setsockopt(held.host, host_level, host_option, value, len) } != 0 {
        return fail(errno(), "sk_setsockopt_");
    }
    0
}

pub(super) unsafe extern "C" fn set_option(
    g: c_int,
    level: c_int,
    option: c_int,
    value: *const c_void,
    len: u32,
) -> c_int {
    // SAFETY: the game's value.
    let r = unsafe { set_socket_option(g, level, option, value, len) };
    trace!(
        "SetSockOpt({g}, {}, {}, {} bytes: {}) = {r} errno {}",
        hex(level),
        hex(option),
        len as c_int,
        // SAFETY: as above.
        unsafe { first_int(value, len) }.unwrap_or(-1),
        error_of(r.into())
    );
    r
}

/// # Safety
/// `value` has room for `*len` bytes.
unsafe fn socket_option(
    g: c_int,
    level: c_int,
    option: c_int,
    value: *mut c_void,
    len: *mut u32,
) -> c_int {
    if is_virtual(g) {
        let node = node();
        // SAFETY: a live node, and the game's room.
        let r = unsafe { vnet::coop_vnet_getsockopt(node, g, level, option, value, len) };
        return virtual_result(r.into());
    }
    let held = held!(g, "sk_getsockopt_");
    let Some((host_level, host_option)) = map_sockopt_linux(level, option) else {
        log(format_args!(
            "online: GetSockOpt level {} option {} on {g}: no Android counterpart",
            hex(level),
            hex(option)
        ));
        return fail(libc::ENOPROTOOPT, "sk_getsockopt_");
    };
    // SAFETY: the game's room.
    unsafe {
        let mut n: socklen_t = len.as_ref().copied().unwrap_or(0);
        if libc::getsockopt(held.host, host_level, host_option, value, &mut n) != 0 {
            return fail(errno(), "sk_getsockopt_");
        }
        if let Some(len) = len.as_mut() {
            *len = n;
        }
    }
    0
}

pub(super) unsafe extern "C" fn get_option(
    g: c_int,
    level: c_int,
    option: c_int,
    value: *mut c_void,
    len: *mut u32,
) -> c_int {
    // SAFETY: the game's room, here and below.
    let r = unsafe { socket_option(g, level, option, value, len) };
    trace!(
        "GetSockOpt({g}, {}, {}) = {r}, value {}, length {}, errno {}, from {}",
        hex(level),
        hex(option),
        // SAFETY: as above.
        unsafe {
            let len = len.as_ref().copied().unwrap_or(0);
            first_int(value, len).filter(|_| r == 0).unwrap_or(-1)
        },
        // SAFETY: as above.
        unsafe { len.as_ref() }.copied().unwrap_or(0),
        error_of(r.into()),
        caller()
    );
    r
}

/// An option's value for the trace.
///
/// # Safety
/// `value` is null or has `len` bytes.
unsafe fn first_int(value: *const c_void, len: u32) -> Option<c_int> {
    // SAFETY: the caller's.
    (!value.is_null() && len >= 4).then(|| unsafe { value.cast::<c_int>().read_unaligned() })
}

fn hex(v: c_int) -> Hex {
    Hex((v as u32).into())
}

fn control_socket(g: c_int, command: c_int, value: i64, by: &'static CStr) -> c_int {
    const AT: &str = "sk_fcntl_";
    if is_virtual(g) {
        // SAFETY: a live node.
        let r = unsafe { vnet::coop_vnet_fcntl(node(), g, command, value as c_int) };
        return virtual_result(r.into());
    }
    let h = host_fd(g);
    if h < 0 {
        // SAFETY: a literal; the offline implementation of the same name, for the host's eventfds.
        unsafe {
            let offline = pn_upstream(by.as_ptr());
            if offline.is_null() {
                return fail(EBADF, AT);
            }
            type Control = extern "C" fn(c_int, c_int, i64) -> c_int;
            return std::mem::transmute::<*const c_void, Control>(offline)(g, command, value);
        }
    }
    // SAFETY: it takes numbers.
    let flags = unsafe { libc::fcntl(h, libc::F_GETFL) };
    if flags < 0 {
        return fail(errno(), AT);
    }
    let nonblocking = slot(g).nonblocking.load(SeqCst);
    let r = eval_fcntl(command, value, flags & libc::O_ACCMODE, nonblocking);
    if r.ret < 0 {
        return fail(EINVAL, AT);
    }
    if r.set_nonblock {
        slot(g).nonblocking.store(r.nonblock, SeqCst); // Android's socket stays non-blocking
    }
    r.ret
}

/// Fcntl under the name the game imports it by. Variadic on the Switch, where the third argument comes in its register all the same.
pub(super) fn control(g: c_int, command: c_int, value: i64, by: &'static CStr) -> c_int {
    let r = control_socket(g, command, value, by);
    trace!(
        "Fcntl({g}, cmd {command}, {}) = {} errno {}",
        Hex(value as u64),
        hex(r),
        error_of(r.into())
    );
    r
}

// Receive and send: tried without blocking; on a blocking socket, while the call would block, the thread waits for the socket up to
// its timeout, as Horizon's blocking call would (a timeout is EAGAIN). A blocking send on a TCP socket sends all of it, and
// MSG_WAITALL receives all of it, as the kernel does.

/// Linux's number, which the game passes.
const MSG_WAITALL: c_int = 0x100;

/// `EWOULDBLOCK` is `EAGAIN` on Linux.
fn would_block(error: c_int) -> bool {
    error == EAGAIN
}

fn blocks(g: c_int, flags: c_int) -> bool {
    !slot(g).nonblocking.load(SeqCst) && !pn_mp_onet_msg_is_dontwait(flags)
}

fn timeout(ms: &AtomicI64) -> Deadline {
    let ms = ms.load(SeqCst);
    Deadline::after(if ms != 0 { ms } else { -1 })
}

/// Waits until a call that would block can go on; else its error.
fn ready(held: &Held, events: i16, until: Deadline) -> Result<(), c_int> {
    if wait_fd(held.host, events, until)? == 0 {
        return Err(EAGAIN);
    }
    // a datagram socket that was shut down still answers EAGAIN: the wait ends here
    if held.gone() { Err(EBADF) } else { Ok(()) }
}

/// # Safety
/// `to` has room for `n` bytes, `address` and `len` are null or `address` has room for `*len`.
unsafe fn receive_bytes(
    g: c_int,
    to: *mut c_void,
    n: u64,
    flags: c_int,
    address: *mut c_void,
    len: *mut u32,
) -> i64 {
    if is_virtual(g) {
        let node = node();
        // SAFETY: a live node, and the game's room.
        let r = unsafe { vnet::coop_vnet_recvfrom(node, g, to, n, flags, address, len) };
        return virtual_result(r).into();
    }
    let held = held!(g, "sk_recvfrom_");
    let n = n as usize;
    // SAFETY: a structure of numbers.
    let mut from: sockaddr_storage = unsafe { zeroed() };
    let wait = blocks(g, flags);
    let all = wait && flags & MSG_WAITALL != 0 && slot(g).stream.load(SeqCst);
    let until = timeout(&slot(g).receive_ms);
    let mut got = 0;
    let error = loop {
        let mut from_len = STORAGE_LEN;
        // SAFETY: the game's room, less what is in it already.
        let r = unsafe {
            libc::recvfrom(
                held.host,
                to.cast::<u8>().wrapping_add(got).cast(),
                n - got,
                (msg_flags_linux(flags) & !MSG_WAITALL) | MSG_DONTWAIT,
                (&raw mut from).cast(),
                &mut from_len,
            )
        };
        if r >= 0 {
            got += r as usize;
            if r > 0 && all && got < n {
                continue;
            }
            break None;
        }
        let error = errno();
        if !wait || !would_block(error) {
            break Some(error);
        }
        if let Err(error) = ready(&held, POLLIN, until) {
            break Some(error);
        }
    };
    match error {
        Some(error) if got == 0 => fail(error, "sk_recvfrom_").into(),
        // all of it, or part of a MSG_WAITALL receive and then a timeout or an error
        _ => {
            // SAFETY: the game's address.
            unsafe { address_out(&from, address, len) };
            slot(g).received.fetch_add(got as u64, SeqCst);
            got as i64
        }
    }
}

pub(super) unsafe extern "C" fn receive(g: c_int, to: *mut c_void, n: u64, flags: c_int) -> i64 {
    // SAFETY: the game's room, and no address.
    let r = unsafe { receive_bytes(g, to, n, flags, null_mut(), null_mut()) };
    trace!(
        "Recv({g}, {n}, flags {}) = {r} errno {}",
        hex(flags),
        error_of(r)
    );
    r
}

pub(super) unsafe extern "C" fn read(g: c_int, to: *mut c_void, n: u64) -> i64 {
    // SAFETY: the game's room.
    unsafe { receive(g, to, n, 0) }
}

pub(super) unsafe extern "C" fn receive_from(
    g: c_int,
    to: *mut c_void,
    n: u64,
    flags: c_int,
    address: *mut c_void,
    len: *mut u32,
) -> i64 {
    // SAFETY: the game's room and address, here and below.
    let r = unsafe { receive_bytes(g, to, n, flags, address, len) };
    if r >= 0 {
        trace!(
            "RecvFrom({g}, {n}, flags {}) = {r} from {}",
            hex(flags),
            // SAFETY: as above.
            unsafe { peer_text(address) }
        );
    } else if ERROR.get() != EAGAIN {
        trace!(
            "RecvFrom({g}, {n}, flags {}) = {r} errno {}",
            hex(flags),
            ERROR.get()
        );
    }
    r
}

/// # Safety
/// `data` has `n` bytes; `address` is null or has `len`.
unsafe fn send_bytes(
    g: c_int,
    data: *const c_void,
    n: u64,
    flags: c_int,
    address: *const c_void,
    len: u32,
) -> i64 {
    if is_virtual(g) {
        let node = node();
        // SAFETY: a live node, and the game's data.
        let r = unsafe { vnet::coop_vnet_sendto(node, g, data, n, flags, address, len) };
        return virtual_result(r).into();
    }
    let held = held!(g, "sk_sendto_");
    let n = n as usize;
    let to = if address.is_null() {
        None
    } else {
        // SAFETY: the game's address.
        match unsafe { address_in(address, len) } {
            Ok(to) => Some(to),
            Err(error) => return fail(error, "sa_in").into(),
        }
    };
    let (to, to_len) = to.as_ref().map_or((std::ptr::null(), 0), |to| {
        ((&raw const *to).cast::<sockaddr>(), ADDRESS_LEN)
    });
    let wait = blocks(g, flags);
    let all = wait && slot(g).stream.load(SeqCst);
    let until = timeout(&slot(g).send_ms);
    let mut sent = 0;
    let error = loop {
        // SAFETY: the game's data, less what is sent already; an address of its own length, or none.
        let r = unsafe {
            libc::sendto(
                held.host,
                data.cast::<u8>().wrapping_add(sent).cast(),
                n - sent,
                msg_flags_linux(flags) | MSG_NOSIGNAL | MSG_DONTWAIT,
                to,
                to_len,
            )
        };
        if r >= 0 {
            sent += r as usize;
            if all && sent < n {
                continue;
            }
            break None;
        }
        let error = errno();
        if !wait || !would_block(error) {
            break Some(error);
        }
        if let Err(error) = ready(&held, POLLOUT, until) {
            break Some(error);
        }
    };
    match error {
        Some(error) if sent == 0 => fail(error, "sk_sendto_").into(),
        // all of it, or part of a blocking send and then a timeout or an error
        _ => {
            slot(g).sent.fetch_add(sent as u64, SeqCst);
            sent as i64
        }
    }
}

pub(super) unsafe extern "C" fn send(g: c_int, data: *const c_void, n: u64, flags: c_int) -> i64 {
    // SAFETY: the game's data, and no address.
    let r = unsafe { send_bytes(g, data, n, flags, null_mut(), 0) };
    trace!(
        "Send({g}, {n}, flags {}) = {r} errno {}",
        hex(flags),
        error_of(r)
    );
    r
}

pub(super) unsafe extern "C" fn write(g: c_int, data: *const c_void, n: u64) -> i64 {
    // SAFETY: the game's data.
    unsafe { send(g, data, n, 0) }
}

pub(super) unsafe extern "C" fn send_to(
    g: c_int,
    data: *const c_void,
    n: u64,
    flags: c_int,
    address: *const c_void,
    len: u32,
) -> i64 {
    // SAFETY: the game's data and address, here and below.
    let r = unsafe { send_bytes(g, data, n, flags, address, len) };
    trace!(
        "SendTo({g}, {n}, flags {}) to {} = {r} errno {}",
        hex(flags),
        // SAFETY: as above.
        unsafe { peer_text(address) },
        error_of(r)
    );
    r
}

/// A game's address as address:port for the trace, hidden as in the log.
///
/// # Safety
/// `address` is null or a sockaddr.
unsafe fn peer_text(address: *const c_void) -> String {
    if address.is_null() {
        return "-".into();
    }
    // SAFETY: the caller's.
    let at = unsafe { address.cast::<PnOnetGuestSockAddrIn>().read_unaligned() };
    if at.family != PN_ONET_AF_INET {
        return "-".into();
    }
    format!("{}:{}", log_ip(at.addr), u16::from_be(at.port))
}

/// What the C tests ask of the slots (`engine/host/tests/t_pn_net_coop.c`).
#[cfg(feature = "c-host")]
mod for_tests {
    use super::*;

    /// How many calls are in flight on the game's socket, -1 for a number that is none.
    #[unsafe(no_mangle)]
    extern "C" fn pn_test_online_calls(g: c_int) -> c_int {
        let uses = lock(&USES);
        uses.get(g as usize).map_or(-1, |held| held.calls as c_int)
    }

    /// Android's descriptor behind the game's socket, or -1.
    #[unsafe(no_mangle)]
    extern "C" fn pn_test_online_host_fd(g: c_int) -> c_int {
        host_fd(g)
    }

    /// A call of the test's own on the socket, until it lets go; Android's descriptor.
    #[unsafe(no_mangle)]
    extern "C" fn pn_test_online_hold(g: c_int) -> c_int {
        Held::get(g).map_or(-1, |held| std::mem::ManuallyDrop::new(held).host)
    }

    #[unsafe(no_mangle)]
    extern "C" fn pn_test_online_let_go(g: c_int, host: c_int) {
        drop(Held { g, host });
    }
}
