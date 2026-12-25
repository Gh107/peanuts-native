// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The upload helper threads (`DM_VK_UPLOAD_MT`): they take the runs of block rows of one large upload in turn, with the
//! thread that records it. The first uploads of a level's textures came in loading frames, 1 to 93 textures a frame, all
//! deswizzled on the replay thread one after another.
//!
//! Each upload is a batch of its own that a helper holds while it works on it: one that wakes up late finds its batch
//! empty, never the parts of the next.

use super::super::lock;
use super::whole::copy_rows;
use rt_texture::astc_blocks::encode_rows;
use rt_texture::upload::{Rows, decode_rows, part_texel_rows};
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{
    AtomicBool, AtomicUsize, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed,
};
use std::sync::{Arc, Condvar, Mutex, PoisonError, TryLockError};

const NAME: &CStr = c"vk-upload";
/// The most helpers, whatever the switch says.
const MOST: usize = 6;

/// A run of block rows of a piece, taken out of the storage at `from` into the piece at `to`.
pub(super) struct Part {
    pub rows: Rows,
    pub from: *const u8,
    /// Where the piece's rows of texels, or of ASTC blocks, start, `pitch` bytes each. Row 0 of blocks, though only the
    /// part's rows are there.
    pub to: *mut u8,
    pub pitch: usize,
    /// The piece's index.
    pub piece: usize,
    pub work: Work,
}

/// What becomes of a part's blocks.
#[derive(Clone, Copy)]
pub(super) enum Work {
    Kept,
    /// Decoded from this BCn format; the size of the piece's level.
    Decoded(i32, [u32; 2]),
    /// Encoded as ASTC from this BCn format, `pitch` bytes a row of blocks; the size of the piece's level. `linear`: the
    /// storage's rows are this many bytes apart, and not block-linear.
    Encoded {
        format: i32,
        size: [u32; 2],
        linear: Option<usize>,
    },
}

impl Part {
    /// false: it could not be taken out, or not be decoded or encoded.
    fn run(&self) -> bool {
        let (y0, y1) = (self.rows.y0, self.rows.y1);
        // SAFETY: `Batch::new`'s contract; no other part has these rows.
        unsafe {
            let (format, [w, h]) = match self.work {
                Work::Kept => {
                    let to = self.to.add(y0 as usize * self.rows.pitch);
                    return self.rows.take(self.from, to);
                }
                Work::Encoded {
                    format,
                    size,
                    linear,
                } => return self.encode(format, size, linear),
                Work::Decoded(format, size) => (format, size),
            };
            let Some((t0, t1)) = part_texel_rows(h, y0, y1) else {
                return false;
            };
            let size = (y1 - y0) as usize * self.rows.pitch;
            let mut blocks: Vec<u8> = Vec::new();
            if blocks.try_reserve_exact(size).is_err()
                || !self.rows.take(self.from, blocks.as_mut_ptr())
            {
                return false;
            }
            blocks.set_len(size);
            let texels = std::slice::from_raw_parts_mut(
                self.to.add(t0 as usize * self.pitch),
                (t1 - t0) as usize * self.pitch,
            );
            decode_rows(
                format,
                w,
                h,
                y0,
                y1,
                &blocks,
                self.rows.pitch,
                texels,
                self.pitch,
            )
        }
    }

    /// # Safety
    /// As for [`Batch::new`].
    unsafe fn encode(&self, format: i32, [w, h]: [u32; 2], linear: Option<usize>) -> bool {
        let n = (self.rows.y1 - self.rows.y0) as usize;
        let h = h.saturating_sub(4 * self.rows.y0).min(4 * n as u32);
        let size = n * self.rows.pitch;
        let mut blocks: Vec<u8> = Vec::new();
        if blocks.try_reserve_exact(size).is_err() {
            return false;
        }
        // SAFETY: the caller's contract; the room just made, all of which is written before its length is set.
        unsafe {
            let to = blocks.as_mut_ptr();
            match linear {
                Some(row) => copy_rows(
                    self.from,
                    row,
                    to,
                    self.rows.pitch,
                    self.rows.y0..self.rows.y1,
                ),
                None if !self.rows.take(self.from, to) => return false,
                None => {}
            }
            blocks.set_len(size);
            let to = self.to.wrapping_add(self.rows.y0 as usize * self.pitch);
            let to = std::slice::from_raw_parts_mut(to, n * self.pitch);
            encode_rows(
                format,
                [w as usize, h as usize],
                &blocks,
                self.rows.pitch,
                to,
            )
        }
    }
}

pub(super) struct Batch {
    parts: Vec<Part>,
    /// By piece: a part of it failed.
    bad: Vec<AtomicBool>,
    next: AtomicUsize,
    done: AtomicUsize,
}

// SAFETY: a part's memory is only touched by the one thread that took it, while `run` waits for all of them.
unsafe impl Send for Batch {}
// SAFETY: as above.
unsafe impl Sync for Batch {}

struct Crew {
    batch: Option<Arc<Batch>>,
    /// Raised with each batch.
    number: u64,
}

static CREW: Mutex<Crew> = Mutex::new(Crew {
    batch: None,
    number: 0,
});
static COME: Condvar = Condvar::new();
static DONE: Condvar = Condvar::new();
/// How many helpers there are; held during an upload, of which there is one at a time.
static HELPERS: Mutex<usize> = Mutex::new(0);

impl Batch {
    /// # Safety
    /// Until `run` returns, each part's storage can be read, and its piece written by nobody else.
    pub(super) unsafe fn new(parts: Vec<Part>, pieces: usize) -> Self {
        Batch {
            parts,
            bad: (0..pieces).map(|_| AtomicBool::new(false)).collect(),
            next: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
        }
    }

    /// Runs all parts, on `helpers` threads beside this one, or alone when another upload has them. By piece: whether it
    /// failed.
    pub(super) fn run(self, helpers: i32, enter: unsafe extern "C" fn(*const c_char)) -> Vec<bool> {
        let want = usize::try_from(helpers).unwrap_or(0).min(MOST);
        let batch = Arc::new(self);
        let held = match HELPERS.try_lock() {
            _ if want == 0 || batch.parts.len() < 2 => None,
            Ok(held) => Some(held),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        let with = held.is_some_and(|mut there| {
            while *there < want && start(enter) {
                *there += 1;
            }
            let with = *there > 0;
            if with {
                batch.share();
            }
            with
        });
        if !with {
            batch.work();
        }
        batch.bad.iter().map(|b| b.load(Relaxed)).collect()
    }

    /// With the helpers, until every part is done.
    fn share(self: &Arc<Self>) {
        let mut crew = lock(&CREW);
        crew.batch = Some(self.clone());
        crew.number += 1;
        COME.notify_all();
        drop(crew);
        self.work();
        let mut crew = lock(&CREW);
        while self.done.load(Acquire) < self.parts.len() {
            crew = DONE.wait(crew).unwrap_or_else(PoisonError::into_inner);
        }
        crew.batch = None;
    }

    /// Takes parts until none is left.
    fn work(&self) {
        while let Some(part) = self.parts.get(self.next.fetch_add(1, Relaxed)) {
            // a part that panics must not keep the upload waiting
            if !catch_unwind(AssertUnwindSafe(|| part.run())).unwrap_or(false) {
                self.bad[part.piece].store(true, Relaxed);
            }
            if self.done.fetch_add(1, AcqRel) + 1 == self.parts.len() {
                let _crew = lock(&CREW);
                DONE.notify_all();
            }
        }
    }
}

/// One more helper; false: there is none to be had.
fn start(enter: unsafe extern "C" fn(*const c_char)) -> bool {
    let name = NAME.to_string_lossy().into_owned();
    let made = std::thread::Builder::new().name(name).spawn(move || {
        // SAFETY: a note about this thread.
        unsafe { enter(NAME.as_ptr()) };
        let mut seen = 0;
        loop {
            let mut crew = lock(&CREW);
            while crew.number == seen {
                crew = COME.wait(crew).unwrap_or_else(PoisonError::into_inner);
            }
            seen = crew.number;
            let batch = crew.batch.clone();
            drop(crew);
            if let Some(batch) = batch {
                batch.work();
            }
        }
    });
    made.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
    use rt_texture::layout::{pn_tex_layout, tiled_level};

    unsafe extern "C" fn enter(_: *const c_char) {}

    /// Batches of all sizes one after another: a helper that wakes up late, or stops between two parts, takes no part of
    /// another batch, and every part of each is done once before `run` returns.
    #[test]
    fn every_part_is_done_in_its_own_batch() {
        let d = PnNvnTexDesc {
            target: 1,
            format: 0x25,
            width: 64,
            height: 256,
            depth: 1,
            levels: 1,
            ..Default::default()
        };
        let mut l = PnNvnTexLayout::default();
        // SAFETY: a description and room for its layout.
        unsafe { pn_tex_layout(&d, false, &mut l) };
        for round in 0..3000u32 {
            let storage = vec![round as u8 | 1; l.size as usize];
            let mut piece = vec![0u8; 64 * 4 * 256];
            let n = 1 + round % 7;
            let parts = (0..n).map(|k| Part {
                rows: Rows {
                    level: tiled_level(&d, &l, 0, 0),
                    y0: 256 * k / n,
                    y1: 256 * (k + 1) / n,
                    pitch: 64 * 4,
                },
                from: storage.as_ptr(),
                to: piece.as_mut_ptr(),
                pitch: 64 * 4,
                piece: 0,
                work: Work::Kept,
            });
            // SAFETY: the parts take different rows, and both buffers outlive the run.
            let batch = unsafe { Batch::new(parts.collect(), 1) };
            assert_eq!(batch.run(3, enter), [false]);
            assert!(piece.iter().all(|&b| b == round as u8 | 1), "{round}");
        }
    }

    /// Bands of a level one by one come out as the whole level does, and nothing is written beside them.
    #[test]
    fn bands_are_encoded_as_in_the_whole_level() {
        let d = PnNvnTexDesc {
            target: 1,
            format: 0x42,
            width: 250,
            height: 510,
            depth: 1,
            levels: 1,
            ..Default::default()
        };
        let mut l = PnNvnTexLayout::default();
        // SAFETY: a description and room for its layout.
        unsafe { pn_tex_layout(&d, false, &mut l) };
        let mut x = 1u32;
        let any = |_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        };
        let storage: Vec<u8> = (0..l.size).map(any).collect();
        let (across, down, level) = (63usize, 128u32, tiled_level(&d, &l, 0, 0));
        let rows = |y0, y1| Rows {
            level,
            y0,
            y1,
            pitch: across * 8,
        };
        let mut blocks = vec![0u8; across * 8 * down as usize];
        // SAFETY: the storage has the level, and there is room for all its rows.
        assert!(unsafe { rows(0, down).take(storage.as_ptr(), blocks.as_mut_ptr()) });
        let mut whole = vec![0u8; across * 16 * down as usize];
        assert!(encode_rows(
            0x42,
            [250, 510],
            &blocks,
            across * 8,
            &mut whole
        ));
        for [first, end] in [[0, 128], [0, 16], [32, 80], [112, 128]] {
            let bytes = first as usize * across * 16..end as usize * across * 16;
            let mut band = vec![0xA5u8; bytes.len() + 32];
            let to = band[16..].as_mut_ptr().wrapping_sub(bytes.start);
            let parts = (first..end).step_by(5).map(|y0| Part {
                rows: rows(y0, (y0 + 5).min(end)),
                from: storage.as_ptr(),
                to,
                pitch: across * 16,
                piece: 0,
                work: Work::Encoded {
                    format: 0x42,
                    size: [250, 510],
                    linear: None,
                },
            });
            // SAFETY: the parts take different rows of the band, and both buffers outlive the run.
            let batch = unsafe { Batch::new(parts.collect(), 1) };
            assert_eq!(batch.run(3, enter), [false]);
            assert!(
                band[16..bytes.len() + 16] == whole[bytes],
                "{first} to {end}"
            );
            let beside = band[..16].iter().chain(&band[band.len() - 16..]);
            assert!(beside.into_iter().all(|&b| b == 0xA5), "{first} to {end}");
        }
    }

    #[test]
    fn a_part_that_fails_marks_its_piece() {
        let mut to = [0u8; 16];
        let part = |piece| Part {
            rows: Rows {
                // no block-linear level
                level: Default::default(),
                y0: 0,
                y1: 1,
                pitch: 16,
            },
            from: std::ptr::null(),
            to: to.as_mut_ptr(),
            pitch: 16,
            piece,
            work: Work::Kept,
        };
        // SAFETY: nothing is read or written.
        let batch = unsafe { Batch::new([0, 2, 2].map(part).into(), 3) };
        assert_eq!(batch.run(0, enter), [true, false, true]);
    }
}
