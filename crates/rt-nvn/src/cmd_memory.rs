// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Command memory: the segments a command buffer records into, and the memory the host lends when the game's runs out
//! Records go into the command memory the game gives, and are replayed from there.
//!
//! **Segments.** A recording that goes on in another segment is linked by a JUMP at its write position. Room for one JUMP is
//! kept at a segment's end after every record but the END. The END needs none (nothing follows it), and every other record is
//! at least 16 bytes, so a JUMP only ever stands where a record was to go: linking never writes past the bytes the recording
//! takes in one piece, which is what `GetCommandMemoryUsed` reports and games size command memory by. Tears of the Kingdom
//! (GitHub issue #61) gives each model's prerecorded lists fixed slots of the size a recording of that list measured, slot k
//! at base + size × k, and passes `AddCommandMemory` max(size, 512) (main+0xbb120). With 24 bytes kept for "a JUMP or an
//! END", a 496-byte list's END did not fit in 512, went to a host segment, and the 16-byte JUMP at 488 reached 8 bytes into
//! the next slot; recording that slot wrote its first record over the JUMP's target, and the replay jumped to 0x1000000003
//! (that CALL record's header) after 8 to 30 minutes of play.
//!
//! **Host segments.** When the game's out-of-memory callback cannot allocate from its command memory pool, it calls
//! `AddCommandMemory` with an empty pool (null, 0 bytes). Our records are larger than the console's commands, so the budget a
//! game reserved for those is not always enough: this is no error of the game but something the host must catch, and it lends
//! a segment of its own memory, which is replayed in place. (Super Mario Bros. Wonder's advanced stats page on the level 88
//! sorceress save: many list items in one frame.)
//!
//! A segment is given back with the game's command memory, not by a frame count: the game caches recorded command handles and
//! CALLs them every frame until it records them again itself. The old "reclaim 8 frames after lending" rewrote a segment the
//! game still CALLed, and the replay read garbage commands. A segment hangs off one recording through the JUMP at the end of
//! its guest part: that recording occupies `[first record, end of JUMP)` in guest memory, and the game only gives those bytes
//! out again once they are dead (packing the next recording right behind by `used` never touches them, since `used` has the
//! JUMP). So a segment remembers that range, its origin, and is free when the game gives out memory overlapping it; one that
//! overflowed from a host segment has the same origin. (Not the whole chunk the game gave as the range: that game
//! sub-allocates many recordings out of one big chunk, and a later grant inside it freed segments still in use.) The pool
//! grows on demand, up to [`CAP`].
//!
//! **Pieces.** A short list that outgrows the game's memory by a record or two takes a piece of [`PIECE`] bytes instead of a
//! whole segment, given back by its guest range just like one. Splatoon 3 records each material's list into a 512-byte chunk
//! sized for the console's commands, and its callback adds nothing: a record of 40 bytes did not fit, and each list held
//! 256 KB for as long as its model was loaded, 4,035 lists at frame 1,152, which reached the cap at a level load.
//!
//! **Rooms (#807).** A grant from an empty pool with a length of at most [`ROOM`], outside a recording, takes no segment: it
//! gets a room in a shared chunk ([`crate::cmd_rooms`]), and the room's unused tail goes back when the recording ends in it.
//! Super Mario Odyssey hands out such a 512-byte grant before each display list once its heap is full; a 256 KB segment each
//! reached the cap entering the Wooded Kingdom, and a 4 KB segment each cost 504 MB in six minutes and a scan of 130,000
//! entries at every lend and every `AddCommandMemory`: 60 fps down to 20 on the AYN Thor. An empty-pool grant outside a
//! recording means the game's own allocator for command memory came back empty. On hardware a null pool cannot be written to,
//! so a game only gets here when the host's records outgrew what it measured for them (Odyssey's "DisplayList" heap:
//! `peanuts-docs/reference/memory.md`, "Model heaps sized by the host's command record sizes"). Those rooms have no guest
//! range to be given back by, so they never are; the cap's abort names the state, and the fix belongs in the record sizes.
//!
//! There is one arena of rooms per thread: a room goes back only while it is the last one handed out in its lane. With one
//! arena for all and no lanes, a third of Odyssey's rooms in the Wooded Kingdom were kept whole (240 MB in six minutes): its
//! thread grants for a second display list before the first one ends. A recording ended on another thread than its grant's
//! only keeps its whole room.

use crate::cmd_rooms::Rooms;
use crate::cmd_stats as stats;
use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnMemoryPool};
use rt_ir::{OP_COUNT, OP_END, OP_JUMP};
use std::alloc::{Layout, alloc};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ptr;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A host segment, except one for a record that needs more.
const SEGMENT: usize = 256 << 10;
const ROOM: usize = 4 << 10;
/// What a short list that outgrows its guest memory gets.
const PIECE: usize = 1 << 10;
/// The most guest bytes of such a list, its JUMP among them: how far before a grant [`Pieces::release`] has to look.
const SHORT: usize = 4 << 10;
/// What the host lends in all: every segment's and every chunk's bytes.
const CAP: u64 = 1 << 30;
/// A JUMP record: its header and the address it goes to.
const JUMP: u32 = 16;

struct Segment {
    start: *mut u8,
    size: usize,
    /// The frame it was lent in.
    frame: u64,
    busy: bool,
    /// The guest bytes of the recording it hangs off; empty from 0: not known, never given back (but see [`Lent::segment`]).
    origin: (usize, usize),
}

// SAFETY: only addresses are kept here; the bytes are the recorder's.
unsafe impl Send for Segment {}

/// The pieces short lists go on in. A game can hold thousands, so neither a grant nor a lend goes through all of them.
struct Pieces {
    /// Those of live lists, by the start of the list's guest range and their own: that range's end.
    held: BTreeMap<(usize, usize), usize>,
    /// The guest range of the list in the piece that ends at the key, or of the last one there, as a free segment keeps it.
    by_end: BTreeMap<usize, (usize, usize)>,
    free: Vec<*mut u8>,
}

// SAFETY: only addresses are kept here; the bytes are the recorder's.
unsafe impl Send for Pieces {}

impl Pieces {
    /// The guest range of the list that writes at `cur` in the piece that ends at `end`.
    fn origin(&self, cur: usize, end: usize) -> Option<(usize, usize)> {
        let origin = self.by_end.get(&end)?;
        (cur >= end - PIECE).then_some(*origin)
    }

    /// A free piece for the list of the guest range `origin`.
    fn take(&mut self, origin: (usize, usize)) -> Option<*mut u8> {
        let start = self.free.pop()?;
        self.held.insert((origin.0, start.addr()), origin.1);
        self.by_end.insert(start.addr() + PIECE, origin);
        Some(start)
    }

    /// The game gives out `[lo, hi)`: the pieces of the lists there are free.
    fn release(&mut self, lo: usize, hi: usize) {
        if lo >= hi {
            return;
        }
        let near = self.held.range((lo.saturating_sub(SHORT), 0)..(hi, 0));
        let dead: Vec<_> = near
            .filter(|&(_, &end)| end > lo)
            .map(|(&k, _)| k)
            .collect();
        for key in dead {
            self.held.remove(&key);
            self.free.push(ptr::with_exposed_provenance_mut(key.1));
        }
    }
}

struct Lent {
    segments: Vec<Segment>,
    pieces: Pieces,
    bytes: u64,
    /// Segments lent so far.
    times: u32,
    /// The rooms' chunks; they are not in `segments`.
    chunks: u32,
    /// Grants of a room, and those whose command buffer was initialized again since its last recording (no write position:
    /// Odyssey's case, every grant).
    grants: u32,
    fresh: u32,
}

static LENT: Mutex<Lent> = Mutex::new(Lent {
    segments: Vec::new(),
    pieces: Pieces {
        held: BTreeMap::new(),
        by_end: BTreeMap::new(),
        free: Vec::new(),
    },
    bytes: 0,
    times: 0,
    chunks: 0,
    grants: 0,
    fresh: 0,
});
/// Whether there ever was a room.
static ROOMS: AtomicBool = AtomicBool::new(false);
/// Rooms whose tail went back.
static BACK: AtomicU32 = AtomicU32::new(0);

fn lent() -> MutexGuard<'static, Lent> {
    LENT.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Lent {
    /// New memory, never given back to the system; null at the cap or without memory.
    fn memory(&mut self, size: usize) -> *mut u8 {
        if self.bytes + size as u64 > CAP {
            return ptr::null_mut();
        }
        let Ok(layout) = Layout::from_size_align(size, 16) else {
            return ptr::null_mut();
        };
        // SAFETY: a segment and a chunk have bytes.
        let start = unsafe { alloc(layout) };
        if !start.is_null() {
            self.bytes += size as u64;
        }
        start
    }

    /// The guest bytes of the recording a new segment hangs off: from its first record in the last grant through the JUMP.
    /// Of one that writes in a host segment already, that segment's.
    fn origin(&self, o: &PnNvnCommandBuffer) -> (usize, usize) {
        let cur = o.cur.addr();
        if cur == 0 {
            return (0, 0);
        }
        // By the segment's end too: a small one can end where another one starts.
        let holds =
            |s: &&Segment| cur >= s.start.addr() && ptr::eq(o.end, s.start.wrapping_add(s.size));
        if let Some(s) = self.segments.iter().find(holds) {
            return s.origin;
        }
        if let Some(origin) = self.pieces.origin(cur, o.end.addr()) {
            return origin;
        }
        if o.recording == 0 {
            return (0, 0);
        }
        if o.recording == 2 {
            // Not a byte of the list is in guest memory (`lend` found no room for a JUMP). What lies behind `cur` is not known to be
            // the game's for this list. The byte before it is the END of the list before, in the same grant.
            // shortcut: a game that records only that list again frees the segment while this one lives; a segment that is never given
            // back would end the game at the cap. Upgrade when a log shows such a game.
            return if o.used != 0 { (cur - 1, cur) } else { (0, 0) };
        }
        let begin = o.begin.addr();
        let known = begin != 0 && begin <= cur;
        let first = if known { begin } else { cur };
        // `AddCommandMemory` can switch to a disjoint guest block mid-list. `begin` still names the first block, but `used`
        // was reset at the last guest grant. A grant in the gap must not release the segment holding this list's tail.
        let first = if (cur - first) as u64 > o.used {
            cur - o.used as usize
        } else {
            first
        };
        (first, cur + JUMP as usize)
    }

    /// A segment of `size` bytes for a recording: a free one of that size, or a new one.
    ///
    /// With `reuse_old` (Unreal Engine 4.20 only) one lent to an empty-pool grant 8 frames ago is free too: BORDERLANDS 3
    /// makes one command buffer a frame and each starts with no command memory, one segment each, never given back by a
    /// guest range, which reached the cap at about 4,000 frames. The replay runs at most one frame behind, so the segment's
    /// commands are consumed. One with an origin is governed by that.
    fn segment(
        &mut self,
        o: &PnNvnCommandBuffer,
        size: usize,
        frame: u64,
        reuse_old: bool,
    ) -> *mut u8 {
        let origin = self.origin(o);
        let mut fits = self.segments.iter_mut().filter(|s| s.size == size);
        let mut found = fits.find(|s| !s.busy);
        if found.is_none() && reuse_old {
            let old =
                |s: &&mut Segment| s.size == size && s.origin == (0, 0) && s.frame + 8 < frame;
            found = self.segments.iter_mut().find(old);
        }
        if let Some(s) = found {
            (s.busy, s.frame, s.origin) = (true, frame, origin);
            return s.start;
        }
        let start = self.memory(size);
        if !start.is_null() {
            self.segments.push(Segment {
                start,
                size,
                frame,
                busy: true,
                origin,
            });
        }
        start
    }

    /// A piece for a short list with records in guest memory. None: the list is none, or there is no memory.
    fn piece(&mut self, o: &PnNvnCommandBuffer) -> Option<*mut u8> {
        let origin = self.origin(o);
        if origin.0 == 0 || origin.1 - origin.0 > SHORT {
            return None;
        }
        if self.pieces.free.is_empty() {
            let chunk = self.memory(SEGMENT);
            if chunk.is_null() {
                return None;
            }
            chunk.expose_provenance();
            let all = (0..SEGMENT / PIECE).rev();
            self.pieces
                .free
                .extend(all.map(|i| chunk.wrapping_add(i * PIECE)));
        }
        self.pieces.take(origin)
    }

    /// The game gives out `[lo, hi)`: a segment or a piece whose recording's guest bytes overlap it is free.
    fn release(&mut self, lo: usize, hi: usize) {
        self.pieces.release(lo, hi);
        for s in &mut self.segments {
            if s.origin.1 > lo && s.origin.0 < hi {
                s.busy = false;
            }
        }
    }
}

/// What a segment must hold for a record of `need` bytes, with a JUMP's room more for the alignment.
fn segment_size(need: usize) -> usize {
    let whole = need + JUMP as usize;
    if whole > SEGMENT {
        whole.next_multiple_of(0x1000)
    } else {
        SEGMENT
    }
}

fn set_size(o: &mut PnNvnCommandBuffer, size: u64) {
    // SAFETY: an aligned field of the game's object, which other threads read as an atomic.
    unsafe { AtomicU64::from_ptr(&raw mut o.mem_size) }.store(size, Relaxed);
}

/// Goes on in `size` bytes at `start`.
///
/// A recording with records is linked by a JUMP, as is one that goes on in a host segment before its first record, if there is
/// room ([`lend`]). Another starts here (its first record is its handle): after an END that took the last bytes there is no
/// room for a JUMP at the old write position.
///
/// # Safety
/// `o` must record in memory it was given, which has room for a JUMP at the write position of a recording with records.
unsafe fn switch(o: &mut PnNvnCommandBuffer, start: *mut u8, size: usize) {
    let first = start.wrapping_add(start.align_offset(8));
    let end = start.wrapping_add(size);
    if o.recording == 1 && !o.cur.is_null() {
        if o.end > o.cur {
            stats::dropped((o.end.addr() - o.cur.addr()) as u64);
        }
        stats::op(OP_JUMP, JUMP);
        // SAFETY: the caller's contract.
        unsafe {
            let jump = o.cur.cast::<u32>();
            jump.write_unaligned(OP_JUMP);
            jump.add(1).write_unaligned(JUMP);
            jump.add(2).cast::<*mut u8>().write_unaligned(first);
        }
        // The JUMP takes guest memory of this recording too: with it in `used`, the game that packs the next recording right
        // behind by `used` does not overwrite it.
        o.used += u64::from(JUMP);
    }
    (o.cur, o.end) = (first, end);
    let used = if o.begin.is_null() { 0 } else { o.used };
    set_size(
        o,
        used.wrapping_add(end.addr().wrapping_sub(first.addr()) as u64),
    );
}

/// Goes on in a host segment for `need` bytes. `false` at the cap.
///
/// # Safety
/// As for [`switch`].
unsafe fn lend(o: &mut PnNvnCommandBuffer, need: usize, frame: u64, reuse_old: bool) -> bool {
    if need != 0 && need + JUMP as usize <= PIECE && o.recording == 1 {
        let piece = lent().piece(o);
        if let Some(piece) = piece {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "[nvn] command memory: a short list outgrew the game's memory by {need} bytes, the host lends pieces of {PIECE} bytes for such lists (logged once)"
                ));
            }
            // SAFETY: the caller's contract; the piece is the recording's alone.
            unsafe { switch(o, piece, PIECE) };
            return true;
        }
    }
    let size = segment_size(need);
    if o.recording == 2 && !o.cur.is_null() && o.end.addr() - o.cur.addr() >= JUMP as usize {
        // The list's first record, so that it has bytes of its own that the game gives out again once the list is dead.
        (o.begin, o.recording) = (o.cur, 1);
    }
    let mut l = lent();
    let start = l.segment(o, size, frame, reuse_old);
    l.times += 1;
    let (times, segments, bytes) = (l.times, l.segments.len(), l.bytes);
    drop(l);
    if start.is_null() {
        return false;
    }
    if times == 1 || times % 1024 == 0 {
        log(format_args!(
            "[nvn] the game's command memory ran short, the host lends a segment of {} KB ({times} times so far, frame {frame}, segment pool {segments} segments, {} KB)",
            size >> 10,
            bytes >> 10
        ));
    }
    // SAFETY: the caller's contract; the segment is the recording's alone.
    unsafe { switch(o, start, size) };
    true
}

thread_local! {
    /// The rooms this thread hands out.
    static HERE: RefCell<Rooms> = const { RefCell::new(Rooms::NONE) };
}

/// Goes on in a room for a grant from an empty pool. `false` at the cap.
///
/// # Safety
/// As for [`switch`].
unsafe fn lend_room(o: &mut PnNvnCommandBuffer, frame: u64) -> bool {
    let mut l = lent();
    l.grants += 1;
    l.fresh += u32::from(o.cur.is_null());
    drop(l);
    let mut room = HERE.with_borrow_mut(|rooms| rooms.room(ROOM));
    if room.is_null() {
        let mut l = lent();
        let chunk = l.memory(SEGMENT);
        if chunk.is_null() {
            return false;
        }
        l.chunks += 1;
        let (chunks, grants, fresh, bytes) = (l.chunks, l.grants, l.fresh, l.bytes);
        drop(l);
        ROOMS.store(true, Relaxed);
        if chunks == 1 || chunks % 64 == 0 {
            log(format_args!(
                "[nvn] the game's command memory ran short, the host lends rooms of {} KB from chunks of {} KB ({grants} grants so far, {fresh} from a command buffer initialized again, {} rooms' tails given back; frame {frame}, {chunks} chunks, {} KB lent in all)",
                ROOM >> 10,
                SEGMENT >> 10,
                BACK.load(SeqCst),
                bytes >> 10
            ));
        }
        room = HERE.with_borrow_mut(|rooms| rooms.room_in(chunk, SEGMENT, ROOM));
    }
    // SAFETY: the caller's contract; the room is the command buffer's alone.
    unsafe { switch(o, room, ROOM) };
    true
}

/// Whether a line is due for the `n`th time: the first `first`, then every `every`th.
fn due(count: &AtomicU64, first: u64, every: u64) -> Option<u64> {
    let n = count.fetch_add(1, Relaxed) + 1;
    (n <= first || n % every == 0).then_some(n)
}

/// `nvnCommandBufferAddCommandMemory`. `log_calls` is `DM_NVN_CBLOG`. `false`: the host has lent all it may.
///
/// # Safety
/// `o` must point to an initialized command buffer whose recording is in memory it was given, and `pool` to a memory pool or be
/// null.
pub unsafe extern "C" fn pn_nvn_cmd_add(
    o: *mut PnNvnCommandBuffer,
    pool: *const PnNvnMemoryPool,
    offset: i64,
    size: usize,
    frame: u64,
    reuse_old: bool,
    log_calls: bool,
) -> bool {
    // SAFETY: the caller's contract.
    let (o, given) = unsafe { (&mut *o, pool.as_ref()) };
    let given = match given {
        Some(given) if size >= 64 => given,
        _ => {
            stats::lent();
            let room = given.is_none() && (1..=ROOM).contains(&size) && o.recording == 0;
            // SAFETY: the caller's contract.
            return unsafe {
                if room {
                    lend_room(o, frame)
                } else {
                    lend(o, 0, frame, reuse_old)
                }
            };
        }
    };
    if given.mem.is_null() {
        log(format_args!(
            "[RED] AddCommandMemory: pool has no CPU storage"
        ));
        return true;
    }
    let start = given.mem.wrapping_offset(offset as isize);
    lent().release(start.addr(), start.addr() + size);
    stats::granted(size as u64);
    static CALLS: AtomicU64 = AtomicU64::new(0);
    if log_calls && let Some(n) = due(&CALLS, 60, 500) {
        log(format_args!(
            "[nvn] AddCommandMemory #{n} cmd={:#x} pool {:#x} +{} length {} (recording {})",
            (&raw const *o).addr(),
            pool.addr(),
            Hex(offset as u64),
            Hex(size as u64),
            o.recording
        ));
    }
    let kept = end_kept(o, start, size);
    if kept != 0 {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!(
                "[nvn] command memory added at the END of the list the command buffer recorded last: the new memory starts after it (logged once)"
            ));
        }
    }
    // SAFETY: the caller's contract; the game gives the memory for commands.
    unsafe { switch(o, start.wrapping_add(kept), size - kept) };
    // `GetCommandMemoryUsed` counts from the start of the memory the game last added, across recordings.
    o.used = kept as u64;
    set_size(o, (kept + o.end.addr().wrapping_sub(o.cur.addr())) as u64);
    true
}

/// The bytes to leave alone at the start of new command memory: the END of the list `o` recorded last, or 0.
///
/// NVN keeps a list's extent in its control memory, so the `GetCommandMemoryUsed` a game reads just before `EndRecording` is
/// all a list takes. Here the END follows in command memory. A game that puts its next list at start + that Used recorded
/// over it, and the replay ran on from the first list into the next (Pokémon Mystery Dungeon: Rescue Team DX: its hail
/// overlay was drawn 2 to 4 times a frame). The kept bytes count as used, so start + Used stays the write position, where
/// Luigi's Mansion 3 patches a record.
///
/// An empty list's END is its handle, and memory added again there is the game recording over that list.
fn end_kept(o: &PnNvnCommandBuffer, start: *mut u8, size: usize) -> usize {
    const SIZE: usize = 8;
    let written_last =
        o.recording != 1 && !o.cur.is_null() && ptr::eq(start.wrapping_add(SIZE), o.cur);
    if !written_last || ptr::eq(start, o.begin) || size <= 2 * SIZE {
        return 0;
    }
    // SAFETY: the command buffer wrote these bytes last.
    let end = unsafe { start.cast::<u64>().read_unaligned() };
    if end == (SIZE as u64) << 32 | u64::from(OP_END) {
        SIZE
    } else {
        0
    }
}

/// Whether the arm64 call that `lr` returns to is within the first 0x100 bytes of the function at `callback`: a BLR, or a BL to
/// code that branched on. `read` gives the instruction at an address, if there is one.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(crate) fn called_by_the_callback(
    callback: u64,
    lr: u64,
    read: impl FnOnce(u64) -> Option<u32>,
) -> bool {
    (callback + 4..=callback + 0x100).contains(&lr)
        && read(lr - 4).is_some_and(|call| {
            call & 0xFFFF_FC1F == 0xD63F_0000 || call & 0xFC00_0000 == 0x9400_0000
        })
}

/// True when the current segment can fit the record, after asking the game at most twice.
/// False tells the host to lend a segment. A callback that branched to null gets no second
/// call, but may have supplied usable memory before the fault.
///
/// # Safety
/// The caller provides a live command buffer and a synchronous callback adapter. The
/// adapter can change that buffer, including replacing or disabling its callback.
pub unsafe extern "C" fn pn_nvn_cmd_ask_for_room(
    o: *mut PnNvnCommandBuffer,
    need: u32,
    log_calls: bool,
    ask: unsafe extern "C" fn(*mut PnNvnCommandBuffer, u32) -> i32,
) -> bool {
    let mut declined = false;
    for tries in 0..=2 {
        // SAFETY: read the live fields anew after every call. Keep no reference into a
        // command buffer while the game can re-enter AddCommandMemory.
        let (cur, end) = unsafe { ((*o).cur.addr(), (*o).end.addr()) };
        if cur != 0
            && end
                .checked_sub(cur)
                .is_some_and(|room| room >= need as usize)
        {
            return true;
        }
        // SAFETY: the adapter can run only for an enabled callback on this buffer.
        if tries == 2 || declined || unsafe { (*o).cb.is_null() || (*o).cb_disabled != 0 } {
            return false;
        }
        // SAFETY: caller supplies the adapter and a live buffer.
        unsafe {
            record_request(o, need, log_calls);
            declined = ask(o, need) != 0;
        }
    }
    false
}

/// The game's callback is about to be asked for `need` bytes.
///
/// # Safety
/// `o` must point to a command buffer.
unsafe fn record_request(o: *const PnNvnCommandBuffer, need: u32, log_calls: bool) {
    stats::called_back();
    static CALLS: AtomicU64 = AtomicU64::new(0);
    if log_calls && let Some(n) = due(&CALLS, 40, 1000) {
        // SAFETY: the caller's contract.
        let (cur, end) = unsafe { ((*o).cur.addr(), (*o).end.addr()) };
        let used = if cur != 0 && end != 0 {
            cur.wrapping_sub(end - 1) as isize
        } else {
            -1
        };
        log(format_args!(
            "[nvn] command memory callback #{n} cmd={:#x} need {need} (used in this segment {used})",
            o.addr()
        ));
    }
}

/// The game added too little for a record of `need` bytes (a newer SDK's game hands out small chunks sized for the console's
/// commands, or turns the callback off and manages the memory itself): the recording goes on in memory of the host instead
/// of ending the game. `false`: the host has lent all it may.
///
/// The first record on a command buffer whose room was given back, with no grant since (the game recording another list
/// without granting again), gets a new room right where the tail went back, if nothing took the place meanwhile.
///
/// # Safety
/// As for [`pn_nvn_cmd_add`].
pub unsafe extern "C" fn pn_nvn_cmd_lend(
    o: *mut PnNvnCommandBuffer,
    need: u32,
    frame: u64,
    reuse_old: bool,
) -> bool {
    // SAFETY: the caller's contract.
    let o = unsafe { &mut *o };
    let need = need as usize;
    let gave_back = o.recording == 2 && !o.cur.is_null() && ptr::eq(o.cur, o.end);
    if need <= ROOM && gave_back && ROOMS.load(Relaxed) {
        let room = HERE.with_borrow_mut(|rooms| rooms.reopen(o.end, ROOM));
        if !room.is_null() {
            // SAFETY: the caller's contract; the room is the command buffer's alone.
            unsafe { switch(o, room, ROOM) };
            return true;
        }
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        log(format_args!(
            "[nvn] command memory: the game's callback did not add enough (cb={:#x}, need {need} bytes), using a host-lent segment",
            o.cb.addr()
        ));
    }
    // SAFETY: the caller's contract.
    unsafe { lend(o, need, frame, reuse_old) }
}

/// `nvnCommandBufferEndRecording`, after the END: a recording that ended in the room handed out last gives the room's tail
/// back, and its command buffer's segment ends there.
pub(crate) fn ended(o: &mut PnNvnCommandBuffer) {
    if !ROOMS.load(Relaxed) {
        return;
    }
    if HERE.with_borrow_mut(|rooms| rooms.end(o.cur, o.end)) {
        o.end = o.cur;
        BACK.fetch_add(1, Relaxed);
        // `GetCommandMemorySize` stays used + free, and nothing is free.
        set_size(o, if o.begin.is_null() { 0 } else { o.used });
    }
}

/// A list `nvnCommandBufferCopyCommands` reads.
///
/// It copies, as in NVN: the game may record over the source's command memory as soon as the copy is made. A CALL into it,
/// read a frame later by the replay, found other records there (Unicorn Overlord: a record size of pixel data, then a jump
/// into unmapped memory). The source's records are copied up to its END, across its JUMPs.
pub(crate) struct Source {
    /// The next record; the caller moves it past the one it copied.
    pub at: *const u8,
    /// Records and JUMPs so far.
    seen: u32,
}

impl Source {
    pub(crate) fn new(at: *const u8) -> Self {
        Self { at, seen: 0 }
    }
}

/// The largest record the host records: a uniform update of the NVN limit (64 KiB) and its header. A larger size is stale
/// memory, never a record.
const LARGEST: u32 = (64 << 10) + 64;
/// A list with more records than this is none.
const MOST_RECORDS: u32 = 1 << 22;

/// The bytes of the record at `from.at`, after following the JUMPs there; 0 at the list's end. `unmapped` says whether the
/// guest has not mapped some of `n` bytes at an address.
///
/// # Safety
/// `unmapped` must be right about the source's records' memory.
pub(crate) unsafe fn next_record(
    from: &mut Source,
    unmapped: unsafe extern "C" fn(at: usize, n: usize) -> u64,
) -> u32 {
    // SAFETY: the caller's contract.
    let unmapped = |at: *const u8, n: u32| unsafe { unmapped(at.addr(), n as usize) } != 0;
    while !from.at.is_null() && from.seen < MOST_RECORDS {
        let (at, n) = (from.at, from.seen);
        if unmapped(at, 16) {
            // A jump, or a stale handle, into a page the guest has not mapped: reading it would fault.
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "[RED] CopyCommands: record {n} of the source list at {:#x} is in memory the guest has not mapped: the copy stops there",
                    at.addr()
                ));
            }
            return 0;
        }
        // SAFETY: 16 bytes are mapped there.
        let (op, size, to) = unsafe {
            let words = at.cast::<u32>();
            let to = words.add(2).cast::<*const u8>().read_unaligned();
            (words.read_unaligned(), words.add(1).read_unaligned(), to)
        };
        from.seen += 1;
        if op == OP_END {
            return 0;
        }
        if op == OP_JUMP && size >= JUMP {
            from.at = to;
            continue;
        }
        if size < 8 || size % 8 != 0 || op >= OP_COUNT || size > LARGEST || unmapped(at, size) {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "[RED] CopyCommands: record {n} of the source list at {:#x} is not a record (op {op}, size {size}): the copy stops there",
                    at.addr()
                ));
            }
            return 0;
        }
        return size;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_call_is_the_callbacks_own_or_a_crash() {
        const AT: u64 = 0x31be0;
        let is = |lr, code| called_by_the_callback(AT, lr, |at| (at == lr - 4).then_some(code)?);
        let blr = Some(0xD63F_0100);
        assert!(is(AT + 4, blr) && is(AT + 0x100, blr) && is(AT + 8, Some(0x9400_1234)));
        assert!(!is(AT, blr) && !is(AT + 0x104, blr) && !is(AT + 8, Some(0xD61F_0100)));
        assert!(!is(AT + 8, None));
    }

    #[test]
    fn memory_callback_arbitration_rechecks_the_grant_before_lending() {
        unsafe extern "C" fn ask(o: *mut PnNvnCommandBuffer, need: u32) -> i32 {
            // SAFETY: this test's command buffer. Each call grants half the requested room.
            let o = unsafe { &mut *o };
            o.used += 1;
            o.end = o.end.wrapping_add(need as usize / 2);
            if o.ctl_size == 1 {
                o.cb_disabled = 1;
            }
            i32::from(o.ctl_size == 2)
        }
        let mut memory = [0u8; 128];
        let mut o = command_buffer();
        o.cur = memory.as_mut_ptr();
        // SAFETY: the callback only accesses this test buffer and never calls its dummy cb.
        let request =
            |o: &mut PnNvnCommandBuffer| unsafe { pn_nvn_cmd_ask_for_room(o, 64, false, ask) };
        o.end = o.cur;
        assert!(!request(&mut o));
        assert_eq!(o.used, 0);
        o.cb = std::ptr::dangling_mut::<u8>().cast();
        for (mode, available, fits, calls) in [
            (0, 64, true, 0),
            (0, 32, true, 1),
            (0, 0, true, 2),
            (1, 0, false, 1),
            (2, 0, false, 1),
            (2, 32, true, 1),
        ] {
            o.cb_disabled = 0;
            o.end = o.cur.wrapping_add(available);
            o.used = 0;
            o.ctl_size = mode;
            assert_eq!(request(&mut o), fits);
            assert_eq!(o.used, calls);
        }
        o.ctl_size = 0;
        o.used = 0;
        o.cur = ptr::null_mut();
        assert!(!request(&mut o));
        assert_eq!(o.used, 2);
    }

    /// The segments are the process's: one test at a time.
    static ALONE: Mutex<()> = Mutex::new(());

    fn command_buffer() -> PnNvnCommandBuffer {
        // SAFETY: null pointers and zeros, as an Initialize leaves it.
        unsafe { std::mem::zeroed() }
    }

    fn pool(memory: &mut [u64]) -> PnNvnMemoryPool {
        PnNvnMemoryPool {
            magic: PnNvnMemoryPool::MAGIC,
            flags: 0,
            mem: memory.as_mut_ptr().cast(),
            size: memory.len() as u64 * 8,
            vp: ptr::null_mut(),
            vmode: 0,
        }
    }

    fn record(o: &mut PnNvnCommandBuffer, op: u32, size: u32) {
        // SAFETY: the test asks for room first.
        unsafe {
            o.cur.cast::<u32>().write_unaligned(op);
            o.cur.cast::<u32>().add(1).write_unaligned(size);
        }
        if o.recording == 2 {
            (o.begin, o.recording) = (o.cur, 1);
        }
        o.cur = o.cur.wrapping_add(size as usize);
        o.used += u64::from(size);
    }

    /// A list that outgrows the game's memory goes on in a host segment, is read across the JUMP, and its segment is free
    /// only when the game gives out the bytes the list has in guest memory.
    #[test]
    fn a_list_goes_on_in_a_host_segment_until_its_guest_bytes_are_given_out() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![0u64; 64];
        let game = pool(&mut memory);
        let mut o = command_buffer();
        // SAFETY: the objects and the memory are this test's.
        let add = |o: &mut PnNvnCommandBuffer, at, n| unsafe {
            pn_nvn_cmd_add(o, &game, at, n, 1, false, false)
        };
        assert!(add(&mut o, 0, 64));
        assert_eq!((o.cur, o.mem_size), (game.mem, 64));
        o.recording = 2;
        record(&mut o, 5, 32);
        // SAFETY: as above.
        assert!(unsafe { pn_nvn_cmd_lend(&mut o, PIECE as u32, 1, false) });
        let segment = o.cur;
        assert_eq!((o.used, o.mem_size), (48, 48 + SEGMENT as u64));
        record(&mut o, 6, 64);
        record(&mut o, OP_END, 8);

        extern "C" fn all_mapped(_: usize, _: usize) -> u64 {
            0
        }
        let mut from = Source::new(o.begin);
        let mut sizes = Vec::new();
        loop {
            // SAFETY: the list above.
            let size = unsafe { next_record(&mut from, all_mapped) };
            if size == 0 {
                break;
            }
            sizes.push(size);
            from.at = from.at.wrapping_add(size as usize);
        }
        assert_eq!((sizes, from.seen), (vec![32, 64], 4));

        let busy = || {
            lent()
                .segments
                .iter()
                .any(|s| ptr::eq(s.start, segment) && s.busy)
        };
        let mut other = command_buffer();
        assert!(add(&mut other, 128, 64) && busy());
        assert!(add(&mut other, 0, 64) && !busy());
    }

    /// Borderlands 3: a recording starts in one block and goes on in a distant grant before it overflows. A grant between the
    /// two must not free the segment that holds the list's tail; the one of its last block does.
    #[test]
    fn a_grant_between_a_lists_two_blocks_leaves_its_tail_alone() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![0u64; 1024];
        let game = pool(&mut memory);
        let (mut a, mut b) = (command_buffer(), command_buffer());
        // SAFETY: the objects and the memory are this test's.
        let add = |o: &mut PnNvnCommandBuffer, at| unsafe {
            pn_nvn_cmd_add(o, &game, at, 512, 1, false, false)
        };
        assert!(add(&mut a, 0));
        a.recording = 2;
        record(&mut a, 5, 16);
        assert!(add(&mut a, 4096));
        record(&mut a, 5, 16);
        // SAFETY: as above.
        assert!(unsafe { pn_nvn_cmd_lend(&mut a, PIECE as u32, 1, false) });
        let tail = a.cur;
        let busy = || {
            lent()
                .segments
                .iter()
                .any(|s| ptr::eq(s.start, tail) && s.busy)
        };
        assert!(add(&mut b, 2048) && busy());
        assert!(add(&mut b, 4096) && !busy());
    }

    /// A list whose first record does not fit goes to a host segment before it has a byte of its own. The memory behind its write
    /// position may be another list's: giving that out must not free the segment.
    #[test]
    fn a_list_that_starts_in_a_host_segment_does_not_hang_off_its_neighbours_memory() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![0u64; 1024];
        let game = pool(&mut memory);
        // SAFETY: the objects and the memory are this test's.
        let add = |o: &mut PnNvnCommandBuffer, at, n| unsafe {
            assert!(pn_nvn_cmd_add(o, &game, at, n, 1, false, false));
        };
        // a list of `size` bytes with its END fills 128 bytes at 1024, the next one begins behind it
        let lent_behind = |size: u32| {
            let mut o = command_buffer();
            add(&mut o, 1024, 128);
            o.recording = 2;
            record(&mut o, 27, size);
            record(&mut o, OP_END, 8);
            o.recording = 2;
            // SAFETY: as above.
            assert!(unsafe { pn_nvn_cmd_lend(&mut o, 512, 1, false) });
            let tail = o.cur;
            record(&mut o, 27, 512);
            (o, tail)
        };
        let busy = |tail: *mut u8| {
            let l = lent();
            let mut held = l.segments.iter().filter(|s| s.busy);
            held.any(|s| ptr::eq(s.start, tail))
        };
        // No byte is left: the memory behind the block is a neighbour's.
        let (o, tail) = lent_behind(120);
        assert_eq!((o.begin, o.used), (tail, 640));
        let mut other = command_buffer();
        add(&mut other, 1024 + 128, 512);
        assert!(busy(tail), "the neighbour's memory is not the list's");
        add(&mut other, 1024, 128);
        assert!(!busy(tail));

        // There is room for a JUMP: it is the list's first record, and its 16 bytes are the list's.
        let (o, tail) = lent_behind(96);
        let at = game.mem.wrapping_add(1024 + 104);
        assert_eq!((o.begin, o.recording, o.used), (at, 1, 104 + 16 + 512));
        extern "C" fn all_mapped(_: usize, _: usize) -> u64 {
            0
        }
        let mut from = Source::new(o.begin);
        // SAFETY: the list above.
        assert_eq!(unsafe { next_record(&mut from, all_mapped) }, 512);
        assert!(ptr::eq(from.at, tail));
        add(&mut other, 1024 + 120, 512);
        add(&mut other, 1024 - 64, 64 + 104);
        assert!(busy(tail));
        add(&mut other, 1024 + 104, 64);
        assert!(!busy(tail));
    }

    /// Pokémon Mystery Dungeon: Rescue Team DX reads Used before `EndRecording` and adds its next memory there.
    #[test]
    fn memory_added_at_a_lists_end_starts_after_it() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![u64::MAX; 128];
        let game = pool(&mut memory);
        // SAFETY: the objects and the memory are this test's.
        let add = |o: &mut PnNvnCommandBuffer, at: u64, n| unsafe {
            assert!(pn_nvn_cmd_add(o, &game, at as i64, n, 1, false, false));
        };
        // SAFETY: inside the memory.
        let op_at = |at: u64| unsafe { game.mem.add(at as usize).cast::<u32>().read() };
        // a list of `size` bytes at the start of the memory, 0: an empty one
        let list = |o: &mut PnNvnCommandBuffer, size: u32| {
            add(o, 0, 1024);
            o.recording = 2;
            if size != 0 {
                record(o, 27, size);
            }
            let used = o.used;
            record(o, OP_END, 8);
            o.recording = 0;
            used
        };

        let mut o = command_buffer();
        let used = list(&mut o, 0x48);
        add(&mut o, used, 512);
        assert_eq!((o.used, o.mem_size), (8, 512));
        assert_eq!(o.cur.addr() - game.mem.addr(), 0x50);
        o.recording = 2;
        record(&mut o, 27, 0x30);
        assert_eq!((op_at(0x48), op_at(0x50)), (OP_END, 27));

        // Behind the END, elsewhere, in the middle of a recording, or over an empty list: all of it is the game's.
        let used = list(&mut o, 0x48);
        add(&mut o, used + 8, 512);
        assert_eq!(o.used, 0);
        list(&mut o, 0x48);
        add(&mut o, 512, 512);
        assert_eq!(o.used, 0);
        list(&mut o, 0);
        add(&mut o, 0, 1024);
        assert_eq!((o.used, o.cur), (0, game.mem));
        list(&mut o, 0x48);
        o.recording = 1;
        o.cur = o.cur.wrapping_sub(8);
        add(&mut o, 0x40, 512);
        assert_eq!(o.used, 0);
    }

    /// Splatoon 3: thousands of live lists of 512-byte chunks, each a 40-byte record too long. They take pieces, not a segment
    /// each (4,096 reach the cap), and recording the lists again takes the same pieces.
    #[test]
    fn short_lists_that_outgrow_their_chunk_take_pieces() {
        const LISTS: usize = 6000;
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![0u64; LISTS * 64];
        let game = pool(&mut memory);
        let before = lent().bytes;
        let round = |frame| {
            let mut tails = Vec::new();
            for i in 0..LISTS {
                let mut o = command_buffer();
                let at = (i * 512) as i64;
                // SAFETY: the objects and the memory are this test's.
                assert!(unsafe { pn_nvn_cmd_add(&mut o, &game, at, 512, frame, false, false) });
                o.recording = 2;
                record(&mut o, 27, 480);
                // SAFETY: as above.
                assert!(unsafe { pn_nvn_cmd_lend(&mut o, 40, frame, false) });
                record(&mut o, 28, 24);
                record(&mut o, OP_END, 8);
                tails.push((o.begin, o.cur.addr() - 32));
            }
            tails
        };
        extern "C" fn all_mapped(_: usize, _: usize) -> u64 {
            0
        }
        let mut tails = round(1);
        for &(begin, tail) in &tails {
            let mut from = Source::new(begin);
            // SAFETY: the lists above.
            assert_eq!(unsafe { next_record(&mut from, all_mapped) }, 480);
            from.at = from.at.wrapping_add(480);
            // SAFETY: as above.
            assert_eq!(unsafe { next_record(&mut from, all_mapped) }, 24);
            assert_eq!(from.at.addr(), tail);
        }
        tails.sort_unstable_by_key(|t| t.1);
        assert!(tails.windows(2).all(|w| w[1].1 - w[0].1 >= PIECE));
        let taken = lent().bytes - before;
        assert!(taken <= (LISTS * PIECE).next_multiple_of(SEGMENT) as u64);
        for frame in 2..5 {
            round(frame);
        }
        assert_eq!(lent().bytes - before, taken);
    }

    /// A short list that outgrows its piece as well goes on in another; both hang off the list's guest bytes, and only those
    /// free them. A long list, or one with no record of its own yet, takes a segment.
    #[test]
    fn a_piece_is_held_until_its_lists_guest_bytes_are_given_out() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memory = vec![0u64; 4096];
        let game = pool(&mut memory);
        // SAFETY: the objects and the memory are this test's.
        let add = |o: &mut PnNvnCommandBuffer, at, n| unsafe {
            assert!(pn_nvn_cmd_add(o, &game, at, n, 1, false, false));
        };
        // SAFETY: as above.
        let lend = |o: &mut PnNvnCommandBuffer, n| unsafe {
            assert!(pn_nvn_cmd_lend(o, n, 1, false));
            o.end.addr() - o.cur.addr()
        };
        let held = |at: *mut u8| lent().pieces.held.keys().any(|k| k.1 == at.addr());

        let mut o = command_buffer();
        add(&mut o, 8192, 512);
        o.recording = 2;
        record(&mut o, 27, 480);
        assert_eq!(lend(&mut o, 40), PIECE);
        let first = o.cur;
        record(&mut o, 28, 1000);
        assert_eq!(lend(&mut o, 40), PIECE);
        let second = o.cur;
        let mut other = command_buffer();
        add(&mut other, 8192 - 512, 512);
        add(&mut other, 8192 + 496, 512);
        assert!(held(first) && held(second));
        add(&mut other, 8192 + 488, 512);
        assert!(!held(first) && !held(second));

        let mut long = command_buffer();
        add(&mut long, 0, 8192);
        long.recording = 2;
        record(&mut long, 27, 8000);
        assert_eq!(lend(&mut long, 512), SEGMENT);
        let mut empty = command_buffer();
        add(&mut empty, 16384, 64);
        empty.recording = 2;
        assert_eq!(lend(&mut empty, 80), SEGMENT);
        let mut large = command_buffer();
        add(&mut large, 20480, 512);
        large.recording = 2;
        record(&mut large, 27, 480);
        assert_eq!(lend(&mut large, PIECE as u32), SEGMENT);
    }

    #[test]
    fn a_segment_holds_a_record_larger_than_itself() {
        assert_eq!(segment_size(0), SEGMENT);
        assert_eq!(segment_size(SEGMENT - 16), SEGMENT);
        assert_eq!(segment_size(SEGMENT), SEGMENT + 0x1000);
    }
}
