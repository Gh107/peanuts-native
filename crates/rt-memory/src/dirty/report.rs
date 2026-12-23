// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the tracker says: about a failed protection, in the crash report, about the code that writes protected pages
//! (`DM_DIRTY_FAULT_SITES`) and about one texture.

use super::fault::{self, BUSY, CALLS, CLOCK, NONE, PROTECTED, Range, UNSEEN, find_range};
use super::{Failed, error_text, find, pn_mem_dirty_block_bytes};
use rt_config::log::{Hex, log};
use std::ffi::{CStr, c_char, c_void};
use std::fmt::{self, Write as _};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed, Ordering::SeqCst};

/// The first failed protection of a pool. Each protection splits a map, and past `vm.max_map_count` `mprotect` answers ENOMEM.
pub(super) fn failed(f: &Failed, [pool, base, end]: [usize; 3]) {
    let maps = std::fs::read("/proc/self/maps");
    let maps = maps.map_or(-1, |m| m.iter().filter(|&&c| c == b'\n').count() as i64);
    let most = std::fs::read_to_string("/proc/sys/vm/max_map_count");
    let most: i64 = most.map_or(-1, |m| m.trim().parse().unwrap_or(-1));
    log(format_args!(
        "[RED] dirty-page tracking: mprotect(read-only) of {:#x}+{:#x} failed (errno {}: {}; {} runs in this call, {} mprotect failures so far) in pool {pool:#x} (range {base:#x}-{end:#x}); process mappings {maps}, vm.max_map_count {most}: those pages stay writable and their textures upload again at every check{}",
        f.at,
        f.len,
        f.error,
        error_text(f.error),
        f.calls,
        CALLS.failed.load(SeqCst),
        if f.stuck > 0 {
            "; some could not be made writable again and stay protected (their first write faults and unprotects them)"
        } else {
            ""
        }
    ));
}

/// Says once that a wait for a page took too long. The wait cannot: it may be the fault signal's.
pub(super) fn stuck() {
    static SAID: AtomicBool = AtomicBool::new(false);
    let page = fault::STUCK.load(Relaxed);
    if page != 0 && !SAID.swap(true, Relaxed) {
        log(format_args!(
            "[RED] dirty-page tracking: page {page:#x} stuck 'busy' for over {} ms (the thread changing its protection has not finished), no longer waiting",
            fault::BUSY_MS
        ));
    }
}

/// Text in a buffer of the caller's, cut at its end: the crash report must not allocate, the process may have died in the allocator.
struct Text<'a> {
    to: &'a mut [u8],
    len: usize,
}

impl fmt::Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = &mut self.to[self.len..];
        let n = s.len().min(room.len());
        room[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn say(line: fmt::Arguments) {
    let mut buffer = [0; 512];
    let mut text = Text {
        to: &mut buffer,
        len: 0,
    };
    let _ = text.write_fmt(line);
    // SAFETY: the buffer's first bytes. Not `std`'s stderr: it has a lock.
    unsafe { libc::write(2, text.to.as_ptr().cast(), text.len) };
}

/// For the crash report, about a write fault nobody claimed: every range that covers the address, ended ones too, with the page's
/// state. A read-only page that no live range has as protected is a protection nobody owns.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_explain(at: *mut c_void) {
    let at = at.addr();
    let (mut found, mut next) = (0, 0);
    find_range(|range| {
        let i = next;
        next += 1;
        if at < range.base() || at >= range.end() {
            return false;
        }
        let page = range.page_of(at);
        let pages = range.pages();
        let ever = pages.ever.get(page).is_some_and(|e| e.load(Relaxed));
        say(format_args!(
            "[dm] fault dirty: range {i} {} pool {:#x} ({:#x}-{:#x}): page state {} (0 none, 1 protected, 2 busy), generation {} (clock {}), ever protected {}\n",
            if range.live.load(SeqCst) {
                "live"
            } else {
                "retired"
            },
            range.pool.load(Relaxed),
            range.base(),
            range.end(),
            range.state(page),
            pages.written.get(page).map_or(0, |w| w.load(SeqCst)),
            CLOCK.load(SeqCst),
            u8::from(ever)
        ));
        found += 1;
        found == 8
    });
    let error = CALLS.errno.load(SeqCst);
    say(format_args!(
        "[dm] fault dirty: {found} ranges cover it; blocks of {} KiB; mprotect failures {}, the last errno {error} ({}) on {:#x}+{:#x} to prot {}\n",
        pn_mem_dirty_block_bytes() >> 10,
        CALLS.failed.load(SeqCst),
        error_text(error),
        Hex(CALLS.at.load(SeqCst) as u64),
        Hex(CALLS.len.load(SeqCst) as u64),
        CALLS.protection.load(SeqCst)
    ));
    let stuck = fault::STUCK.load(SeqCst);
    if stuck != 0 {
        say(format_args!(
            "[dm] fault dirty: page {stuck:#x} stayed busy for over {} ms: the thread changing its protection had not finished\n",
            fault::BUSY_MS
        ));
    }
}

/// `DM_DIRTY_FAULT_SITES`: every `ms` milliseconds the 12 places with the most write faults, so that a game that writes the same bytes
/// each frame can be traced to the routine. `name` writes an address as module and offset.
///
/// # Safety
/// `name` must write a C string of at most the bytes it is given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_fault_sites(
    ms: u64,
    name: unsafe extern "C" fn(at: u64, to: *mut c_char, n: usize),
) {
    static LAST: Mutex<u64> = Mutex::new(0);
    let now = fault::now();
    let Ok(mut last) = LAST.lock() else { return };
    if *last == 0 {
        *last = now;
    }
    if now - *last < ms * 1_000_000 || now == *last {
        return;
    }
    let seconds = (now - std::mem::replace(&mut *last, now)) as f64 / 1e9;
    drop(last);
    let taken = fault::SITES.each_ref().map(|s| {
        let (faults, pages) = (s.faults.swap(0, Relaxed), s.pages.swap(0, Relaxed));
        (faults, pages, s.pc.load(SeqCst), s.lr.load(Relaxed))
    });
    let sum = |of: fn(&(u64, u64, u64, u64)) -> u64| taken.iter().map(of).sum::<u64>() as f64;
    log(format_args!(
        "[dirty] write fault sites ({seconds:.1} s, DM_DIRTY_FAULT_SITES): {:.0} faults a second releasing {:.0} pages a second ({} not counted, table full)",
        sum(|t| t.0) / seconds,
        sum(|t| t.1) / seconds,
        fault::SITES_LOST.swap(0, SeqCst)
    ));
    let mut most: Vec<_> = taken.into_iter().filter(|t| t.0 > 0).collect();
    most.sort_by_key(|t| std::cmp::Reverse(t.0));
    for (faults, pages, pc, lr) in most.into_iter().take(12) {
        let named = |at: u64| {
            let mut to = [0; 96];
            // SAFETY: the caller's contract.
            unsafe {
                name(at, to.as_mut_ptr(), to.len());
                CStr::from_ptr(to.as_ptr()).to_string_lossy().into_owned()
            }
        };
        log(format_args!(
            "[dirty]   {} (lr {}): {:.0} faults a second, {:.0} pages released a second",
            named(pc),
            named(lr),
            faults as f64 / seconds,
            pages as f64 / seconds
        ));
    }
}

/// The range a texture kept, the range now, and the states and generations of its pages, as text (`DM_VK_NANSCAN`).
///
/// # Safety
/// `span` must be null or from `pn_mem_dirty_span`, `to` must take `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_debug(
    span: *const c_void,
    at: *const c_void,
    len: usize,
    stamp: u64,
    to: *mut c_char,
    n: usize,
) {
    // SAFETY: the caller's contract.
    let (kept, to) = unsafe {
        let to = std::slice::from_raw_parts_mut(to.cast::<u8>(), n);
        (span.cast::<Range>().as_ref(), to)
    };
    let Some((end, to)) = to.split_last_mut() else {
        return;
    };
    let mut text = Text { to, len: 0 };
    let (at, now) = (at.addr(), find(at.addr(), len));
    let (mut states, mut unseen, mut newest) = ([0; 3], 0, 0);
    if let Some(range) = now.filter(|_| len > 0) {
        for page in range.page_of(at)..=range.page_of(at + len - 1) {
            let written = range.pages().written.get(page);
            let written = written.map_or(0, |w| w.load(SeqCst));
            states[usize::from(range.state(page).min(BUSY))] += 1;
            unseen += u32::from(written == UNSEEN);
            newest = newest.max(written);
        }
    }
    let from = |r: Option<&Range>, of: fn(&Range) -> usize| Hex(r.map_or(0, of) as u64);
    let _ = write!(
        text,
        "mprotect failures {} (errno {}, last {:#x}+{:#x} prot {}); {unseen} pages whose protection failed; ",
        CALLS.failed.load(SeqCst),
        CALLS.errno.load(SeqCst),
        Hex(CALLS.at.load(SeqCst) as u64),
        Hex(CALLS.len.load(SeqCst) as u64),
        CALLS.protection.load(SeqCst)
    );
    let _ = write!(
        text,
        "kept range {:#x} ({}, {:#x}-{:#x}), range now {:#x} ({:#x}-{:#x}, base mem {:#x}); {} pages: {} protected, {} writable, {} busy; newest page generation {newest}, stamp {stamp}, clock {}",
        span.addr(),
        if kept.is_some_and(|r| r.live.load(SeqCst)) {
            "live"
        } else {
            "dead"
        },
        from(kept, Range::base),
        from(kept, Range::end),
        now.map_or(0, |r| std::ptr::from_ref(r).addr()),
        from(now, Range::base),
        from(now, Range::end),
        from(now, |r| r.pool.load(Relaxed)),
        states.iter().sum::<u32>(),
        states[usize::from(PROTECTED)],
        states[usize::from(NONE)],
        states[usize::from(BUSY)],
        CLOCK.load(SeqCst)
    );
    let len = text.len;
    match text.to.get_mut(len) {
        Some(after) => *after = 0,
        None => *end = 0,
    }
}
