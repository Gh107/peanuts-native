// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Transform feedback captures that share a pass (`DM_VK_TF_PASS`).
//!
//! A draw captures into staging memory, and a copy brings the bytes to the game's buffers. Vulkan has no copy inside a
//! pass, so each End or Pause of a capture ended the pass, and the next one opened it again: a load and a store of every
//! target. Here the pass goes on and the copies wait for its end.
//!
//! A copy that waits moves behind the records that come after its End. That is right while none of them reads or writes
//! its range: state, inline updates of other ranges, and captures under rasterizer discard that read and write other
//! ranges. Anything else ends the pass first, as it did before. Such a capture touches no attachment, so what the plan
//! says of a pass's targets up to its transform feedback end (rules L6 to L8) holds for the longer pass too. Rule B3 asks
//! what the pass's draws read, and looks past that end while this is on (`Lowered::tf_pass`).

use crate::ubtrk::PnRgUbRange;
use rt_ir::*;
use std::ffi::c_void;

/// Copies that can wait, a control buffer's included.
pub const PN_RG_TF_COPIES: usize = 2048;
/// The same without `DM_VK_TF_PASS`: what one pass's draws captured.
const COPIES_OFF: u32 = 64;
/// The most a capture adds: a copy for each of its buffers.
const BUFFERS: u32 = 4;
/// Frames between two lines.
const LINE_FRAMES: u64 = 300;
/// `NVN_PRIM_MESH`: such a draw captures nothing.
const PRIM_MESH: i32 = 0x100;

/// Why a pass that was kept open ended after all ([`PnRgTfQueue::why`]): a draw that is no capture under discard.
pub const PN_RG_TF_WHY_DRAW: u32 = 0;
/// An inline update of a range a copy waits for.
pub const PN_RG_TF_WHY_UPDATE: u32 = 1;
/// A capture that reads or writes a range a copy waits for.
pub const PN_RG_TF_WHY_OVERLAP: u32 = 2;
/// A capture whose shader reads memory at addresses the replay does not know.
pub const PN_RG_TF_WHY_UNKNOWN: u32 = 3;
/// Any other record: a clear, a copy, a dispatch, a report, a wait.
pub const PN_RG_TF_WHY_RECORD: u32 = 4;
/// A capture that writes memory or reads a target of the pass, or comes after a shader of the pass wrote memory.
pub const PN_RG_TF_WHY_WRITTEN: u32 = 5;
/// The number of reasons.
pub const PN_RG_TF_WHYS: usize = 6;
/// How far past its declared size a shader is taken to read a storage buffer that is bound without that size.
pub const PN_RG_TF_PAST: u64 = 64 << 10;

/// One copy of `len` bytes from a `VkBuffer` at `off` to guest memory at `dst`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnRgTfCopy {
    pub src: u64,
    pub off: u64,
    pub dst: u64,
    pub len: u64,
}

/// The copies that wait for the pass's end. All zero is empty.
#[repr(C)]
pub struct PnRgTfQueue {
    /// `DM_VK_TF_PASS`: 0 off, 1 on, 2 on and checked; set while nothing waits.
    pub mode: i32,
    /// Storage buffers are bound past their declared size (`DM_VK_SB_UNBOUNDED`). The profile's
    /// `tail_declared_sizes` does not count here: it speaks of the frame's tail, not of capturing shaders.
    pub past: bool,
    /// `copies` in use.
    pub n: u32,
    /// Of them, those whose End or Pause has passed; not 0: the pass was kept open past one.
    pub ended: u32,
    /// `spans` in use.
    pub nspans: u32,
    /// An End was passed and no capture came since: the next one saves a pass.
    pub owed: bool,
    pub captures: u64,
    pub ends: u64,
    /// Passes not ended and begun again, and the bytes their targets did not load and store.
    pub saved: u64,
    pub saved_bytes: u64,
    /// Passes that ended with copies kept past an End.
    pub runs: u64,
    /// By `PN_RG_TF_WHY_*`; the rest of `runs` ended as any pass does.
    pub why: [u64; PN_RG_TF_WHYS],
    /// Storage buffers bound over a waiting copy more than [`PN_RG_TF_PAST`] behind their declared size.
    pub may_read: u64,
    /// Reads of a range whose copy still waited (mode 2): the order is broken.
    pub broken: u64,
    /// The frame of the last line.
    pub line_frame: u64,
    /// The ranges of the copies that `ended` counts, in order of address; none overlaps another.
    pub spans: [PnRgUbRange; PN_RG_TF_COPIES],
    pub copies: [PnRgTfCopy; PN_RG_TF_COPIES],
}

impl PnRgTfQueue {
    fn room(&self) -> bool {
        let limit = if self.mode == 0 {
            COPIES_OFF
        } else {
            PN_RG_TF_COPIES as u32
        };
        self.n + BUFFERS <= limit
    }

    fn push(&mut self, c: PnRgTfCopy) {
        if let Some(slot) = self.copies.get_mut(self.n as usize) {
            *slot = c;
            self.n += 1;
        }
    }

    /// The first span that ends past `lo`.
    fn span_at(&self, lo: u64) -> usize {
        self.spans[..self.nspans as usize].partition_point(|s| s.hi <= lo)
    }

    /// Whether a copy whose End has passed writes into the range.
    pub fn overlaps(&self, addr: u64, size: u64) -> bool {
        let at = self.span_at(addr);
        size != 0 && at < self.nspans as usize && self.spans[at].lo < addr.saturating_add(size)
    }

    /// How much of a storage buffer a shader is taken to read, 0 = as far as it is bound.
    pub fn storage_reads(&self, declared: u64) -> u64 {
        match declared {
            0 => 0,
            n if self.past => n.saturating_add(PN_RG_TF_PAST),
            n => n,
        }
    }

    /// A draw binds this range (mode 2). True when its copy still waits: the order is broken.
    pub fn check(&mut self, addr: u64, size: u64) -> bool {
        let hit = self.mode >= 2 && self.overlaps(addr, size);
        self.broken += u64::from(hit);
        hit
    }

    /// A draw binds `bound` bytes of a storage buffer the game declared with `declared`: whether the order is broken, else
    /// whether its shader may read a waiting copy, if it reads that far past the declared size.
    pub fn check_storage(&mut self, addr: u64, declared: u64, bound: u64) -> (bool, bool) {
        let reads = match self.storage_reads(declared) {
            0 => bound,
            n => n.min(bound),
        };
        if self.check(addr, reads) {
            return (true, false);
        }
        let may = self.past && self.overlaps(addr.saturating_add(reads), bound - reads);
        self.may_read += u64::from(may);
        (false, may)
    }

    /// False when it overlaps one that is there.
    fn add_span(&mut self, addr: u64, size: u64) -> bool {
        let n = self.nspans as usize;
        if self.overlaps(addr, size) || n == PN_RG_TF_COPIES {
            return false;
        }
        let at = self.span_at(addr);
        self.spans.copy_within(at..n, at + 1);
        self.spans[at] = PnRgUbRange {
            lo: addr,
            hi: addr.saturating_add(size),
        };
        self.nspans += 1;
        true
    }

    /// An End or Pause of captures, with the control buffer's copy: true when the pass goes on and the copies wait. On false
    /// the caller ends the pass and writes the control buffer itself.
    fn end(&mut self, control: Option<PnRgTfCopy>) -> bool {
        self.ends += 1;
        if self.mode == 0 || self.n == self.ended {
            return false;
        }
        for i in self.ended as usize..self.n as usize {
            let c = self.copies[i];
            if !self.add_span(c.dst, c.len) {
                return false;
            }
        }
        if let Some(c) = control {
            let waits = &mut self.copies[..self.n as usize];
            // nothing read what the older copy would have written: the newer one takes its place
            if let Some(old) = waits.iter_mut().find(|w| w.dst == c.dst && w.len == c.len) {
                *old = c;
            } else if self.n as usize == PN_RG_TF_COPIES || !self.add_span(c.dst, c.len) {
                return false;
            } else {
                self.push(c);
            }
        }
        self.ended = self.n;
        self.owed = true;
        true
    }

    /// The pass has to end: `why` is one of `PN_RG_TF_WHY_*`.
    pub fn stop(&mut self, why: u32) {
        self.why[why as usize] += 1;
    }

    /// Whether the pass can go on over a record. `capture`: transform feedback is on, under rasterizer discard; what such a
    /// draw reads is asked for when its bindings are known.
    ///
    /// # Safety
    /// `payload` holds the record's payload.
    unsafe fn keeps(&mut self, op: u32, payload: *const c_void, capture: bool) -> bool {
        let why = match op {
            OP_END | OP_JUMP | OP_BEGIN | OP_CALL | OP_SCISSOR | OP_COPY_STRIDE | OP_VIEWPORTS
            | OP_DEPTH_RANGE | OP_BIND_PROGRAM | OP_BIND_STATE | OP_BIND_VATTR
            | OP_BIND_VSTREAM | OP_BIND_VBUF | OP_BIND_VBUF1 | OP_BIND_UBO | OP_BIND_UBO_SMALL
            | OP_BIND_SSBO | OP_BIND_TEX | OP_BIND_TEX1 | OP_BIND_SAMP | OP_BIND_IMG
            | OP_STENCIL | OP_POLY_OFFSET | OP_SET_TEX_POOL | OP_SET_SAMP_POOL | OP_BLEND_COLOR
            | OP_DEPTH_CLAMP | OP_TF_BIND | OP_TF_STATE | OP_RAST_DISCARD | OP_VP_SWIZZLE
            | OP_PRIM_RESTART | OP_ALPHA_REF | OP_PUSH_CONST | OP_PATCH_SIZE | OP_DISCARD
            | OP_TILED_CACHE | OP_SET_RT | OP_BARRIER => return true,
            OP_UPDATE_UB => {
                // SAFETY: the address and size are the payload's first fields (the contract).
                let [dst, size] = unsafe { payload.cast::<[u64; 2]>().read_unaligned() };
                if !self.overlaps(dst, size) {
                    return true;
                }
                PN_RG_TF_WHY_UPDATE
            }
            // SAFETY: as above: the primitive type is the first field of both kinds of draw.
            OP_DRAW | OP_DRAW_IDX
                if capture && unsafe { payload.cast::<i32>().read_unaligned() } != PRIM_MESH =>
            {
                return true;
            }
            OP_DRAW | OP_DRAW_IDX => PN_RG_TF_WHY_DRAW,
            _ => PN_RG_TF_WHY_RECORD,
        };
        self.stop(why);
        false
    }

    /// A draw captured. `pass_bytes`: what one more pass over the targets would have loaded and stored.
    fn captured(&mut self, pass_bytes: u64) {
        self.captures += 1;
        if std::mem::take(&mut self.owed) {
            self.saved += 1;
            self.saved_bytes += pass_bytes;
        }
    }

    /// The copies were made.
    fn reset(&mut self) {
        self.runs += u64::from(self.ended != 0);
        (self.n, self.ended, self.nspans, self.owed) = (0, 0, 0, false);
    }

    /// The counts since the last line, every [`LINE_FRAMES`] frames; none while it is off.
    pub fn line(&mut self, frame: u64) -> Option<String> {
        let frames = frame.saturating_sub(self.line_frame);
        if self.mode == 0 || frames < LINE_FRAMES {
            return None;
        }
        let a = |n: u64| n as f64 / frames as f64;
        let [draw, update, overlap, unknown, record, written] = self.why;
        let named: u64 = self.why.iter().sum();
        let s = format!(
            "transform feedback passes up to frame {frame} (DM_VK_TF_PASS={}; the numbers are per frame over {frames} frames): {:.1} captures, {:.1} ends, {:.1} passes saved, {:.1} MB not loaded and stored; {:.1} runs of captures, ended by: another draw {:.1}, an update of a captured range {:.1}, a capture on a captured range {:.1}, unknown addresses {:.1}, memory or a target written in the pass {:.1}, another record {:.1}, the pass itself {:.1}; {:.1} storage buffers that may read past into a captured range; {}",
            self.mode,
            a(self.captures),
            a(self.ends),
            a(self.saved),
            a(self.saved_bytes) / 1e6,
            a(self.runs),
            a(draw),
            a(update),
            a(overlap),
            a(unknown),
            a(written),
            a(record),
            a(self.runs.saturating_sub(named)),
            a(self.may_read),
            if self.mode >= 2 {
                format!("broken order {} in all", self.broken)
            } else {
                "the order is checked with 2".into()
            }
        );
        (self.captures, self.ends, self.runs) = (0, 0, 0);
        (self.saved, self.saved_bytes, self.may_read) = (0, 0, 0);
        self.why = [0; PN_RG_TF_WHYS];
        let first = self.line_frame == 0;
        self.line_frame = frame;
        // (the first window begins with the process, not with the captures)
        (!first).then_some(s)
    }
}

/// Whether one more capture's copies fit; else the pass has to end first.
///
/// # Safety
/// `q` is a valid queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_room(q: *const PnRgTfQueue) -> bool {
    // SAFETY: the contract.
    unsafe { &*q }.room()
}

/// Queues the copy of what a draw captured into one buffer.
///
/// # Safety
/// `q` is a valid queue no other call uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_push(
    q: *mut PnRgTfQueue,
    src: u64,
    off: u64,
    dst: u64,
    len: u64,
) {
    // SAFETY: the contract.
    unsafe { &mut *q }.push(PnRgTfCopy { src, off, dst, len });
}

/// A draw captured, its copies are queued. `pass_bytes`: what one more pass over the targets would have loaded and stored.
///
/// # Safety
/// As [`pn_rg_tf_push`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_captured(q: *mut PnRgTfQueue, pass_bytes: u64) {
    // SAFETY: the contract.
    unsafe { &mut *q }.captured(pass_bytes);
}

/// An End or Pause after a capture; `control`: the copy into its control buffer, null = none. True: the pass goes on and all
/// copies wait. False: the caller ends the pass and writes the control buffer itself.
///
/// # Safety
/// As [`pn_rg_tf_push`]; `control` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_end(q: *mut PnRgTfQueue, control: *const PnRgTfCopy) -> bool {
    // SAFETY: the contract.
    let (q, control) = unsafe { (&mut *q, control.as_ref()) };
    q.end(control.copied())
}

/// With copies kept past an End: whether the pass can go on over this record. `capture`: transform feedback is on, under
/// rasterizer discard.
///
/// # Safety
/// As [`pn_rg_tf_push`]; `payload` holds the record's payload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_keeps(
    q: *mut PnRgTfQueue,
    op: u32,
    payload: *const c_void,
    capture: bool,
) -> bool {
    // SAFETY: the contract.
    unsafe { (*q).keeps(op, payload, capture) }
}

/// A submission's recording begins, its first run or a continuation: nothing waits. (A pass end that failed with the device
/// may have left copies.) `mode`: `DM_VK_TF_PASS` now. `past`: [`PnRgTfQueue::past`].
///
/// # Safety
/// As [`pn_rg_tf_push`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_begin(q: *mut PnRgTfQueue, mode: i32, past: bool) {
    // SAFETY: the contract.
    let q = unsafe { &mut *q };
    (q.n, q.ended, q.nspans, q.owed) = (0, 0, 0, false);
    (q.mode, q.past) = (mode, past);
}

/// After [`pn_rg_tf_begin`]: a submission's continuation goes on with the mode its first run had, which it was planned with.
/// `kept` is the submission's own.
///
/// # Safety
/// As [`pn_rg_tf_push`]; `kept` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_continue(q: *mut PnRgTfQueue, kept: *mut i32, continues: bool) {
    // SAFETY: the contract.
    let (q, kept) = unsafe { (&mut *q, &mut *kept) };
    if continues {
        q.mode = *kept;
    } else {
        *kept = q.mode;
    }
}

/// The copies were made: none waits.
///
/// # Safety
/// As [`pn_rg_tf_push`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_tf_reset(q: *mut PnRgTfQueue) {
    // SAFETY: the contract.
    unsafe { &mut *q }.reset();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(mode: i32) -> Box<PnRgTfQueue> {
        // SAFETY: integers and a bool: all zero is a value of each.
        let mut q: Box<PnRgTfQueue> = unsafe { Box::new(std::mem::zeroed()) };
        q.mode = mode;
        q
    }

    fn copy(src: u64, dst: u64, len: u64) -> PnRgTfCopy {
        PnRgTfCopy {
            src,
            off: 0,
            dst,
            len,
        }
    }

    fn keeps(q: &mut PnRgTfQueue, op: u32, payload: [u64; 2], capture: bool) -> bool {
        // SAFETY: the two words are what each record asked here is read for.
        unsafe { q.keeps(op, payload.as_ptr().cast(), capture) }
    }

    #[test]
    fn off_ends_the_pass_at_every_end() {
        let mut q = queue(0);
        for i in 0..15 {
            assert!(q.room());
            for b in 0..4 {
                q.push(copy(1, i * 64 + b * 16, 16));
            }
        }
        assert!(q.room(), "64 copies as before");
        q.push(copy(1, 0x9000, 16));
        assert!(!q.room());
        assert!(!q.end(None));
        assert_eq!((q.ended, q.nspans), (0, 0));
        assert_eq!(q.line(100_000), None);
    }

    #[test]
    fn a_run_of_captures_costs_one_pass() {
        let mut q = queue(1);
        for i in 0..200 {
            q.push(copy(1, 0x1000 + i * 0x100, 0x80));
            q.captured(16);
            assert!(q.end(Some(copy(2 + i, 0x100, 32))));
            assert!(keeps(&mut q, OP_BARRIER, [0; 2], false));
            assert!(keeps(&mut q, OP_DRAW, [0; 2], true));
        }
        assert_eq!((q.saved, q.saved_bytes), (199, 199 * 16));
        assert_eq!(q.n, 201, "the control buffer's last value only");
        assert_eq!(q.copies[1], copy(201, 0x100, 32));
        q.reset();
        assert_eq!((q.runs, q.n, q.ended, q.nspans), (1, 0, 0, 0));
    }

    #[test]
    fn what_ends_the_pass() {
        let mut q = queue(1);
        q.push(copy(1, 0x1000, 0x100));
        assert!(q.end(None));
        assert!(!keeps(&mut q, OP_DRAW, [0; 2], false));
        assert!(!keeps(&mut q, OP_DRAW, [PRIM_MESH as u64, 0], true));
        for (op, on) in [
            (OP_CLEAR_COLOR, false),
            (OP_DISPATCH, false),
            (OP_COPY_B2B, false),
            (OP_REPORT_COUNTER, false),
            (OP_RENDER_COND, false),
            (OP_WAIT_SYNC, false),
            (OP_SET_RT, true),
            (OP_BIND_VBUF, true),
        ] {
            assert_eq!(keeps(&mut q, op, [0; 2], true), on, "{op}");
        }
        assert!(keeps(&mut q, OP_UPDATE_UB, [0xf00, 0x100], false));
        assert!(keeps(&mut q, OP_UPDATE_UB, [0x1100, 0x100], false));
        assert!(!keeps(&mut q, OP_UPDATE_UB, [0xf00, 0x101], false));
        assert_eq!(q.why, [2, 1, 0, 0, 6, 0]);
        // an End without a capture since the last one, a capture on a waiting range, a control buffer inside one
        assert!(!q.end(None));
        q.push(copy(1, 0x10f0, 0x20));
        assert!(!q.end(None));
        q.reset();
        q.push(copy(1, 0x1000, 0x100));
        assert!(!q.end(Some(copy(2, 0x1080, 32))));
    }

    #[test]
    fn the_line_counts_a_window() {
        let mut q = queue(2);
        assert_eq!(q.line(5000), None, "the first window only starts the count");
        q.push(copy(1, 0x1000, 0x100));
        q.captured(8_000_000);
        assert!(q.end(None));
        q.captured(300_000_000);
        assert!(q.check(0x10ff, 1));
        assert_eq!(q.line(5299), None);
        let s = q.line(5300).unwrap();
        assert!(s.contains("1.0 MB not loaded and stored"), "{s}");
        assert!(s.contains("broken order 1 in all"), "{s}");
        q.mode = 1;
        let s = q.line(5600).unwrap();
        assert!(s.ends_with("the order is checked with 2"), "{s}");
        assert_eq!(q.saved, 0);
    }

    #[test]
    fn a_storage_buffer_read_past_its_size() {
        let mut q = queue(2);
        q.push(copy(1, 0x10_0000, 0x100));
        assert!(q.end(None));
        let near = 0x10_0000 - 0x100 - PN_RG_TF_PAST;
        // bound with the declared size: that range alone
        assert_eq!(q.check_storage(near + 1, 0x100, 1 << 27), (false, false));
        q.past = true;
        assert_eq!(q.check_storage(near + 1, 0x100, 1 << 27), (true, false));
        assert_eq!(q.check_storage(near, 0x100, 1 << 27), (false, true));
        assert_eq!(q.check_storage(near, 0x100, 0x200), (false, false));
        assert_eq!(
            q.check_storage(0x100, 0, 1 << 27),
            (true, false),
            "no size: all of it"
        );
        assert_eq!((q.broken, q.may_read), (2, 1));
        // mode 1 compares nothing, but counts what may be read
        q.mode = 1;
        assert_eq!(q.check_storage(near, 0x100, 1 << 27), (false, true));
        assert_eq!((q.broken, q.may_read), (2, 2));
    }

    #[test]
    fn a_submission_keeps_its_mode_and_starts_empty() {
        let (mut q, mut kept) = (queue(1), 0);
        q.push(copy(1, 0x1000, 0x100));
        assert!(q.end(None));
        // SAFETY: valid.
        unsafe {
            pn_rg_tf_begin(&mut *q, 0, true);
            pn_rg_tf_continue(&mut *q, &mut kept, false);
            assert_eq!((q.n, q.ended, q.nspans, q.mode), (0, 0, 0, 0));
            // the switch goes on while the submission is parked
            pn_rg_tf_begin(&mut *q, 1, true);
            pn_rg_tf_continue(&mut *q, &mut kept, true);
        }
        assert_eq!((q.mode, q.past), (0, true));
    }
}
