// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nn::socket`'s Poll and Select.
//!
//! Descriptors of ours go to Android's poll, in slices ([`super::wait`]). A call with none of ours is the offline one's: eventfds, local
//! wireless over IP's sockets, or nothing to wait on (`rt-horizon` `host_os/net/wait.rs`, whose waits are sliced and release the core
//! too). A call that has both looks at the others between slices, with no wait, and its slices are 10 ms then, so an eventfd written
//! meanwhile is seen within 10 ms. Decrypted ssl data waiting over a socket counts as readable ([`ssl::pending_on`]).

use std::ffi::{c_int, c_void};
use std::ptr::null_mut;

use libc::{POLLIN, POLLNVAL, POLLRDNORM, pollfd};
use rt_config::log::Hex;

use super::sockets::{Held, called_from, caller, error_of, fail, host_fd};
use super::{Deadline, poll_slice, ssl, trace};
use crate::online::net::*;

unsafe extern "C" {
    // rt-horizon host_os/net/wait.rs
    fn dm_sk_poll(polls: *mut PollFd, n: u64, ms: c_int) -> c_int;
    fn dm_sk_select(
        count: c_int,
        read: *mut u64,
        write: *mut u64,
        except: *mut u64,
        time: *const i64,
    ) -> c_int;
}

/// The guest's pollfd: Linux's numbers.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const READABLE: i16 = POLLIN | POLLRDNORM;

/// The longest slice of a wait: shorter when the offline descriptors are looked at between two.
fn longest(others: bool) -> i64 {
    if others { 10 } else { 100 }
}

/// # Safety
/// `polls` has `n` entries.
unsafe fn poll_sockets(polls: *mut PollFd, n: u64, ms: c_int) -> c_int {
    // SAFETY: entry i of n, here and below; a guest's list may lie at any address.
    let of = |i: usize| unsafe { polls.add(i).read_unaligned() };
    let all = 0..n as usize;
    if !all.clone().any(|i| host_fd(of(i).fd) >= 0) {
        // SAFETY: the caller's.
        return unsafe { dm_sk_poll(polls, n, ms) };
    }
    // Held: a Close meanwhile waits for this call's end, and its shutdown wakes the poll. What is not ours (any more) is the offline call's.
    let held: Vec<Option<Held>> = all.clone().map(|i| Held::get(of(i).fd)).collect();
    let mut ours: Vec<pollfd> = held
        .iter()
        .enumerate()
        .map(|(i, held)| pollfd {
            fd: held.as_ref().map_or(-1, |held| held.host),
            events: if held.is_some() { of(i).events } else { 0 },
            revents: 0,
        })
        .collect();
    let mut others: Vec<PollFd> = all
        .clone()
        .filter(|&i| held[i].is_none() && of(i).fd >= 0)
        .map(|i| PollFd {
            revents: 0,
            ..of(i)
        })
        .collect();
    let decrypted = |i: usize| of(i).events & READABLE != 0 && ssl::pending_on(of(i).fd) > 0;
    let until = Deadline::after(ms.into());
    loop {
        let ssl = all.clone().any(|i| held[i].is_some() && decrypted(i));
        let slice = if ssl {
            0
        } else {
            until.slice(longest(!others.is_empty()))
        };
        if let Err(error) = poll_slice(&mut ours, slice) {
            return fail(error, "sk_poll_");
        }
        let other = if others.is_empty() {
            0
        } else {
            // SAFETY: the list's own length.
            unsafe { dm_sk_poll(others.as_mut_ptr(), others.len() as u64, 0) }
        };
        let mut ready = 0;
        let mut next = others.iter();
        for (i, held) in held.iter().enumerate() {
            let p = of(i);
            let came = match held {
                Some(held) if held.gone() => POLLNVAL, // closed during the call: no longer the game's socket
                Some(_) if decrypted(i) => ours[i].revents | (p.events & READABLE),
                Some(_) => ours[i].revents,
                None if p.fd >= 0 => match next.next() {
                    Some(p) if other > 0 => p.revents,
                    _ => 0,
                },
                None => 0,
            };
            // SAFETY: as above.
            unsafe { (&raw mut (*polls.add(i)).revents).write_unaligned(came) };
            ready += c_int::from(came != 0);
        }
        if ready != 0 || until.passed() {
            return ready;
        }
    }
}

pub(super) unsafe extern "C" fn poll(polls: *mut c_void, n: u64, ms: c_int) -> c_int {
    let polls = polls.cast::<PollFd>();
    // SAFETY: entry i of n, here and below.
    let of = |i: u64| unsafe { polls.add(i as usize).read_unaligned() };
    let traced = rt_config::env_store::net_trace() && (0..n).any(|i| host_fd(of(i).fd) >= 0);
    let first = 0..if traced { n.min(4) } else { 0 };
    for p in first.clone().map(of) {
        trace!(
            "Poll fd {} events {} ({n} fds, {ms} ms) from {} ...",
            p.fd,
            hex(p.events),
            caller()
        );
    }
    // SAFETY: as above.
    let r = unsafe { poll_sockets(polls, n, ms) };
    for p in first.map(of) {
        trace!(
            "Poll fd {} revents {} = {r} errno {}",
            p.fd,
            hex(p.revents),
            error_of(r.into())
        );
    }
    r
}

/// A short as C's `%#x` prints it.
fn hex(v: i16) -> Hex {
    Hex((c_int::from(v) as u32).into())
}

pub(super) unsafe extern "C" fn poll_from(
    polls: *mut c_void,
    n: u64,
    ms: c_int,
    site: usize,
) -> c_int {
    called_from(site);
    // SAFETY: the game's list.
    unsafe { poll(polls, n, ms) }
}

/// The three sets of 1,024 bits, not on the game's stack.
type Sets = Box<[[u64; 16]; 3]>;

/// # Safety
/// The sets are null or have the words that hold `count` descriptors; `time` is null or a timeval.
unsafe fn select_sockets(count: c_int, [r, w, e]: [*mut u64; 3], time: *const i64) -> c_int {
    let count = count.min(PN_ONET_FD_SETSIZE);
    // SAFETY: the caller's, here and below.
    let asked = |fd| unsafe { pn_mp_onet_fdset_events(r, w, e, fd) };
    if !(0..count).any(|fd| host_fd(fd) >= 0 && asked(fd) != 0) {
        // SAFETY: as above.
        return unsafe { dm_sk_select(count, r, w, e, time) };
    }
    let mut held = Vec::new();
    let mut ours = Vec::new();
    // the offline call's descriptors of the three sets, looked at between slices
    let mut others = Sets::default();
    let mut mixed = false;
    for (fd, events) in (0..count)
        .map(|fd| (fd, asked(fd)))
        .filter(|(_, events)| *events != 0)
    {
        if let Some(socket) = Held::get(fd) {
            ours.push(pollfd {
                fd: socket.host,
                events,
                revents: 0,
            });
            held.push(socket); // for the call, as in Poll
        } else {
            let [r, w, e] = &mut *others;
            // SAFETY: as above.
            unsafe {
                pn_mp_onet_fdset_set_events(
                    fd,
                    events,
                    r.as_mut_ptr(),
                    w.as_mut_ptr(),
                    e.as_mut_ptr(),
                );
            }
            mixed = true;
        }
    }
    // SAFETY: as above.
    let until = Deadline::after(unsafe { pn_mp_onet_select_timeout_ms(time) });
    let mut other = Sets::default();
    let got = loop {
        let got = match poll_slice(&mut ours, until.slice(longest(mixed))) {
            Ok(got) => got,
            Err(error) => return fail(error, "sk_select_"),
        };
        let mut offline = 0;
        if mixed {
            other.copy_from_slice(&*others);
            let [or, ow, oe] = &mut *other;
            // a set the game did not pass is none for the offline call either
            let set = |game: *mut u64, set: &mut [u64; 16]| {
                if game.is_null() {
                    null_mut()
                } else {
                    set.as_mut_ptr()
                }
            };
            let zero = [0i64; 2];
            offline =
                // SAFETY: as above.
                unsafe { dm_sk_select(count, set(r, or), set(w, ow), set(e, oe), zero.as_ptr()) };
            if offline <= 0 {
                other.fill([0; 16]);
            }
        }
        if got > 0 || offline > 0 || until.passed() {
            break got;
        }
    };
    let mut bits = 0;
    // SAFETY: as above.
    unsafe {
        pn_mp_onet_fdset_clear(count, r, w, e);
        if got > 0 {
            for (socket, p) in held.iter().zip(&ours) {
                // a socket closed during the call reports its shutdown (POLLHUP: readable), and the game's next call on it fails
                bits += pn_mp_onet_fdset_apply_revents(socket.g, p.events, p.revents, r, w, e);
            }
        }
        if mixed {
            let [or, ow, oe] = &*other;
            bits += pn_mp_onet_fdset_merge(count, r, w, e, or.as_ptr(), ow.as_ptr(), oe.as_ptr());
        }
    }
    bits
}

pub(super) unsafe extern "C" fn select(
    count: c_int,
    r: *mut u64,
    w: *mut u64,
    e: *mut u64,
    time: *const i64,
) -> c_int {
    // SAFETY: the game's sets and time, here and below.
    let word = |set: *mut u64| {
        Hex(if set.is_null() {
            0
        } else {
            // SAFETY: as above.
            unsafe { set.read_unaligned() }
        })
    };
    let traced = rt_config::env_store::net_trace();
    let before = if traced {
        (word(r), word(w))
    } else {
        (Hex(0), Hex(0))
    };
    // SAFETY: as above.
    let n = unsafe { select_sockets(count, [r, w, e], time) };
    trace!(
        "Select({count}, read {}, write {}, {} ms) = {n}, read {}, write {}",
        before.0,
        before.1,
        // SAFETY: as above.
        unsafe { pn_mp_onet_select_timeout_ms(time) },
        word(r),
        word(w)
    );
    n
}
