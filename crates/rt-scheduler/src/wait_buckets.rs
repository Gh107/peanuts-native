// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Address and condition waits in hle_thread.c, after BananaNative 7f4087c7.
//! G serializes the lists and any change of priority. The host embeds one link
//! in each thread, so blocking and waking need no allocation or extra lock.

use std::ffi::{c_int, c_void};
use std::ptr;

const SYNC: c_int = 4;

/// Zero-initialize once. The heads and linked nodes stay at fixed addresses.
#[repr(C)]
pub struct PnWaitBuckets {
    heads: [*mut PnWaitLink; 64],
    /// Object waits have handle sets instead of one address.
    pub sync: *mut PnWaitLink,
}

/// One registration. The backlink names the slot pointing to this link,
/// either the head or the previous link's next field.
#[derive(Default)]
#[repr(C)]
pub struct PnWaitLink {
    pub thread: *mut c_void,
    pub next: *mut PnWaitLink,
    back: *mut *mut PnWaitLink,
    priority: *const c_int,
    key: u64,
    kind: c_int,
}

fn bucket(key: u64) -> usize {
    let x = key >> 2;
    ((x ^ (x >> 6) ^ (x >> 12)) & 63) as usize
}

/// Insert at the front. A condition waiter joining a mutex registers anew.
///
/// # Safety
/// Hold G. The heads, unlinked node, thread and priority must remain live and
/// stationary until unlink. The key is the condition key or waited-on address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_wait_link(
    queues: *mut PnWaitBuckets,
    link: *mut PnWaitLink,
    thread: *mut c_void,
    priority: *const c_int,
    kind: c_int,
    key: u64,
) {
    // SAFETY: the caller owns the lists under G, including the previous head.
    unsafe {
        let back = if kind == SYNC {
            &raw mut (*queues).sync
        } else {
            &raw mut (*queues).heads[bucket(key)]
        };
        let next = *back;
        link.write(PnWaitLink {
            thread,
            next,
            back,
            priority,
            key,
            kind,
        });
        if !next.is_null() {
            (*next).back = &raw mut (*link).next;
        }
        *back = link;
    }
}

/// # Safety
/// Hold G and pass a registration still linked by pn_sched_wait_link.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_wait_unlink(link: *mut PnWaitLink) {
    // SAFETY: the registration's neighbors and its head are live under G.
    unsafe {
        let PnWaitLink { next, back, .. } = *link;
        *back = next;
        if !next.is_null() {
            (*next).back = back;
        }
        (*link).back = ptr::null_mut();
        (*link).next = ptr::null_mut();
    }
}

/// Select by current priority, then FIFO. Optionally count exact matches
/// during the same scan for mutex handoff and SignalToAddress.
///
/// # Safety
/// Hold G. Pass live queues, kind 1 through 3 and a null or writable count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_wait_pick(
    queues: *const PnWaitBuckets,
    kind: c_int,
    key: u64,
    count: *mut c_int,
) -> *mut c_void {
    let mut best = ptr::null_mut();
    let mut priority = c_int::MAX;
    let mut n = 0;
    // SAFETY: linked nodes and the priorities they refer to stay live under G.
    unsafe {
        let mut p = (*queues).heads[bucket(key)];
        while !p.is_null() {
            if (*p).kind == kind && (*p).key == key {
                n += 1;
                let current = *(*p).priority;
                // Newest first, so an equal priority encountered later is older.
                if current <= priority {
                    best = (*p).thread;
                    priority = current;
                }
            }
            p = (*p).next;
        }
        if !count.is_null() {
            *count = n;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collisions_requeue_and_priority_changes_match_the_full_scan() {
        let mut q = PnWaitBuckets {
            heads: [ptr::null_mut(); 64],
            sync: ptr::null_mut(),
        };
        let mut nodes: [PnWaitLink; 96] = std::array::from_fn(|_| PnWaitLink::default());
        let mut priorities = [0; 96];
        let mut active: Vec<(usize, i32, u64)> = Vec::new();
        let mut seed = 75u32;
        let mut draw = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        // SAFETY: the arrays and heads stay in place in this single-threaded test.
        unsafe {
            let links = nodes.as_mut_ptr();
            let prios = priorities.as_mut_ptr();
            for _ in 0..10_000 {
                let i = draw(96);
                if let Some(pos) = active.iter().position(|a| a.0 == i) {
                    pn_sched_wait_unlink(links.add(i));
                    active.remove(pos);
                }
                let kind = 1 + draw(4) as i32;
                let key = (draw(8) as u64) << 24; // deliberate collisions
                if draw(5) != 0 {
                    pn_sched_wait_link(
                        &raw mut q,
                        links.add(i),
                        links.add(i).cast(),
                        prios.add(i),
                        kind,
                        key,
                    );
                    active.push((i, kind, key));
                }
                *prios.add(draw(96)) = draw(4) as i32;
                let k = 1 + draw(3) as i32;
                let mut n = -1;
                let got = pn_sched_wait_pick(&raw const q, k, key, &mut n);
                let matching = active.iter().filter(|a| a.1 == k && a.2 == key);
                assert_eq!(n as usize, matching.clone().count());
                let first = matching.min_by_key(|a| *prios.add(a.0));
                assert_eq!(
                    got,
                    first.map_or(ptr::null_mut(), |a| links.add(a.0).cast())
                );
                let mut p = q.sync;
                for a in active.iter().rev().filter(|a| a.1 == SYNC) {
                    assert_eq!(p, links.add(a.0));
                    p = (*p).next;
                }
                assert!(p.is_null());
            }
            for (i, _, _) in active {
                pn_sched_wait_unlink(links.add(i));
            }
            assert!(q.heads.iter().all(|p| p.is_null()) && q.sync.is_null());
        }
    }
}
