// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_thread.c and engine/gfx/vk_android/vka_exec.c.
//! How urgent the host's scheduler takes a thread to be: the class of a guest thread, from its Switch priority, and the priority of
//! the thread that records the replay.
//!
//! Every guest thread runs in the highest class, whatever its priority, and the performance controller keeps all of them on fast
//! cores at high clocks. `DM_QOS_MAP=1` gives them a class by priority instead (off by default until a phone A/B shows that it
//! saves power without dropping frames).
//!
//! The C side keeps the threads and the calls: a class is set by `plat_qos_set_self`, which knows what the system has for it.

use std::ffi::{CStr, c_char};

/// The classes, in rising order (engine/host/plat/plat.h `plat_qos_t`).
pub const PN_THREAD_UTILITY: u32 = 0x11;
pub const PN_THREAD_INITIATED: u32 = 0x19;
pub const PN_THREAD_INTERACTIVE: u32 = 0x21;

/// The recording thread's priority where `DM_VK_REPLAY_NICE` says nothing that can be one: the encoder's and the completion thread's.
pub const PN_REPLAY_NICE: i32 = -8;

/// Which Switch priorities get which class. A lower number is more urgent; the main thread is 44. All zero: no map.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnThreadBands {
    /// Classes follow the priorities; without it every guest thread is `PN_THREAD_INTERACTIVE`.
    pub map: bool,
    /// The last priority that is `PN_THREAD_INTERACTIVE`.
    pub interactive: i32,
    /// The last that is `PN_THREAD_INITIATED`; what comes after it is `PN_THREAD_UTILITY`.
    pub initiated: i32,
}

impl PnThreadBands {
    fn class(self, priority: i32) -> u32 {
        if !self.map || priority <= self.interactive {
            PN_THREAD_INTERACTIVE
        } else if priority <= self.initiated {
            PN_THREAD_INITIATED
        } else {
            PN_THREAD_UTILITY
        }
    }
}

/// A number at the start of `s` as C's `atoi` and `%d` read it (blanks, a sign, digits), and what comes after it.
fn number(s: &[u8]) -> Option<(i32, &[u8])> {
    let blank = |c: &u8| matches!(c, b' ' | b'\t'..=b'\r');
    let s = &s[s.iter().take_while(|c| blank(c)).count()..];
    let (sign, s) = match s {
        [b'-', rest @ ..] => (-1, rest),
        [b'+', rest @ ..] => (1, rest),
        _ => (1, s),
    };
    let n = s.iter().take_while(|c| c.is_ascii_digit()).count();
    let v = s[..n].iter().fold(0i64, |v, c| {
        (v * 10 + i64::from(c - b'0')).min(1 + i64::from(i32::MAX))
    });
    let v = (sign * v).clamp(i32::MIN.into(), i32::MAX.into()) as i32;
    (n != 0).then_some((v, &s[n..]))
}

fn bands(map: &[u8], edges: &[u8]) -> PnThreadBands {
    let mut b = PnThreadBands {
        map: number(map).is_some_and(|(v, _)| v != 0),
        interactive: 44,
        initiated: 59,
    };
    if let Some((first, rest)) = number(edges) {
        b.interactive = first;
        if let Some((second, _)) = rest.strip_prefix(b",").and_then(number) {
            b.initiated = second;
        }
    }
    b
}

/// The classes `DM_QOS_MAP` and `DM_QOS_EDGES` (`e1,e2`, by default 44,59) ask for; NULL: not set.
///
/// # Safety
///
/// Each must be NULL or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_thread_bands(
    map: *const c_char,
    edges: *const c_char,
) -> PnThreadBands {
    let bytes = |s: *const c_char| {
        if s.is_null() {
            return &[][..];
        }
        // SAFETY: the caller's contract above.
        unsafe { CStr::from_ptr(s) }.to_bytes()
    };
    bands(bytes(map), bytes(edges))
}

/// The class of a guest thread with this Switch priority.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_thread_class(bands: PnThreadBands, priority: i32) -> u32 {
    bands.class(priority)
}

/// Whether the owner of a lock runs in the class of a thread that waits for it until the lock is handed over, as Horizon's kernel
/// lends the waiter's priority: an urgent waiter is never held up by an owner on a slow core.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_thread_lends(bands: PnThreadBands, waiter: u32, owner: u32) -> bool {
    bands.map && waiter > owner
}

/// The priority of the thread that records submissions. All zero: none has yet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnReplayNice {
    /// The thread, 0 for none.
    pub tid: i32,
    /// The nice value it was made with.
    pub own: i32,
    /// What was asked for last, once `asked`: a nice value, 0 for its own.
    pub want: i32,
    pub asked: bool,
}

/// Another thread records from now on: its nice value, 0 when it is not `known`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_replay_thread(s: &mut PnReplayNice, tid: i32, known: bool, own: i32) {
    *s = PnReplayNice {
        tid,
        own: if known { own } else { 0 },
        ..Default::default()
    };
}

/// Whether the recording thread's nice value is to be set, to `nice`: `want` is `DM_VK_REPLAY_NICE`, which can change while the game
/// runs, 0 for the one the thread was made with. Each value is asked for once, whether or not the system takes it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_replay_nice(s: &mut PnReplayNice, want: i32, nice: &mut i32) -> bool {
    let want = if (-20..=19).contains(&want) {
        want
    } else {
        PN_REPLAY_NICE
    };
    if s.asked && s.want == want {
        return false;
    }
    (s.want, s.asked) = (want, true);
    *nice = if want == 0 { s.own } else { want };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_guest_thread_is_interactive_without_the_map() {
        for map in ["", "0", "no", "-0", " 0x1"] {
            let b = bands(map.as_bytes(), b"1,2");
            assert!(!b.map, "{map:?}");
            assert!(
                [-1, 0, 44, 63]
                    .iter()
                    .all(|&p| b.class(p) == PN_THREAD_INTERACTIVE)
            );
            assert!(!pn_sched_thread_lends(
                b,
                PN_THREAD_INTERACTIVE,
                PN_THREAD_UTILITY
            ));
        }
    }

    #[test]
    fn the_map_gives_a_class_by_priority() {
        let b = bands(b"1", b"");
        assert_eq!(
            [0, 44, 45, 59, 60, 63].map(|p| b.class(p)),
            [
                PN_THREAD_INTERACTIVE,
                PN_THREAD_INTERACTIVE,
                PN_THREAD_INITIATED,
                PN_THREAD_INITIATED,
                PN_THREAD_UTILITY,
                PN_THREAD_UTILITY
            ]
        );
    }

    #[test]
    fn the_edges_move() {
        for (edges, want) in [
            ("30,40", (30, 40)),
            (" 30, 40x", (30, 40)),
            ("30", (30, 59)),
            ("30 ,40", (30, 59)),
            ("30,", (30, 59)),
            (",40", (44, 59)),
            ("x", (44, 59)),
            ("-1,+7", (-1, 7)),
        ] {
            let b = bands(b"1", edges.as_bytes());
            assert_eq!((b.interactive, b.initiated), want, "{edges:?}");
        }
        assert_eq!(number(b"99999999999999999999"), Some((i32::MAX, &b""[..])));
        assert_eq!(number(b"-99999999999999999999"), Some((i32::MIN, &b""[..])));
    }

    #[test]
    fn a_waiter_lends_only_a_higher_class() {
        let b = bands(b"1", b"");
        assert!(pn_sched_thread_lends(
            b,
            PN_THREAD_INTERACTIVE,
            PN_THREAD_UTILITY
        ));
        assert!(!pn_sched_thread_lends(
            b,
            PN_THREAD_UTILITY,
            PN_THREAD_UTILITY
        ));
        assert!(!pn_sched_thread_lends(
            b,
            PN_THREAD_UTILITY,
            PN_THREAD_INITIATED
        ));
    }

    #[test]
    fn the_replay_priority_is_set_once_per_change() {
        let mut s = PnReplayNice::default();
        let ask = |s: &mut PnReplayNice, want| {
            let mut nice = 99;
            pn_sched_replay_nice(s, want, &mut nice).then_some(nice)
        };
        pn_sched_replay_thread(&mut s, 10, true, -4);
        assert_eq!(ask(&mut s, -8), Some(-8));
        assert_eq!(ask(&mut s, -8), None);
        assert_eq!(
            ask(&mut s, 50),
            None,
            "no nice value: the default, which it has"
        );
        assert_eq!(ask(&mut s, 0), Some(-4), "back to its own");
        assert_eq!(ask(&mut s, 0), None);
        pn_sched_replay_thread(&mut s, 11, false, 7);
        assert_eq!(
            ask(&mut s, 0),
            Some(0),
            "a new thread is asked again; its own is not known"
        );
        assert_eq!(ask(&mut s, 19), Some(19));
    }
}
