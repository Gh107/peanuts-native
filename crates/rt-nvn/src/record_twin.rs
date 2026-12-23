// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Copies of a submission's command records in memory of the host's, for the replay to read (`DM_NVN_RECORD_TWIN`).
//!
//! Records lie in the command memory a game provides ([`crate::cmd_memory`]). On a phone whose GPU memory the CPU does not cache
//! (Mali, PowerVR, the Adreno 619: a memory type without the cached bit) each header read waits for the memory, and a submission is
//! walked three times before it is recorded: Mario vs. Donkey Kong spends a third of the replay thread's time there on a
//! Mali-G57.
//!
//! So each segment a submission leads to is copied in one go before its replay, and a JUMP or CALL in a copy names the copy of
//! its target: whoever begins at a copied handle stays in the copies. A segment that cannot be copied is read in place, and so is
//! what it leads to. The copies belong to the submission. A parked one keeps them, and they go when its last record has been
//! replayed, just before the commit: a game may change its command memory only once the submission's fence has passed, and
//! that is never before the commit, with `DM_NVN_TAIL_RELEASE` neither.
//!
//! What a record points to stays where it is: the copies of textures behind some of them are bound beyond the submission.

use rt_config::log::{Hex, log};
use rt_ir::{OP_CALL, OP_COUNT, OP_END, OP_JUMP};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Mutex;
use std::time::Instant;

/// The copy goes on in steps of this many bytes. A step never leaves the page the walk has reached, as nothing says that the
/// next one is mapped. What is read past a segment's end is lost time: most segments are a few hundred bytes long.
const STEP: usize = 256;
/// Copies of one submission; what is over it is read in place.
const MOST: usize = 8 << 20;
/// A block of the arena, in words. Blocks never move.
const BLOCK: usize = (256 << 10) / 8;
/// Lists called in lists, as the replay follows them.
const DEPTH: usize = 16;
/// Frames between two lines.
const FRAMES: u64 = 600;
/// `VK_MEMORY_PROPERTY_HOST_CACHED_BIT`.
const HOST_CACHED: u32 = 8;
/// What the copies become after a submission under `DM_NVN_RECORD_TWIN=2`: no record.
const POISON: u64 = u64::MAX;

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
pub struct PnNvnTwins {
    blocks: Vec<Box<[u64]>>,
    /// The block in use, and its words that are.
    used: (usize, usize),
    twins: Vec<Twin>,
    /// Segments met: their place in `twins`; `None`: read in place.
    met: HashMap<u64, Option<usize>, BuildHasherDefault<ByAddress>>,
    /// The lengths of the copies, by their own address.
    lens: HashMap<u64, usize, BuildHasherDefault<ByAddress>>,
    /// The targets of JUMP and CALL records: the block and the word they are in, and the game's target.
    links: Vec<(usize, usize, u64)>,
    bytes: usize,
    checked: bool,
}

/// The ways to read the game's memory. `DM_NVN_RECORD_TWIN=3` takes them in turns and says how fast each is: memory that is
/// not cached is read as wide as the instruction asks, and which one the memory answers best is the processor's matter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    /// The system's `memmove`.
    Move,
    /// Pairs of 16 byte registers, a line of 64 bytes at a time.
    #[cfg(target_arch = "aarch64")]
    Pairs,
    /// The same, without a place in the caches (`LDNP`).
    #[cfg(target_arch = "aarch64")]
    PairsUncached,
    /// `LDNP` over 256 bytes before the first is stored.
    #[cfg(target_arch = "aarch64")]
    Block,
    /// Four registers in one instruction (`LD1`).
    #[cfg(target_arch = "aarch64")]
    Four,
}

#[cfg(target_arch = "aarch64")]
const WAYS: [(Way, &str); 5] = [
    (Way::Move, "memmove"),
    (Way::Pairs, "LDP"),
    (Way::PairsUncached, "LDNP"),
    (Way::Block, "LDNP by 256 bytes"),
    (Way::Four, "LD1"),
];
#[cfg(not(target_arch = "aarch64"))]
const WAYS: [(Way, &str); 1] = [(Way::Move, "memmove")];

/// Reads guest memory: `n` bytes at `at` into `to`.
type Read<'a> = &'a mut dyn FnMut(u64, *mut u8, usize);

impl PnNvnTwins {
    fn clear(&mut self) {
        self.used = (0, 0);
        self.twins.clear();
        self.met.clear();
        self.lens.clear();
        self.links.clear();
        self.bytes = 0;
    }

    fn words(&self, twin: &Twin) -> &[u64] {
        &self.blocks[twin.copy.0][twin.copy.1..][..twin.len / 8]
    }

    fn address(&self, twin: &Twin) -> u64 {
        self.words(twin).as_ptr().expose_provenance() as u64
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

    /// Makes the segment that is being copied `end` bytes long; it has `have`.
    fn extend(&mut self, at: u64, have: usize, end: usize, read: Read) -> bool {
        if self.bytes + end > MOST {
            return false;
        }
        self.room(have / 8, end / 8);
        let (block, start) = self.used;
        let to = &mut self.blocks[block][start..][have / 8..end / 8];
        read(at + have as u64, to.as_mut_ptr().cast(), end - have);
        true
    }

    /// Copies the segment at `at`; `None`: it has a record that cannot be one, or the submission's copies are full.
    fn copy(&mut self, at: u64, read: Read) -> Option<Twin> {
        let first = self.links.len();
        let twin = self.copy_records(at, read);
        if twin.is_none() {
            self.links.truncate(first);
        }
        twin
    }

    fn copy_records(&mut self, at: u64, read: Read) -> Option<Twin> {
        let (first, mut have, mut pos) = (self.links.len(), 0, 0);
        let last = loop {
            // The header's step: the one that ends the 1 KB of guest memory it lies in.
            let end = (at + pos as u64) / STEP as u64 * STEP as u64 + STEP as u64;
            let end = (end - at) as usize;
            if end > have {
                if !self.extend(at, have, end, read) {
                    return None;
                }
                have = end;
            }
            let (block, start) = self.used;
            let (op, size) = header(self.blocks[block][start + pos / 8]);
            if op >= OP_COUNT || size < 8 || size % 8 != 0 {
                return None;
            }
            if op == OP_JUMP || op == OP_CALL {
                if size < 16 {
                    return None;
                }
                self.links.push((0, pos / 8 + 1, 0));
            }
            pos += size as usize;
            if op == OP_END || op == OP_JUMP {
                break pos;
            }
        };
        // The last record may go past the step its header lies in.
        if last > have && !self.extend(at, have, last, read) {
            return None;
        }
        let (block, start) = self.used;
        for link in &mut self.links[first..] {
            let word = start + link.1;
            *link = (block, word, self.blocks[block][word]);
        }
        self.used.1 += last / 8;
        self.bytes += last;
        Some(Twin {
            at,
            copy: (block, start),
            len: last,
        })
    }

    /// Copies the segments a handle leads to, each once.
    fn follow(&mut self, handle: u64, depth: usize, is_record: &dyn Fn(u64) -> bool, read: Read) {
        let mut at = handle;
        while !self.met.contains_key(&at) && is_record(at) {
            let first = self.links.len();
            let twin = self.copy(at, read);
            self.met.insert(at, twin.map(|_| self.twins.len()));
            let Some(twin) = twin else { return };
            self.twins.push(twin);
            self.lens.insert(self.address(&twin), twin.len);
            let mut next = None;
            for i in first..self.links.len() {
                let (block, word, target) = self.links[i];
                if header(self.blocks[block][word - 1]).0 == OP_JUMP {
                    next = Some(target);
                } else if depth < DEPTH {
                    self.follow(target, depth + 1, is_record, read);
                }
            }
            let Some(target) = next else { return };
            at = target;
        }
    }

    /// The copy of the segment at `at`, or `at` itself.
    fn of(&self, at: u64) -> u64 {
        let twin = self.met.get(&at).copied().flatten();
        twin.map_or(at, |i| self.address(&self.twins[i]))
    }

    /// Has the JUMP and CALL records name the copies.
    fn link(&mut self) {
        for i in 0..self.links.len() {
            let (block, word, target) = self.links[i];
            self.blocks[block][word] = self.of(target);
        }
    }

    /// Where the game has the record at `copy`; `copy` itself when it is in no copy.
    fn original(&self, copy: u64) -> u64 {
        let place = |twin: &Twin| {
            let from = copy.checked_sub(self.address(twin))?;
            (from < twin.len as u64).then_some(twin.at + from)
        };
        self.twins.iter().find_map(place).unwrap_or(copy)
    }

    /// The copies that are no longer as the game's records: the segment, the first byte that differs, what is there now and
    /// what was. Afterwards the copies are no records any more.
    fn check(&mut self, read: Read, mut differs: impl FnMut(u64, usize, u64, u64)) {
        for &(block, word, target) in &self.links {
            self.blocks[block][word] = target;
        }
        for twin in &self.twins {
            for (i, &was) in self.words(twin).iter().enumerate() {
                let mut now = 0u64;
                read(twin.at + 8 * i as u64, (&raw mut now).cast(), 8);
                if now != was {
                    differs(twin.at, 8 * i, now, was);
                    break;
                }
            }
        }
        for twin in &self.twins {
            self.blocks[twin.copy.0][twin.copy.1..][..twin.len / 8].fill(POISON);
        }
    }
}

/// A record's op and its size in bytes.
fn header(word: u64) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}

/// What the submissions took, since the last line.
#[derive(Default)]
struct Sums {
    frame: u64,
    frames: u64,
    submissions: u64,
    segments: u64,
    bytes: u64,
    most_bytes: usize,
    in_place: u64,
    differ: u64,
    /// By the way of reading: the bytes read, those past the segments' ends too, and the time of the whole copy.
    ways: [(u64, u64); WAYS.len()],
}

#[derive(Default)]
struct State {
    sums: Sums,
    /// Not in use. As many as submissions were parked at once, and one.
    free: Vec<PnNvnTwins>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// # Safety
/// `n` bytes at `at` can be read, and there is room for them at `to`.
unsafe fn read_guest(way: Way, at: u64, to: *mut u8, n: usize) {
    let from = std::ptr::with_exposed_provenance::<u8>(at as usize);
    match way {
        // SAFETY: the caller's contract. The rest of the last step may be the copies' own memory, when the host lent the segment.
        Way::Move => unsafe { std::ptr::copy(from, to, n) },
        #[cfg(target_arch = "aarch64")]
        // SAFETY: the caller's contract; a line that holds a byte of it lies in that byte's page.
        _ => unsafe { lines::read(way, from, to, n) },
    }
}

/// Reads by whole lines of 64 bytes, each at an address that is a multiple of 64.
#[cfg(target_arch = "aarch64")]
mod lines {
    use super::Way;
    use std::arch::asm;

    const LINE: usize = 64;

    #[repr(align(64))]
    struct Line([u8; LINE]);

    /// # Safety
    /// The lines with a byte of the `n` at `from` can be read, and there is room for `n` bytes at `to`.
    pub unsafe fn read(way: Way, mut from: *const u8, mut to: *mut u8, mut n: usize) {
        let mut line = Line([0; LINE]);
        // SAFETY: the caller's contract.
        unsafe {
            let before = from.addr() % LINE;
            if before != 0 && n > 0 {
                let k = n.min(LINE - before);
                whole(way, from.sub(before), line.0.as_mut_ptr(), 1);
                to.copy_from_nonoverlapping(line.0.as_ptr().add(before), k);
                (from, to, n) = (from.add(k), to.add(k), n - k);
            }
            let lines = n / LINE;
            whole(way, from, to, lines);
            let done = lines * LINE;
            if n > done {
                whole(way, from.add(done), line.0.as_mut_ptr(), 1);
                to.add(done)
                    .copy_from_nonoverlapping(line.0.as_ptr(), n - done);
            }
        }
    }

    /// # Safety
    /// `lines` lines at `from`, a multiple of 64, can be read, and there is room for them at `to`.
    unsafe fn whole(way: Way, mut from: *const u8, mut to: *mut u8, mut lines: usize) {
        // SAFETY: the caller's contract: each round reads and writes the bytes it counts.
        unsafe {
            while way == Way::Block && lines >= 4 {
                asm!(
                    "ldnp q0, q1, [{from}]",
                    "ldnp q2, q3, [{from}, #32]",
                    "ldnp q4, q5, [{from}, #64]",
                    "ldnp q6, q7, [{from}, #96]",
                    "ldnp q16, q17, [{from}, #128]",
                    "ldnp q18, q19, [{from}, #160]",
                    "ldnp q20, q21, [{from}, #192]",
                    "ldnp q22, q23, [{from}, #224]",
                    "stp q0, q1, [{to}]",
                    "stp q2, q3, [{to}, #32]",
                    "stp q4, q5, [{to}, #64]",
                    "stp q6, q7, [{to}, #96]",
                    "stp q16, q17, [{to}, #128]",
                    "stp q18, q19, [{to}, #160]",
                    "stp q20, q21, [{to}, #192]",
                    "stp q22, q23, [{to}, #224]",
                    from = in(reg) from, to = in(reg) to,
                    out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                    out("v4") _, out("v5") _, out("v6") _, out("v7") _,
                    out("v16") _, out("v17") _, out("v18") _, out("v19") _,
                    out("v20") _, out("v21") _, out("v22") _, out("v23") _,
                    options(nostack, preserves_flags)
                );
                (from, to, lines) = (from.add(4 * LINE), to.add(4 * LINE), lines - 4);
            }
            for i in 0..lines {
                let (from, to) = (from.add(i * LINE), to.add(i * LINE));
                match way {
                    Way::Four => asm!(
                        "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{from}]",
                        "st1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{to}]",
                        from = in(reg) from, to = in(reg) to,
                        out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                        options(nostack, preserves_flags)
                    ),
                    Way::Pairs | Way::Move => asm!(
                        "ldp q0, q1, [{from}]",
                        "ldp q2, q3, [{from}, #32]",
                        "stp q0, q1, [{to}]",
                        "stp q2, q3, [{to}, #32]",
                        from = in(reg) from, to = in(reg) to,
                        out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                        options(nostack, preserves_flags)
                    ),
                    Way::PairsUncached | Way::Block => asm!(
                        "ldnp q0, q1, [{from}]",
                        "ldnp q2, q3, [{from}, #32]",
                        "stp q0, q1, [{to}]",
                        "stp q2, q3, [{to}, #32]",
                        from = in(reg) from, to = in(reg) to,
                        out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                        options(nostack, preserves_flags)
                    ),
                }
            }
        }
    }
}

/// Before a submission is replayed: copies its command records and has `handles` name the copies. Null: it is replayed from
/// the game's memory.
///
/// `DM_NVN_RECORD_TWIN=3` is as 2, and reads the game's memory in each of [`WAYS`] by turns, a frame each.
///
/// `bad` is whether an address cannot be a record's (`vka_cmdhandle.h`), `mode` is `DM_NVN_RECORD_TWIN` and `frame` is the game's.
/// `memory_types` are the device's, `memory_type` is the one of the GPU's memory that the game sees (none: no such one), and
/// `shadow` is whether the game's memory is the host's own after all (the shadow strategy).
///
/// # Safety
/// `handles` must have `n` of the game's command handles, whose lists nobody changes until [`pn_nvn_twin_end`].
/// `memory_types` must be 32 `VkMemoryType`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_begin(
    bad: unsafe extern "C" fn(record: *const c_void) -> c_int,
    mode: c_int,
    memory_types: *const c_void,
    memory_type: u32,
    shadow: c_int,
    frame: u64,
    handles: *mut *const u8,
    n: c_int,
) -> *mut PnNvnTwins {
    // Memory that is not known counts as cached, as there is no reason to copy it.
    let memory_flags = if shadow != 0 || memory_type >= 32 {
        HOST_CACHED
    } else {
        // SAFETY: the caller's contract: the flags and the heap of each.
        unsafe { (*memory_types.cast::<[u32; 2]>().add(memory_type as usize))[0] }
    };
    let on = mode > 0 || (mode < 0 && memory_flags & HOST_CACHED == 0);
    if !on || n <= 0 {
        return std::ptr::null_mut();
    }
    let Ok(mut state) = STATE.lock() else {
        return std::ptr::null_mut();
    };
    let State { sums, free } = state.get_or_insert_default();
    sums.frame(frame, memory_flags);
    let mut twins = free.pop().unwrap_or_default();
    twins.clear();
    twins.checked = mode >= 2;
    let way = if mode == 3 {
        frame as usize % WAYS.len()
    } else {
        0
    };
    let mut bytes = 0;

    let start = Instant::now();
    // SAFETY: `bad` takes any address.
    let is_record = |at: u64| unsafe { bad(std::ptr::with_exposed_provenance(at as usize)) == 0 };
    // SAFETY: the walk stays in the pages its records reach.
    let mut read = |at, to: *mut u8, n| unsafe {
        bytes += n as u64;
        read_guest(WAYS[way].0, at, to, n);
    };
    // SAFETY: the caller's contract.
    let handles = unsafe { std::slice::from_raw_parts_mut(handles, n as usize) };
    for handle in &*handles {
        twins.follow(handle.expose_provenance() as u64, 0, &is_record, &mut read);
    }
    twins.link();
    for handle in handles {
        *handle = std::ptr::with_exposed_provenance(twins.of(handle.addr() as u64) as usize);
    }
    let took = &mut sums.ways[way];
    *took = (took.0 + bytes, took.1 + start.elapsed().as_nanos() as u64);

    sums.submissions += 1;
    sums.segments += twins.twins.len() as u64;
    sums.bytes += twins.bytes as u64;
    sums.most_bytes = sums.most_bytes.max(twins.bytes);
    sums.in_place += (twins.met.len() - twins.twins.len()) as u64;
    Box::into_raw(Box::new(twins))
}

/// The length of the segment whose copy is at `at`, to its END or JUMP; 0: it is no copy's beginning.
///
/// # Safety
/// `twins` is null or from [`pn_nvn_twin_begin`], and not ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_len(twins: *const PnNvnTwins, at: u64) -> usize {
    // SAFETY: the caller's contract.
    let len = unsafe { twins.as_ref() }.and_then(|t| t.lens.get(&at));
    len.copied().unwrap_or(0)
}

/// Where the game has the record that the replay reads at `record`.
///
/// # Safety
/// As for [`pn_nvn_twin_len`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_original(
    twins: *const PnNvnTwins,
    record: *const u8,
) -> *const u8 {
    // SAFETY: the caller's contract.
    let Some(twins) = (unsafe { twins.as_ref() }) else {
        return record;
    };
    std::ptr::with_exposed_provenance(twins.original(record.addr() as u64) as usize)
}

/// The submission's last record is replayed and its commit comes next (after it the game may change the records). With
/// `DM_NVN_RECORD_TWIN=2` or 3 they have to be as they were copied.
///
/// # Safety
/// `twins` is null or from [`pn_nvn_twin_begin`], and is not used again. The game's records are as for that.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_twin_end(twins: *mut PnNvnTwins) {
    if twins.is_null() {
        return;
    }
    // SAFETY: the caller's contract.
    let mut twins = *unsafe { Box::from_raw(twins) };
    let Ok(mut state) = STATE.lock() else { return };
    let State { sums, free } = state.get_or_insert_default();
    if twins.checked {
        // SAFETY: the records are still there.
        let mut read = |at, to: *mut u8, n| unsafe { read_guest(Way::Move, at, to, n) };
        twins.check(&mut read, |segment, byte, now, was| {
            sums.differ += 1;
            if sums.differ <= 8 {
                log(format_args!(
                    "[RED] nvn: a command record changed while its submission was replayed: segment {segment:#x}, byte {byte}: {:#x}, was {:#x}",
                    Hex(now),
                    Hex(was)
                ));
            }
        });
    }
    free.push(twins);
}

impl Sums {
    /// A submission of `frame` begins.
    fn frame(&mut self, frame: u64, memory_flags: u32) {
        if frame == self.frame {
            return;
        }
        self.frames += u64::from(self.submissions > 0);
        self.frame = frame;
        if self.frames == FRAMES {
            self.say(memory_flags);
            *self = Self {
                frame,
                ..Self::default()
            };
        }
    }

    fn say(&self, flags: u32) {
        let frames = self.frames.max(1) as f64;
        let per = |n: u64| n as f64 / frames;
        let read: u64 = self.ways.iter().map(|w| w.0).sum();
        let ns: u64 = self.ways.iter().map(|w| w.1).sum();
        log(format_args!(
            "[nvn] command records replayed from copies, {} frames: {:.1} submissions, {:.1} segments and {:.1} KB a frame (at most {:.1} KB a submission), {:.1} KB read in {:.0} us a frame ({:.2} GB/s) from memory of type {:#x} ({}); {} segments read in place; {} changed",
            self.frames,
            per(self.submissions),
            per(self.segments),
            per(self.bytes) / 1024.0,
            self.most_bytes as f64 / 1024.0,
            per(read) / 1024.0,
            per(ns) / 1e3,
            read as f64 / ns.max(1) as f64,
            Hex(flags.into()),
            if flags & HOST_CACHED != 0 {
                "cached"
            } else {
                "not cached"
            },
            self.in_place,
            self.differ
        ));
        if self.ways.iter().skip(1).any(|w| w.0 > 0) {
            let each = WAYS.iter().zip(&self.ways);
            let each = each.map(|((_, name), (read, ns))| {
                format!("{name} {:.2} GB/s", *read as f64 / (*ns).max(1) as f64)
            });
            log(format_args!(
                "[nvn] command records, the ways to read them: {}",
                each.collect::<Vec<_>>().join(", ")
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::{OP_BARRIER, OP_BEGIN, Segments, SubmissionView};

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

        fn follow(&mut self, twins: &mut PnNvnTwins, handle: u64) {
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

        fn is_copied(&self, twins: &PnNvnTwins) -> bool {
            twins.twins.iter().all(|t| {
                let there = &self.words[((t.at - BASE) / 8) as usize..][..t.len / 8];
                twins.words(t) == there
            })
        }
    }

    fn starts(twins: &PnNvnTwins) -> Vec<u64> {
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
        let mut twins = PnNvnTwins::default();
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
        let mut twins = PnNvnTwins::default();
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
        let mut twins = PnNvnTwins::default();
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
            let mut twins = PnNvnTwins::default();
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
        let mut twins = PnNvnTwins::default();
        g.follow(&mut twins, small);
        g.follow(&mut twins, BASE);
        // Past 256 KB, and past the 512 KB after it.
        assert_eq!(twins.twins[1].copy, (2, 0));
        assert!(g.is_copied(&twins));
        assert_eq!(twins.twins[1].len, 1100 * 512 + 8);
    }

    #[test]
    fn a_submissions_copies_have_a_limit() {
        let mut g = Guest::new(2 * MOST / 4096 + 1);
        let big = vec![0; MOST / 8 - 600];
        g.put(BASE, &[record(7, &big), record(OP_END, &[])]);
        let second = BASE + MOST as u64;
        g.put(second, &[record(7, &[0; 2000]), record(OP_END, &[])]);
        let mut twins = PnNvnTwins::default();
        g.follow(&mut twins, BASE);
        g.follow(&mut twins, second);
        assert_eq!(starts(&twins), [0]);
        assert!(twins.met[&second].is_none() && twins.bytes <= MOST);
    }

    /// The records of a submission, as the replay walks them: from the copies where a handle names one.
    struct Live<'a>(&'a PnNvnTwins);

    impl<'a> Segments<'a> for Live<'a> {
        fn segment(&self, handle: u64) -> Option<&'a [u8]> {
            let mut len = self.0.lens.get(&handle).copied().unwrap_or(0);
            if len == 0 {
                loop {
                    let at = std::ptr::with_exposed_provenance::<u64>(handle as usize + len);
                    // SAFETY: the test's segment has a record there.
                    let (op, size) = header(unsafe { at.read() });
                    len += size as usize;
                    if op == OP_END || op == OP_JUMP {
                        break;
                    }
                }
            }
            let at = std::ptr::with_exposed_provenance(handle as usize);
            // SAFETY: a segment of the test's or a copy of one, which outlive the walk.
            Some(unsafe { std::slice::from_raw_parts(at, len) })
        }
    }

    unsafe extern "C" fn bad(record: *const c_void) -> c_int {
        c_int::from(record.addr() < 0x1000 || !record.addr().is_multiple_of(8))
    }

    /// Lists in pages of their own: lists only call or jump to later ones, so that no walk is endless.
    fn lists(seed: u64) -> (Vec<u64>, Vec<*const u8>) {
        const LISTS: usize = 24;
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut random = move |below: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % below as u64) as usize
        };
        let mut memory = vec![u64::MAX; (LISTS + 1) * 512];
        let start = memory.as_ptr().align_offset(4096);
        let base = memory.as_mut_ptr().expose_provenance() as u64 + 8 * start as u64;
        let at: Vec<u64> = (0..LISTS)
            .map(|i| base + 4096 * i as u64 + 8 * random(64) as u64)
            .collect();
        for i in 0..LISTS {
            let mut records = Vec::new();
            for n in 0..random(20) {
                records.push(match random(6) {
                    0 if i + 1 < LISTS => record(OP_CALL, &[at[i + 1 + random(LISTS - i - 1)]]),
                    _ => record(OP_BARRIER, &vec![(i * 100 + n) as u64; 1 + random(20)]),
                });
            }
            records.push(if i + 1 < LISTS && random(3) == 0 {
                record(OP_JUMP, &[at[i + 1 + random(LISTS - i - 1)]])
            } else {
                record(OP_END, &[])
            });
            let words = records.concat();
            let word = start + ((at[i] - base) / 8) as usize;
            memory[word..][..words.len()].copy_from_slice(&words);
        }
        let handles = (0..1 + random(4))
            .map(|_| std::ptr::with_exposed_provenance(at[random(6)] as usize))
            .collect();
        (memory, handles)
    }

    fn walked(twins: &PnNvnTwins, handles: &[*const u8]) -> Vec<(u32, Vec<u8>)> {
        let handles: Vec<u64> = handles.iter().map(|h| h.addr() as u64).collect();
        SubmissionView::new(&handles, &Live(twins))
            .ops()
            .map(|r| r.map(|r| (r.op, r.payload.to_vec())).unwrap())
            .collect()
    }

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    /// The flags and the heap: not cached, cached.
    const TYPES: [[u32; 2]; 32] = {
        let mut types = [[0; 2]; 32];
        (types[0][0], types[1][0]) = (7, 0xf);
        types
    };

    fn differing() -> u64 {
        STATE.lock().unwrap().as_ref().map_or(0, |s| s.sums.differ)
    }

    #[test]
    fn the_copies_replay_as_the_records_do_and_a_parked_submission_keeps_its_own() {
        let _turn = ONE_AT_A_TIME.lock().unwrap();
        let differ = differing();
        let none = PnNvnTwins::default();
        let mut parked = None;
        for seed in 0..500 {
            let (memory, mut handles) = lists(seed);
            let want = walked(&none, &handles);
            let given = handles.clone();
            // SAFETY: the handles are lists of the test's.
            let twins = unsafe {
                pn_nvn_twin_begin(
                    bad,
                    2,
                    TYPES.as_ptr().cast(),
                    0,
                    0,
                    0,
                    handles.as_mut_ptr(),
                    handles.len() as c_int,
                )
            };
            for (copy, &handle) in handles.iter().zip(&given) {
                assert_ne!(*copy, handle);
                // SAFETY: from the begin above.
                unsafe {
                    let last = pn_nvn_twin_len(twins, copy.addr() as u64) - 8;
                    assert_eq!(
                        pn_nvn_twin_original(twins, copy.add(last)),
                        handle.wrapping_add(last)
                    );
                    assert_eq!(pn_nvn_twin_original(twins, handle), handle);
                }
            }
            // SAFETY: as above.
            assert_eq!(walked(unsafe { &*twins }, &handles), want, "seed {seed}");
            // This one is parked, and the one before goes on and ends.
            let before = parked.replace((memory, handles, want, twins));
            if let Some((_memory, handles, want, twins)) = before {
                // SAFETY: as above; ended once.
                unsafe {
                    assert_eq!(walked(&*twins, &handles), want, "seed {seed}, parked");
                    pn_nvn_twin_end(twins);
                }
            }
        }
        // SAFETY: the last one; its records are still there.
        unsafe { pn_nvn_twin_end(parked.as_ref().unwrap().3) };
        assert_eq!(STATE.lock().unwrap().as_ref().unwrap().free.len(), 2);
        assert_eq!(differing(), differ);
    }

    #[test]
    fn it_is_on_by_the_switch_or_by_the_memory_and_a_change_is_noticed() {
        let _turn = ONE_AT_A_TIME.lock().unwrap();
        let mut list = [record(OP_BARRIER, &[1]), record(OP_END, &[])].concat();
        let at = list.as_mut_ptr();
        let given = at.cast_const().cast::<u8>();
        let begin = |mode, memory_type, shadow| {
            let mut handles = [given, std::ptr::without_provenance(1)];
            // SAFETY: the list, and a handle that is none.
            let twins = unsafe {
                pn_nvn_twin_begin(
                    bad,
                    mode,
                    TYPES.as_ptr().cast(),
                    memory_type,
                    shadow,
                    0,
                    handles.as_mut_ptr(),
                    2,
                )
            };
            assert_eq!(handles[1].addr(), 1);
            assert_eq!(twins.is_null(), handles[0] == given);
            twins
        };
        const UNCACHED: u32 = 0;
        const CACHED: u32 = 1;
        for (mode, memory_type, shadow, on) in [
            (0, UNCACHED, 0, false),
            (-1, CACHED, 0, false),
            (-1, UNCACHED, 0, true),
            (-1, UNCACHED, 1, false),
            (-1, u32::MAX, 0, false),
            (1, CACHED, 0, true),
            (2, u32::MAX, 1, true),
        ] {
            let twins = begin(mode, memory_type, shadow);
            assert_eq!(!twins.is_null(), on, "{mode} {memory_type} {shadow}");
            // SAFETY: from the begin.
            unsafe { pn_nvn_twin_end(twins) };
        }
        for mode in [1, 2] {
            let (before, twins) = (differing(), begin(mode, UNCACHED, 0));
            // SAFETY: the list's second word; from the begin.
            unsafe {
                at.add(1).write(7 + mode as u64);
                pn_nvn_twin_end(twins);
            }
            assert_eq!(differing() - before, mode as u64 - 1);
        }
    }
}
