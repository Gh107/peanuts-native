// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Diagnostics of placed memory (`vka_mem.c`), logging only: what the placements were asked for, and placements of a range
//! that was given back shortly before.
//!
//! `vka_mem.c` calls everything here under its `g_pl` (`pool_need` holds it around `place_pool`; place and detach run under
//! it), so the lock here is never waited for. The times waited for give-backs are atomics of `vka_mem.c` instead, since
//! threads add to them without `g_pl` (the give-back worker, the game's thread finalizing a pool);
//! [`pn_mem_place_diag_line`] is given them.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char};
use std::io::Write;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Asks counted by their own text; past that many texts they count as others.
const ASKS: usize = 16;
/// The give-backs remembered.
const GONE: usize = 64;
/// The asks named on the line.
const TOP: usize = 3;
/// A placement of a range given back at most this long before counts as placed again.
const AGAIN_NS: u64 = 2_000_000_000;

/// The asks with one text that placed bytes.
#[derive(Clone, Copy)]
struct Ask {
    why: &'static CStr,
    n: u64,
    bytes: u64,
}

/// The segment `[lo, hi)`, given back or queued for it (`detach`) at `t` (ns).
struct Gone {
    lo: u64,
    hi: u64,
    t: u64,
}

struct PlaceDiag {
    asks: Vec<Ask>,
    /// The asks past [`ASKS`] texts.
    other_n: u64,
    other_bytes: u64,
    /// The last [`GONE`] give-backs, the newest last.
    gone: VecDeque<Gone>,
    /// Placements whose range (same start and size) was given back at most [`AGAIN_NS`] before.
    again_n: u64,
    again_bytes: u64,
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

impl PlaceDiag {
    const fn new() -> Self {
        Self {
            asks: Vec::new(),
            other_n: 0,
            other_bytes: 0,
            gone: VecDeque::new(),
            again_n: 0,
            again_bytes: 0,
        }
    }

    /// By the text, not the pointer: a literal may have one copy per file.
    fn asked(&mut self, why: &'static CStr, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Some(ask) = self.asks.iter_mut().find(|a| a.why == why) {
            ask.n += 1;
            ask.bytes = ask.bytes.wrapping_add(bytes);
        } else if self.asks.len() < ASKS {
            self.asks.push(Ask { why, n: 1, bytes });
        } else {
            self.other_n += 1;
            self.other_bytes = self.other_bytes.wrapping_add(bytes);
        }
    }

    fn gone(&mut self, lo: u64, hi: u64, now: u64) {
        if self.gone.len() == GONE {
            self.gone.pop_front();
        }
        self.gone.push_back(Gone { lo, hi, t: now });
    }

    fn placed(&mut self, lo: u64, hi: u64, now: u64) {
        // Newest first: past one that is too old, the rest are older.
        let mut recent = self
            .gone
            .iter_mut()
            .rev()
            .take_while(|g| now.wrapping_sub(g.t) <= AGAIN_NS);
        if let Some(g) = recent.find(|g| (g.lo, g.hi) == (lo, hi)) {
            // This give-back is used up.
            (g.lo, g.hi) = (0, 0);
            self.again_n += 1;
            self.again_bytes = self.again_bytes.wrapping_add(hi.wrapping_sub(lo));
        }
    }

    fn line(&self, waits: u64, waited_ns: u64) -> Vec<u8> {
        let mut out = Vec::new();
        // (Writing to a Vec does not fail.)
        let _ = write!(
            out,
            "; waited for give-backs {:.0} ms ({waits}); by ask:",
            waited_ns as f64 / 1e6
        );
        // Most bytes first, the earlier ask first among equals.
        let mut rows = self.asks.clone();
        rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
        let (top, rest) = rows.split_at(TOP.min(rows.len()));
        let mut sep = "";
        for r in top {
            let _ = write!(out, "{sep} ");
            out.extend_from_slice(r.why.to_bytes());
            let _ = write!(out, " {} ({:.0} MiB)", r.n, mib(r.bytes));
            sep = ",";
        }
        let (n, bytes) = rest
            .iter()
            .fold((self.other_n, self.other_bytes), |(n, bytes), r| {
                (n + r.n, bytes.wrapping_add(r.bytes))
            });
        if n != 0 {
            let _ = write!(out, "{sep} the rest {n} ({:.0} MiB)", mib(bytes));
        } else if top.is_empty() {
            out.extend_from_slice(b" none");
        }
        let _ = write!(
            out,
            "; placed again within {} s of their give-back {} ({:.0} MiB)",
            AGAIN_NS / 1_000_000_000,
            self.again_n,
            mib(self.again_bytes)
        );
        out
    }
}

static DIAG: Mutex<PlaceDiag> = Mutex::new(PlaceDiag::new());

fn diag() -> MutexGuard<'static, PlaceDiag> {
    DIAG.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An ask for `why` (null: no reason given) placed `bytes`. 0: nothing placed, not counted.
///
/// # Safety
/// `why` must be null or a constant string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_place_asked(why: *const c_char, bytes: u64) {
    let why = if why.is_null() {
        c"(no reason)"
    } else {
        // SAFETY: the caller's contract.
        unsafe { CStr::from_ptr(why) }
    };
    diag().asked(why, bytes);
}

/// The segment `[lo, hi)` left the table to be given back (`now`, ns).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_place_gone(lo: u64, hi: u64, now: u64) {
    diag().gone(lo, hi, now);
}

/// `[lo, hi)` is placed (`now`, ns): counted when it was given back at most 2 s before, once per give-back.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_place_placed(lo: u64, hi: u64, now: u64) {
    diag().placed(lo, hi, now);
}

/// The tail of the "N placements" line: the `waits` for give-backs and their time, the asks that placed most bytes, the
/// placements again. Cut to `cap` bytes with its NUL.
///
/// # Safety
/// `out` must hold `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_place_diag_line(
    waits: u64,
    waited_ns: u64,
    out: *mut c_char,
    cap: usize,
) {
    if cap == 0 {
        return;
    }
    let line = diag().line(waits, waited_ns);
    let n = line.len().min(cap - 1);
    // SAFETY: n + 1 <= cap.
    unsafe {
        ptr::copy_nonoverlapping(line.as_ptr(), out.cast(), n);
        *out.add(n) = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;
    const S: u64 = 1_000_000_000;

    fn line(d: &PlaceDiag, waits: u64, ns: u64) -> String {
        String::from_utf8(d.line(waits, ns)).unwrap()
    }

    fn some_asks() -> PlaceDiag {
        let mut d = PlaceDiag::new();
        // An equal text at another address.
        let copy: &'static CStr = Box::leak(c"a buffer".to_owned().into_boxed_c_str());
        d.asked(c"a buffer", 4 * MIB);
        d.asked(copy, 4 * MIB);
        d.asked(c"a buffer", 0);
        d.asked(c"the pool's address", 64 * MIB);
        d.asked(c"a texture's address, block-compressed", 16 * MIB);
        d.asked(c"a texture's address", 2 * MIB);
        d.asked(c"a linear texture", MIB);
        d
    }

    #[test]
    fn asks_count_by_their_text() {
        let mut d = some_asks();
        assert_eq!(d.asks.len(), 5);
        assert_eq!((d.asks[0].n, d.asks[0].bytes), (2, 8 * MIB));
        for i in 0..20 {
            let text = std::ffi::CString::new(format!("ask {i}")).unwrap();
            d.asked(Box::leak(text.into_boxed_c_str()), MIB);
        }
        assert_eq!((d.asks.len(), d.other_n, d.other_bytes), (16, 9, 9 * MIB));
        // A full table still counts the texts it has.
        d.asked(c"a buffer", MIB);
        assert_eq!((d.asks[0].n, d.other_n), (3, 9));
    }

    #[test]
    fn the_line_names_the_top_asks_and_the_rest() {
        assert_eq!(
            line(&some_asks(), 2, 61_500_000),
            "; waited for give-backs 62 ms (2); by ask: the pool's address 1 (64 MiB), a texture's address, \
             block-compressed 1 (16 MiB), a buffer 2 (8 MiB), the rest 2 (3 MiB); placed again within 2 s of their \
             give-back 0 (0 MiB)"
        );
        assert_eq!(
            line(&PlaceDiag::new(), 0, 0),
            "; waited for give-backs 0 ms (0); by ask: none; placed again within 2 s of their give-back 0 (0 MiB)"
        );
    }

    #[test]
    fn the_line_rounds_halves_to_even_as_printf_does() {
        let mut d = PlaceDiag::new();
        d.asked(c"a", 5 * MIB / 2);
        d.asked(c"b", MIB / 2);
        assert_eq!(
            line(&d, 1, 500_000),
            "; waited for give-backs 0 ms (1); by ask: a 1 (2 MiB), b 1 (0 MiB); placed again within 2 s of their \
             give-back 0 (0 MiB)"
        );
    }

    #[test]
    fn a_range_placed_within_2_s_of_its_give_back_counts_once() {
        let mut d = PlaceDiag::new();
        let mut again = |gone: bool, lo, hi, now| {
            let before = d.again_n;
            if gone {
                d.gone(lo, hi, now);
            } else {
                d.placed(lo, hi, now);
            }
            d.again_n - before
        };
        let now = 10 * S;
        again(true, 0x10_0000, 0x90_0000, now);
        assert_eq!(again(false, 0x10_0000, 0x80_0000, now + 1000), 0);
        assert_eq!(again(false, 0x10_0000, 0x90_0000, now + 3 * S / 2), 1);
        assert_eq!(again(false, 0x10_0000, 0x90_0000, now + 8 * S / 5), 0);
        again(true, 0x20_0000, 0x30_0000, now);
        assert_eq!(again(false, 0x20_0000, 0x30_0000, now + 2 * S + 1), 0);
        assert_eq!(again(false, 0x20_0000, 0x30_0000, now + 2 * S), 1);
        assert_eq!(d.again_bytes, 9 * MIB);
    }

    #[test]
    fn the_last_64_give_backs_are_remembered() {
        let mut d = PlaceDiag::new();
        let at = |i: u64| (0x100_0000 + i * 0x1_0000, 0x101_0000 + i * 0x1_0000);
        for i in 0..100 {
            d.gone(at(i).0, at(i).1, S);
        }
        for (i, again_n) in [(99, 1), (36, 2), (35, 2)] {
            d.placed(at(i).0, at(i).1, S + 1);
            assert_eq!(d.again_n, again_n, "{i}");
        }
    }

    #[test]
    fn the_c_line_is_cut_to_its_room() {
        // SAFETY: no reason given.
        unsafe { pn_mem_place_asked(ptr::null(), MIB) };
        pn_mem_place_gone(0x1000, 0x2000, S);
        pn_mem_place_placed(0x1000, 0x2000, S);
        let line = |cap: usize| {
            let mut out = vec![0x55u8; cap + 1];
            // SAFETY: out holds cap bytes.
            unsafe { pn_mem_place_diag_line(0, 0, out.as_mut_ptr().cast(), cap) };
            assert_eq!(out.pop(), Some(0x55), "nothing past cap");
            out
        };
        let whole = "; waited for give-backs 0 ms (0); by ask: (no reason) 1 (1 MiB); placed again within 2 s of their \
                     give-back 1 (0 MiB)";
        assert_eq!(&line(512)[..=whole.len()], format!("{whole}\0").as_bytes());
        assert_eq!(line(20), format!("{}\0", &whole[..19]).as_bytes());
        assert_eq!(line(1), [0]);
        assert_eq!(line(0), []);
    }
}
