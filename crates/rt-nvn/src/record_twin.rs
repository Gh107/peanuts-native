// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What it would take to read a submission's command records from memory of the host's (`DM_NVN_RECORD_TWIN`).
//!
//! Records lie in the command memory a game provides ([`crate::cmd_memory`]). On a phone whose GPU memory the CPU does not cache
//! (Mali, PowerVR, the Adreno 619: a memory type without the cached bit) each header read waits for the memory, and a submission is
//! walked three times before it is recorded: Mario vs. Donkey Kong spends a third of the replay thread's time there on a
//! Mali-G57. A copy of each segment, made in one go, would be read instead.
//!
//! **So far this only counts.** With the switch on, the segments of every submission are copied before its replay, the walk over the
//! copies and the walk in place are timed, and with `2` the copies are compared with the records once the submission is
//! committed. The replay reads the records where they are.

use rt_config::log::{Hex, log};
use rt_ir::{OP_CALL, OP_COUNT, OP_END, OP_JUMP};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Mutex;
use std::time::Instant;

/// The copy goes on in steps of this many bytes. A step never leaves the page the walk has reached, as nothing says that the
/// next one is mapped.
const STEP: usize = 1024;
/// Copies of one submission; what is over it is read in place.
const MOST: usize = 8 << 20;
/// A block of the arena, in words. Blocks never move.
const BLOCK: usize = (256 << 10) / 8;
/// Lists called in lists, as the replay follows them.
const DEPTH: usize = 16;
/// Frames between two lines.
const FRAMES: u64 = 600;

/// Command segments are found by their address.
#[derive(Default)]
struct ByAddress(u64);

impl Hasher for ByAddress {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!("addresses only");
    }
    fn write_u64(&mut self, at: u64) {
        self.0 = (at >> 3)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(26);
    }
}

/// A segment and its copy, up to and with its END or JUMP.
#[derive(Clone, Copy)]
struct Twin {
    at: u64,
    /// The block and the word in it.
    copy: (usize, usize),
    len: usize,
}

/// The copies of one submission.
#[derive(Default)]
struct Twins {
    blocks: Vec<Box<[u64]>>,
    /// The block in use, and its words that are.
    used: (usize, usize),
    twins: Vec<Twin>,
    /// Segments met: their place in `twins`; `None`: read in place.
    met: HashMap<u64, Option<usize>, BuildHasherDefault<ByAddress>>,
    bytes: usize,
}

/// Reads guest memory: `n` bytes at `at` into `to`.
type Read<'a> = &'a mut dyn FnMut(u64, *mut u8, usize);

impl Twins {
    fn clear(&mut self) {
        self.used = (0, 0);
        self.twins.clear();
        self.met.clear();
        self.bytes = 0;
    }

    fn words(&self, twin: &Twin) -> &[u64] {
        &self.blocks[twin.copy.0][twin.copy.1..][..twin.len / 8]
    }

    /// Room for `words` in one piece, with the first `kept` words of the segment that has grown out of its block.
    fn room(&mut self, kept: usize, words: usize) {
        let (block, start) = self.used;
        if self
            .blocks
            .get(block)
            .is_some_and(|b| b.len() - start >= words)
        {
            return;
        }
        let next = if self.blocks.is_empty() { 0 } else { block + 1 };
        if self.blocks.get(next).is_none_or(|b| b.len() < words) {
            let new = vec![0; (2 * words).max(BLOCK)].into();
            // Nothing of this submission is in the blocks after the one in use.
            self.blocks.truncate(next);
            self.blocks.push(new);
        }
        if kept > 0 {
            let (before, after) = self.blocks.split_at_mut(next);
            after[0][..kept].copy_from_slice(&before[block][start..][..kept]);
        }
        self.used = (next, 0);
    }

    /// Copies the segment at `at`; `None`: it has a record that cannot be one, or the submission's copies are full.
    fn copy(&mut self, at: u64, read: Read) -> Option<Twin> {
        let (mut have, mut pos) = (0, 0);
        loop {
            // The header's step: the one that ends the 1 KB of guest memory it lies in.
            let end = (at + pos as u64) / STEP as u64 * STEP as u64 + STEP as u64;
            let end = (end - at) as usize;
            if end > have {
                if self.bytes + end > MOST {
                    return None;
                }
                self.room(have / 8, end / 8);
                let (block, start) = self.used;
                let to = &mut self.blocks[block][start..][have / 8..end / 8];
                read(at + have as u64, to.as_mut_ptr().cast(), end - have);
                have = end;
            }
            let (block, start) = self.used;
            let (op, size) = header(self.blocks[block][start + pos / 8]);
            if op >= OP_COUNT || size < 8 || size % 8 != 0 {
                return None;
            }
            pos += size as usize;
            if op == OP_END || op == OP_JUMP {
                // The last record may go past the step its header lies in.
                if pos > have {
                    if self.bytes + pos > MOST {
                        return None;
                    }
                    self.room(have / 8, pos / 8);
                    let (block, start) = self.used;
                    let to = &mut self.blocks[block][start..][have / 8..pos / 8];
                    read(at + have as u64, to.as_mut_ptr().cast(), pos - have);
                }
                let twin = Twin {
                    at,
                    copy: self.used,
                    len: pos,
                };
                self.used.1 += pos / 8;
                self.bytes += pos;
                return Some(twin);
            }
        }
    }

    /// The segments a handle leads to, each once.
    fn follow(&mut self, handle: u64, depth: usize, is_record: &dyn Fn(u64) -> bool, read: Read) {
        let mut at = handle;
        loop {
            if self.met.contains_key(&at) || !is_record(at) {
                return;
            }
            let twin = self.copy(at, read);
            self.met.insert(at, twin.map(|_| self.twins.len()));
            let Some(twin) = twin else { return };
            self.twins.push(twin);
            let (mut pos, mut next) = (0, None);
            while pos < twin.len / 8 {
                let (op, size) = header(self.words(&twin)[pos]);
                match op {
                    OP_JUMP => next = self.words(&twin).get(pos + 1).copied(),
                    OP_CALL if depth < DEPTH => {
                        if let Some(&list) = self.words(&twin).get(pos + 1) {
                            self.follow(list, depth + 1, is_record, read);
                        }
                    }
                    _ => {}
                }
                pos += size as usize / 8;
            }
            let Some(target) = next else { return };
            at = target;
        }
    }
}

/// A record's op and its size in bytes.
fn header(word: u64) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}

/// What a frame's submissions took, since the last line.
#[derive(Default)]
struct Sums {
    frame: u64,
    frames: u64,
    submissions: u64,
    segments: u64,
    records: u64,
    bytes: u64,
    most_bytes: usize,
    /// Bytes in the GPU's memory; the rest is the host's.
    placed: u64,
    in_place: u64,
    copy_ns: u64,
    copies_ns: u64,
    records_ns: u64,
    differ: u64,
}

#[derive(Default)]
struct State {
    twins: Twins,
    sums: Sums,
    /// The submission's copies wait for the comparison.
    compare: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// What the counting asks the host.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnTwinHost {
    /// Whether an address cannot be a record's (`vka_cmdhandle.h`).
    pub bad: unsafe extern "C" fn(record: *const c_void) -> c_int,
    /// Whether it lies in memory the GPU sees, a pool's.
    pub placed: extern "C" fn(at: u64) -> c_int,
    /// The property flags of that memory.
    pub memory_flags: u32,
}

unsafe fn read_guest(at: u64, to: *mut u8, n: usize) {
    let from = std::ptr::with_exposed_provenance::<u8>(at as usize);
    // SAFETY: the caller's contract.
    unsafe { std::ptr::copy_nonoverlapping(from, to, n) };
}

fn walk(words: &[u64]) -> u64 {
    let (mut pos, mut records) = (0, 0);
    while pos < words.len() {
        pos += header(words[pos]).1 as usize / 8;
        records += 1;
    }
    records
}

/// Before a submission is replayed: copies its command segments and times that. `mode` is `DM_NVN_RECORD_TWIN`, `frame` the game's.
///
/// # Safety
/// `handles` must have `n` of the game's command handles, whose lists nobody changes until [`pn_nvn_twin_end`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_begin(
    host: *const PnNvnTwinHost,
    mode: c_int,
    frame: u64,
    handles: *const *const u8,
    n: c_int,
) {
    if mode <= 0 || n <= 0 {
        return;
    }
    // SAFETY: the caller's contract.
    let (host, handles) = unsafe { (&*host, std::slice::from_raw_parts(handles, n as usize)) };
    let Ok(mut state) = STATE.lock() else { return };
    let State {
        twins,
        sums,
        compare,
    } = state.get_or_insert_default();
    if frame != sums.frame {
        sums.frames += u64::from(sums.submissions > 0);
        sums.frame = frame;
        if sums.frames == FRAMES {
            sums.say(host.memory_flags);
            *sums = Sums {
                frame,
                ..Sums::default()
            };
        }
    }

    twins.clear();
    // SAFETY: `bad` takes any address.
    let is_record =
        |at: u64| unsafe { (host.bad)(std::ptr::with_exposed_provenance(at as usize)) == 0 };
    // SAFETY: the walk stays in the pages its records reach.
    let mut read = |at, to: *mut u8, n| unsafe { read_guest(at, to, n) };
    let start = Instant::now();
    for handle in handles {
        twins.follow(handle.expose_provenance() as u64, 0, &is_record, &mut read);
    }
    let copied = start.elapsed();

    let start = Instant::now();
    let records: u64 = twins.twins.iter().map(|t| walk(twins.words(t))).sum();
    let copies = start.elapsed();

    let start = Instant::now();
    for twin in &twins.twins {
        let mut pos = 0;
        while pos < twin.len {
            let from = std::ptr::with_exposed_provenance::<u64>(twin.at as usize + pos);
            // SAFETY: the segment has a record there: its copy was walked.
            let size = header(unsafe { from.read_volatile() }).1 as usize;
            if size < 8 {
                break; // changed since; the comparison says so
            }
            pos += size;
        }
    }
    let in_place = start.elapsed();

    let placed = |t: &&Twin| (host.placed)(t.at) != 0;
    sums.submissions += 1;
    sums.segments += twins.twins.len() as u64;
    sums.records += records;
    sums.bytes += twins.bytes as u64;
    sums.most_bytes = sums.most_bytes.max(twins.bytes);
    sums.placed += twins
        .twins
        .iter()
        .filter(placed)
        .map(|t| t.len as u64)
        .sum::<u64>();
    sums.in_place += twins.met.values().filter(|t| t.is_none()).count() as u64;
    sums.copy_ns += copied.as_nanos() as u64;
    sums.copies_ns += copies.as_nanos() as u64;
    sums.records_ns += in_place.as_nanos() as u64;
    *compare = mode == 2;
}

/// The submission is committed, or parked at a wait: with `DM_NVN_RECORD_TWIN=2` its records have to be as they were copied.
///
/// # Safety
/// As for [`pn_nvn_twin_begin`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_end() {
    let Ok(mut state) = STATE.lock() else { return };
    let Some(state) = state.as_mut() else { return };
    if !std::mem::take(&mut state.compare) {
        return;
    }
    for twin in &state.twins.twins {
        let mut pos = 0;
        for (i, &word) in state.twins.words(twin).iter().enumerate() {
            let from = std::ptr::with_exposed_provenance::<u64>(twin.at as usize + 8 * i);
            // SAFETY: the caller's contract.
            let now = unsafe { from.read_volatile() };
            if now != word {
                state.sums.differ += 1;
                if state.sums.differ <= 8 {
                    let op = header(state.twins.words(twin)[pos / 8]).0;
                    log(format_args!(
                        "[RED] nvn: a command record changed while its submission was replayed: segment {:#x}, byte {} of {}, in a record of op {op}: {:#x}, was {:#x}",
                        twin.at,
                        8 * i,
                        twin.len,
                        Hex(now),
                        Hex(word)
                    ));
                }
                break;
            }
            if 8 * i == pos {
                pos += header(word).1 as usize;
            }
        }
    }
}

impl Sums {
    fn say(&self, flags: u32) {
        let frames = self.frames.max(1) as f64;
        let per = |n: u64| n as f64 / frames;
        let us = |ns: u64| ns as f64 / frames / 1e3;
        log(format_args!(
            "[nvn] command records, {} frames: {:.1} submissions, {:.1} segments, {:.0} records and {:.1} KB a frame (at most {:.1} KB a submission); copied in {:.0} us a frame ({:.2} GB/s); one walk over the headers {:.0} us in place, {:.0} us in the copies; {:.0} % in GPU memory of type {:#x} ({}), the rest the host's; {} segments read in place; {} changed",
            self.frames,
            per(self.submissions),
            per(self.segments),
            per(self.records),
            per(self.bytes) / 1024.0,
            self.most_bytes as f64 / 1024.0,
            us(self.copy_ns),
            self.bytes as f64 / self.copy_ns.max(1) as f64,
            us(self.records_ns),
            us(self.copies_ns),
            100.0 * self.placed as f64 / self.bytes.max(1) as f64,
            Hex(flags.into()),
            if flags & HOST_CACHED != 0 {
                "cached"
            } else {
                "not cached"
            },
            self.in_place,
            self.differ
        ));
    }
}

/// `VK_MEMORY_PROPERTY_HOST_CACHED_BIT`.
const HOST_CACHED: u32 = 8;

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::{OP_BARRIER, OP_BEGIN};

    /// Guest memory from `BASE`, and the bytes read of it.
    struct Guest {
        words: Vec<u64>,
        reads: Vec<(u64, usize)>,
    }

    const BASE: u64 = 0x40_0000_0000;

    fn record(op: u32, payload: &[u64]) -> Vec<u64> {
        let size = 8 * (1 + payload.len() as u64);
        [&[u64::from(op) | size << 32], payload].concat()
    }

    impl Guest {
        fn new(pages: usize) -> Self {
            Self {
                words: vec![u64::MAX; pages * 512],
                reads: Vec::new(),
            }
        }

        /// Writes the records there and returns the address after them.
        fn put(&mut self, at: u64, records: &[Vec<u64>]) -> u64 {
            let mut i = ((at - BASE) / 8) as usize;
            for word in records.concat() {
                self.words[i] = word;
                i += 1;
            }
            BASE + 8 * i as u64
        }

        fn follow(&mut self, twins: &mut Twins, handle: u64) {
            let end = BASE + 8 * self.words.len() as u64;
            let (words, reads) = (&self.words, &mut self.reads);
            let mut read = |at: u64, to: *mut u8, n: usize| {
                reads.push((at, n));
                let from = &words[((at - BASE) / 8) as usize..][..n / 8];
                // SAFETY: room for them.
                unsafe { to.copy_from_nonoverlapping(from.as_ptr().cast(), n) };
            };
            twins.follow(
                handle,
                0,
                &|at| (BASE..end).contains(&at) && at % 8 == 0,
                &mut read,
            );
        }

        fn is_copied(&self, twins: &Twins) -> bool {
            twins.twins.iter().all(|t| {
                let there = &self.words[((t.at - BASE) / 8) as usize..][..t.len / 8];
                twins.words(t) == there
            })
        }
    }

    fn starts(twins: &Twins) -> Vec<u64> {
        twins.twins.iter().map(|t| t.at - BASE).collect()
    }

    #[test]
    fn jumps_and_calls_are_followed_and_each_segment_is_copied_once() {
        let mut g = Guest::new(4);
        let (first, second, list) = (BASE + 0x10, BASE + 0x1000, BASE + 0x2008);
        let some = record(OP_BARRIER, &[1]);
        g.put(
            first,
            &[
                record(OP_BEGIN, &[]),
                record(OP_CALL, &[list]),
                record(OP_JUMP, &[second]),
            ],
        );
        g.put(
            second,
            &[
                record(OP_CALL, &[list]),
                some.clone(),
                record(OP_CALL, &[0x10]),
                record(OP_END, &[]),
            ],
        );
        g.put(list, &[some, record(OP_END, &[])]);
        let mut twins = Twins::default();
        for _ in 0..2 {
            twins.clear();
            g.follow(&mut twins, first);
            g.follow(&mut twins, first);
            assert_eq!(starts(&twins), [0x10, 0x2008, 0x1000]);
            assert!(g.is_copied(&twins));
            let bytes: usize = twins.twins.iter().map(|t| t.len).sum();
            assert_eq!((twins.bytes, twins.blocks.len()), (bytes, 1));
        }
    }

    #[test]
    fn nothing_past_the_page_of_the_last_record_is_read() {
        let mut g = Guest::new(3);
        // The END is the last word of the second page.
        let start = BASE + 0x2000 - 8 - 16 * 300;
        g.put(
            start,
            &[
                vec![record(OP_BARRIER, &[7]); 300],
                vec![record(OP_END, &[])],
            ]
            .concat(),
        );
        let mut twins = Twins::default();
        g.follow(&mut twins, start);
        assert_eq!(twins.bytes, 16 * 300 + 8);
        assert!(g.is_copied(&twins));
        let last = g.reads.iter().map(|&(at, n)| at + n as u64).max();
        assert_eq!(last, Some(BASE + 0x2000));
        // Each byte once, in order.
        assert!(g.reads.windows(2).all(|r| r[0].0 + r[0].1 as u64 == r[1].0));
    }

    #[test]
    fn a_long_record_takes_the_pages_it_covers() {
        let mut g = Guest::new(4);
        let long: Vec<u64> = (0..1000).collect();
        g.put(BASE + 8, &[record(7, &long), record(OP_JUMP, &[0; 200])]);
        let mut twins = Twins::default();
        g.follow(&mut twins, BASE + 8);
        assert_eq!(twins.twins[0].len, 8 * (1001 + 201));
        assert!(g.is_copied(&twins));
    }

    #[test]
    fn a_word_that_is_no_record_leaves_the_segment_in_place() {
        for bad in [
            u64::from(OP_COUNT) | 8 << 32,
            u64::from(OP_BARRIER),
            u64::from(OP_BARRIER) | 12 << 32,
        ] {
            let mut g = Guest::new(1);
            g.put(BASE, &[record(OP_BARRIER, &[1]), vec![bad]]);
            let mut twins = Twins::default();
            g.follow(&mut twins, BASE);
            assert!(twins.twins.is_empty() && twins.met[&BASE].is_none());
        }
    }

    #[test]
    fn a_segment_that_outgrows_its_block_moves_whole() {
        let mut g = Guest::new(200);
        let payload: Vec<u64> = (0..63).collect();
        let small = BASE + 199 * 4096;
        g.put(small, &[record(OP_END, &[])]);
        let many = vec![record(OP_BARRIER, &payload); 1100];
        g.put(BASE, &[many, vec![record(OP_END, &[])]].concat());
        let mut twins = Twins::default();
        g.follow(&mut twins, small);
        g.follow(&mut twins, BASE);
        // Past 256 KB, and past the 512 KB after it.
        assert_eq!(twins.twins[1].copy, (2, 0));
        assert!(g.is_copied(&twins));
        assert_eq!(walk(twins.words(&twins.twins[1])), 1101);
    }

    #[test]
    fn a_submissions_copies_have_a_limit() {
        let mut g = Guest::new(2 * MOST / 4096 + 1);
        let big = vec![0; MOST / 8 - 600];
        g.put(BASE, &[record(7, &big), record(OP_END, &[])]);
        let second = BASE + MOST as u64;
        g.put(second, &[record(7, &[0; 2000]), record(OP_END, &[])]);
        let mut twins = Twins::default();
        g.follow(&mut twins, BASE);
        g.follow(&mut twins, second);
        assert_eq!(starts(&twins), [0]);
        assert!(twins.met[&second].is_none() && twins.bytes <= MOST);
    }

    extern "C" fn never(_: u64) -> c_int {
        0
    }
    unsafe extern "C" fn good(_: *const c_void) -> c_int {
        0
    }

    #[test]
    fn a_submission_is_counted_and_a_change_is_noticed() {
        let host = PnNvnTwinHost {
            bad: good,
            placed: never,
            memory_flags: 7,
        };
        let mut page = vec![0u64; 1024];
        let start = page.as_ptr().align_offset(4096);
        let list = [record(OP_BARRIER, &[1]), record(OP_END, &[])].concat();
        page[start..][..list.len()].copy_from_slice(&list);
        let at = page.as_mut_ptr().wrapping_add(start);
        let handles = [at.cast_const().cast::<u8>()];
        let sums = || {
            let state = STATE.lock().unwrap();
            let sums = &state.as_ref().unwrap().sums;
            (sums.submissions, sums.records, sums.bytes, sums.differ)
        };
        // SAFETY: the list is there.
        unsafe {
            pn_nvn_twin_begin(&host, 0, 1, handles.as_ptr(), 1);
            assert!(STATE.lock().unwrap().is_none(), "off");
            for (mode, changed) in [(2, 0), (1, 0), (2, 1)] {
                pn_nvn_twin_begin(&host, mode, 1, handles.as_ptr(), 1);
                at.add(1).write_volatile(at.add(1).read_volatile() + 1);
                if (mode, changed) == (2, 0) {
                    at.add(1).write_volatile(1);
                }
                pn_nvn_twin_end();
                pn_nvn_twin_end();
                assert_eq!(sums().3, changed);
            }
            assert_eq!(sums(), (3, 6, 72, 1));
        }
    }
}
