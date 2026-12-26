// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The protections of the guest block's pages, kept current by the changes this library makes itself, so that a swap of a
//! pool need not read `/proc/self/maps` (about 10 ms with thousands of maps) for them (`vka_mem.c` `prot_runs`).
//!
//! One word per page. A change is announced before its system call ([`ProtCache::begin`]) and settled after it
//! ([`ProtCache::end`]). The kernel's order of two calls and the order they are settled in can differ, so a page two changes
//! met on is known afterwards only if both wanted the same; otherwise it is unknown, and the text is read for it. A read of the
//! text fills in unknown pages only, and none that a change touched since the read began ([`ProtCache::fill`]).

use std::io::{self, BufRead};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::SeqCst};

use crate::prot_runs::{self, PnMemProtRun};

const PAGE: u64 = 4096;
/// The value of a page that is not mapped (0 to 7: `PROT_*`).
const UNMAPPED: u32 = 8;
const VALUE: u32 = 15;
/// The value is the page's, or with changes under way what all of them set.
const KNOWN: u32 = 1 << 4;
/// Changes met on the page and did not agree.
const CLASH: u32 = 1 << 5;
/// Changes under way.
const ONE: u32 = 1 << 6;
const COUNT: u32 = 1023 << 6;
/// For an unknown page: the text read that had begun last when the page became unknown.
const STAMP: u32 = 16;

/// A page's value for a `PnMemProtRun::prot`; none: unknown.
fn value(prot: i32) -> Option<u32> {
    match prot {
        -1 => Some(UNMAPPED),
        0..=7 => Some(prot as u32),
        _ => None,
    }
}

fn prot(value: u32) -> i32 {
    if value == UNMAPPED { -1 } else { value as i32 }
}

pub struct ProtCache {
    base: u64,
    hi: u64,
    /// The system's page size: its calls round a length up to it.
    system: u64,
    words: &'static [AtomicU32],
    /// The text read that began last, 1 to 65535 and around.
    read: AtomicU32,
    /// Memory outside the guest block: only the pages asked for are filled in.
    outside: bool,
}

impl ProtCache {
    /// For the block `[lo, lo + size)`, every page unknown. The words stay for the process's life and take memory once used.
    pub fn new(lo: u64, size: u64, system: u64) -> Option<Self> {
        let base = lo & !(PAGE - 1);
        let hi = lo.checked_add(size)?;
        let pages = usize::try_from((hi - base).div_ceil(PAGE)).ok()?;
        let layout = std::alloc::Layout::array::<AtomicU32>(pages).ok()?;
        if pages == 0 {
            return None;
        }
        // SAFETY: the layout is not empty; zeroed memory is a valid AtomicU32, and it is never freed.
        let words = unsafe {
            let at = std::alloc::alloc_zeroed(layout).cast::<AtomicU32>();
            if at.is_null() {
                return None;
            }
            std::slice::from_raw_parts(at, pages)
        };
        Some(Self {
            base,
            hi,
            system: system.max(PAGE),
            words,
            read: AtomicU32::new(0),
            outside: false,
        })
    }

    /// The words of `[lo, hi)`'s pages inside the block. No panic: the fault handler gets here.
    fn words(&self, lo: u64, hi: u64) -> &[AtomicU32] {
        let (lo, hi) = (lo.max(self.base), hi.min(self.hi));
        if lo >= hi {
            return &[];
        }
        let first = ((lo - self.base) / PAGE) as usize;
        let end = (hi - self.base).div_ceil(PAGE) as usize;
        self.words.get(first..end).unwrap_or(&[])
    }

    fn called(&self, lo: u64, len: u64) -> &[AtomicU32] {
        let end = lo.saturating_add(len).saturating_add(self.system - 1);
        self.words(lo, end & !(self.system - 1))
    }

    fn unknown(&self) -> u32 {
        self.read.load(SeqCst) << STAMP
    }

    /// Before a system call that gives `[lo, lo + len)` the protection `to`; `to` neither `PROT_*` nor -1: a swap, which passes
    /// through others and agrees with no other change. Atomics only, as [`Self::end`]: the dirty tracker's fault handler calls it.
    pub fn begin(&self, lo: u64, len: u64, to: i32) {
        let to = value(to);
        for w in self.called(lo, len) {
            let mut old = w.load(SeqCst);
            loop {
                let new = match (old & COUNT, to) {
                    (COUNT, _) => {
                        // (1023 threads in a call for one page)
                        std::hint::spin_loop();
                        old = w.load(SeqCst);
                        continue;
                    }
                    (0, Some(v)) => ONE | KNOWN | v,
                    (0, None) => ONE,
                    (_, Some(v)) if old & (KNOWN | VALUE) == KNOWN | v => old + ONE,
                    _ => (old + ONE) | CLASH,
                };
                match w.compare_exchange_weak(old, new, SeqCst, SeqCst) {
                    Ok(_) => break,
                    Err(now) => old = now,
                }
            }
        }
    }

    /// After the call `begin` announced: the pages have `to` now; neither `PROT_*` nor -1: not known (the call failed).
    pub fn end(&self, lo: u64, len: u64, to: i32) {
        let to = value(to);
        for w in self.called(lo, len) {
            let mut old = w.load(SeqCst);
            loop {
                let agrees = to.is_some_and(|v| old & (KNOWN | VALUE) == KNOWN | v);
                let new = match (old & COUNT, to) {
                    (0, _) => break, // (never announced)
                    // The stamp is read after `old`, so after the end of every change that met this one: a text read that may have missed one of them refuses the page
                    (ONE, Some(v)) if old & CLASH == 0 => KNOWN | v,
                    (ONE, _) => self.unknown(),
                    _ if agrees => old - ONE,
                    _ => (old - ONE) | CLASH,
                };
                match w.compare_exchange_weak(old, new, SeqCst, SeqCst) {
                    Ok(_) => break,
                    Err(now) => old = now,
                }
            }
        }
    }

    /// `[lo, lo + len)` was changed by a call that was not announced.
    pub fn mark(&self, lo: u64, len: u64) {
        for w in self.called(lo, len) {
            let mut old = w.load(SeqCst);
            loop {
                let new = if old & COUNT == 0 {
                    self.unknown()
                } else {
                    old | CLASH
                };
                match w.compare_exchange_weak(old, new, SeqCst, SeqCst) {
                    Ok(_) => break,
                    Err(now) => old = now,
                }
            }
        }
    }

    /// The runs of `[lo, hi)` as [`prot_runs::prot_runs`] gives them (0: more than `out` holds); none: a page is not known.
    pub fn runs(&self, lo: u64, hi: u64, out: &mut [PnMemProtRun]) -> Option<usize> {
        if lo < self.base || hi > self.hi || lo >= hi {
            return None;
        }
        let (mut cut, mut fits) = (prot_runs::Cut::new(lo, hi, out), true);
        let mut end = lo & !(PAGE - 1);
        for w in self.words(lo, hi) {
            let w = w.load(SeqCst);
            if w & (KNOWN | COUNT | CLASH) != KNOWN {
                return None;
            }
            end += PAGE;
            fits = fits && cut.to(end, prot(w & VALUE));
        }
        Some(if fits { cut.end() } else { 0 })
    }

    /// Before the text is opened. One read at a time.
    fn read_begins(&self) {
        self.read.store(self.read.load(SeqCst) % 65535 + 1, SeqCst);
    }

    /// The unknown pages of `[lo, hi)` that were not touched since [`Self::read_begins`] are as the text had them.
    fn fill(&self, lo: u64, hi: u64, prot: i32) {
        let (Some(v), read) = (value(prot), self.read.load(SeqCst)) else {
            return;
        };
        for w in self.words(lo, hi) {
            let old = w.load(SeqCst);
            if old & (KNOWN | COUNT | CLASH) == 0 && old >> STAMP != read {
                // (it fails when a change came since: that one's word stays)
                let _ = w.compare_exchange(old, KNOWN | v, SeqCst, SeqCst);
            }
        }
    }
}

const REGION: u64 = 1 << 30;
const REGIONS: usize = 1 << 17;

/// The pages outside the guest block, 1 GiB each from the first question about one on. A game whose heap is the host's malloc
/// (`hle_uemalloc.c`) has its pools there. The host's allocator changes that memory unseen, but not under a pool that is
/// placed: whoever asks about any other range marks it first (`vka_mem.c` `prot_runs`).
pub struct Outside([AtomicPtr<ProtCache>; REGIONS]);

impl Default for Outside {
    fn default() -> Self {
        Self::new()
    }
}

impl Outside {
    pub const fn new() -> Self {
        Self([const { AtomicPtr::new(std::ptr::null_mut()) }; REGIONS])
    }

    /// The region that holds all of `[lo, hi)`, made if need be; none: it lies in two, or past them.
    pub fn region(&self, lo: u64, hi: u64, system: u64) -> Option<&'static ProtCache> {
        let at = lo / REGION;
        if lo >= hi || (hi - 1) / REGION != at {
            return None;
        }
        let slot = self.0.get(usize::try_from(at).ok()?)?;
        let mut p = slot.load(SeqCst);
        if p.is_null() {
            let mut made = ProtCache::new(at * REGION, REGION, system)?;
            made.outside = true;
            let made = Box::into_raw(Box::new(made));
            // One caller at a time (the reader's lock)
            slot.store(made, SeqCst);
            p = made;
        }
        // SAFETY: made above or before, never freed.
        Some(unsafe { &*p })
    }

    /// The regions there are over `[lo, lo + len)`. Atomics only, as [`ProtCache::begin`].
    pub fn over(&self, lo: u64, len: u64) -> impl Iterator<Item = &'static ProtCache> {
        let last = lo.saturating_add(len.saturating_sub(1)) / REGION;
        let from = usize::try_from(lo / REGION).unwrap_or(REGIONS).min(REGIONS);
        let to = usize::try_from(last)
            .unwrap_or(REGIONS)
            .saturating_add(1)
            .min(REGIONS);
        let slots = self.0.get(from..to).unwrap_or(&[]);
        // SAFETY: a region is whole when it is stored, and never freed.
        slots
            .iter()
            .filter_map(|s| unsafe { s.load(SeqCst).as_ref() })
    }
}

/// What the log is to say; `red`: a fault.
pub struct Note {
    pub red: bool,
    pub text: String,
}

/// Answers from the cache, and from the text where the cache has none. One caller at a time.
#[derive(Default)]
pub struct Reader {
    text: Vec<PnMemProtRun>,
    /// The cache is out of use for the process: read from the text only.
    pub off: bool,
    fails: u32,
    answers: u64,
    reads: u64,
    hits: u64,
}

impl Reader {
    pub const fn new() -> Self {
        Self {
            text: Vec::new(),
            off: false,
            fails: 0,
            answers: 0,
            reads: 0,
            hits: 0,
        }
    }

    /// The runs of `[lo, hi)` into `out`, as [`prot_runs::prot_runs`]. `open` opens the text, `pause` waits a moment.
    pub fn runs<T: BufRead>(
        &mut self,
        cache: &ProtCache,
        (lo, hi): (u64, u64),
        out: &mut [PnMemProtRun],
        lines: &mut u64,
        mut open: impl FnMut() -> io::Result<T>,
        pause: impl FnMut(),
    ) -> (usize, Option<Note>) {
        if self.off {
            return (direct(&mut open, (lo, hi), out, lines), None);
        }
        self.answers += 1;
        if let Some(n) = cache.runs(lo, hi, out) {
            self.hits += 1;
            // Checked against the text: the first 16, then every 64th
            if n > 0 && (self.hits <= 16 || self.hits % 64 == 0) {
                let (n, wrong) = check(
                    cache,
                    (lo, hi),
                    out,
                    n,
                    |o| direct(&mut open, (lo, hi), o, lines),
                    pause,
                );
                self.off = wrong.is_some();
                return (n, wrong.or_else(|| self.count()));
            }
            return (n, self.count());
        }
        cache.read_begins();
        if cache.outside {
            self.reads += 1;
            let n = direct(&mut open, (lo, hi), out, lines);
            for r in &out[..n] {
                cache.fill(r.lo, r.hi, r.prot);
            }
            return (n, self.count());
        }
        let read = open().and_then(|t| self.read(t, cache, lines));
        if read.is_err() {
            self.fails += 1;
            self.off = self.fails >= 8;
            let note = self.off.then(|| Note {
                red: true,
                text: "placed memory: the protections could not be read 8 times in a row: read from the text from now on".into(),
            });
            return (direct(&mut open, (lo, hi), out, lines), note);
        }
        (self.fails, self.reads) = (0, self.reads + 1);
        for r in &self.text {
            // Pages without access outside the range are most of the block and hold no pool: left unknown
            let (from, to) = if r.prot > 0 {
                (r.lo, r.hi)
            } else {
                (r.lo.max(lo), r.hi.min(hi))
            };
            cache.fill(from, to, r.prot);
        }
        let n = prot_runs::cut(&self.text, lo, hi, out);
        for r in out[..n].iter().filter(|r| r.prot < 0) {
            cache.fill(r.lo, r.hi, r.prot);
        }
        (n, self.count())
    }

    /// The block's runs of the text. An error leaves none: half a text would answer "not mapped" for the rest.
    fn read(&mut self, text: impl BufRead, cache: &ProtCache, lines: &mut u64) -> io::Result<()> {
        self.text.clear();
        let list = &mut self.text;
        prot_runs::each(text, lines, |m| {
            if m.lo >= cache.hi {
                return Ok(false);
            }
            if m.hi > cache.base {
                match list.last_mut() {
                    Some(l) if l.hi == m.lo && l.prot == m.prot => l.hi = m.hi,
                    _ => {
                        list.try_reserve(1)
                            .map_err(|_| io::ErrorKind::OutOfMemory)?;
                        list.push(m);
                    }
                }
            }
            Ok(true)
        })
    }

    fn count(&self) -> Option<Note> {
        (self.answers == 64 || self.answers % 4096 == 0).then(|| Note {
            red: false,
            text: format!(
                "placed memory: protections from the cache, {} reads of the text for {} answers ({} hits)",
                self.reads, self.answers, self.hits
            ),
        })
    }
}

fn direct<T: BufRead>(
    open: &mut impl FnMut() -> io::Result<T>,
    (lo, hi): (u64, u64),
    out: &mut [PnMemProtRun],
    lines: &mut u64,
) -> usize {
    open().map_or(0, |t| prot_runs::prot_runs(t, lo, hi, out, lines))
}

/// The cache's `n` runs in `out` against the text. Another thread may change a page between the two looks, so a difference
/// counts only when it stays; the text's runs are the answer then.
fn check(
    cache: &ProtCache,
    (lo, hi): (u64, u64),
    out: &mut [PnMemProtRun],
    mut n: usize,
    mut text_runs: impl FnMut(&mut [PnMemProtRun]) -> usize,
    mut pause: impl FnMut(),
) -> (usize, Option<Note>) {
    let mut text = vec![PnMemProtRun::default(); out.len()];
    for look in 0..4 {
        if look > 0 {
            pause();
        }
        let t = text_runs(&mut text);
        if t == 0 || out[..n] == text[..t] {
            return (n, None);
        }
        let cached = cache.runs(lo, hi, out);
        if look == 3 && cached.is_some() && out[..cached.unwrap_or(0)] != text[..t] {
            n = cached.unwrap_or(0);
            let d = (0..n.min(t))
                .find(|&i| out[i] != text[i])
                .unwrap_or(n.min(t));
            let red = Note {
                red: true,
                text: format!(
                    "placed memory: the cached protections of {lo:#x}-{hi:#x} ({n} runs) differ from /proc/self/maps ({t} runs) from run {d} on: \
                     cached {:x?}, text {:x?}; read from the text from now on",
                    out[..n].get(d),
                    text[..t].get(d)
                ),
            };
            out[..t].copy_from_slice(&text[..t]);
            return (t, Some(red));
        }
        match cached {
            Some(c) if c > 0 => n = c,
            _ => {
                out[..t].copy_from_slice(&text[..t]);
                return (t, None);
            }
        }
    }
    (n, None)
}

#[cfg(test)]
#[path = "prot_cache_tests.rs"]
mod tests;
