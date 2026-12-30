// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How a buffer texture is read: bound to a texel buffer slot (`vka_draw.c` `tbuf_view`), or through an image binding
//! (`tbuf_img_gpu`). How its elements lie in that image is [`crate::tbuf`]'s.
//!
//! A read-only buffer texture of up to 1 MiB is read through a copy of the CPU's bytes taken when its draw or dispatch is
//! recorded (`DM_VK_TBUF_COPY`: the game may refill the buffer for its next frame before the GPU has drawn this one). That
//! copy is wrong for a buffer the GPU itself writes earlier in the same work: the CPU sees those bytes only once the
//! submission is done, so the copy holds the frame before's, or what the memory held last. Final Fantasy Resonance (AYN
//! Thor, Adreno 740, Turnip): the particle system's instance counts are cleared and counted by compute dispatches through
//! storage texel buffers, and the dispatch that turns them into indirect draw arguments (544e80ec57b3a10b) read them through
//! such a copy: in a scene's first frame it held leftover memory, the draws got a huge instance count and the GPU timed out
//! in 40-50 % of the loads (0 in 12 with `DM_VK_TBUF_COPY=0`).
//!
//! So a store through a storage texel buffer is kept as a GPU write of that range (`vka_tex.c` `vka_tex_gw_tbuf`: an
//! opaque write, flagged), and while such a write is not done (its submission has not completed:
//! [`crate::gpu_writes::PnTexGw::tbuf_pending_locked`]) a read-only texel buffer over the range is not read through the CPU's
//! copy (`DM_VK_TBUF_GW`, default 1):
//!
//! - viewed where it is, when the device can view it there (placed memory, the offset a multiple of
//!   minTexelBufferOffsetAlignment: 64 on Adreno);
//! - else, outside a draw pass (a dispatch), through a copy the GPU makes before the dispatch (vkCmdCopyBuffer into scratch
//!   memory, a full barrier before the first copy and one after the last), which sees what the work recorded before it wrote;
//! - else (a draw: no copy can be recorded inside its pass) through the CPU's copy as before, noted.
//!
//! Only stores through storage texel buffers count, not every opaque write: a storage buffer bound without a size is marked
//! over the device's whole storage range, which would take the CPU's copy away from buffers the CPU does write (the case the
//! copy was made for). A storage buffer bound with a size of its own is a real range, and its stores count as well, for every
//! game (`vka_draw.c` `stage_writes`; `DM_VK_SB_GW=0`, live, turns it off for a diagnostic run): Hyrule Warriors: Age of
//! Calamity's clustered lighting stores its light list (a buffer texture of 4 MB, read by the lit draws through an image
//! binding) from a dispatch through such a buffer. Read as the row image of the CPU's bytes in the same submission, it held
//! leftover memory in the save menu's first frame, the per-cluster light counts in it ran up to 65,535 and the GPU timed out
//! (AYN Thor, Turnip, 60 fps, on dev: 7 of 12 entries to the menu before, 0 of 12 with it); Fire Emblem: Three Houses' light
//! lists, the same engine, drew black screen tiles. It was the profile key `sb_gw` for those two games first; the key no
//! longer changes anything.
//!
//! # Static texel buffers
//!
//! `DM_VK_TBUF_STATIC` (default 1, 0 the old copies; `vka_draw.c` `tbuf_static`): a read-only texel buffer the CPU no longer
//! writes is viewed in place instead of copied for every submission. The copy (`DM_VK_TBUF_COPY`) is there for buffers the
//! game refills for its next frame while the GPU still reads this one (Octopath Traveler 0's boost particles); Hogwarts
//! Legacy binds over 1,600 static skinning buffers a frame, whose copies cost 4-5 ms of replay CPU (a profile can still force
//! in-place views with `tbuf_copy off`).
//!
//! Each copied range is watched with the dirty tracker (`rt-memory dirty/host.rs`: its pages write-protected, a CPU write stamps them): a
//! range with no CPU write over [`QUIET`] submissions in a row is static and viewed in place; a CPU write seen after that
//! sends it back to copies for good (the worst case is that one write racing one frame the GPU reads); a range written
//! [`WRITES`] times while watched is refilled, copied for good and no longer protected (no page faults for the game's
//! refills).
//!
//! The table of watched ranges is the recording thread's: no lock.

use std::ptr;
use std::slice;

/// The largest buffer read through a copy where it could be viewed in place.
pub const PN_TBUF_COPY_MAX: u64 = 1 << 20;
/// The answers a [`PnTbufMemo`] holds.
pub const PN_TBUF_MEMO_N: usize = 64;
const QUIET: u16 = 8;
const WRITES: u8 = 4;
/// Submissions after which a range not looked at is dropped when the table is rebuilt.
const STALE: u64 = 64;

/// How a texel buffer binding is read.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTbufPath {
    /// An empty texel buffer.
    None,
    /// A view of guest memory.
    Place,
    /// A view of the CPU's copy.
    Cpu,
    /// A view of a copy the GPU makes.
    Gpu,
}

/// The path of one binding. `storage`: a storage texel buffer binding; `placed`: all of it is in placed guest memory;
/// `aligned`: its offset there is one the device can view; `copy_sw`: `DM_VK_TBUF_COPY`; `gw`: `DM_VK_TBUF_GW` is on and a
/// storage texel buffer's write over it is pending; `in_pass`: a draw pass is open (or the writes are only being built for
/// one).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_path(
    storage: bool,
    bytes: u64,
    placed: bool,
    aligned: bool,
    copy_sw: bool,
    gw: bool,
    in_pass: bool,
) -> PnTbufPath {
    let viewable = placed && aligned;
    let readable = !storage && bytes != 0;
    let copyable = readable && bytes <= PN_TBUF_COPY_MAX;
    if copyable && gw {
        return if viewable {
            PnTbufPath::Place
        } else if placed && !in_pass {
            PnTbufPath::Gpu
        } else {
            PnTbufPath::Cpu
        };
    }
    if copyable && (!viewable || copy_sw) {
        return PnTbufPath::Cpu;
    }
    if viewable {
        return PnTbufPath::Place;
    }
    // A read-only buffer over 1 MiB that cannot be viewed (it spans two neighbouring pools placed apart, or is outside placed
    // memory) is read through the CPU's copy as well, kept once per submission (vka_draw.c g_tbc), instead of as an empty
    // texel buffer: models drawn from a 2 MiB buffer texture over two pools were invisible (#2730).
    if readable {
        PnTbufPath::Cpu
    } else {
        PnTbufPath::None
    }
}

/// How a buffer texture read through an image binding is read (`vka_draw.c` `tbuf_img_ask`): true: through the copy the GPU
/// makes (rt-vk-backend `texture/buffers.rs`), false: through the row image of the CPU's bytes. The copy is taken only while a
/// storage texel buffer's stores over the range are pending (`gw`), and only when it can be made and read: `switches`:
/// `DM_VK_TBUF` and `DM_VK_TBUF_GW`; `shape`: 1D or 2D rows; `cls`: the format's numeric class is the binding's (the copy's
/// view has no class twin); `fits`: an image the device takes; `placed`: all of it is in placed guest memory; `grid`: its
/// offset there is a multiple of the texel size.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_img_choice(
    switches: bool,
    shape: bool,
    cls: bool,
    fits: bool,
    gw: bool,
    placed: bool,
    grid: bool,
) -> bool {
    switches && gw && shape && cls && fits && placed && grid
}

/// One answer of a [`PnTbufMemo`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTbufAnswer {
    pub tid: i32,
    pub dim: u8,
    /// Read through the copy the GPU makes (rt-vk-backend `texture/buffers.rs`; `vka_draw.c` `tbuf_img_ask` chooses), else
    /// through the row image of the CPU's bytes.
    pub gpu: bool,
    /// The copy was made, or found made this frame and not written over since, when the draw's images were made; only then
    /// is it bound (an older copy is another frame's bytes).
    pub fresh: bool,
}

/// The answers of one draw or dispatch, by texture ID and shape; `n` 0 empties it. A draw asks two or three times for a
/// binding (whether its images are to be made, making them, binding them), and a store the draw's own earlier binding records
/// changes what the tracker says in between: the first answer holds for the draw. A full memo answers the row image for what
/// it cannot hold.
#[repr(C)]
pub struct PnTbufMemo {
    pub n: i32,
    pub e: [PnTbufAnswer; PN_TBUF_MEMO_N],
}

impl PnTbufMemo {
    fn find(&self, tid: i32, dim: u8) -> Option<usize> {
        let mut held = self.e.iter().take(self.n.max(0) as usize);
        held.position(|a| a.tid == tid && a.dim == dim)
    }
}

/// The index of the answer for `(tid, dim)`, -1 when there is none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_memo_find(m: &PnTbufMemo, tid: i32, dim: u8) -> i32 {
    m.find(tid, dim).map_or(-1, |i| i as i32)
}

/// Keeps an answer: its index, -1 when the memo is full.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_memo_put(m: &mut PnTbufMemo, tid: i32, dim: u8, gpu: bool) -> i32 {
    let i = m.n;
    let Some(a) = m.e.get_mut(i as usize) else {
        return -1;
    };
    *a = PnTbufAnswer {
        tid,
        dim,
        gpu,
        fresh: false,
    };
    m.n += 1;
    i
}

/// The GPU's copy for `(tid, dim)` is current: it may be bound in this draw, if it is what the draw chose.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_memo_fresh(m: &mut PnTbufMemo, tid: i32, dim: u8) {
    if let Some(i) = m.find(tid, dim)
        && m.e[i].gpu
    {
        m.e[i].fresh = true;
    }
}

/// Whether the GPU's copy is bound for `(tid, dim)`: chosen, and current.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_memo_bind_gpu(m: &PnTbufMemo, tid: i32, dim: u8) -> bool {
    m.find(tid, dim).is_some_and(|i| m.e[i].gpu && m.e[i].fresh)
}

/// What is known of a watched range.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTbufState {
    Watch,
    Static,
    /// Refilled, or written after it was found static: copied for good.
    Dynamic,
}

/// A watched range. All zero is an empty place of the table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnTbufStatic {
    pub addr: u64,
    /// Bytes; 0: an empty place.
    pub n: u64,
    /// The dirty tracker's clock when its pages were last protected; the caller's.
    pub stamp: u64,
    /// The submission it was last looked at in.
    pub sub: u64,
    /// The GPU writes' sequence number at its last binding (`vka_tex_gw_seq`): a GPU write recorded since then over the range
    /// counts as a write; the caller's.
    pub gseq: u64,
    pub quiet: u16,
    pub writes: u8,
    pub state: PnTbufState,
}

impl PnTbufStatic {
    const EMPTY: Self = Self::watched(0, 0, 0);

    const fn watched(addr: u64, n: u64, sub: u64) -> Self {
        Self {
            addr,
            n,
            stamp: 0,
            sub,
            gseq: 0,
            quiet: 0,
            writes: 0,
            state: PnTbufState::Watch,
        }
    }
}

/// The table of watched ranges: open addressing by address and size, linear probing, over the caller's zeroed places.
///
/// A game that binds texel buffers sub-allocated from a ring (a new address every frame) would fill it for the session with
/// ranges seen once, after which no new range was watched (copied as before for good). When it is full, the table is rebuilt
/// (at most once a submission) without the ranges not looked at in [`STALE`] submissions, and without the refilled ones
/// (copied in any case; one seen again is watched again, copied meanwhile). A range dropped while its pages are protected
/// costs at most one page fault each, which unprotects them.
#[repr(C)]
pub struct PnTbufStatics {
    pub e: *mut PnTbufStatic,
    /// The places at `e`, a power of two.
    pub cap: u32,
    /// The most ranges held, below `cap`.
    pub max: u32,
    pub n: u32,
    pub rebuilt_sub: u64,
    /// Lookups of ranges not watched because the table was full.
    pub full: u64,
    pub rebuilds: u64,
    pub dropped: u64,
}

fn hash(addr: u64, n: u64) -> u32 {
    ((addr ^ (n << 24)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32
}

/// The place of `(addr, n)`, or the empty one it would take.
fn place_of(places: &[PnTbufStatic], addr: u64, n: u64) -> Option<usize> {
    let mask = places.len().wrapping_sub(1);
    let h = hash(addr, n) as usize;
    (0..places.len())
        .map(|step| h.wrapping_add(step) & mask)
        .find(|&i| {
            let e = &places[i];
            e.n == 0 || (e.addr == addr && e.n == n)
        })
}

impl PnTbufStatics {
    /// Drops the stale and refilled ranges, keeps the others. False: no memory to rebuild with (nothing changed).
    fn rebuild(&mut self, places: &mut [PnTbufStatic], sub: u64) -> bool {
        let mut old = Vec::new();
        if old.try_reserve_exact(places.len()).is_err() {
            return false;
        }
        old.extend_from_slice(places);
        places.fill(PnTbufStatic::EMPTY);
        self.n = 0;
        for o in old.iter().filter(|o| o.n != 0) {
            if o.state == PnTbufState::Dynamic || sub.wrapping_sub(o.sub) > STALE {
                self.dropped += 1;
            } else if let Some(i) = place_of(places, o.addr, o.n) {
                places[i] = *o;
                self.n += 1;
            }
        }
        self.rebuilds += 1;
        true
    }

    /// The place of `(addr, n)` and whether it is new.
    fn get(
        &mut self,
        places: &mut [PnTbufStatic],
        addr: u64,
        n: u64,
        sub: u64,
    ) -> Option<(usize, bool)> {
        let mut at = place_of(places, addr, n);
        if let Some(i) = at
            && places[i].n != 0
        {
            return Some((i, false));
        }
        if self.n >= self.max {
            let rebuilt = self.rebuilt_sub != sub && self.rebuild(places, sub);
            self.rebuilt_sub = sub;
            at = if rebuilt && self.n < self.max {
                place_of(places, addr, n)
            } else {
                None
            };
        }
        let Some(i) = at else {
            self.full += 1;
            return None;
        };
        places[i] = PnTbufStatic::watched(addr, n, sub);
        self.n += 1;
        Some((i, true))
    }
}

/// The entry of `(addr, n)` bound in submission `sub`: found, or a new one watched from now on (`fresh`: the caller stamps it
/// and protects its pages), or null: the table is full of ranges looked at lately (not watched: copied as before; counted in
/// `full`). An entry stays where it is until the next call.
///
/// # Safety
/// `t.e` points to `t.cap` places, zeroed or written by this module, that nothing else uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tbuf_static_get(
    t: &mut PnTbufStatics,
    addr: u64,
    n: u64,
    sub: u64,
    fresh: &mut bool,
) -> *mut PnTbufStatic {
    // SAFETY: the caller's promise; zero is a valid value of every field.
    let places = unsafe { slice::from_raw_parts_mut(t.e, t.cap as usize) };
    let got = t.get(places, addr, n, sub);
    *fresh = got.is_some_and(|(_, new)| new);
    got.map_or(ptr::null_mut(), |(i, _)| &raw mut places[i])
}

/// The range bound again in submission `sub`: whether to view it in place. `wrote`: the CPU wrote it since its stamp
/// (`nvn_dirty_since`; an untracked range counts as written). Looked at once a submission: later bindings in the same
/// submission take the same answer, unless `gpu`: a GPU write (a buffer copy, fill, inline update or store recorded since the
/// last look, or an inline update deferred and not yet in guest memory) is over the range, which counts as a write at once:
/// the view in place would read the bytes before it, or before it lands. `protect`: the caller stamps it again and protects
/// its pages.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tbuf_static_step(
    e: &mut PnTbufStatic,
    sub: u64,
    wrote: bool,
    gpu: bool,
    protect: &mut bool,
) -> bool {
    *protect = false;
    if e.sub == sub && !gpu {
        return e.state == PnTbufState::Static;
    }
    e.sub = sub;
    let wrote = wrote || gpu;
    match e.state {
        PnTbufState::Static if wrote => e.state = PnTbufState::Dynamic,
        PnTbufState::Watch if wrote => {
            e.quiet = 0;
            e.writes = e.writes.wrapping_add(1);
            if e.writes >= WRITES {
                e.state = PnTbufState::Dynamic;
            } else {
                *protect = true;
            }
        }
        PnTbufState::Watch => {
            e.quiet = e.quiet.wrapping_add(1);
            if e.quiet >= QUIET {
                e.state = PnTbufState::Static;
            }
        }
        PnTbufState::Static | PnTbufState::Dynamic => {}
    }
    e.state == PnTbufState::Static
}

#[cfg(test)]
mod tests {
    use super::*;
    use PnTbufPath::{Cpu, Gpu, None as Empty, Place};
    use PnTbufState::{Dynamic, Static, Watch};

    /// The replay's choice before `DM_VK_TBUF_GW`: the CPU's copy for a read-only buffer of up to 1 MiB that cannot be viewed
    /// in place or when `DM_VK_TBUF_COPY` is on; else in place when it can be viewed there; else the CPU's copy for a larger
    /// read-only one that cannot be viewed (#2730); else empty.
    fn before(storage: bool, bytes: u64, placed: bool, aligned: bool, copy_sw: bool) -> PnTbufPath {
        if (!placed || !aligned || copy_sw) && !storage && bytes != 0 && bytes <= 1 << 20 {
            Cpu
        } else if placed && aligned {
            Place
        } else if !storage && bytes != 0 {
            Cpu
        } else {
            Empty
        }
    }

    #[test]
    fn every_combination_of_a_binding() {
        for bytes in [0, 4, 8192, 1 << 20, (1 << 20) + 4, 64 << 20] {
            for m in 0..64u32 {
                let [storage, placed, aligned, copy_sw, gw, in_pass] =
                    [0, 1, 2, 3, 4, 5].map(|b| m >> b & 1 != 0);
                let p = pn_tex_tbuf_path(storage, bytes, placed, aligned, copy_sw, gw, in_pass);
                let was = before(storage, bytes, placed, aligned, copy_sw);
                let case = format!("{bytes} bytes, {m:#x}: {p:?}");
                // No pending GPU write: exactly as before, whatever else.
                if !gw || storage || bytes == 0 || bytes > 1 << 20 {
                    assert_eq!(p, was, "{case}");
                }
                // A storage binding is never a copy (its stores must land in guest memory); an empty one neither.
                if storage || bytes == 0 {
                    assert!(p == Place || p == Empty, "{case}");
                } else {
                    // Read-only, of any size: never empty.
                    assert_ne!(p, Empty, "{case}");
                    // Over 1 MiB: in place where it can be viewed, else the CPU's copy, never a GPU copy.
                    if bytes > 1 << 20 {
                        assert_eq!(p, if placed && aligned { Place } else { Cpu }, "{case}");
                    } else if gw {
                        // A pending GPU write: never the CPU's copy where anything else is possible, and the copy switch
                        // does not matter.
                        let want = match (placed, aligned, in_pass) {
                            (true, true, _) => Place,
                            (true, false, false) => Gpu,
                            _ => Cpu,
                        };
                        assert_eq!(p, want, "{case}");
                    }
                }
                // In place only where the device can make a view; a copy on the GPU only of placed memory, never in a pass.
                if p == Place {
                    assert!(placed && aligned, "{case}");
                }
                if p == Gpu {
                    assert!(gw && placed && !aligned && !in_pass && !storage, "{case}");
                }
            }
        }
    }

    #[test]
    fn the_bindings_by_name() {
        let path = |storage, bytes, placed, aligned, copy_sw, gw, in_pass| {
            pn_tex_tbuf_path(storage, bytes, placed, aligned, copy_sw, gw, in_pass)
        };
        let (y, n) = (true, false);
        assert_eq!(path(n, 8192, y, y, y, n, n), Cpu, "CPU-written: its copy");
        assert_eq!(path(n, 8192, y, y, y, y, n), Place, "GPU-written, dispatch");
        assert_eq!(path(n, 8192, y, y, y, y, y), Place, "GPU-written, draw");
        assert_eq!(path(n, 8192, y, n, y, y, n), Gpu, "misaligned, dispatch");
        assert_eq!(path(n, 8192, y, n, y, y, y), Cpu, "misaligned, draw");
        assert_eq!(path(n, 8192, n, y, n, y, n), Cpu, "not in placed memory");
        assert_eq!(path(y, 8192, y, n, y, y, n), Empty, "misaligned storage");
        assert_eq!(path(n, 2 << 20, n, y, y, n, y), Cpu, "two pools (#2730)");
        assert_eq!(path(n, 2 << 20, y, y, y, n, y), Place, "one placed range");
        assert_eq!(path(y, 2 << 20, n, y, y, n, y), Empty, "storage, two pools");
        assert_eq!(
            path(n, 208, y, n, n, n, n),
            Cpu,
            "read-only misaligned small storage texel buffer"
        );
        assert_eq!(
            path(n, 208, y, n, n, y, n),
            Gpu,
            "read-only misaligned small storage texel buffer with pending GPU write"
        );
    }

    #[test]
    fn every_combination_of_an_image_binding() {
        for m in 0..128u32 {
            let [switches, shape, cls, fits, gw, placed, grid] =
                [0, 1, 2, 3, 4, 5, 6].map(|b| m >> b & 1 != 0);
            let copy = pn_tex_tbuf_img_choice(switches, shape, cls, fits, gw, placed, grid);
            if !gw {
                assert!(
                    !copy,
                    "no pending store over the range: the row image ({m:#x})"
                );
            }
            if !switches || !shape || !cls || !fits || !placed || !grid {
                assert!(!copy, "a copy that cannot be made or read ({m:#x})");
            }
            if m == 127 {
                assert!(copy, "a pending store, and the copy can be made and read");
            }
        }
    }

    fn memo() -> PnTbufMemo {
        PnTbufMemo {
            n: 0,
            e: [PnTbufAnswer::default(); PN_TBUF_MEMO_N],
        }
    }

    /// `vka_draw.c` `tbuf_img_gpu`, with the tracker's answer now.
    fn ask(m: &mut PnTbufMemo, tid: i32, dim: u8, pending: bool) -> bool {
        let mut k = pn_tex_tbuf_memo_find(m, tid, dim);
        if k < 0 {
            k = pn_tex_tbuf_memo_put(m, tid, dim, pending);
        }
        k >= 0 && m.e[k as usize].gpu
    }

    #[test]
    fn a_draw_keeps_its_first_answer() {
        let mut m = memo();
        assert!(!ask(&mut m, 7, 1, false), "nothing pending: the row image");
        // The same draw's storage texel buffer binding records its stores: no copy was made for this draw.
        assert!(!ask(&mut m, 7, 1, true));
        assert!(!pn_tex_tbuf_memo_bind_gpu(&m, 7, 1));
        // Another shape of the same texture is another question. Chosen but not made for this draw is not bound.
        assert!(ask(&mut m, 7, 0, true));
        assert!(!pn_tex_tbuf_memo_bind_gpu(&m, 7, 0));
        pn_tex_tbuf_memo_fresh(&mut m, 7, 0);
        assert!(pn_tex_tbuf_memo_bind_gpu(&m, 7, 0));
        pn_tex_tbuf_memo_fresh(&mut m, 7, 1);
        assert!(!pn_tex_tbuf_memo_bind_gpu(&m, 7, 1), "the row image's");
        pn_tex_tbuf_memo_fresh(&mut m, 8, 1);
        assert_eq!(m.n, 2, "no entry made by marking an unknown one");
        // The next draw asks anew: the copy is chosen and must be made first.
        m.n = 0;
        assert!(ask(&mut m, 7, 1, true));
        assert!(!pn_tex_tbuf_memo_bind_gpu(&m, 7, 1));
    }

    #[test]
    fn a_full_memo_answers_the_row_image() {
        let mut m = memo();
        for i in 0..PN_TBUF_MEMO_N as i32 {
            assert_eq!(pn_tex_tbuf_memo_put(&mut m, 100 + i, 1, true), i);
        }
        assert!(!ask(&mut m, 7, 1, true));
        assert!(!pn_tex_tbuf_memo_bind_gpu(&m, 7, 1));
        assert_eq!(pn_tex_tbuf_memo_find(&m, 163, 1), 63);
        assert_eq!(pn_tex_tbuf_memo_find(&m, 100, 0), -1);
    }

    /// The dirty tracker as `tbuf_static` uses it, over one range: a clock, the last CPU write, whether its pages are
    /// protected, how many times they were.
    struct Range {
        now: u64,
        written: u64,
        prot: bool,
        nprot: u32,
        tracked: bool,
        e: PnTbufStatic,
    }

    impl Range {
        fn new(tracked: bool) -> Self {
            let e = PnTbufStatic::watched(0x10000, 65536, 1);
            let mut r = Self {
                now: 0,
                written: 0,
                prot: false,
                nprot: 0,
                tracked,
                e,
            };
            r.cpu_write();
            r.protect();
            r
        }
        fn protect(&mut self) {
            self.e.stamp = self.now;
            self.prot = true;
            self.nprot += 1;
        }
        fn cpu_write(&mut self) {
            self.now += 1;
            self.written = self.now;
            self.prot = false;
        }
        /// One binding in submission `sub`: whether it is viewed in place.
        fn bind(&mut self, sub: u64) -> bool {
            let wrote = self.e.sub != sub && (!self.tracked || self.written > self.e.stamp);
            let mut protect = false;
            let place = pn_tex_tbuf_static_step(&mut self.e, sub, wrote, false, &mut protect);
            if protect {
                self.protect();
            }
            place
        }
    }

    #[test]
    fn a_buffer_written_once_is_viewed_in_place() {
        // Hogwarts Legacy: a skinning buffer written at load, then only read; bound by many draws in every submission.
        let mut r = Range::new(true);
        assert!(!r.bind(1), "the submission that first saw it copies it");
        let mut sub = 1;
        for k in 1..=QUIET + 4 {
            sub += 1;
            assert_eq!(r.bind(sub), k >= QUIET, "submission {k}");
            assert_eq!(r.bind(sub), k >= QUIET, "one answer a submission, {k}");
        }
        assert_eq!((r.e.state, r.nprot), (Static, 1));
        // Written again later (a new level's mesh): copies for good, from the next submission.
        r.cpu_write();
        assert!(r.bind(sub), "the worst case: one frame");
        for _ in 0..3 * QUIET {
            sub += 1;
            assert!(!r.bind(sub));
            assert_eq!(r.e.state, Dynamic);
        }
        assert_eq!(r.nprot, 1, "not protected again once sent back");
    }

    #[test]
    fn a_refilled_buffer_is_copied_for_good() {
        // Octopath Traveler 0's boost particles: the CPU refills the buffer for every frame.
        let mut r = Range::new(true);
        for sub in 2..602 {
            r.cpu_write();
            assert!(!r.bind(sub));
        }
        assert_eq!(r.e.state, Dynamic);
        assert_eq!(r.nprot, u32::from(WRITES), "no page fault for each refill");
        // Refilled every other submission (a game at 30 fps over two submissions a frame).
        let mut r = Range::new(true);
        for sub in 2..202 {
            if sub & 1 != 0 {
                r.cpu_write();
            }
            assert!(!r.bind(sub));
        }
        assert_eq!(r.e.state, Dynamic);
        // Untracked (its pool not registered): it cannot be known to be static.
        let mut r = Range::new(false);
        assert!((2..102).all(|sub| !r.bind(sub)));
        assert_eq!(r.e.state, Dynamic);
    }

    #[test]
    fn a_buffer_written_while_it_loads_goes_static_once_quiet() {
        let mut r = Range::new(true);
        let mut sub = 1;
        for _ in 0..WRITES - 1 {
            r.cpu_write();
            sub += 1;
            assert!(!r.bind(sub));
            assert!(r.prot, "protected again after each write");
        }
        // Looked at every fifth submission: quiet looks count, not submissions.
        for k in 1..=QUIET {
            sub += 5;
            assert_eq!(r.bind(sub), k == QUIET);
        }
        assert_eq!(r.e.state, Static);
    }

    #[test]
    fn gpu_writes_count_at_once() {
        let step = |e: &mut PnTbufStatic, sub, gpu| {
            let mut protect = false;
            pn_tex_tbuf_static_step(e, sub, false, gpu, &mut protect)
        };
        let mut e = PnTbufStatic::watched(0x70000, 4096, 1);
        let mut sub = 2;
        while !step(&mut e, sub, false) {
            sub += 1;
        }
        assert!(step(&mut e, sub, false));
        assert!(!step(&mut e, sub, true), "in the same submission");
        assert_eq!(e.state, Dynamic);
        assert!(!step(&mut e, sub + 1, false), "for good");
        // While watched it counts as a write: the quiet run starts again.
        let mut e = PnTbufStatic::watched(0x80000, 4096, 1);
        assert!((2..12).all(|sub| !step(&mut e, sub, sub == 4)));
        assert_eq!((e.state, e.writes), (Watch, 1));
        // At every binding of one submission (an inline update deferred over it): refilled.
        let mut e = PnTbufStatic::watched(0x90000, 4096, 1);
        for _ in 0..WRITES {
            step(&mut e, 2, true);
        }
        assert_eq!(e.state, Dynamic);
    }

    const CAP: usize = 64;
    const MAX: u32 = 48;

    struct Table {
        t: PnTbufStatics,
        /// What `t.e` points to.
        _places: Box<[PnTbufStatic; CAP]>,
    }

    impl Table {
        fn new() -> Self {
            let mut places = Box::new([PnTbufStatic::EMPTY; CAP]);
            let t = PnTbufStatics {
                e: places.as_mut_ptr(),
                cap: CAP as u32,
                max: MAX,
                n: 0,
                rebuilt_sub: 0,
                full: 0,
                rebuilds: 0,
                dropped: 0,
            };
            Self { t, _places: places }
        }
        fn get(&mut self, addr: u64, n: u64, sub: u64) -> (*mut PnTbufStatic, bool) {
            let mut fresh = true;
            // SAFETY: the table's places are its own.
            let e = unsafe { pn_tex_tbuf_static_get(&mut self.t, addr, n, sub, &mut fresh) };
            assert!(!(e.is_null() && fresh));
            (e, fresh)
        }
        /// Bound in `sub` and looked at.
        fn look(&mut self, addr: u64, n: u64, sub: u64) -> &mut PnTbufStatic {
            let (e, _) = self.get(addr, n, sub);
            // SAFETY: the callers look up ranges the table holds or has room for.
            let e = unsafe { &mut *e };
            e.sub = sub;
            e
        }
    }

    #[test]
    fn ranges_are_found_again_by_address_and_size() {
        let mut t = Table::new();
        let (a, fresh) = t.get(0x10_0000, 4096, 1);
        assert!(fresh);
        assert_eq!(t.get(0x10_0000, 4096, 1), (a, false));
        let (b, fresh) = t.get(0x10_0000, 8192, 1);
        assert!(b != a && fresh);
        // 40 ranges with one hash.
        let mask = CAP as u32 - 1;
        let h0 = hash(0x20_0000, 256) & mask;
        let colliding: Vec<u64> = (0x20_0000..)
            .step_by(256)
            .filter(|&x| hash(x, 256) & mask == h0)
            .take(40)
            .collect();
        let got: Vec<_> = colliding.iter().map(|&x| t.get(x, 256, 1)).collect();
        assert!(got.iter().all(|&(e, fresh)| !e.is_null() && fresh));
        for (&x, &(e, _)) in colliding.iter().zip(&got) {
            assert_eq!(t.get(x, 256, 1), (e, false));
        }
        assert_eq!(t.t.n, 42);
    }

    #[test]
    fn a_full_table_drops_stale_and_refilled_ranges_once_a_submission() {
        let mut t = Table::new();
        let (hot, refilled) = (0x10_0000, 0x18_0000);
        t.get(hot, 4096, 1);
        t.get(refilled, 4096, 1);
        // A ring buffer: a new address every time.
        let mut ring = 0x1000_0000;
        while t.t.n < MAX {
            t.get(ring, 4096, 1);
            ring += 4096;
        }
        assert!(t.get(ring, 4096, 1).0.is_null(), "nothing to drop");
        assert_eq!((t.t.full, t.t.rebuilds, t.t.dropped), (1, 1, 0));
        t.look(hot, 4096, 1).state = Static;
        // The ring's ranges were looked at STALE submissions ago: still kept, only the refilled one goes.
        t.look(refilled, 4096, 1 + STALE).state = Dynamic;
        t.look(hot, 4096, 1 + STALE);
        assert!(t.get(ring, 4096, 1 + STALE).1);
        assert_eq!((t.t.n, t.t.rebuilds, t.t.dropped), (MAX, 2, 1));
        // One submission later they are stale.
        let sub = 2 + STALE;
        t.look(hot, 4096, sub);
        assert!(t.get(ring + 4096, 4096, sub).1);
        assert_eq!((t.t.n, t.t.rebuilds), (3, 3));
        assert_eq!(t.t.dropped, u64::from(MAX) - 1);
        assert_eq!(t.look(hot, 4096, sub).state, Static, "kept its state");
        // Full of ranges all looked at lately: not watched, and not rebuilt again in the same submission.
        let mut x = 0x3000_0000;
        while t.t.n < MAX {
            t.look(x, 64, sub);
            x += 4096;
        }
        let full = t.t.full;
        assert!(t.get(0x4000_0000, 64, sub).0.is_null());
        assert!(t.get(0x4000_1000, 64, sub).0.is_null());
        assert_eq!((t.t.rebuilds, t.t.full), (3, full + 2));
        // The next submission: one rebuild, nothing stale to drop.
        assert!(t.get(0x4000_0000, 64, sub + 1).0.is_null());
        assert!(t.get(0x4000_1000, 64, sub + 1).0.is_null());
        assert_eq!((t.t.rebuilds, t.t.full, t.t.n), (4, full + 4, MAX));
    }
}
