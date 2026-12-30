// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_net.c.
// Select timeout rounding follows seedds and Santiago Pineda, nxnative ac3bd9e03d (MIT).
//! The eventfds a game makes through `nn::socket` (`host_os/net.rs`): Linux's eventfd, a 64-bit counter that a write adds to and a
//! read takes, which Horizon's bsd service has with no network. And what Poll and Select say about them.
//!
//! The table is the caller's, zeroed at first, and so is its lock: every function that takes the table is called with it held. Waiting, the error
//! codes and the sockets of the co-op module are `host_os/net/wait.rs`'s.

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;
use std::time::Instant;

use crate::udp_local;

/// The first descriptor of an eventfd, and how many there are: below Select's 1024, and the host makes no other from here.
pub const PN_EFD_BASE: i32 = 512;
pub const PN_EFD_MAX: usize = 64;

/// EventFd's flags as Horizon numbers them.
pub const PN_EFD_SEMAPHORE: i32 = 1;
pub const PN_EFD_NONBLOCK: i32 = 4;

/// Fcntl's commands and its O_NONBLOCK, FreeBSD's numbers. Close-on-exec (1 and 2) means nothing here: no exec.
const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
pub const PN_SK_F_GETFL: i32 = 3;
pub const PN_SK_F_SETFL: i32 = 4;
pub const PN_SK_O_NONBLOCK: i32 = 4;

/// No descriptor of this crate's: the caller gives its offline answer. Below every error (an error `e` is `-e`).
pub const PN_SK_NONE: i64 = -1000;

/// Poll's events. FreeBSD's POLLWRNORM is POLLOUT.
pub const PN_SK_POLLIN: i16 = 1;
pub const PN_SK_POLLOUT: i16 = 4;
const POLLNVAL: i16 = 0x20;
const POLLRDNORM: i16 = 0x40;

/// The most a counter holds.
const COUNT_MAX: u64 = u64::MAX - 1;

/// The descriptors of an fd_set.
const FD_SETSIZE: i32 = 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnEventFd {
    pub count: u64,
    pub used: bool,
    pub nonblock: bool,
    /// A read takes 1, not all of it.
    pub semaphore: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnEventFds {
    pub fd: [PnEventFd; PN_EFD_MAX],
}

/// What a read or a write came to.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnEfd {
    Done,
    /// The descriptor blocks: wait for a change of a counter, then ask again.
    Wait,
    /// It does not: EAGAIN.
    Again,
    /// EBADF: no eventfd has this descriptor.
    BadFd,
    /// EINVAL: no counter can take 2^64 - 1.
    Invalid,
}

/// nn::socket::PollFd, and the plain pollfd.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

fn index(fd: i32) -> Option<usize> {
    usize::try_from(fd.checked_sub(PN_EFD_BASE)?).ok()
}

impl PnEventFds {
    fn slot(&mut self, fd: i32) -> Option<&mut PnEventFd> {
        self.fd.get_mut(index(fd)?).filter(|e| e.used)
    }

    fn get(&self, fd: i32) -> Option<&PnEventFd> {
        self.fd.get(index(fd)?).filter(|e| e.used)
    }

    /// The events of `events` that `fd` has now, 0 for a descriptor that is neither an eventfd nor a local UDP socket.
    fn events(&self, fd: i32, events: i16) -> i16 {
        let Some(e) = self.get(fd) else {
            return udp_local::events(fd, events);
        };
        let readable = if e.count != 0 {
            PN_SK_POLLIN | POLLRDNORM
        } else {
            0
        };
        let writable = if e.count < COUNT_MAX {
            PN_SK_POLLOUT
        } else {
            0
        };
        events & (readable | writable)
    }
}

/// Makes an eventfd: its descriptor, or -1 when all are open.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_open(table: &mut PnEventFds, count: u64, flags: i32) -> i32 {
    let Some(at) = table.fd.iter().position(|e| !e.used) else {
        return -1;
    };
    table.fd[at] = PnEventFd {
        count,
        used: true,
        nonblock: flags & PN_EFD_NONBLOCK != 0,
        semaphore: flags & PN_EFD_SEMAPHORE != 0,
    };
    PN_EFD_BASE + at as i32
}

/// Whether `fd` is an eventfd or a local UDP socket ([`udp_local`]): Poll, Select, Close and Fcntl serve both.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_is(table: &PnEventFds, fd: i32) -> bool {
    table.get(fd).is_some() || udp_local::is(fd)
}

/// Closes `fd`; false when it was neither.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_close(table: &mut PnEventFds, fd: i32) -> bool {
    table.slot(fd).map(|e| e.used = false).is_some() || udp_local::close(fd)
}

/// Takes the counter of `fd`, or 1 of it with the semaphore flag, into `value`, which is written only with `PnEfd::Done`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_read(table: &mut PnEventFds, fd: i32, value: &mut u64) -> PnEfd {
    let Some(e) = table.slot(fd) else {
        return PnEfd::BadFd;
    };
    if e.count == 0 {
        return if e.nonblock {
            PnEfd::Again
        } else {
            PnEfd::Wait
        };
    }
    *value = if e.semaphore { 1 } else { e.count };
    e.count -= *value;
    PnEfd::Done
}

/// Adds `value` to the counter of `fd`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_write(table: &mut PnEventFds, fd: i32, value: u64) -> PnEfd {
    if value > COUNT_MAX {
        return PnEfd::Invalid;
    }
    let Some(e) = table.slot(fd) else {
        return PnEfd::BadFd;
    };
    if e.count > COUNT_MAX - value {
        return if e.nonblock {
            PnEfd::Again
        } else {
            PnEfd::Wait
        };
    }
    e.count += value;
    PnEfd::Done
}

/// The errors a read or a write leaves behind: the socket error code, 0 for none, and the C library's errno in `libc`. `node`: with a co-op node
/// EAGAIN is Linux's 11, as Horizon numbers it; without one every game keeps FreeBSD's 35.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_error(r: PnEfd, node: bool, libc: &mut i32) -> i32 {
    let (socket, c) = match r {
        PnEfd::Done => (0, 0),
        PnEfd::BadFd => (9, 9),
        PnEfd::Invalid => (22, 22),
        PnEfd::Wait | PnEfd::Again => (if node { 11 } else { 35 }, 11),
    };
    *libc = c;
    socket
}

/// Fcntl on an eventfd or a local UDP socket: its answer, EINVAL below 0 for a command it does not know, or [`PN_SK_NONE`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_fcntl(table: &mut PnEventFds, fd: i32, command: i32, arg: i64) -> i64 {
    let Some(e) = table.slot(fd) else {
        return udp_local::pn_hz_udp_fcntl(fd, command, arg);
    };
    match command {
        PN_SK_F_GETFL if e.nonblock => i64::from(PN_SK_O_NONBLOCK),
        PN_SK_F_SETFL => {
            e.nonblock = arg & i64::from(PN_SK_O_NONBLOCK) != 0;
            0
        }
        PN_SK_F_GETFL | F_GETFD | F_SETFD => 0,
        _ => -22,
    }
}

/// The events of `events` that `fd` has now, 0 for a descriptor that is neither.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_efd_events(table: &PnEventFds, fd: i32, events: i16) -> i16 {
    table.events(fd, events)
}

/// One look of Poll: writes every revents, and says how many descriptors have one.
///
/// # Safety
/// `polls` has `n` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_efd_poll(table: &PnEventFds, polls: *mut PnPollFd, n: u64) -> c_int {
    let mut ready = 0;
    for i in 0..n as usize {
        // SAFETY: element `i` of `n`; a guest's list may lie at any address.
        unsafe {
            let at = polls.add(i);
            let p = at.read_unaligned();
            let revents = table.events(p.fd, p.events);
            // only revents: another thread may change the rest of its list meanwhile
            (&raw mut (*at).revents).write_unaligned(revents);
            ready += c_int::from(revents != 0);
        }
    }
    ready
}

/// Nanoseconds on a clock that only goes forward, for [`pn_hz_poll_left`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// What is left of a Poll's timeout of `ms` milliseconds after it waited `ns`, 0 when it is over. The waits come in slices, one
/// of which ends at every change of any counter. An endless wait (`ms` < 0) goes on after a change and is over after a slice
/// without one: the caller looks around then, and asks again.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_poll_left(ms: i32, ns: u64, changed: bool) -> i64 {
    match u64::try_from(ms) {
        Ok(ms) => (ms * 1_000_000).saturating_sub(ns).div_ceil(1_000_000) as i64,
        Err(_) => -i64::from(changed),
    }
}

/// Select's timeout in Poll's milliseconds. Round a partial millisecond up so a short
/// wait cannot turn into a busy poll, and cap before narrowing to a signed int.
///
/// # Safety
///
/// `tv` is null for an indefinite wait or points to two i64s (seconds, microseconds).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_select_timeout(tv: *const i64) -> i32 {
    if tv.is_null() {
        return -1;
    }
    // SAFETY: the guest timeval has both fields and need not be aligned.
    let [sec, us] = unsafe { tv.cast::<[i64; 2]>().read_unaligned() };
    let micros = i128::from(sec) * 1_000_000 + i128::from(us);
    if micros < 0 {
        return -1;
    }
    ((micros + 999) / 1000).min(i128::from(i32::MAX)) as i32
}

/// The three fd_sets of a Select, NULL for one that is not given: 1024 bits, of which only the words that hold descriptors below
/// Select's count are touched.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnFdSets {
    pub read: *mut u64,
    pub write: *mut u64,
    pub except: *mut u64,
}

impl PnFdSets {
    /// Each set with the event its descriptors are polled for, 0 for the third: it only hears of errors.
    fn each(&self) -> [(*mut u64, i16); 3] {
        [
            (self.read, PN_SK_POLLIN),
            (self.write, PN_SK_POLLOUT),
            (self.except, 0),
        ]
    }

    /// The set a poll of [`pn_hz_select_polls`] came from.
    fn of(&self, poll: &PnPollFd) -> *mut u64 {
        self.each()
            .into_iter()
            .find(|&(_, events)| events == poll.events)
            .map_or(self.except, |(set, _)| set)
    }
}

/// The word and the bit of `fd` in a set.
fn bit(fd: i32) -> (usize, u64) {
    (fd as usize / 64, 1 << (fd % 64))
}

/// What Select waits for, as a list for Poll: how many, 0 when no descriptor is in any set, -1 when one is no eventfd, no local UDP socket and not
/// `known`, or `room` is too small.
///
/// # Safety
/// The sets have the words that hold `count` descriptors, `polls` has room for `room`, and `known` may be called with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_select_polls(
    table: &PnEventFds,
    count: i32,
    sets: PnFdSets,
    known: extern "C" fn(*mut c_void, i32) -> bool,
    context: *mut c_void,
    polls: *mut PnPollFd,
    room: usize,
) -> c_int {
    let mut n = 0;
    for (set, events) in sets.each() {
        if set.is_null() {
            continue;
        }
        for fd in 0..count.min(FD_SETSIZE) {
            let (word, mask) = bit(fd);
            // SAFETY: a word of descriptors below `count`.
            if unsafe { set.add(word).read_unaligned() } & mask == 0 {
                continue;
            }
            if n == room || (!pn_hz_efd_is(table, fd) && !known(context, fd)) {
                return -1;
            }
            // SAFETY: `n` is below `room`.
            unsafe {
                polls.add(n).write(PnPollFd {
                    fd,
                    events,
                    revents: 0,
                })
            };
            n += 1;
        }
    }
    n as c_int
}

/// Leaves in the sets what Poll found ready of the list from [`pn_hz_select_polls`]. False, with the sets as they were, when a
/// descriptor was closed since.
///
/// # Safety
/// `polls` has `n` elements, made from these sets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_select_answer(
    sets: PnFdSets,
    polls: *const PnPollFd,
    n: usize,
) -> bool {
    // SAFETY: by the contract.
    let polls = unsafe { std::slice::from_raw_parts(polls, n) };
    if polls.iter().any(|p| p.revents & POLLNVAL != 0) {
        return false;
    }
    // all cleared before any is set: a game may give one set twice
    for ready in [false, true] {
        for p in polls.iter().filter(|p| !ready || p.revents != 0) {
            let (word, mask) = bit(p.fd);
            // SAFETY: the word its descriptor was read from.
            unsafe {
                let at = sets.of(p).add(word);
                let bits = at.read_unaligned();
                at.write_unaligned(if ready { bits | mask } else { bits & !mask });
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    const NONE: PnEventFds = PnEventFds {
        fd: [PnEventFd {
            count: 0,
            used: false,
            nonblock: false,
            semaphore: false,
        }; PN_EFD_MAX],
    };

    fn read(t: &mut PnEventFds, fd: i32) -> Result<u64, PnEfd> {
        let mut v = 77;
        match pn_hz_efd_read(t, fd, &mut v) {
            PnEfd::Done => Ok(v),
            other => {
                assert_eq!(v, 77, "written only when done");
                Err(other)
            }
        }
    }

    #[test]
    fn a_poll_waits_out_its_timeout() {
        assert_eq!(
            pn_hz_poll_left(2000, 100_200_000, false),
            1900,
            "not only its first slice"
        );
        assert_eq!(
            pn_hz_poll_left(2000, 5_000, true),
            2000,
            "a change costs only the time that passed"
        );
        assert_eq!(pn_hz_poll_left(30, 29_999_999, false), 1);
        assert_eq!(pn_hz_poll_left(30, 30_000_000, true), 0);
        assert_eq!(pn_hz_poll_left(i32::MAX, 1, false), i64::from(i32::MAX));
        assert_eq!(
            (pn_hz_poll_left(-1, 9, true), pn_hz_poll_left(-1, 9, false)),
            (-1, 0),
            "endless"
        );
    }

    #[test]
    fn select_rounds_up_without_wrapping_long_waits() {
        // SAFETY: a null timeval denotes an indefinite wait.
        assert_eq!(unsafe { pn_hz_select_timeout(ptr::null()) }, -1);
        for (tv, expected) in [
            ([i64::MIN, i64::MIN], -1),
            ([-1, 999_999], -1),
            ([0, -1], -1),
            ([0, 0], 0),
            ([0, 1], 1),
            ([0, 999], 1),
            ([0, 1000], 1),
            ([0, 1001], 2),
            ([3, 999_999], 4000),
            ([2_147_483, 646_000], i32::MAX - 1),
            ([2_147_483, 646_001], i32::MAX),
            ([2_147_483, 647_000], i32::MAX),
            ([2_147_483, 647_001], i32::MAX),
            ([i64::MAX, i64::MAX], i32::MAX),
        ] {
            // SAFETY: tv has two i64s.
            assert_eq!(
                unsafe { pn_hz_select_timeout(tv.as_ptr()) },
                expected,
                "{tv:?}"
            );
        }
    }

    #[test]
    fn a_read_takes_the_counter_and_a_semaphores_one() {
        let mut t = NONE;
        let fd = pn_hz_efd_open(&mut t, 5, PN_EFD_NONBLOCK);
        assert_eq!(fd, 512);
        assert_eq!(read(&mut t, fd), Ok(5));
        assert_eq!(read(&mut t, fd), Err(PnEfd::Again));
        assert_eq!(pn_hz_efd_write(&mut t, fd, 2), PnEfd::Done);
        assert_eq!(pn_hz_efd_write(&mut t, fd, 3), PnEfd::Done);
        assert_eq!(read(&mut t, fd), Ok(5));
        let fd = pn_hz_efd_open(&mut t, 2, PN_EFD_SEMAPHORE);
        assert_eq!(
            (fd, read(&mut t, fd), read(&mut t, fd), read(&mut t, fd)),
            (513, Ok(1), Ok(1), Err(PnEfd::Wait))
        );
    }

    #[test]
    fn a_full_counter_takes_no_more() {
        let mut t = NONE;
        let fd = pn_hz_efd_open(&mut t, 1, 0);
        assert_eq!(pn_hz_efd_write(&mut t, fd, u64::MAX), PnEfd::Invalid);
        assert_eq!(pn_hz_efd_write(&mut t, 7, u64::MAX), PnEfd::Invalid);
        assert_eq!(pn_hz_efd_write(&mut t, fd, u64::MAX - 1), PnEfd::Wait);
        assert_eq!(pn_hz_efd_write(&mut t, fd, u64::MAX - 2), PnEfd::Done);
        assert_eq!(
            pn_hz_efd_events(&t, fd, PN_SK_POLLIN | PN_SK_POLLOUT),
            PN_SK_POLLIN
        );
        assert_eq!(read(&mut t, fd), Ok(u64::MAX - 1));
    }

    #[test]
    fn a_descriptor_is_open_until_closed() {
        let mut t = NONE;
        for i in 0..PN_EFD_MAX as i32 {
            assert_eq!(pn_hz_efd_open(&mut t, 0, 0), PN_EFD_BASE + i);
        }
        assert_eq!(pn_hz_efd_open(&mut t, 0, 0), -1);
        assert!(pn_hz_efd_close(&mut t, 520) && !pn_hz_efd_close(&mut t, 520));
        assert_eq!(
            (read(&mut t, 520), pn_hz_efd_write(&mut t, 520, 1)),
            (Err(PnEfd::BadFd), PnEfd::BadFd)
        );
        assert_eq!(pn_hz_efd_open(&mut t, 9, 0), 520);
        for fd in [i32::MIN, -1, 0, 511, 576, i32::MAX] {
            assert!(!pn_hz_efd_is(&t, fd) && !pn_hz_efd_close(&mut t, fd));
        }
    }

    #[test]
    fn fcntl_keeps_nonblock_only() {
        let mut t = NONE;
        let fd = pn_hz_efd_open(&mut t, 0, 0);
        let mut ask = |command, arg| pn_hz_efd_fcntl(&mut t, fd, command, arg);
        assert_eq!(
            (
                ask(PN_SK_F_GETFL, 0),
                ask(PN_SK_F_SETFL, 0xffff),
                ask(PN_SK_F_GETFL, 0)
            ),
            (0, 0, i64::from(PN_SK_O_NONBLOCK))
        );
        assert_eq!((ask(PN_SK_F_SETFL, 0), ask(PN_SK_F_GETFL, 0)), (0, 0));
        assert_eq!((ask(F_GETFD, 0), ask(F_SETFD, 1), ask(9, 0)), (0, 0, -22));
        assert_eq!(pn_hz_efd_fcntl(&mut t, 7, PN_SK_F_GETFL, 0), PN_SK_NONE);
    }

    #[test]
    fn the_errors_of_a_read() {
        let mut libc = -1;
        let mut of = |r, node| (pn_hz_efd_error(r, node, &mut libc), libc);
        assert_eq!(
            (of(PnEfd::Done, true), of(PnEfd::BadFd, true)),
            ((0, 0), (9, 9))
        );
        assert_eq!(
            (of(PnEfd::Invalid, false), of(PnEfd::Again, false)),
            ((22, 22), (35, 11))
        );
        assert_eq!(of(PnEfd::Again, true), (11, 11));
    }

    #[test]
    fn poll_answers_for_eventfds_only() {
        let mut t = NONE;
        let (full, empty) = (pn_hz_efd_open(&mut t, 1, 0), pn_hz_efd_open(&mut t, 0, 0));
        let all = PN_SK_POLLIN | POLLRDNORM | PN_SK_POLLOUT;
        let mut p = [
            (full, all),
            (empty, all),
            (empty, PN_SK_POLLIN),
            (7, all),
            (-1, all),
        ]
        .map(|(fd, events)| PnPollFd {
            fd,
            events,
            revents: -1,
        });
        // SAFETY: five elements.
        assert_eq!(unsafe { pn_hz_efd_poll(&t, p.as_mut_ptr(), 5) }, 2);
        assert_eq!(p.map(|p| p.revents), [all, PN_SK_POLLOUT, 0, 0, 0]);
    }

    extern "C" fn is_300(_: *mut c_void, fd: i32) -> bool {
        fd == 300
    }

    #[test]
    fn select_keeps_what_is_ready() {
        let mut t = NONE;
        let (a, b) = (pn_hz_efd_open(&mut t, 1, 0), pn_hz_efd_open(&mut t, 0, 0));
        let of = |fds: &[i32]| {
            let mut set = [0u64; 16];
            for &fd in fds {
                set[bit(fd).0] |= bit(fd).1;
            }
            set
        };
        let (mut r, mut w, mut e) = (of(&[a, b, 300]), of(&[b]), of(&[300]));
        let sets = PnFdSets {
            read: r.as_mut_ptr(),
            write: w.as_mut_ptr(),
            except: e.as_mut_ptr(),
        };
        let mut p = [PnPollFd::default(); 8];
        let polls = |p: &mut [PnPollFd; 8], count, sets, room| {
            // SAFETY: whole sets and at most the eight elements.
            unsafe {
                pn_hz_select_polls(
                    &t,
                    count,
                    sets,
                    is_300,
                    ptr::null_mut(),
                    p.as_mut_ptr(),
                    room,
                )
            }
        };
        assert_eq!(
            (
                polls(&mut p, 300, sets, 8),
                polls(&mut p, -1, sets, 8),
                polls(&mut p, 1024, sets, 4)
            ),
            (0, 0, -1)
        );
        assert_eq!(polls(&mut p, 5000, sets, 8), 5);
        assert_eq!(
            p[..5].iter().map(|p| (p.fd, p.events)).collect::<Vec<_>>(),
            [(300, 1), (a, 1), (b, 1), (b, 4), (300, 0)]
        );
        // SAFETY: the five made above, from these sets.
        unsafe {
            pn_hz_efd_poll(&t, p.as_mut_ptr(), 5);
            p[4].revents = POLLNVAL;
            assert!(!pn_hz_select_answer(sets, p.as_ptr(), 5));
            assert_eq!((r, w, e), (of(&[a, b, 300]), of(&[b]), of(&[300])));
            p[4].revents = 0;
            assert!(pn_hz_select_answer(sets, p.as_ptr(), 5));
        }
        assert_eq!((r, w, e), (of(&[a]), of(&[b]), of(&[])));
        let mut other = of(&[a, 40]);
        let sets = PnFdSets {
            read: other.as_mut_ptr(),
            write: ptr::null_mut(),
            except: ptr::null_mut(),
        };
        assert_eq!(polls(&mut p, 1024, sets, 8), -1, "40 is nobody's");
    }
}
