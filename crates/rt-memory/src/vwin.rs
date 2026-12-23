// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Windows over an NVN virtual pool (`vka_mem.c` `vka_vwin_run`): a range the game gives the GPU
//! in one piece (a storage buffer) whose bytes lie in several runs of physical memory, each run in
//! a placed segment of its own. A window makes the range one buffer range, one of two ways:
//!
//! - **sparse**: one sparse buffer over the range, its granules bound in virtual order to the
//!   memory the segments hold. No copy; the GPU's writes are the game's bytes. Needs sparse
//!   binding and a sparse buffer that takes the guest memory type.
//! - **mirror**: on a device without that (PanVK on the Mali-G57 has no sparse binding; Qualcomm's
//!   driver refuses the guest memory type for sparse buffers), a buffer of its own that the
//!   pieces are copied into, in virtual order, before the commands that read it (once per upload
//!   batch the replay opens, `vka_dev.c`), with zeros where nothing is mapped. A shader's writes
//!   to a mirror stay in it: the game does not see them.
//!
//! A window starts at the game's address itself, not at its granule: a sparse buffer's offsets
//! only have to follow the memory's (the pools are 2 MiB aligned), and a game's buffer may start
//! anywhere in the virtual granule (Monster Hunter Rise's at 32 KiB into it). A mirror is copied
//! in the replay thread's upload batch, which the queue runs before the commands being recorded,
//! so it holds the pieces as the GPU left them at the end of the parts sent before; a write a
//! command earlier in the same part made to a piece is not in it.
//!
//! The table here decides which window a range uses, whether a new one may be made, how the
//! pieces found merge, whether a sparse window can bind them, which binds change, and which copies a
//! mirror needs; `rt-vk-backend` (`memory/windows.rs`) finds the pieces, makes the buffers and records
//! the binds and copies.

use crate::pool_policy::PnRamTier;
use crate::strategy::PnMemChoice;

/// The sparse binding granule the windows use (the pools are 2 MiB aligned).
pub const PN_MEM_VW_GRAN: u64 = 65536;
/// Windows at most (they are never given back).
pub const PN_MEM_VW_MAX: u32 = 24;
/// Pieces a window takes at most.
pub const PN_MEM_VW_PIECES: u32 = 128;
/// Bytes all mirrors may hold together on high-RAM devices (`>= 10 GiB`).
pub const PN_MEM_VW_MIRROR_CAP: u64 = 384 << 20;
/// Bytes all mirrors may hold together on low-RAM devices (`< 6 GiB`).
pub const PN_MEM_VW_MIRROR_CAP_LOW: u64 = 128 << 20;
/// Bytes all mirrors may hold together on mid-RAM devices (`6..10 GiB`, or unknown).
pub const PN_MEM_VW_MIRROR_CAP_MID: u64 = 256 << 20;
/// Maximum bytes a single RW mirror window may hold on low-RAM devices (`< 6 GiB`).
pub const PN_MEM_VW_RW_WIN_CAP_LOW: u64 = 64 << 20;
/// Maximum bytes a single RW mirror window may hold on mid/high-RAM devices (`>= 6 GiB`).
pub const PN_MEM_VW_RW_WIN_CAP: u64 = 128 << 20;

/// Why the mirror planner allowed or skipped a mirror window.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnVwMirrorReason {
    /// Mirroring is disabled (or sparse binding is available and not refused).
    #[default]
    Disabled = 0,
    /// Explicitly enabled (`vmirror_live > 0`).
    ForcedOn = 1,
    /// Automatically enabled because sparse buffer binding is unavailable.
    AutoNoSparse = 2,
    /// Automatically enabled because sparse creation or granule alignment was refused.
    AutoSparseRefused = 3,
    /// Skipped because the caller is not the replay thread (no upload batch available).
    SkippedNonReplay = 4,
    /// Kept for ABI stability (auto RW mirror now uses `AutoRwNoSparse` / `AutoRwSparseRefused`).
    SkippedRw = 5,
    /// Automatically enabled for an RW storage buffer because sparse binding is unavailable
    /// (or the active memory strategy does not use `PlacedMap`).
    AutoRwNoSparse = 6,
    /// Automatically enabled for an RW storage buffer because sparse creation or granule alignment
    /// was refused.
    AutoRwSparseRefused = 7,
}

/// Inputs to [`decide_mirror`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVwAutoIn {
    /// Live `DM_VK_VMIRROR` tri-state: `< 0` auto, `0` off, `> 0` forced on.
    pub vmirror_live: i32,
    /// Whether sparse buffer binding is supported and enabled.
    pub sparse_ok: bool,
    /// Whether the current thread owns the replay upload batch.
    pub is_replay_thread: bool,
    /// Whether the bound storage buffer may be written by the shader.
    pub is_rw: bool,
    /// Active guest memory strategy.
    pub mem_strategy: PnMemChoice,
    /// Classified device RAM tier.
    pub ram_tier: PnRamTier,
    /// Whether sparse buffer creation or commit already refused this range.
    pub sparse_refused: bool,
}

impl Default for PnVwAutoIn {
    fn default() -> Self {
        Self {
            vmirror_live: -1,
            sparse_ok: false,
            is_replay_thread: false,
            is_rw: false,
            mem_strategy: PnMemChoice::PlacedMap,
            ram_tier: PnRamTier::Mid,
            sparse_refused: false,
        }
    }
}

/// Decision returned by [`decide_mirror`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwMirrorPlan {
    /// Whether mirror creation/use is permitted for this lookup.
    pub allow_mirror: bool,
    /// Whether mirroring was chosen automatically rather than forced on.
    pub auto_triggered: bool,
    /// Whether the mirror requires in-CB gather + dirty scatter write-back.
    pub rw_scatter: bool,
    /// Aggregate byte cap for all mirror windows at the active RAM tier.
    pub mirror_cap_bytes: u64,
    /// Structured reason for the decision.
    pub reason: PnVwMirrorReason,
}

/// Aggregate mirror byte cap for `tier`.
pub fn mirror_cap_for_tier(tier: PnRamTier) -> u64 {
    match tier {
        PnRamTier::LowMem => PN_MEM_VW_MIRROR_CAP_LOW,
        PnRamTier::Mid => PN_MEM_VW_MIRROR_CAP_MID,
        PnRamTier::High => PN_MEM_VW_MIRROR_CAP,
    }
}

/// Per-window byte cap for RW mirror windows at `tier`.
pub fn rw_window_cap_for_tier(tier: PnRamTier) -> u64 {
    match tier {
        PnRamTier::LowMem => PN_MEM_VW_RW_WIN_CAP_LOW,
        PnRamTier::Mid | PnRamTier::High => PN_MEM_VW_RW_WIN_CAP,
    }
}

/// Decides whether a mirror window may be created or used for the current lookup.
///
/// Rejects `sparse_ok` whenever `mem_strategy != PnMemChoice::PlacedMap` to avoid Vulkan
/// `VUID-VkSparseMemoryBind-memory-01097` (dedicated `VkDeviceMemory` and shadow pools cannot be
/// bound to sparse buffers).
pub fn decide_mirror(inp: &PnVwAutoIn) -> PnVwMirrorPlan {
    let mirror_cap_bytes = mirror_cap_for_tier(inp.ram_tier);
    let effective_sparse_ok = inp.sparse_ok && inp.mem_strategy == PnMemChoice::PlacedMap;
    if inp.vmirror_live == 0 {
        return PnVwMirrorPlan {
            allow_mirror: false,
            auto_triggered: false,
            rw_scatter: false,
            mirror_cap_bytes,
            reason: PnVwMirrorReason::Disabled,
        };
    }
    if !inp.is_replay_thread {
        return PnVwMirrorPlan {
            allow_mirror: false,
            auto_triggered: false,
            rw_scatter: false,
            mirror_cap_bytes,
            reason: PnVwMirrorReason::SkippedNonReplay,
        };
    }
    if inp.vmirror_live > 0 {
        return PnVwMirrorPlan {
            allow_mirror: true,
            auto_triggered: false,
            rw_scatter: inp.is_rw,
            mirror_cap_bytes,
            reason: PnVwMirrorReason::ForcedOn,
        };
    }
    if !effective_sparse_ok {
        PnVwMirrorPlan {
            allow_mirror: true,
            auto_triggered: true,
            rw_scatter: inp.is_rw,
            mirror_cap_bytes,
            reason: if inp.is_rw {
                PnVwMirrorReason::AutoRwNoSparse
            } else {
                PnVwMirrorReason::AutoNoSparse
            },
        }
    } else if inp.sparse_refused {
        PnVwMirrorPlan {
            allow_mirror: true,
            auto_triggered: true,
            rw_scatter: inp.is_rw,
            mirror_cap_bytes,
            reason: if inp.is_rw {
                PnVwMirrorReason::AutoRwSparseRefused
            } else {
                PnVwMirrorReason::AutoSparseRefused
            },
        }
    } else {
        PnVwMirrorPlan {
            allow_mirror: false,
            auto_triggered: false,
            rw_scatter: false,
            mirror_cap_bytes,
            reason: PnVwMirrorReason::Disabled,
        }
    }
}

/// A window's kind ([`Windows::admit`], [`Windows::add`]).
pub const PN_MEM_VW_SPARSE: u32 = 0;
pub const PN_MEM_VW_MIRROR: u32 = 1;

/// A piece of physical memory behind a window: virtual address `v`, `n` bytes, in segment memory
/// `mem` at offset `moff` (the segment's buffer `buf` is bound to `mem` at 0, so `moff` is its
/// offset in `buf` too); `msize`: the segment's end as an offset in `mem`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwPiece {
    pub v: u64,
    pub n: u64,
    pub mem: u64,
    pub moff: u64,
    pub msize: u64,
    pub buf: u64,
}

/// A sparse bind to queue: `size` bytes at `off` in the window's buffer to memory `mem` at
/// `moff`; `mem` 0: unbind.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwBind {
    pub off: u64,
    pub size: u64,
    pub mem: u64,
    pub moff: u64,
}

/// A copy into a mirror: `size` bytes from buffer `src` at `src_off` to the mirror at `dst_off`;
/// `src` 0: fill with zeros (nothing mapped there; offset and size whole 4-byte words, as
/// `vkCmdFillBuffer` takes them).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwCopy {
    pub src: u64,
    pub src_off: u64,
    pub dst_off: u64,
    pub size: u64,
}

/// A scatter copy back from a dirty RW mirror into one backing physical piece.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwScatter {
    pub dst_buf: u64,
    pub dst_off: u64,
    pub src_off: u64,
    pub size: u64,
    pub phys_addr: u64,
}

/// Why a window is not made or cannot take its pieces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// All `PN_MEM_VW_MAX` windows are in use.
    Full,
    /// The mirrors would hold more than the carried cap (bytes).
    MirrorCap(u64),
    /// A single RW mirror window exceeds the per-window RW cap for the RAM tier (bytes).
    RwWindowCap(u64),
    /// More than `PN_MEM_VW_PIECES` pieces.
    TooManyPieces,
    /// A piece a sparse window cannot bind: its virtual start, its memory offset, or its rounded-up
    /// end past its segment (index of the piece).
    Granule(usize),
}

impl Refusal {
    pub fn text(&self, w: &Window, pieces: &[PnVwPiece]) -> String {
        match *self {
            Refusal::Full => format!("all {PN_MEM_VW_MAX} windows are in use"),
            Refusal::MirrorCap(cap) => {
                format!("the mirrors would hold more than {} MiB", cap >> 20)
            }
            Refusal::RwWindowCap(cap) => {
                format!("the RW mirror window would exceed {} MiB", cap >> 20)
            }
            Refusal::TooManyPieces => format!("more than {PN_MEM_VW_PIECES} pieces"),
            Refusal::Granule(i) => {
                let p = pieces[i];
                format!(
                    "piece at virtual +{:#x} ({:#x} bytes) is {:#x} into its segment of {:#x} bytes (sparse granule {})",
                    p.v - w.lo,
                    p.n,
                    p.moff,
                    p.msize,
                    PN_MEM_VW_GRAN
                )
            }
        }
    }
}

pub fn gran_up(n: u64) -> u64 {
    n.div_ceil(PN_MEM_VW_GRAN).wrapping_mul(PN_MEM_VW_GRAN)
}

/// One window: guest `[lo, hi)`, its kind and buffer (an opaque id, the `VkBuffer`), the pieces
/// it holds as of the generations `generation` (`vka_gmem_gen`), for a mirror the upload batch its
/// last copy went into, and RW gather/dirty tracking state.
#[derive(Clone, Debug, Default)]
pub struct Window {
    pub lo: u64,
    pub hi: u64,
    pub mirror: bool,
    pub buf: u64,
    pub generation: Option<(u64, u64)>,
    pub pieces: Vec<PnVwPiece>,
    pub piece_phys: Vec<u64>,
    pub copied: Option<u64>,
    pub rw_active: bool,
    pub gathered: bool,
    pub dirty: bool,
    pub dirty_lo: u64,
    pub dirty_hi: u64,
}

/// The windows, the pieces being found for one (`piece`), and the binds, copies, or scatters the
/// last call planned.
#[derive(Clone, Debug, Default)]
pub struct Windows {
    pub wins: Vec<Window>,
    pub staged: Vec<PnVwPiece>,
    pub staged_phys: Vec<u64>,
    pub binds: Vec<PnVwBind>,
    pub copies: Vec<PnVwCopy>,
    pub scatters: Vec<PnVwScatter>,
    pub scatter_srcs: Vec<u64>,
}

fn fill_mirror_copies(win: &Window, copies: &mut Vec<PnVwCopy>) -> usize {
    copies.clear();
    let mut at = win.lo;
    let zeros = |copies: &mut Vec<PnVwCopy>, a: u64, e: u64| {
        let (a, e) = ((a - win.lo).next_multiple_of(4), (e - win.lo) & !3);
        if e > a {
            copies.push(PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: a,
                size: e - a,
            });
        }
    };
    for p in &win.pieces {
        if p.v > at {
            zeros(copies, at, p.v);
        }
        let n = p.n.min(win.hi - p.v);
        copies.push(PnVwCopy {
            src: p.buf,
            src_off: p.moff,
            dst_off: p.v - win.lo,
            size: n,
        });
        at = p.v + n;
    }
    if at < win.hi {
        zeros(copies, at, win.hi);
    }
    copies.len()
}

impl Windows {
    /// The window that holds `[addr, addr + len)` whole.
    pub fn find(&self, addr: u64, len: u64) -> Option<usize> {
        let end = addr.checked_add(len)?;
        self.wins.iter().position(|w| w.lo <= addr && end <= w.hi)
    }

    fn mirror_bytes(&self) -> u64 {
        self.wins
            .iter()
            .filter(|w| w.mirror)
            .map(|w| w.hi - w.lo)
            .sum()
    }

    /// May a window of `kind` over `[lo, hi)` be made under the default cap?
    pub fn admit(&self, lo: u64, hi: u64, kind: u32) -> Result<(), Refusal> {
        self.admit_with_cap(lo, hi, kind, PN_MEM_VW_MIRROR_CAP)
    }

    /// May a window of `kind` over `[lo, hi)` be made with aggregate mirror cap `cap_bytes`?
    pub fn admit_with_cap(
        &self,
        lo: u64,
        hi: u64,
        kind: u32,
        cap_bytes: u64,
    ) -> Result<(), Refusal> {
        if self.wins.len() >= PN_MEM_VW_MAX as usize {
            return Err(Refusal::Full);
        }
        if kind == PN_MEM_VW_MIRROR {
            return self.admit_mirror_cap(lo, hi, cap_bytes);
        }
        Ok(())
    }

    /// Checks only the aggregate mirror byte cap (skipping `PN_MEM_VW_MAX`) for in-place demotion
    /// of an existing sparse window slot.
    pub fn admit_mirror_cap(&self, lo: u64, hi: u64, cap_bytes: u64) -> Result<(), Refusal> {
        if self.mirror_bytes().saturating_add(hi.saturating_sub(lo)) > cap_bytes {
            return Err(Refusal::MirrorCap(cap_bytes));
        }
        Ok(())
    }

    /// Checks whether a single RW mirror window fits under the per-window cap for `tier`.
    pub fn check_rw_window_cap(&self, lo: u64, hi: u64, tier: PnRamTier) -> Result<(), Refusal> {
        let cap = rw_window_cap_for_tier(tier);
        if hi.saturating_sub(lo) > cap {
            return Err(Refusal::RwWindowCap(cap));
        }
        Ok(())
    }

    /// Number of mirror windows currently marked dirty.
    pub fn dirty_count(&self) -> u32 {
        self.wins.iter().filter(|w| w.dirty).count() as u32
    }

    /// Number of mirror windows currently marked gathered.
    pub fn gathered_count(&self) -> u32 {
        self.wins.iter().filter(|w| w.gathered).count() as u32
    }

    /// Converts a failed sparse window slot in place to a mirror holding `mirror_buf`, preserving
    /// `[lo, hi)` and resetting its pieces, generation, copy batch, and RW tracking state. Returns
    /// the old sparse buffer handle so the caller can defer-destroy it after in-flight GPU work finishes.
    pub fn demote_to_mirror(&mut self, w: usize, mirror_buf: u64) -> Option<u64> {
        let win = self.wins.get_mut(w)?;
        if win.mirror {
            return None;
        }
        let old = win.buf;
        win.mirror = true;
        win.buf = mirror_buf;
        win.pieces.clear();
        win.piece_phys.clear();
        win.generation = None;
        win.copied = None;
        win.rw_active = false;
        win.gathered = false;
        win.dirty = false;
        win.dirty_lo = 0;
        win.dirty_hi = 0;
        Some(old)
    }

    /// A window whose buffer was made; its index.
    pub fn add(&mut self, lo: u64, hi: u64, kind: u32, buf: u64) -> usize {
        self.wins.push(Window {
            lo,
            hi,
            mirror: kind == PN_MEM_VW_MIRROR,
            buf,
            ..Default::default()
        });
        self.wins.len() - 1
    }

    /// Whether window `w` must look up its pieces again (none yet, or the generations changed);
    /// starts a new set of staged pieces when it must.
    pub fn stale(&mut self, w: usize, generation: (u64, u64)) -> bool {
        let s = self.wins[w].generation != Some(generation);
        if s {
            self.staged.clear();
            self.staged_phys.clear();
        }
        s
    }

    /// A piece found behind the window being looked up, in virtual order (with unknown `phys_addr`).
    pub fn piece(&mut self, p: PnVwPiece) {
        self.piece_phys(p, 0);
    }

    /// A piece found behind the window being looked up, in virtual order, carrying its guest
    /// physical start address `phys` for shadow write-back notifications during RW scatter.
    pub fn piece_phys(&mut self, p: PnVwPiece, phys: u64) {
        if let (Some(l), Some(&lp)) = (self.staged.last_mut(), self.staged_phys.last()) {
            let phys_ok = (lp == 0 && phys == 0) || (lp != 0 && lp.saturating_add(l.n) == phys);
            if l.mem == p.mem
                && l.buf == p.buf
                && l.v + l.n == p.v
                && l.moff + l.n == p.moff
                && l.n % PN_MEM_VW_GRAN == 0
                && phys_ok
            {
                l.n += p.n;
                return;
            }
        }
        self.staged.push(p);
        self.staged_phys.push(phys);
    }

    /// The staged pieces become window `w`'s, as of `generation`: for a sparse window the binds of what
    /// changed are planned (`binds`: unbinds of the pieces that went, then binds of the new
    /// ones), for a mirror the next `copies` / `plan_gather` call copies again. On a refusal the window
    /// keeps what it had and is looked up again next time.
    pub fn commit(&mut self, w: usize, generation: (u64, u64)) -> Result<(), Refusal> {
        self.binds.clear();
        let new = core::mem::take(&mut self.staged);
        let mut new_phys = core::mem::take(&mut self.staged_phys);
        new_phys.resize(new.len(), 0);
        if new.len() > PN_MEM_VW_PIECES as usize {
            return Err(Refusal::TooManyPieces);
        }
        let win = &mut self.wins[w];
        if !win.mirror {
            if let Some(i) = new.iter().position(|p| {
                (p.v - win.lo) % PN_MEM_VW_GRAN != 0
                    || p.moff % PN_MEM_VW_GRAN != 0
                    || p.moff + gran_up(p.n) > p.msize
            }) {
                self.staged = new;
                self.staged_phys = new_phys;
                return Err(Refusal::Granule(i));
            }
            for p in win.pieces.iter().filter(|p| !new.contains(p)) {
                self.binds.push(PnVwBind {
                    off: p.v - win.lo,
                    size: gran_up(p.n),
                    mem: 0,
                    moff: 0,
                });
            }
            for p in new.iter().filter(|p| !win.pieces.contains(p)) {
                self.binds.push(PnVwBind {
                    off: p.v - win.lo,
                    size: gran_up(p.n),
                    mem: p.mem,
                    moff: p.moff,
                });
            }
        }
        win.pieces = new;
        win.piece_phys = new_phys;
        win.generation = Some(generation);
        win.copied = None;
        win.gathered = false;
        Ok(())
    }

    /// The copies mirror `w` needs in upload batch `batch` (`copies`): none when its last copy
    /// went into that batch, else each piece from its segment's buffer and zeros between them.
    /// They count as made once `copied` says so (there may be no batch to record them in).
    pub fn plan_copies(&mut self, w: usize, batch: u64) -> usize {
        let win = &self.wins[w];
        if !win.mirror || win.copied == Some(batch) {
            self.copies.clear();
            return 0;
        }
        fill_mirror_copies(win, &mut self.copies)
    }

    /// Mirror `w`'s copies went into upload batch `batch`.
    pub fn copied(&mut self, w: usize, batch: u64) {
        self.wins[w].copied = Some(batch);
    }

    /// Whether mirror `w` needs an in-command-buffer gather before its next GPU use.
    pub fn need_gather(&self, w: usize, _is_rw: bool) -> bool {
        self.wins
            .get(w)
            .is_some_and(|win| win.mirror && !win.gathered)
    }

    /// Plans an in-command-buffer gather of all mapped pieces and zero-fills for mirror `w`
    /// into `self.copies` (ignoring `copied` batch state). Returns the number of entries planned.
    pub fn plan_gather(&mut self, w: usize) -> usize {
        let Some(win) = self.wins.get(w) else {
            self.copies.clear();
            return 0;
        };
        if !win.mirror {
            self.copies.clear();
            return 0;
        }
        fill_mirror_copies(win, &mut self.copies)
    }

    /// Marks mirror `w` as gathered in the current command buffer.
    pub fn mark_gathered(&mut self, w: usize) {
        if let Some(win) = self.wins.get_mut(w)
            && win.mirror
        {
            win.gathered = true;
        }
    }

    /// Marks mirror `w` as RW-active and unions `[addr, addr + len)` (clipped to `[lo, hi)`)
    /// into its pending dirty range.
    pub fn mark_dirty(&mut self, w: usize, addr: u64, len: u64) {
        let Some(win) = self.wins.get_mut(w) else {
            return;
        };
        if !win.mirror || len == 0 {
            return;
        }
        let end = addr.saturating_add(len);
        let lo = addr.max(win.lo);
        let hi = end.min(win.hi);
        if hi <= lo {
            return;
        }
        win.rw_active = true;
        if win.dirty {
            win.dirty_lo = win.dirty_lo.min(lo);
            win.dirty_hi = win.dirty_hi.max(hi);
        } else {
            win.dirty = true;
            win.dirty_lo = lo;
            win.dirty_hi = hi;
        }
    }

    /// Plans scatter copies back to backing physical pieces for every dirty mirror window,
    /// clipping each window's dirty range against its mapped pieces and skipping unmapped gaps.
    /// Clears dirty state on planned windows and invalidates `gathered` on other mirrors so
    /// overlapping windows observe the scattered writes.
    pub fn plan_scatter_all(&mut self) -> usize {
        self.scatters.clear();
        self.scatter_srcs.clear();
        let mut scattered_wins = Vec::new();
        for (wi, win) in self.wins.iter_mut().enumerate() {
            if !win.mirror || !win.dirty {
                continue;
            }
            let dlo = win.dirty_lo.max(win.lo);
            let dhi = win.dirty_hi.min(win.hi);
            if dhi > dlo {
                for (pi, p) in win.pieces.iter().enumerate() {
                    let p_end = p.v.saturating_add(p.n).min(win.hi);
                    let ov_lo = p.v.max(dlo);
                    let ov_hi = p_end.min(dhi);
                    if ov_hi <= ov_lo {
                        continue;
                    }
                    let delta = ov_lo - p.v;
                    let size = ov_hi - ov_lo;
                    let phys = win.piece_phys.get(pi).copied().unwrap_or(0);
                    let phys_addr = if phys != 0 {
                        phys.saturating_add(delta)
                    } else {
                        0
                    };
                    self.scatters.push(PnVwScatter {
                        dst_buf: p.buf,
                        dst_off: p.moff.saturating_add(delta),
                        src_off: ov_lo - win.lo,
                        size,
                        phys_addr,
                    });
                    self.scatter_srcs.push(win.buf);
                }
            }
            win.dirty = false;
            win.dirty_lo = 0;
            win.dirty_hi = 0;
            scattered_wins.push(wi);
        }
        if scattered_wins.len() > 1 {
            for win in &mut self.wins {
                if win.mirror {
                    win.gathered = false;
                }
            }
        } else if let Some(&only) = scattered_wins.first() {
            for (wi, win) in self.wins.iter_mut().enumerate() {
                if win.mirror && wi != only {
                    win.gathered = false;
                }
            }
        }
        self.scatters.len()
    }

    /// Invalidates `gathered` on all mirror windows (does not clear `dirty`; callers flush first).
    pub fn invalidate_gathered(&mut self) {
        for win in &mut self.wins {
            if win.mirror {
                win.gathered = false;
            }
        }
    }
}
