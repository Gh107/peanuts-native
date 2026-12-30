// SPDX-License-Identifier: GPL-3.0-only
//! What every socket call shares: the calling thread's socket error, the eventfds ([`crate::eventfd`]) and the waits of Poll, Select and the
//! game's own UDP sockets ([`crate::udp_local`]). C and the plain overloads of [`super::super::offline`] call it too.

use super::super::coop::{Node, dm_coop_node, dm_coop_node_made, dm_coop_ret};
use super::super::{guest_sym, lock};
use crate::eventfd::{
    PN_EFD_MAX, PN_SK_NONE, PnEfd, PnEventFd, PnEventFds, PnFdSets, PnPollFd, pn_hz_clock,
    pn_hz_efd_close, pn_hz_efd_error, pn_hz_efd_events, pn_hz_efd_fcntl, pn_hz_efd_is,
    pn_hz_efd_open, pn_hz_efd_poll, pn_hz_efd_read, pn_hz_efd_write, pn_hz_poll_left,
    pn_hz_select_answer, pn_hz_select_polls, pn_hz_select_timeout,
};
use crate::udp_local::{
    PN_UDP_MAX, PN_UDP_WAIT, PnUdpWait, pn_hz_udp_open, pn_hz_udp_recv, pn_hz_udp_send,
};
use rt_config::env_store;
use rt_config::log::{Hex, log};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

// pn_multiplayer.h
const COOP_FD_BASE: c_int = 0x100;
const COOP_FD_MAX: usize = 32;

unsafe extern "C" {
    // hle_thread.c
    safe fn dm_guest_sleep_ns(ns: i64);
    safe fn dm_thread_native_wait(entering: c_int);
    // pn_multiplayer.h
    fn coop_vnet_is(node: Node, fd: c_int) -> c_int;
    fn coop_vnet_poll(node: Node, fds: *mut PnPollFd, n: u64, ms: c_int) -> c_int;
}

// ---------- The error ----------
// Horizon's bsd service numbers its errors as Linux does, not as FreeBSD (libnx convert_errno.c: "Nintendo actually used the Linux errno
// definitions for their FreeBSD build"; yuzu's sockets Errno, Ryujinx's LinuxError). Mario Kart 8 Deluxe's Pia (main+0xb4a404) reads
// GetLastErrno after a nonblocking RecvFrom and waits again on 4, 11, 12 and 16; FreeBSD's EAGAIN, 35, is Linux's EDEADLK, which ended its
// local session (error 2618-0006). The Linux numbers only with a co-op node (DM_COOP): without one every game keeps FreeBSD's ENETDOWN 50 and
// EAGAIN 35, until a separate regression-tested change moves offline too.
const NET_DOWN: c_int = 100;
const NET_DOWN_OFFLINE: c_int = 50;
const EBADF: c_int = 9;
const EMFILE: c_int = 24;

thread_local! { static ERROR: Cell<c_int> = const { Cell::new(NET_DOWN_OFFLINE) }; }

/// The error of a call that would need the network. The node is never made for it.
fn net_down() -> c_int {
    if dm_coop_node_made().is_null() {
        NET_DOWN_OFFLINE
    } else {
        NET_DOWN
    }
}

/// A call that needs the network, in BSD's convention.
pub extern "C" fn offline() -> c_int {
    ERROR.set(net_down());
    -1
}

/// Name resolution: no host is known.
pub extern "C" fn no_host() -> *const c_void {
    ERROR.set(net_down());
    null()
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_sk_geterr() -> c_int {
    ERROR.get()
}

/// nnsocketSetLastErrno: the socket error alone.
pub extern "C" fn set_error(error: c_int) {
    ERROR.set(error);
}

/// -1, with the socket error and the C library's errno of the game, which gRPC reads (Linux's numbers).
fn failed(socket: c_int, libc: c_int) -> c_int {
    type Location = unsafe extern "C" fn() -> *mut c_int;
    static LOCATION: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    // Asked once a thread: a collector's stop in the middle of the game's function would find it on the host's big stack
    thread_local! { static AT: Cell<*mut c_int> = const { Cell::new(null_mut()) }; }
    ERROR.set(socket);
    let mut location = LOCATION.load(SeqCst);
    if location.is_null() {
        // SAFETY: a name.
        location = unsafe { guest_sym(c"__errno_location".as_ptr()) };
        LOCATION.store(location, SeqCst);
    }
    if AT.get().is_null() && !location.is_null() {
        // SAFETY: the C library's function of that name.
        AT.set(unsafe { std::mem::transmute::<*mut c_void, Location>(location)() });
    }
    if !AT.get().is_null() {
        // SAFETY: this thread's errno.
        unsafe { *AT.get() = libc };
    }
    -1
}

/// A failed co-op socket call sets the C library's errno too, as the eventfds do (Linux's numbers both).
pub fn set_errors(error: c_int) {
    failed(error, error);
}

/// What Rust says of a socket call: the value, an error below 0, or [`PN_SK_NONE`], a descriptor it does not have: the offline answer.
pub fn answer(answer: i64) -> i64 {
    match answer {
        PN_SK_NONE => offline().into(),
        ..0 => failed(-answer as c_int, -answer as c_int).into(),
        _ => answer,
    }
}

// ---------- The waits ----------
// The waits of Poll and Select are native waits of the game's thread (hle_thread.c dm_thread_native_wait), as an HLE's condition wait and the
// pacing sleep (rt-nvn host/rate.rs) are: the thread cannot come back to game code from one while a stop of all threads holds
// (dm_guest_stop_all), so the stop need not catch it in game code. Unbracketed, a thread that polls in a loop is in game code for microseconds
// between 100 ms waits, and the stop's signal, sent every 100 us for at most 25 ms, never found it there: FINAL FANTASY RESONANCE's Unreal
// HttpManagerThread (Poll of its wakeup eventfd, 100 ms, from boot on) made all 40 tries of a companion's load plan time out, so its guest helper
// was never installed.

fn sleep(ns: i64) {
    dm_thread_native_wait(1);
    dm_guest_sleep_ns(ns);
    dm_thread_native_wait(0);
}

/// Poll and Select with nothing to wait on: the host creates no socket, so a game's descriptors are all -1, or it passes none. POSIX and Horizon's
/// bsd service ignore negative descriptors and wait out the timeout, returning 0. Failing at once made Dark Souls Remastered's network thread
/// ("NexusRevolution Socket", main+0x92c7c4) spin a core at 100% on Poll(fds, 0, 33 ms), 11,000 calls a second. An endless wait on nothing never
/// returns on hardware; here it returns 0 after 100 ms: a thread in a host hook pauses for a garbage collector (IL2CPP's, hle_thread.c) only
/// once the hook returns, and the caller can still see a shutdown.
fn idle(ms: i64) -> c_int {
    sleep(if ms < 0 { 100 } else { ms } * 1_000_000);
    0
}

// nn::socket::EventFd is Linux's eventfd on the bsd service, a local counter that works with no network, so it is served offline as well. gRPC (in
// Nintendo's online library, NPLN) wakes its poller through one: The Legend of Zelda: Ocarina of Time (0400486024DEC000) starts that library at
// boot, its poll engine's initializer (main+0x21f1280) found no wakeup fd while every socket call failed, no engine started and gRPC aborted
// (main+0x21f0c7c).
static TABLE: Mutex<PnEventFds> = Mutex::new(PnEventFds {
    fd: [PnEventFd {
        count: 0,
        used: false,
        nonblock: false,
        semaphore: false,
    }; PN_EFD_MAX],
});
/// Every change of a counter, and every datagram.
static CHANGED: Condvar = Condvar::new();

type Table = MutexGuard<'static, PnEventFds>;

/// Waits for a change, at most `ms` and never longer than a slice of 100 ms, as long as an endless wait; whether there was one.
fn wait(table: Table, ms: i64) -> (Table, bool) {
    let most = if (0..=100).contains(&ms) {
        ms as u64
    } else {
        100
    };
    dm_thread_native_wait(1);
    let woken = CHANGED.wait_timeout(table, Duration::from_millis(most));
    let (table, out) = woken.unwrap_or_else(PoisonError::into_inner);
    // The native wait is left without the table: a thread paused there cannot hold up the other callers
    drop(table);
    dm_thread_native_wait(0);
    (lock(&TABLE), !out.timed_out())
}

/// Close: whether `fd` was an eventfd or a UDP socket of the game's own.
pub fn close(fd: c_int) -> bool {
    pn_hz_efd_close(&mut lock(&TABLE), fd)
}

pub fn control(fd: c_int, command: c_int, value: i64) -> i64 {
    pn_hz_efd_fcntl(&mut lock(&TABLE), fd, command, value)
}

pub extern "C" fn event_fd(count: u64, flags: c_int) -> c_int {
    static SAID: Once = Once::new();
    let fd = pn_hz_efd_open(&mut lock(&TABLE), count, flags);
    if fd < 0 {
        log(format_args!("[RED] eventfd: more than {PN_EFD_MAX} open"));
        return failed(EMFILE, EMFILE);
    }
    SAID.call_once(|| {
        log(format_args!(
            "eventfd: served by the host (first: descriptor {fd}, flags {})",
            Hex(flags as u32 as u64)
        ));
    });
    fd
}

/// Takes or adds as soon as the eventfd lets it.
fn change(mut act: impl FnMut(&mut PnEventFds) -> PnEfd) -> c_int {
    let mut table = lock(&TABLE);
    let done = loop {
        match act(&mut table) {
            PnEfd::Wait => (table, _) = wait(table, -1),
            done => break done,
        }
    };
    if done == PnEfd::Done {
        CHANGED.notify_all();
    }
    drop(table);
    let mut libc = 0;
    match pn_hz_efd_error(done, !dm_coop_node_made().is_null(), &mut libc) {
        0 => 0,
        socket => failed(socket, libc),
    }
}

pub unsafe extern "C" fn event_fd_read(fd: c_int, value: *mut u64) -> c_int {
    let mut taken = None;
    let result = change(|table| {
        let mut count = 0;
        let done = pn_hz_efd_read(table, fd, &mut count);
        taken = (done == PnEfd::Done).then_some(count);
        done
    });
    if let Some(count) = taken
        && !value.is_null()
    {
        // SAFETY: the game's.
        unsafe { value.write_unaligned(count) };
    }
    result
}

pub extern "C" fn event_fd_write(fd: c_int, value: u64) -> c_int {
    change(|table| pn_hz_efd_write(table, fd, value))
}

/// Whether `fd` is a socket of the co-op module's.
extern "C" fn is_virtual(node: Node, fd: c_int) -> bool {
    // SAFETY: a live node.
    !node.is_null() && fd >= COOP_FD_BASE && unsafe { coop_vnet_is(node, fd) } != 0
}

/// A poll with one of the co-op module's virtual sockets in it waits in short slices over both kinds: the module's queues for the virtual ones, the
/// eventfd table for the others. A wait of -1 is the usual 100 ms. The list goes to the module 64 descriptors at a time, so one of any length
/// gets every revents written.
///
/// # Safety
/// `node` is a live node, and `polls` has `n` elements.
unsafe fn poll_mixed(node: Node, polls: *mut PnPollFd, n: u64, ms: c_int) -> c_int {
    const BATCH: usize = 64;
    let mut left = if ms < 0 { 100 } else { i64::from(ms) };
    loop {
        let mut ready = 0;
        for base in (0..n as usize).step_by(BATCH) {
            let mut part = [PnPollFd::default(); BATCH];
            let count = BATCH.min(n as usize - base);
            for (i, p) in part[..count].iter_mut().enumerate() {
                // SAFETY: element `base + i` of `n`.
                let of = unsafe { polls.add(base + i).read_unaligned() };
                *p = PnPollFd {
                    fd: if is_virtual(node, of.fd) { of.fd } else { -1 },
                    events: of.events,
                    revents: 0,
                };
            }
            // SAFETY: a live node, and `count` elements.
            let result = unsafe { coop_vnet_poll(node, part.as_mut_ptr(), count as u64, 0) };
            if result < 0 {
                return dm_coop_ret(result.into());
            }
            let table = lock(&TABLE);
            for (i, p) in part[..count].iter().enumerate() {
                // SAFETY: element `base + i` of `n`; only its revents is written.
                unsafe {
                    let at = polls.add(base + i);
                    let of = at.read_unaligned();
                    let revents = if p.fd >= 0 {
                        p.revents
                    } else {
                        pn_hz_efd_events(&table, of.fd, of.events)
                    };
                    (&raw mut (*at).revents).write_unaligned(revents);
                    ready += c_int::from(revents != 0);
                }
            }
        }
        if ready != 0 || left <= 0 {
            return ready;
        }
        sleep(2_000_000);
        left -= 2;
    }
}

/// Poll. Eventfds are waited on, in slices of at most 100 ms. A descriptor the host never made (it creates no socket) reports no event: Star Fox's
/// HTTP thread polls two with a zero timeout, its wake-up eventfd that failed (-1) and a garbage one, and takes any failure but EINTR as fatal
/// (main+0xbe2efc4). On a console a socket with nothing to say reports no event at the timeout, so that is the answer for every such
/// descriptor: nothing ready, the timeout waited out, 0.
///
/// # Safety
/// `polls` has `n` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_sk_poll(polls: *mut PnPollFd, n: u64, ms: c_int) -> c_int {
    static SAID: Once = Once::new();
    // SAFETY: element `i` of `n`; a guest's list may lie at any address.
    let of = |i: u64| unsafe { polls.add(i as usize).read_unaligned() };
    let node = dm_coop_node();
    if !node.is_null() && (0..n).any(|i| is_virtual(node, of(i).fd)) {
        // SAFETY: a live node, and the caller's contract.
        return unsafe { poll_mixed(node, polls, n, ms) };
    }
    let mut table = lock(&TABLE);
    let mut any = false;
    for p in (0..n).map(of).filter(|p| p.fd >= 0) {
        if pn_hz_efd_is(&table, p.fd) {
            any = true;
            continue;
        }
        SAID.call_once(|| {
            log(format_args!(
                "socket: Poll of {n} descriptors with one the host never made (fd {}, events {}; {ms} ms): nothing ready at the timeout",
                p.fd,
                Hex(p.events as i32 as u32 as u64)
            ));
        });
    }
    if !any {
        drop(table);
        for i in 0..n as usize {
            // SAFETY: element `i` of `n`.
            unsafe { (&raw mut (*polls.add(i)).revents).write_unaligned(0) };
        }
        return idle(ms.into());
    }
    let began = pn_hz_clock();
    let mut left = i64::from(ms);
    loop {
        // SAFETY: the caller's contract.
        let ready = unsafe { pn_hz_efd_poll(&table, polls, n) };
        if ready != 0 || left == 0 {
            return ready;
        }
        let changed;
        (table, changed) = wait(table, left);
        left = pn_hz_poll_left(ms, pn_hz_clock() - began, changed);
    }
}

/// Select: an fd_set is 1024 bits, a timeval two i64s, seconds and microseconds.
///
/// # Safety
/// The sets are null or have the words that hold `count` descriptors; `time` is null or a timeval.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_sk_select(
    count: c_int,
    read: *mut u64,
    write: *mut u64,
    except: *mut u64,
    time: *const i64,
) -> c_int {
    const ROOM: usize = (PN_EFD_MAX + PN_UDP_MAX + COOP_FD_MAX) * 3;
    let sets = PnFdSets {
        read,
        write,
        except,
    };
    let mut polls = [PnPollFd::default(); ROOM];
    let node = dm_coop_node(); // made (once) before the table is locked
    // SAFETY: the caller's sets, and a live node or null for `is_virtual`.
    let n = unsafe {
        pn_hz_select_polls(
            &lock(&TABLE),
            count,
            sets,
            is_virtual,
            node,
            polls.as_mut_ptr(),
            ROOM,
        )
    };
    if n < 0 {
        return offline();
    }
    // SAFETY: the caller's timeval.
    let ms = unsafe { pn_hz_select_timeout(time) };
    if n == 0 {
        return idle(ms.into());
    }
    // SAFETY: `n` elements.
    let ready = unsafe { dm_sk_poll(polls.as_mut_ptr(), n as u64, ms) };
    if ready < 0 {
        return ready;
    }
    // SAFETY: `n` elements, made from these sets.
    if !unsafe { pn_hz_select_answer(sets, polls.as_ptr(), n as usize) } {
        // A virtual socket closed after it was checked: not Poll's POLLNVAL, and the caller's sets stay as they are
        return failed(EBADF, EBADF);
    }
    ready
}

// ---------- The game's own UDP sockets, inside the process. None is made without DM_NET_LOOPBACK=1 ----------

pub fn udp_open(family: c_int, kind: c_int, protocol: c_int) -> i64 {
    static SAID: Once = Once::new();
    let switch = env_store::net_loopback().map_or(null(), |v| v.as_ptr());
    // SAFETY: a C string or null.
    let fd = unsafe { pn_hz_udp_open(switch, family, kind, protocol) };
    if fd >= 0 {
        SAID.call_once(|| {
            log(format_args!(
                "socket: local UDP served inside the process (DM_NET_LOOPBACK; first: descriptor {fd})"
            ));
        });
    }
    fd
}

/// # Safety
/// `data` has `n` bytes and `to`, which may be null, `len`.
pub unsafe fn udp_send(fd: c_int, data: *const c_void, n: u64, to: *const c_void, len: u32) -> i64 {
    static LOST: AtomicU32 = AtomicU32::new(0);
    let mut full = false;
    // SAFETY: the caller's contract.
    let sent = unsafe { pn_hz_udp_send(fd, data, n, to, len, &mut full) };
    if full && LOST.fetch_add(1, SeqCst) < 8 {
        log(format_args!(
            "[RED] socket: a local UDP datagram of {n} bytes is lost, the receiver's queue is full (descriptor {fd})"
        ));
    }
    if sent >= 0 {
        let _table = lock(&TABLE);
        CHANGED.notify_all();
    }
    sent
}

/// # Safety
/// `to` has room for `n` bytes, and `from`, which may be null, for `*len`.
pub unsafe fn udp_receive(
    fd: c_int,
    to: *mut c_void,
    n: u64,
    flags: c_int,
    from: *mut c_void,
    len: *mut u32,
) -> i64 {
    let mut waited = PnUdpWait::default();
    let mut table = lock(&TABLE);
    loop {
        // SAFETY: the caller's contract.
        let got = unsafe { pn_hz_udp_recv(&mut waited, fd, to, n, flags, from, len) };
        if got != PN_UDP_WAIT {
            return got;
        }
        (table, _) = wait(table, waited.left_ms);
    }
}
