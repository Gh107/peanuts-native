// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The upload helper threads (`DM_VK_UPLOAD_MT`): they take the runs of block rows of one large upload in turn, with the
//! thread that records it. The first uploads of a level's textures came in loading frames, 1 to 93 textures a frame, all
//! deswizzled on the replay thread one after another.
//!
//! Each upload is a batch of its own that a helper holds while it works on it: one that wakes up late finds its batch
//! empty, never the parts of the next. A batch is waited for ([`Batch::run`]), or done while the frame's recording goes on
//! ([`Later`]).

use super::super::lock;
use super::kept::encode_or_find;
use super::whole::copy_rows;
use super::{Completion, UploadError};
use rt_texture::upload::{Rows, decode_rows, part_texel_rows};
use std::collections::VecDeque;
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{
    AtomicU8, AtomicUsize, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed,
};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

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
    fn run(&self) -> Completion {
        let (y0, y1) = (self.rows.y0, self.rows.y1);
        // SAFETY: `Batch::new`'s contract; no other part has these rows.
        unsafe {
            let (format, [w, h]) = match self.work {
                Work::Kept => {
                    let to = self.to.add(y0 as usize * self.rows.pitch);
                    return self
                        .rows
                        .take(self.from, to)
                        .then_some(())
                        .ok_or(UploadError::Invalid);
                }
                Work::Encoded {
                    format,
                    size,
                    linear,
                } => return self.encode(format, size, linear),
                Work::Decoded(format, size) => (format, size),
            };
            let Some((t0, t1)) = part_texel_rows(h, y0, y1) else {
                return Err(UploadError::Invalid);
            };
            let size = (y1 - y0) as usize * self.rows.pitch;
            let mut blocks: Vec<u8> = Vec::new();
            blocks
                .try_reserve_exact(size)
                .map_err(|_| UploadError::NoMemory)?;
            if !self.rows.take(self.from, blocks.as_mut_ptr()) {
                return Err(UploadError::Invalid);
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
            .then_some(())
            .ok_or(UploadError::Invalid)
        }
    }

    /// # Safety
    /// As for [`Batch::new`].
    unsafe fn encode(&self, format: i32, [w, h]: [u32; 2], linear: Option<usize>) -> Completion {
        let n = (self.rows.y1 - self.rows.y0) as usize;
        let h = h.saturating_sub(4 * self.rows.y0).min(4 * n as u32);
        let size = n * self.rows.pitch;
        let mut blocks: Vec<u8> = Vec::new();
        blocks
            .try_reserve_exact(size)
            .map_err(|_| UploadError::NoMemory)?;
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
                None if !self.rows.take(self.from, to) => return Err(UploadError::Invalid),
                None => {}
            }
            blocks.set_len(size);
            let to = self.to.wrapping_add(self.rows.y0 as usize * self.pitch);
            let to = std::slice::from_raw_parts_mut(to, n * self.pitch);
            let size = [w as usize, h as usize];
            encode_or_find(format, size, &blocks, self.rows.pitch, to)
                .then_some(())
                .ok_or(UploadError::Invalid)
        }
    }
}

// A permanent failure wins if two helpers fail on different rows of a piece.
const NO_MEMORY: u8 = 1;
const INVALID: u8 = 2;

pub(super) struct Batch {
    parts: Vec<Part>,
    /// By piece: a part of it failed.
    bad: Vec<AtomicU8>,
    next: AtomicUsize,
    done: AtomicUsize,
    /// What the parts read, when it is nobody else's: it lives as long as they do.
    _own: Vec<Vec<u8>>,
}

// SAFETY: a part's memory is only touched by the one thread that took it, while `run` or `Later::settle` waits for all of them.
unsafe impl Send for Batch {}
// SAFETY: as above.
unsafe impl Sync for Batch {}

/// What the helpers have to do, the first one first.
static WAITING: Mutex<VecDeque<Arc<Batch>>> = Mutex::new(VecDeque::new());
static COME: Condvar = Condvar::new();
static DONE: Condvar = Condvar::new();
/// How many helpers there are.
static HELPERS: Mutex<usize> = Mutex::new(0);

type Enter = unsafe extern "C" fn(*const c_char);

/// Whether there are helpers; as many are started as are wanted.
fn helpers(want: i32, enter: Enter) -> bool {
    let want = usize::try_from(want).unwrap_or(0).min(MOST);
    let mut there = lock(&HELPERS);
    while *there < want && start(enter) {
        *there += 1;
    }
    want != 0 && *there != 0
}

impl Batch {
    /// `own`: the memory the parts read, or nothing when it is another's.
    ///
    /// # Safety
    /// Until `run` returns, or [`Later::settle`] after [`Later::add`], each part's storage can be read, and its piece written
    /// by nobody else.
    pub(super) unsafe fn new(parts: Vec<Part>, pieces: usize, own: Vec<Vec<u8>>) -> Self {
        Batch {
            parts,
            bad: (0..pieces).map(|_| AtomicU8::new(0)).collect(),
            next: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            _own: own,
        }
    }

    /// Runs all parts, on `want` threads beside this one. By piece: whether it failed.
    pub(super) fn run(self, want: i32, enter: Enter) -> Vec<Completion> {
        let batch = Arc::new(self);
        if batch.parts.len() > 1 && helpers(want, enter) {
            // before what can wait
            lock(&WAITING).push_front(batch.clone());
            COME.notify_all();
        }
        batch.finish()
    }

    /// Every part done, by the helpers that have it and this thread. By piece: whether it failed.
    fn finish(self: &Arc<Self>) -> Vec<Completion> {
        self.work();
        let mut waiting = lock(&WAITING);
        while self.done.load(Acquire) < self.parts.len() {
            waiting = DONE.wait(waiting).unwrap_or_else(PoisonError::into_inner);
        }
        drop(waiting);
        self.bad
            .iter()
            .map(|b| match b.load(Relaxed) {
                0 => Ok(()),
                NO_MEMORY => Err(UploadError::NoMemory),
                _ => Err(UploadError::Invalid),
            })
            .collect()
    }

    /// Takes parts until none is left, and offers the batch to nobody else then.
    fn work(self: &Arc<Self>) {
        while let Some(part) = self.parts.get(self.next.fetch_add(1, Relaxed)) {
            // a part that panics must not keep the upload waiting
            let result =
                catch_unwind(AssertUnwindSafe(|| part.run())).unwrap_or(Err(UploadError::Invalid));
            if let Err(error) = result {
                let code = if error == UploadError::NoMemory {
                    NO_MEMORY
                } else {
                    INVALID
                };
                self.bad[part.piece].fetch_max(code, Relaxed);
            }
            if self.done.fetch_add(1, AcqRel) + 1 == self.parts.len() {
                let _waiting = lock(&WAITING);
                DONE.notify_all();
            }
        }
        lock(&WAITING).retain(|b| !Arc::ptr_eq(b, self));
    }
}

/// Batches nobody waits for yet: the helpers do them while the thread that recorded their copies goes on, until the copies
/// are sent.
pub(super) struct Later {
    batches: Vec<Arc<Batch>>,
    /// Of the memory they read.
    bytes: usize,
}

impl Later {
    pub(super) const fn new() -> Self {
        Later {
            batches: Vec::new(),
            bytes: 0,
        }
    }

    /// The bytes that are read for what is not done yet.
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Hands `batch`, which reads `bytes` bytes, to the helpers; `Err`: there are none, it is still to be run.
    pub(super) fn add(
        &mut self,
        batch: Batch,
        bytes: usize,
        want: i32,
        enter: Enter,
    ) -> Result<(), Batch> {
        if !helpers(want, enter) {
            return Err(batch);
        }
        let batch = Arc::new(batch);
        lock(&WAITING).push_back(batch.clone());
        COME.notify_all();
        self.batches.push(batch);
        self.bytes += bytes;
        Ok(())
    }

    /// Every part of every batch done, with this thread. How many pieces failed.
    pub(super) fn settle(&mut self) -> usize {
        self.bytes = 0;
        // all of them first: a part that a helper still has must not keep this thread from the others
        for batch in &self.batches {
            batch.work();
        }
        let bad = self.batches.drain(..).map(|b| b.finish());
        bad.map(|b| b.into_iter().filter(Result::is_err).count())
            .sum()
    }
}

/// One more helper; false: there is none to be had.
fn start(enter: Enter) -> bool {
    let name = NAME.to_string_lossy().into_owned();
    let made = std::thread::Builder::new().name(name).spawn(move || {
        // SAFETY: a note about this thread.
        unsafe { enter(NAME.as_ptr()) };
        loop {
            let mut waiting = lock(&WAITING);
            let batch = loop {
                match waiting.front() {
                    Some(batch) => break batch.clone(),
                    None => waiting = COME.wait(waiting).unwrap_or_else(PoisonError::into_inner),
                }
            };
            drop(waiting);
            batch.work();
        }
    });
    made.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
    use rt_texture::astc_blocks::encode_rows;
    use rt_texture::layout::{pn_tex_layout, tiled_level};

    unsafe extern "C" fn enter(_: *const c_char) {}

    /// Many small batches at once, as a frame's new textures: all are done when they are settled, whatever else runs meanwhile.
    #[test]
    fn what_is_done_later_is_done_when_settled() {
        const PITCH: usize = 16 * 4;
        for round in 0..200usize {
            let mut later = Later::new();
            let mut to = vec![0u8; 40 * PITCH * 8];
            for (k, to) in to.chunks_mut(PITCH * 8).enumerate() {
                let own = vec![(round + k) as u8 | 1; PITCH * 8];
                let parts = (0..8).map(|y| Part {
                    rows: Rows {
                        level: Default::default(),
                        y0: y,
                        y1: y + 1,
                        pitch: PITCH,
                    },
                    from: own.as_ptr(),
                    to: to.as_mut_ptr(),
                    pitch: PITCH,
                    piece: 0,
                    work: Work::Encoded {
                        format: 0x4D,
                        size: [16, 32],
                        linear: Some(PITCH),
                    },
                });
                let parts = parts.collect();
                // SAFETY: the batch has what it reads, and `to` outlives it.
                let batch = unsafe { Batch::new(parts, 1, vec![own]) };
                assert!(later.add(batch, PITCH * 8, 3, enter).is_ok());
            }
            assert_eq!(later.bytes(), 40 * PITCH * 8);
            assert_eq!((later.settle(), later.bytes()), (0, 0));
            for (k, got) in to.chunks(PITCH * 8).enumerate() {
                let from = vec![(round + k) as u8 | 1; PITCH * 8];
                let mut want = vec![0; PITCH * 8];
                assert!(encode_rows(0x4D, [16, 32], &from, PITCH, &mut want));
                assert!(got == want, "{round} {k}");
            }
        }
        // SAFETY: no parts.
        let none = unsafe { Batch::new(Vec::new(), 0, Vec::new()) };
        assert!(Later::new().add(none, 0, 0, enter).is_err(), "no helpers");
    }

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
            let batch = unsafe { Batch::new(parts.collect(), 1, Vec::new()) };
            assert_eq!(batch.run(3, enter), [Ok(())]);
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
            let batch = unsafe { Batch::new(parts.collect(), 1, Vec::new()) };
            assert_eq!(batch.run(3, enter), [Ok(())]);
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
        let batch = unsafe { Batch::new([0, 2, 2].map(part).into(), 3, Vec::new()) };
        assert_eq!(
            batch.run(0, enter),
            [Err(UploadError::Invalid), Ok(()), Err(UploadError::Invalid)]
        );
    }
}
