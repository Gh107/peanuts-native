// SPDX-License-Identifier: GPL-3.0-only
//! What cheats write over main's code (a community cheat file for Pokémon Legends: Z-A: 164 of its lines are instructions written over main, "STR W8" made "STR W9"
//! for money, a NOP over a branch for the donut berries). A pass collects its code writes and makes those that change something in one stop of the
//! game's threads (hle_thread.c dm_guest_stop_all, the stop peanuts_patches.cpp and peanuts_helper.cpp write under): the page made writable, the
//! words stored, the instruction cache flushed, the protection put back.
//!
//! - Compare first. A pass queues a word only when the cheat's value differs from what main holds there (or what an earlier cheat of the same pass queued). A
//!   cheat that keeps its code in place costs a compare a pass and never a stop; a key-conditional code cheat (Z-A "Movement Speed x8":
//!   80000100, ZL held, writes one FMOV, its else the other) queues a word only on the pass its key changes.
//! - One stop a pass. Threads that cannot all be stopped in time (a thread inside a long host call): nothing is written, the next passes try again, waiting 1, 2, 4
//!   ... 64 passes between attempts, so a busy game is not held up every frame.
//! - Several words at once. A run of two or more neighbouring words (an 8-byte write: a code cave and its branch back) is written only when no stopped thread
//!   stands inside it (its pc, registers or stack); else it waits for the next pass. A thread at a single word runs the old or the new instruction.
//! - Put back. The first write to a word keeps the word's original bytes. A cheat that stops running (switched off, refused, gone from a reloaded file) gives up its bytes,
//!   and those no other running cheat writes go back to the original in the next pass's stop. Atmosphère's "Restore Code" entries are not needed
//!   for that. A one-pass cheat ("set" in a meta file) that switched itself off keeps what it wrote: its bytes become the word's original.
//!
//! Inside the stop nothing allocates, logs or takes a lock: a stopped game thread may hold the allocator's.

use super::super::module::Module;
use super::memory::page_size;
use super::{Cheat, State, cut, now_ns};
use crate::cheat_file::PN_CHEAT_MAX;
use rt_config::log::log;
use std::ffi::{CStr, c_int, c_void};
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};

unsafe extern "C" {
    /// `hle_thread.c`: every game thread stopped until the resume; 0, or -1 / -2 when not in time.
    fn dm_guest_stop_all(timeout_ns: u64) -> c_int;
    fn dm_guest_resume_all();
    /// Between the two: how many game threads may be executing in a range or come back into it.
    fn dm_guest_stopped_in(from: u64, to: u64) -> c_int;
    /// `plat_android.c`: the mapping an address is in; 0 when there is one.
    fn plat_mem_region(
        address: u64,
        start: *mut u64,
        size: *mut u64,
        protection: *mut c_int,
    ) -> c_int;
    fn plat_icache_invalidate(start: *mut c_void, n: usize);
}

/// The longest a pass waits for the game's threads to stop.
const STOP_NS: u64 = 20_000_000;
/// Code words written in one stop, and pages made writable; more wait for the next pass.
const QUEUE_MAX: usize = 2048;
const PAGES: usize = 256;
/// Code words cheats may have written in one run.
const WORDS_MAX: usize = 65536;

/// A word of main's text some cheat wrote. Bit `l` of a mask is byte `l` of the word.
struct Word {
    address: u64,
    /// Before the first cheat wrote it.
    original: u32,
    /// Its place in this pass's queue.
    queued: Option<usize>,
    /// The bytes some running cheat writes: the union of `own`.
    owned: u8,
    /// Bytes no running cheat writes any more that still have to go back.
    pending: u8,
    /// The bytes each cheat writes, by its place in the list.
    own: [u8; PN_CHEAT_MAX],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    Write,
    /// For a later pass: too many pages.
    Later,
    /// A game thread stands inside its run.
    Inside,
    /// Its page cannot be made writable.
    Refused,
}

struct Queued {
    address: u64,
    word: u32,
    fate: Fate,
}

struct Page {
    at: u64,
    protection: c_int,
    /// `Write`: made writable now.
    fate: Fate,
}

/// Why a code write waits.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Wait {
    #[default]
    No,
    Stop,
    Inside,
}

/// A cheat before a load, whose place in the list the words name their owners by.
pub struct Before {
    key: Vec<u8>,
    pub on: bool,
    wrote: bool,
    /// Its place after the load, when its key is still there.
    pub now: Option<usize>,
}

pub struct Code {
    /// Sorted by address.
    words: Vec<Word>,
    queue: Vec<Queued>,
    pages: Vec<Page>,
    /// By the cheat's place: the words it owns bytes of, whether it wrote code since the file was loaded, and what a write of it waits for.
    owns: [u32; PN_CHEAT_MAX],
    ever: [bool; PN_CHEAT_MAX],
    wait: [Wait; PN_CHEAT_MAX],
    /// Passes left before the next stop, and the current wait.
    left: u32,
    pause: u32,
    /// The line about it was logged for the current streak.
    said_stop: bool,
    said_inside: bool,
    before: Vec<Before>,
    /// The words still name the cheats of `before`.
    moved: bool,
}

impl Default for Code {
    fn default() -> Self {
        Self {
            words: Vec::new(),
            queue: Vec::with_capacity(QUEUE_MAX),
            pages: Vec::with_capacity(PAGES),
            owns: [0; PN_CHEAT_MAX],
            ever: [false; PN_CHEAT_MAX],
            wait: [Wait::No; PN_CHEAT_MAX],
            left: 0,
            pause: 0,
            said_stop: false,
            said_inside: false,
            before: Vec::new(),
            moved: false,
        }
    }
}

/// A word of main's code now.
fn now(address: u64) -> u32 {
    // SAFETY: a word of main's text, which stays mapped and readable; the game's threads read it at the same time.
    unsafe { &*(address as usize as *const AtomicU32) }.load(Ordering::Relaxed)
}

fn bits(mask: u8) -> u32 {
    (0..4)
        .filter(|l| mask & 1 << l != 0)
        .fold(0, |b, l| b | 0xff << (8 * l))
}

/// "word" or "words" and the like.
fn many(n: usize, more: &'static str) -> &'static str {
    if n == 1 { "" } else { more }
}

/// The ends of the runs of neighbouring words in a sorted queue.
fn runs(queue: &[Queued]) -> impl Iterator<Item = std::ops::Range<usize>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at;
        if start >= queue.len() {
            return None;
        }
        at += 1;
        while at < queue.len() && queue[at].address == queue[at - 1].address + 4 {
            at += 1;
        }
        Some(start..at)
    })
}

impl Code {
    fn find(&self, address: u64) -> Result<usize, usize> {
        self.words.binary_search_by_key(&address, |w| w.address)
    }

    /// Word `at` becomes `word` in this pass's queue. When it is full the rest waits: the next pass compares and queues it again.
    fn enqueue(&mut self, at: usize, word: u32) {
        let entry = &mut self.words[at];
        if let Some(queued) = entry.queued {
            self.queue[queued].word = word;
        } else if self.queue.len() < QUEUE_MAX {
            entry.queued = Some(self.queue.len());
            self.queue.push(Queued {
                address: entry.address,
                word,
                fate: Fate::Write,
            });
        }
    }

    /// A cheat's write into main's text.
    pub fn write(&mut self, index: usize, cheat: &mut State, address: u64, len: u32, value: u64) {
        let value = value.to_le_bytes();
        let mut done = 0;
        while done < u64::from(len) {
            let word = (address + done) & !3;
            let (mut mask, mut new) = (0u8, 0u32);
            while done < u64::from(len) && (address + done) & !3 == word {
                let lane = (address + done) & 3;
                mask |= 1 << lane;
                new |= u32::from(value[done as usize]) << (8 * lane);
                done += 1;
            }
            let at = match self.find(word) {
                Ok(at) => at,
                Err(_) if self.words.len() >= WORDS_MAX => {
                    cheat.stop(format_args!(
                        "more than {WORDS_MAX} code words written by cheats"
                    ));
                    return;
                }
                Err(at) => {
                    let new = Word {
                        address: word,
                        original: now(word),
                        queued: None,
                        owned: 0,
                        pending: 0,
                        own: [0; PN_CHEAT_MAX],
                    };
                    self.words.insert(at, new);
                    at
                }
            };
            let entry = &mut self.words[at];
            self.owns[index] += u32::from(entry.own[index] == 0);
            entry.own[index] |= mask;
            entry.owned |= mask;
            entry.pending &= !mask;
            self.ever[index] = true;
            let current = entry
                .queued
                .map_or_else(|| now(word), |q| self.queue[q].word);
            let want = current & !bits(mask) | new;
            if want != current {
                self.enqueue(at, want);
            }
        }
    }

    /// A read of main sees what the pass has queued there.
    pub fn read(&self, address: u64, len: u32, value: &mut u64) {
        if self.queue.is_empty() {
            return;
        }
        let mut bytes = value.to_le_bytes();
        for (k, byte) in bytes[..len as usize].iter_mut().enumerate() {
            let at = address + k as u64;
            if let Some(queued) = self.find(at & !3).ok().and_then(|w| self.words[w].queued) {
                *byte = self.queue[queued].word.to_le_bytes()[(at & 3) as usize];
            }
        }
        *value = u64::from_le_bytes(bytes);
    }

    /// Whether the cheat wrote main's code since the file was loaded.
    pub fn wrote(&self, index: usize) -> bool {
        self.ever[index]
    }

    /// What a code write of the cheat waits for.
    pub fn waits(&self, index: usize) -> Option<&'static str> {
        match self.wait[index] {
            Wait::No => None,
            Wait::Stop => Some("the game's threads did not stop in time"),
            Wait::Inside => Some("a game thread stands inside the code words"),
        }
    }

    /// A cheat gives up every byte it writes. Bytes no other running cheat writes go back to the word's original at the next stop (`restore`), or, for a one-pass cheat that
    /// turned itself off, stay as they are and become the original (it set them for good).
    fn release(&mut self, index: usize, state: &State, restore: bool) {
        let mut back = 0;
        for word in &mut self.words {
            let mine = std::mem::take(&mut word.own[index]);
            if mine == 0 {
                continue;
            }
            word.owned = word.own.iter().fold(0, |all, own| all | own);
            let lost = mine & !word.owned;
            if lost == 0 {
                continue;
            }
            if restore {
                word.pending |= lost;
                back += 1;
            } else {
                word.original = word.original & !bits(lost) | now(word.address) & bits(lost);
            }
        }
        self.owns[index] = 0;
        self.wait[index] = Wait::No;
        if back > 0 {
            log(format_args!(
                "cheats: \"{}\" stopped running: {back} code word{} go{} back to the game's own",
                state.shown(),
                many(back, "s"),
                if back == 1 { "es" } else { "" }
            ));
        }
    }

    /// The queue emptied: its words are written, or left for the next pass to compare and queue again (a restore stays pending in its word).
    fn clear_queue(&mut self) {
        for i in 0..self.queue.len() {
            if let Ok(at) = self.find(self.queue[i].address) {
                self.words[at].queued = None;
            }
        }
        self.queue.clear();
    }

    /// A pass starts: cheats that stopped running give their words back.
    pub fn begin(&mut self, cheats: &[Cheat]) {
        self.follow(cheats);
        self.clear_queue();
        for (i, state) in cheats.iter().map(|c| &c.state).enumerate() {
            if self.owns[i] != 0 && !state.runs() {
                self.release(i, state, !(state.once && !state.on && !state.dead));
            }
        }
        // The bytes to put back, before this pass's cheats write theirs over them
        for at in 0..self.words.len() {
            let word = &mut self.words[at];
            word.pending &= !word.owned;
            if word.pending == 0 {
                continue;
            }
            let (current, back) = (now(word.address), bits(word.pending));
            let want = current & !back | word.original & back;
            if want == current {
                word.pending = 0;
            } else {
                self.enqueue(at, want);
            }
        }
    }

    /// The cheats that own bytes of the queue's word `i` wait.
    fn delay(&mut self, i: usize, why: Wait) {
        if let Ok(at) = self.find(self.queue[i].address) {
            let owners = self.words[at].own.iter().zip(&mut self.wait);
            owners
                .filter(|(own, _)| **own != 0)
                .for_each(|(_, wait)| *wait = why);
        }
    }

    /// The whole queue waits for a stop.
    fn delay_all(&mut self) {
        (0..self.queue.len()).for_each(|i| self.delay(i, Wait::Stop));
    }

    /// A pass ends: the queued words are written in one stop of the game's threads.
    pub fn end(&mut self, cheats: &mut [Cheat], main: &Module) {
        // A word whose last queued value is what main holds needs no write (one cheat put back what another of the same pass writes again: "Restore Code" left on beside the
        // cheat it restores): such a pair would cost a stop every pass
        let words = &mut self.words;
        self.queue.retain(|q| {
            let Ok(at) = words.binary_search_by_key(&q.address, |w| w.address) else {
                return false;
            };
            let same = q.word == now(q.address);
            if same {
                words[at].queued = None;
                words[at].pending = 0;
            }
            !same
        });
        self.queue.sort_unstable_by_key(|q| q.address);
        if !self.queue.is_empty() {
            if self.left > 0 {
                self.left -= 1;
                self.delay_all();
            } else {
                self.write_queue(cheats, main);
            }
        }
        self.clear_queue();
    }

    /// The pages of the queue and their protections, read before the stop (plat_mem_region reads /proc/self/maps, which allocates).
    fn find_pages(&mut self, size: u64) {
        self.pages.clear();
        let mut region = 0..0;
        let mut protection = -1;
        for i in 0..self.queue.len() {
            let page = self.queue[i].address & !(size - 1);
            if self.pages.last().is_some_and(|p| p.at == page) {
                continue;
            }
            if self.pages.len() == PAGES {
                self.queue[i..]
                    .iter_mut()
                    .for_each(|q| q.fate = Fate::Later);
                return;
            }
            if !region.contains(&page) {
                let (mut start, mut n, mut found) = (0, 0, 0);
                // SAFETY: three outputs.
                let none = unsafe { plat_mem_region(page, &mut start, &mut n, &mut found) } != 0;
                if none || start > page || found & libc::PROT_READ == 0 {
                    (region, protection) = (0..0, -1);
                } else {
                    (region, protection) = (start..start + n, found);
                }
            }
            self.pages.push(Page {
                at: page,
                protection,
                fate: Fate::Later,
            });
        }
    }

    fn write_queue(&mut self, cheats: &mut [Cheat], main: &Module) {
        let size = page_size();
        self.find_pages(size);
        let count = self
            .queue
            .iter()
            .take_while(|q| q.fate != Fate::Later)
            .count();
        let began = now_ns();
        // SAFETY: the resume follows.
        let stopped = unsafe { dm_guest_stop_all(STOP_NS) };
        if stopped != 0 {
            self.pause = if self.pause == 0 {
                1
            } else {
                (self.pause * 2).min(64)
            };
            self.left = self.pause;
            self.delay_all();
            if !std::mem::replace(&mut self.said_stop, true) {
                let n = self.queue.len();
                log(format_args!(
                    "[RED] cheats: {n} code word{} not written yet: the game's threads {} within {} ms; tried again in {} pass{}, then less often",
                    many(n, "s"),
                    if stopped == -2 {
                        "were being stopped by someone else"
                    } else {
                        "did not all stop"
                    },
                    STOP_NS / 1_000_000,
                    self.left,
                    many(self.left as usize, "es")
                ));
            }
            return;
        }
        // The game's threads are stopped: no allocation, no log, no lock from here to the resume
        let (written, inside, errno) =
            write_stopped(&mut self.queue[..count], &mut self.pages, size);
        // SAFETY: stopped above.
        unsafe { dm_guest_resume_all() };
        let took = (now_ns() - began) / 1000;
        self.pause = 0;
        self.said_stop = false;
        self.report(cheats, written, took);
        if inside == 0 {
            self.said_inside = false;
        } else if !std::mem::replace(&mut self.said_inside, true) {
            log(format_args!(
                "cheats: {inside} run{} of code words left for a later pass: a game thread stands inside (said once until they go in)",
                many(inside, "s")
            ));
        }
        if errno != 0 {
            self.refuse(cheats, main, errno);
        }
    }

    /// The line names the cheats whose words went in, and counts the words put back.
    fn report(&mut self, cheats: &[Cheat], written: usize, took: u64) {
        let mut named: Vec<usize> = Vec::new();
        let mut back = 0;
        for i in 0..self.queue.len() {
            match self.queue[i].fate {
                Fate::Write => {}
                Fate::Later => self.delay(i, Wait::Stop),
                Fate::Inside => self.delay(i, Wait::Inside),
                Fate::Refused => {}
            }
            if self.queue[i].fate != Fate::Write {
                continue;
            }
            let Ok(at) = self.find(self.queue[i].address) else {
                continue;
            };
            let word = &mut self.words[at];
            word.pending = 0;
            let mut owned = false;
            for (cheat, _) in word.own.iter().enumerate().filter(|(_, own)| **own != 0) {
                self.wait[cheat] = Wait::No;
                owned = true;
                if !named.contains(&cheat) {
                    named.push(cheat);
                }
            }
            back += usize::from(!owned);
        }
        if written == 0 {
            return;
        }
        let who: Vec<_> = named
            .iter()
            .take(3)
            .map(|&i| [b"\"", &cheats[i].state.name[..], b"\""].concat())
            .collect();
        log(format_args!(
            "cheats: {written} code word{} written ({}{}{}{back} put back) with the game's threads stopped for {}.{:03} ms",
            many(written, "s"),
            String::from_utf8_lossy(&cut(who.join(&b", "[..]), 199)),
            if named.len() > 3 { " and others" } else { "" },
            if named.is_empty() { "" } else { ", " },
            took / 1000,
            took % 1000
        ));
    }

    /// The pages cannot be written here: the cheats that wanted them stop, with the reason.
    fn refuse(&mut self, cheats: &mut [Cheat], main: &Module, errno: c_int) {
        // SAFETY: the C library's text for it.
        let why = unsafe { CStr::from_ptr(libc::strerror(errno)) }.to_string_lossy();
        for queued in self.queue.iter().filter(|q| q.fate == Fate::Refused) {
            let Ok(at) = self
                .words
                .binary_search_by_key(&queued.address, |w| w.address)
            else {
                continue;
            };
            let word = &mut self.words[at];
            for (cheat, _) in cheats
                .iter_mut()
                .zip(&word.own)
                .filter(|(_, own)| **own != 0)
            {
                cheat.state.stop(format_args!(
                    "main's code page at main+{:#X} cannot be made writable ({why})",
                    word.address - main.base as u64
                ));
            }
            word.pending = 0;
        }
    }

    /// A load replaces the cheats, and with them the places the words name their owners by: their keys are noted before.
    pub fn note(&mut self, cheats: &[Cheat]) {
        self.follow(cheats); // two loads in a row: the words go to the first one's cheats before those are noted
        let ever = &self.ever;
        let note = |(i, state): (usize, &State)| Before {
            key: state.key(),
            on: state.policy().toggle && state.policy().save,
            wrote: ever[i],
            now: None,
        };
        self.before = cheats
            .iter()
            .map(|c| &c.state)
            .enumerate()
            .map(note)
            .collect();
        self.moved = true;
    }

    /// After the load each word's bytes go to the cheat of the same key in the new file, and a cheat that is gone gives its bytes back at the next stop. Gives the cheats
    /// as they were before the last load.
    pub fn follow(&mut self, cheats: &[Cheat]) -> &[Before] {
        if !std::mem::take(&mut self.moved) {
            return &self.before;
        }
        let keys: Vec<_> = cheats.iter().map(|c| c.state.key()).collect();
        self.owns.fill(0);
        self.ever.fill(false);
        self.wait.fill(Wait::No);
        for before in &mut self.before {
            before.now = keys.iter().position(|k| *k == before.key);
            if let Some(now) = before.now {
                self.ever[now] |= before.wrote;
            }
        }
        for word in &mut self.words {
            let old = std::mem::replace(&mut word.own, [0; PN_CHEAT_MAX]);
            let mut owned = 0;
            for (own, before) in old.iter().zip(&self.before) {
                if let Some(now) = before.now {
                    word.own[now] |= own;
                    owned |= own;
                }
            }
            word.pending |= word.owned & !owned;
            word.owned = owned;
            word.queued = None;
            for (own, owns) in word.own.iter().zip(&mut self.owns) {
                *owns += u32::from(*own != 0);
            }
        }
        self.queue.clear();
        &self.before
    }
}

/// The queue's words in the stopped game: how many were written, how many runs a thread stands in, and the first error of a page. Nothing here allocates, logs or takes
/// a lock.
fn write_stopped(queue: &mut [Queued], pages: &mut [Page], size: u64) -> (usize, usize, c_int) {
    let (mut inside, mut errno) = (0, 0);
    let mut at = 0;
    while at < queue.len() {
        let run = runs(&queue[at..]).next().map_or(1, |r| r.end);
        let range = at..at + run;
        at = range.end;
        // SAFETY: between the stop and the resume.
        if run > 1
            && unsafe {
                dm_guest_stopped_in(queue[range.start].address, queue[range.end - 1].address + 4)
            } > 0
        {
            queue[range].iter_mut().for_each(|q| q.fate = Fate::Inside);
            inside += 1;
        }
    }
    let protect = |page: &Page, protection: c_int| {
        // SAFETY: a whole page of main's code, whose bytes stay.
        unsafe { libc::mprotect(page.at as usize as *mut c_void, size as usize, protection) == 0 }
    };
    for page in &mut *pages {
        if page.protection < 0 {
            errno = if errno != 0 { errno } else { libc::EFAULT };
            page.fate = Fate::Refused;
            continue;
        }
        if !queue
            .iter()
            .any(|q| q.fate == Fate::Write && q.address & !(size - 1) == page.at)
        {
            continue; // nothing of it is written: its protection stays untouched
        }
        page.fate = Fate::Write;
        // Writable and still executable (what peanuts_patches.cpp does), so a thread the stop leaves running (the host's own) can still run the page; read + write alone only
        // when the system refuses both at once, the game's threads being stopped
        if page.protection & libc::PROT_WRITE == 0
            && !protect(page, page.protection | libc::PROT_WRITE)
            && !protect(page, libc::PROT_READ | libc::PROT_WRITE)
        {
            errno = io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EACCES);
            page.fate = Fate::Refused;
        }
    }
    let mut written = 0;
    for q in queue.iter_mut().filter(|q| q.fate == Fate::Write) {
        let page = pages.iter().find(|p| p.at == q.address & !(size - 1));
        if page.is_none_or(|p| p.fate != Fate::Write) {
            q.fate = Fate::Refused;
            continue;
        }
        // SAFETY: a word of a page made writable above.
        unsafe { &*(q.address as usize as *const AtomicU32) }.store(q.word, Ordering::Release);
        written += 1;
    }
    for page in pages
        .iter()
        .filter(|p| p.fate == Fate::Write && p.protection & libc::PROT_WRITE == 0)
    {
        protect(page, page.protection); // as it was
    }
    for run in runs(queue) {
        let start = queue[run.start].address as usize as *mut c_void;
        // SAFETY: words of main's code.
        unsafe { plat_icache_invalidate(start, 4 * run.len()) };
    }
    (written, inside, errno)
}
