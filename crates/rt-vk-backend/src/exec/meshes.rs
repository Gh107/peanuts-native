// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a pass's mesh draws need before it opens: the replay looks ahead from the first draw of a pass, along the list it is in
//! and the lists that called it, up to the next record that ends the look.
//!
//! Where the device has mesh shaders, an indirect mesh draw's record, which NVN's GPU writes as {count, first}, is copied as
//! Vulkan's {count, 1, 1} into scratch memory. A first other than 0 is not applied. See rendering.md, Indirect mesh draws drew
//! nothing.
//!
//! Where it has none, the mesh draws ahead are run through compute as one batch (`vka_memu_draw.inc`): the walk goes over the
//! same records with the same state once for each phase. It crosses game barriers, for what has no effect but the arena and
//! samples nothing; a barrier the pass does not take drops the entries behind it. See rendering.md, Mesh draws through compute.
//!
//! A mesh draw the look did not cover ends the pass, and the look begins again there.

use super::copies::{Address, Copying, Scale, copying};
use crate::diag::{PN_VKB_WORK_MEMU, pn_vkb_work_begins, pn_vkb_work_ends};
use rt_ir::*;
use rt_rendergraph::PN_RG_END_MESH;
use rt_rendergraph::replay::pn_rg_mesh_stop;
#[cfg(test)]
use std::cell::RefCell;
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

const HERE: &CStr = c"meshes.rs";
/// `NVN_PRIM_MESH`.
pub const PN_VKB_PRIM_MESH: i32 = 0x100;
/// `PDraw::instances` marker on an indirect mesh draw (`prim == PN_VKB_PRIM_MESH`, `ind != 0`) indicating a 3D `{x, y, z}`
/// record (12 bytes) instead of a 1D `{count, first}` record (8 bytes). Matches `MESH_INDIRECT_3D` in `rt-nvn`.
pub const PN_VKB_MESH_IND_3D: i32 = 3;
/// The key of a task or mesh shader's compute form is the shader's with this in it, and the second for GL depth; that of the
/// vertex shader of its output has the third. No library has such keys.
pub const PN_VKB_MEMU_KEY_CS: u64 = 0x4d45_4d55_5f43_535f;
pub const PN_VKB_MEMU_KEY_GL: u64 = 0x474c_3130;
pub const PN_VKB_MEMU_KEY_VS: u64 = 0x4d45_4d55_5f56_535f;
/// Return points of a look: the replay follows calls 16 deep.
const RETURNS: usize = 17;
/// Records a look goes over at most.
const STEPS: u32 = 200_000;
/// Indirect records found in one look, and copied between two writes, at most.
const FOUND: usize = 256;
const COPIED: usize = 1024;
/// Draws in one batch, at most.
const BATCH: c_int = 128;
/// Why a look ended, beside `pn_rg_mesh_stop`: a record that is none, a full batch, a draw the batch does not take.
const STOP_OTHER: i32 = 7;
const STOP_FULL: i32 = 8;
const STOP_REFUSED: i32 = 9;

/// The phases of a batch (`vka_memu_draw.inc`).
const BATCH_BEGIN: c_int = 0;
const BATCH_ADD: c_int = 1;
const BATCH_SETUP: c_int = 2;
const BATCH_TASK: c_int = 3;
const BATCH_DISTRIBUTE: c_int = 4;
const BATCH_RUN: c_int = 5;
const BATCH_END: c_int = 6;

/// `StateRec::stage_mask` bits indicating which compute-emulated phases read a record.
const STAGE_MASK_TASK: u8 = 1;
const STAGE_MASK_MESH: u8 = 2;
const STAGE_MASK_BOTH: u8 = STAGE_MASK_TASK | STAGE_MASK_MESH;

/// State records read by task/mesh compute emulation (`pn_pso_vka_walk`, `stage_writes`, `pn_vkb_drv_fill`, `vka_memu_batch`).
/// Strictly graphics-only state records (`OP_BIND_STATE`, `OP_BIND_V*`, `OP_STENCIL`, `OP_POLY_OFFSET`, `OP_VIEWPORTS`,
/// `OP_DEPTH_*`, `OP_VP_SWIZZLE`, `OP_BLEND_COLOR`, `OP_ALPHA_REF`, `OP_PRIM_RESTART`, `OP_PATCH_SIZE`, `OP_RAST_DISCARD`,
/// `OP_TF_*`) and non-state records (`OP_SCISSOR`, `OP_DISCARD`, `OP_TILED_CACHE`) are skipped during look-ahead walks.
/// `vka_depth_zero()` is a device-level queue flag not modified by any state record.
const MEMU_STATE_OPS: u64 = (1u64 << OP_BIND_PROGRAM)
    | (1u64 << OP_BIND_UBO)
    | (1u64 << OP_BIND_UBO_SMALL)
    | (1u64 << OP_BIND_SSBO)
    | (1u64 << OP_BIND_TEX)
    | (1u64 << OP_BIND_TEX1)
    | (1u64 << OP_BIND_SAMP)
    | (1u64 << OP_BIND_IMG)
    | (1u64 << OP_SET_TEX_POOL)
    | (1u64 << OP_SET_SAMP_POOL)
    | (1u64 << OP_PUSH_CONST);

/// Non-stopping ops matching `pn_rg_mesh_stop(op) == -1` for fast inlined checks in `walk_inner`.
const MESH_NON_STOP_OPS: u64 = (1u64 << OP_END)
    | (1u64 << OP_JUMP)
    | (1u64 << OP_BEGIN)
    | (1u64 << OP_CALL)
    | (1u64 << OP_DRAW)
    | (1u64 << OP_DRAW_IDX)
    | (1u64 << OP_SCISSOR)
    | (1u64 << OP_COPY_STRIDE)
    | (1u64 << OP_CLEAR_COLOR)
    | (1u64 << OP_CLEAR_DS)
    | (1u64 << OP_REPORT_COUNTER)
    | (1u64 << OP_RESET_COUNTER)
    | (1u64 << OP_FENCE_SYNC)
    | (1u64 << OP_VIEWPORTS)
    | (1u64 << OP_DEPTH_RANGE)
    | (1u64 << OP_BIND_PROGRAM)
    | (1u64 << OP_BIND_STATE)
    | (1u64 << OP_BIND_VATTR)
    | (1u64 << OP_BIND_VSTREAM)
    | (1u64 << OP_BIND_VBUF)
    | (1u64 << OP_BIND_VBUF1)
    | (1u64 << OP_BIND_UBO)
    | (1u64 << OP_BIND_UBO_SMALL)
    | (1u64 << OP_BIND_SSBO)
    | (1u64 << OP_BIND_TEX)
    | (1u64 << OP_BIND_TEX1)
    | (1u64 << OP_BIND_SAMP)
    | (1u64 << OP_BIND_IMG)
    | (1u64 << OP_STENCIL)
    | (1u64 << OP_POLY_OFFSET)
    | (1u64 << OP_SET_TEX_POOL)
    | (1u64 << OP_SET_SAMP_POOL)
    | (1u64 << OP_BLEND_COLOR)
    | (1u64 << OP_DEPTH_CLAMP)
    | (1u64 << OP_TF_BIND)
    | (1u64 << OP_TF_STATE)
    | (1u64 << OP_RAST_DISCARD)
    | (1u64 << OP_VP_SWIZZLE)
    | (1u64 << OP_PRIM_RESTART)
    | (1u64 << OP_ALPHA_REF)
    | (1u64 << OP_PUSH_CONST)
    | (1u64 << OP_PATCH_SIZE)
    | (1u64 << OP_DISCARD)
    | (1u64 << OP_TILED_CACHE);

/// Records guaranteed not to stop a look-ahead walk, not to carry task/mesh state, and not to be
/// `OP_DRAW`, `OP_BARRIER`, `OP_RENDER_COND`, or `OP_SET_RT`.
const MESH_FAST_PASS_OPS: u64 = MESH_NON_STOP_OPS & !MEMU_STATE_OPS & !(1u64 << OP_DRAW);

/// `BIND_TEX1_NOBASE` (`nvn_obj.h`): masked out when reading `PBindTex1::stage`.
const TEX1_NOBASE: i32 = 0x100;

/// Last submission seen by `PnVkbMeshHost::before`, shared with the fast-exit check in `pn_vkb_mesh_before_draw`.
static MESH_SUBMISSION: AtomicU64 = AtomicU64::new(u64::MAX);
/// Last submission seen by `Copies::before`, shared with the fast-exit check in `pn_vkb_mesh_before_draw`.
static COPIES_SUBMISSION: AtomicU64 = AtomicU64::new(u64::MAX);

/// What the look needs of the replay beside the clears' and the copies' callbacks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMeshHost {
    /// Whether a jump's or a call's target cannot be a record (`pn_vkb_cmd_bad`).
    pub no_record: unsafe extern "C" fn(target: *const u8) -> c_int,
    /// Guest bytes as the CPU sees them; 0 = they cannot be read.
    pub read: unsafe extern "C" fn(addr: u64, out: *mut c_void, bytes: usize) -> c_int,
    /// The batch's own draw state: made the queue's as it is now, and given a state record.
    pub state_begins: unsafe extern "C" fn(),
    pub state_takes: unsafe extern "C" fn(op: u32, record: *const c_void),
    /// A phase of the batch, for draw `index` of the look (`p_draw` and its record) under that state, `barriers` behind its
    /// begin, and `rc` non-zero when a render condition may skip it, or (null) for all. For `BATCH_ADD`, 0 = the draw is not
    /// taken; for `BATCH_SETUP`, non-zero = the batch has task draws (0 skips `BATCH_TASK` and `BATCH_DISTRIBUTE`).
    pub batch: unsafe extern "C" fn(
        phase: c_int,
        draw: *const c_void,
        record: *const u8,
        index: c_int,
        barriers: c_int,
        rc: c_int,
    ) -> c_int,
    /// Whether the batch has the draw of a record, and that the replay has come to it.
    pub has: unsafe extern "C" fn(record: *const u8) -> c_int,
    pub reached: unsafe extern "C" fn(record: *const u8),
    /// A pass was split for a draw the batch had not (for the statistics).
    pub split: unsafe extern "C" fn(),
    /// Whether an `OP_SET_RT` payload names the same targets as the pass's (pass stays open). Null stops at `OP_SET_RT`.
    pub targets_same: Option<unsafe extern "C" fn(record: *const c_void) -> c_int>,
}

pub(super) static MESHES: OnceLock<PnVkbMeshHost> = OnceLock::new();

/// Hands over what the look needs of the replay. The first call counts.
///
/// # Safety
///
/// `m` points to it; the callbacks stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_host(m: *const PnVkbMeshHost) {
    // SAFETY: as documented.
    if let Some(m) = unsafe { m.as_ref() } {
        let _ = MESHES.set(*m);
    }
}

/// A draw the replay has come to.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMeshDraw {
    pub record: *const u8,
    /// Its `p_draw`, null = an indexed draw.
    pub draw: *const c_void,
    /// The records after the calls the replay is in.
    pub returns: *const *const u8,
    pub depth: c_int,
    pub submission: u64,
    /// Draws are left out by a render condition.
    pub skip: bool,
    /// Mesh draws go through compute.
    pub compute: bool,
    /// The last look covers the records from here on (the replay's own flag, which it clears where a look would have ended).
    pub covered: *mut bool,
    /// Looks that found a draw, by why they ended (`PnReplayStats::stops`).
    pub stops: *mut [u64; 10],
}

/// The indirect records are copied: nothing was written since. A write forgets the copies with it.
static COPIES_HOLD: AtomicBool = AtomicBool::new(false);

struct Copies {
    /// The records' addresses (with whether each is 3D `{x, y, z}`), and where their copies are.
    made: Vec<((u64, bool), (u64, u64))>,
    submission: u64,
    copies: u64,
    copies_3d: u64,
    looks: u64,
    splits: u64,
}

/// The replay thread alone uses it.
static COPIES: Mutex<Copies> = Mutex::new(Copies {
    made: Vec::new(),
    submission: u64::MAX,
    copies: 0,
    copies_3d: 0,
    looks: 0,
    splits: 0,
});

/// A record of a command list.
#[derive(Clone, Copy)]
struct Record {
    op: u32,
    size: u32,
    at: *const u8,
}

impl Record {
    fn payload(&self) -> *const c_void {
        self.at.wrapping_add(8).cast()
    }

    /// The draw of an `OP_DRAW`; the fields a short record leaves out are 0. (One of no size is read whole: the replay draws it,
    /// before it ends the list.)
    fn draw(&self) -> PDraw {
        let bytes = (self.size.wrapping_sub(8) as usize).min(size_of::<PDraw>());
        let mut d = std::mem::MaybeUninit::<PDraw>::zeroed();
        // SAFETY: the record's bytes, into integers all of them.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.payload().cast(),
                d.as_mut_ptr().cast::<u8>(),
                bytes,
            );
            d.assume_init()
        }
    }
}

/// Goes along the records from one on. Jumps, calls and ends are followed and not seen.
struct Look<'a> {
    host: &'a PnVkbMeshHost,
    at: *const u8,
    returns: [*const u8; RETURNS],
    depth: usize,
    left: u32,
}

impl<'a> Look<'a> {
    fn from(host: &'a PnVkbMeshHost, d: &PnVkbMeshDraw) -> Self {
        let depth = d.depth.clamp(0, RETURNS as c_int) as usize;
        let mut returns = [null(); RETURNS];
        for (i, r) in returns.iter_mut().enumerate().take(depth) {
            // SAFETY: the replay has as many.
            *r = unsafe { *d.returns.add(i) };
        }
        Self {
            host,
            at: d.record,
            returns,
            depth,
            left: STEPS,
        }
    }

    fn enter(&mut self, r: &Record) -> bool {
        // SAFETY: a jump's or a call's payload; its target is asked about before it is read.
        unsafe {
            self.at = r.payload().cast::<*const u8>().read_unaligned();
            (self.host.no_record)(self.at) == 0
        }
    }

    /// The record it is at, which [`Self::pass`] goes on from; None at the end.
    fn record(&mut self) -> Option<Record> {
        while self.left > 0 {
            self.left -= 1;
            // SAFETY: a record of the list, which the submission has handed over.
            let [op, size] = unsafe { self.at.cast::<[u32; 2]>().read_unaligned() };
            let r = Record {
                op,
                size,
                at: self.at,
            };
            match op {
                OP_END => {
                    self.depth = self.depth.checked_sub(1)?;
                    self.at = self.returns[self.depth];
                }
                OP_JUMP => {
                    if !self.enter(&r) {
                        return None;
                    }
                }
                OP_CALL => {
                    *self.returns.get_mut(self.depth)? = self.at.wrapping_add(size as usize);
                    self.depth += 1;
                    if !self.enter(&r) {
                        return None;
                    }
                }
                _ => return Some(r),
            }
        }
        None
    }

    fn pass(&mut self, r: &Record) {
        self.at = r.at.wrapping_add(r.size as usize);
    }
}

/// Game barriers are crossed (`DM_VK_MESH_EMU_BAR`, `DM_VK_BAR_KEEP`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_crosses() -> bool {
    super::host()
        .and_then(|h| h.live())
        .is_none_or(|l| l.mesh_emu_bar.load(Relaxed) && l.bar_keep.load(Relaxed))
}

// The callbacks take what they are given here, on the replay thread.
impl Copies {
    fn place(&self, record: u64, is_3d: bool) -> Option<(u64, u64)> {
        let holds = COPIES_HOLD.load(Relaxed);
        let made = self.made.iter().find(|m| holds && m.0 == (record, is_3d));
        made.map(|m| m.1)
    }

    fn copy(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, records: &[(u64, bool)]) {
        if self.made.len() + records.len() > COPIED {
            static SAID: AtomicI32 = AtomicI32::new(0);
            x.h.red_once(&SAID, || {
                format!("indirect mesh draws: more than {COPIED} records between two writes: the rest drawn from their records")
            });
            return;
        }
        let Some(to) = x.scratch(16 * records.len() as u64, 16) else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            x.h.red_once(&SAID, || {
                "indirect mesh draws: no scratch memory for the {count, 1, 1} copies".into()
            });
            return;
        };
        // after what wrote the records
        x.barrier((HERE, line!()));
        for (i, &(record, is_3d)) in records.iter().enumerate() {
            let need = if is_3d { 12 } else { 8 };
            let Some(from) = x.whole(record, need).filter(|p| p.1 & 3 == 0) else {
                continue;
            };
            let at = to.offset + 16 * i as u64;
            if is_3d {
                x.copy(from, (to.buffer, at), 12);
                self.made.push(((record, true), (to.buffer, at)));
                self.copies += 1;
                self.copies_3d += 1;
                continue;
            }
            x.copy(from, (to.buffer, at), 4);
            let f = &x.d.fns;
            // SAFETY: scratch memory of this submission, outside a pass.
            unsafe { call!(f.fill_buffer(x.cmd(), to.buffer, at + 4, 8, 1)) };
            self.made.push(((record, false), (to.buffer, at)));
            self.copies += 1;
            let mut words = [0u32; 2];
            // SAFETY: a result of its own, of as many bytes.
            let read = unsafe { (host.read)(record, words.as_mut_ptr().cast(), 8) } != 0;
            if read && words[1] != 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                x.h.red_once(&SAID, || {
                    format!(
                        "indirect mesh draw record at {} has first workgroup {} (as the CPU sees it): not applied",
                        Address(record),
                        words[1]
                    )
                });
            }
        }
        // before the indirect reads
        x.barrier((HERE, line!()));
        let n = self.looks + self.splits;
        if n == 1 || n % 20_000 == 0 {
            if self.copies_3d == 0 {
                x.h.log(format!(
                    "indirect mesh draws: {{count, first}} records copied as {{count, 1, 1}}: {} copies, {} look-aheads, {} render passes split for one",
                    self.copies, self.looks, self.splits
                ));
            } else {
                x.h.log(format!(
                    "indirect mesh draws: {} copies ({} 3D {{x, y, z}}), {} look-aheads, {} render passes split for one",
                    self.copies, self.copies_3d, self.looks, self.splits
                ));
            }
        }
    }

    /// The indirect mesh draws from here on, up to the next write that could change a record.
    fn look(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, d: &PnVkbMeshDraw) {
        let mut found: Vec<(u64, bool)> = Vec::new();
        let mut look = Look::from(host, d);
        while found.len() < FOUND {
            let Some(r) = look.record() else {
                break;
            };
            let writes = matches!(
                r.op,
                OP_DISPATCH | OP_COPY_B2B | OP_CLEAR_BUF | OP_COPY_T2B | OP_UPDATE_UB
            );
            if writes {
                break;
            }
            if r.op == OP_DRAW {
                let PDraw {
                    prim,
                    instances,
                    ind,
                    ..
                } = r.draw();
                let is_3d = instances == PN_VKB_MESH_IND_3D;
                let known = || self.place(ind, is_3d).is_some() || found.contains(&(ind, is_3d));
                if prim == PN_VKB_PRIM_MESH && ind != 0 && !known() {
                    found.push((ind, is_3d));
                }
            }
            if r.size < 8 {
                break;
            }
            look.pass(&r);
        }
        if !COPIES_HOLD.swap(true, Relaxed) {
            self.made.clear();
        }
        if !found.is_empty() {
            self.looks += 1;
            self.copy(x, host, &found);
        }
    }

    fn before(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, d: &PnVkbMeshDraw) {
        if self.submission != d.submission {
            self.submission = d.submission;
            COPIES_SUBMISSION.store(d.submission, Relaxed);
            COPIES_HOLD.store(false, Relaxed);
        }
        // SAFETY: null or the draw.
        let draw = unsafe { d.draw.cast::<PDraw>().as_ref() };
        let indirect = draw.filter(|d| d.prim == PN_VKB_PRIM_MESH && d.ind != 0);
        let missing = indirect.is_some_and(|d| {
            self.place(d.ind, d.instances == PN_VKB_MESH_IND_3D)
                .is_none()
        });
        // SAFETY: a plain query.
        if unsafe { (x.p.pass_open)() } == 0 {
            if missing || !COPIES_HOLD.load(Relaxed) {
                self.look(x, host, d);
            }
        } else if missing {
            // SAFETY: on the replay thread.
            unsafe { (x.c.end_pass)(PN_RG_END_MESH) };
            self.splits += 1;
            if !x.cmd().is_null() {
                self.look(x, host, d);
            }
        }
    }
}

/// One walk of the batch.
#[derive(Clone, Copy, PartialEq)]
enum Walk {
    /// Whether there is a draw for it at all, without the state: most passes have none.
    #[cfg(test)]
    Any,
    /// Lazy single-pass `BATCH_ADD`: defers `state_begins()`/`state_takes()` until a mesh draw is met,
    /// and records the prefix into [`BatchLog`] for `BATCH_TASK` and `BATCH_RUN`.
    AddLazy,
    /// A phase for each draw. The later ones meet the draws of [`BATCH_ADD`] in the same order, and pass over those it did not take.
    #[cfg(test)]
    Phase(c_int),
}

#[derive(Clone, Copy)]
struct StateRec {
    op: u32,
    /// `1` = task/st6, `2` = mesh/st7, `3` = both/shared.
    stage_mask: u8,
    payload: *const c_void,
}

/// Returns the stage mask (`1` = task/st6, `2` = mesh/st7, `3` = both/shared) for a `MEMU_STATE_OPS`
/// record, or `None` if it cannot affect compute-emulated task/mesh draws (`bind_walk.rs`, `vka_memu_draw.inc`).
#[inline]
fn memu_state_stage_mask(r: &Record) -> Option<u8> {
    let stage_to_mask = |stage: i32| match stage {
        6 => Some(STAGE_MASK_TASK),
        7 => Some(STAGE_MASK_MESH),
        _ => None,
    };
    // SAFETY: payload bounds are checked against `r.size` (8-byte header) before every read.
    unsafe {
        match r.op {
            OP_BIND_UBO | OP_BIND_SSBO | OP_BIND_TEX | OP_BIND_SAMP | OP_BIND_IMG => {
                if r.size < 12 {
                    return Some(STAGE_MASK_BOTH);
                }
                let stage = r.payload().cast::<i32>().read_unaligned();
                stage_to_mask(stage)
            }
            OP_BIND_UBO_SMALL => {
                if r.size < 10 {
                    return Some(STAGE_MASK_BOTH);
                }
                let stage = r.payload().cast::<u16>().read_unaligned();
                stage_to_mask(i32::from(stage))
            }
            OP_BIND_TEX1 => {
                if r.size < 12 {
                    return Some(STAGE_MASK_BOTH);
                }
                let stage = r.payload().cast::<i32>().read_unaligned() & !TEX1_NOBASE;
                stage_to_mask(stage)
            }
            OP_PUSH_CONST => {
                if r.size < 10 {
                    return Some(STAGE_MASK_BOTH);
                }
                let compute = r.payload().cast::<u16>().read_unaligned();
                if (compute & 1) != 0 {
                    None
                } else {
                    Some(STAGE_MASK_BOTH)
                }
            }
            OP_BIND_PROGRAM | OP_SET_TEX_POOL | OP_SET_SAMP_POOL => Some(STAGE_MASK_BOTH),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct DrawRec {
    draw: PDraw,
    record: *const u8,
    index: c_int,
    barriers: c_int,
    rc: c_int,
    /// Number of entries in `BatchLog::states` that precede this draw.
    state_end: u32,
}

#[derive(Default)]
struct BatchLog {
    /// `OP_BIND_PROGRAM` payloads met before the first mesh draw during `AddLazy`.
    pre_progs: Vec<*const c_void>,
    /// Non-`OP_BIND_PROGRAM` task/mesh/shared state ops met during `AddLazy`.
    states: Vec<StateRec>,
    draws: Vec<DrawRec>,
    /// True when any recorded state op can affect both task and mesh phases (other than `OP_BIND_PROGRAM`).
    shared_dirty: bool,
}

impl BatchLog {
    fn clear(&mut self) {
        self.pre_progs.clear();
        self.states.clear();
        self.draws.clear();
        self.shared_dirty = false;
    }

    #[inline]
    fn push_pre_prog(&mut self, r: &Record) {
        self.pre_progs.push(r.payload());
    }
}

#[cfg(test)]
thread_local! {
    /// Replay-thread-local cache of `BATCH_ADD` state ops and accepted mesh draws for replaying
    /// `BATCH_TASK` and `BATCH_RUN` without re-decoding the command stream.
    static BATCH_LOG: RefCell<BatchLog> = const {
        RefCell::new(BatchLog {
            pre_progs: Vec::new(),
            states: Vec::new(),
            draws: Vec::new(),
            shared_dirty: false,
        })
    };
}

#[cfg(not(test))]
struct GlobalBatchLog(std::cell::UnsafeCell<BatchLog>);

// SAFETY: `look` runs strictly on the replay thread and never re-enters itself.
#[cfg(not(test))]
unsafe impl Sync for GlobalBatchLog {}

#[cfg(not(test))]
static BATCH_LOG: GlobalBatchLog = GlobalBatchLog(std::cell::UnsafeCell::new(BatchLog {
    pre_progs: Vec::new(),
    states: Vec::new(),
    draws: Vec::new(),
    shared_dirty: false,
}));

/// Takes [`BatchLog`] out of replay-thread storage so callbacks can never trigger a borrow conflict or leak state on panic.
struct BatchLogGuard(BatchLog);

impl BatchLogGuard {
    fn take() -> Self {
        #[cfg(test)]
        let mut log = BATCH_LOG.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
        #[cfg(not(test))]
        // SAFETY: replay-thread-only non-re-entrant access.
        let mut log = unsafe { std::mem::take(&mut *BATCH_LOG.0.get()) };
        log.clear();
        Self(log)
    }
}

impl Drop for BatchLogGuard {
    fn drop(&mut self) {
        let mut log = std::mem::take(&mut self.0);
        log.clear();
        if log.states.capacity() > 4096 {
            log.states.shrink_to(1024);
        }
        if log.pre_progs.capacity() > 4096 {
            log.pre_progs.shrink_to(1024);
        }
        #[cfg(test)]
        BATCH_LOG.with(|cell| *cell.borrow_mut() = log);
        #[cfg(not(test))]
        // SAFETY: replay-thread-only non-re-entrant access.
        unsafe {
            *BATCH_LOG.0.get() = log;
        }
    }
}

// As above.
impl PnVkbMeshHost {
    fn all(&self, phase: c_int) -> c_int {
        // SAFETY: on the replay thread.
        unsafe { (self.batch)(phase, null(), null(), 0, 0, 0) }
    }

    /// Replays `BATCH_TASK` or `BATCH_RUN` from the exact state ops and accepted draws recorded during `BATCH_ADD`.
    /// When `reset_state` is false, `g_memu_st` already holds the initial queue state (untouched by prior phases for this stage).
    fn replay_phase(&self, phase: c_int, log: &BatchLog, reset_state: bool) {
        let want: u8 = match phase {
            BATCH_TASK => STAGE_MASK_TASK,
            BATCH_RUN => STAGE_MASK_MESH,
            _ => STAGE_MASK_BOTH,
        };
        let mut state_at = 0usize;
        if reset_state {
            // SAFETY: on the replay thread.
            unsafe { (self.state_begins)() };
        }
        for dr in &log.draws {
            let end = dr.state_end as usize;
            for st in &log.states[state_at..end] {
                if st.stage_mask & want != 0 {
                    // SAFETY: immutable command-list payload met during `BATCH_ADD`.
                    unsafe { (self.state_takes)(st.op, st.payload) };
                }
            }
            state_at = end;
            let p = (&raw const dr.draw).cast();
            // SAFETY: draw metadata and record pointer met during `BATCH_ADD`.
            if unsafe { (self.batch)(phase, p, dr.record, dr.index, dr.barriers, dr.rc) } == 0 {
                break;
            }
        }
    }

    /// The mesh draws met. When `limit` is `Some(k)`, stops right after processing `k` mesh draws.
    #[cfg(test)]
    fn walk(&self, d: &PnVkbMeshDraw, how: Walk, limit: Option<c_int>) -> c_int {
        self.walk_inner(d, how, limit, None)
    }

    fn walk_inner(
        &self,
        d: &PnVkbMeshDraw,
        how: Walk,
        limit: Option<c_int>,
        mut log: Option<&mut BatchLog>,
    ) -> c_int {
        let crosses = pn_vkb_mesh_crosses();
        let (mut n, mut barriers, mut stop, mut seen_rc) = (0, 0, -1, false);
        #[cfg(test)]
        let is_any = how == Walk::Any;
        #[cfg(not(test))]
        let is_any = false;
        #[cfg(test)]
        let mut started = matches!(how, Walk::Phase(_));
        #[cfg(not(test))]
        let mut started = false;
        if started {
            // SAFETY: on the replay thread.
            unsafe { (self.state_begins)() };
        }
        #[cfg(test)]
        let want: u8 = match how {
            Walk::Phase(BATCH_TASK) => STAGE_MASK_TASK,
            Walk::Phase(BATCH_RUN) => STAGE_MASK_MESH,
            _ => STAGE_MASK_BOTH,
        };
        let mut look = Look::from(self, d);
        while let Some(r) = look.record() {
            if r.op < 64 && (MESH_FAST_PASS_OPS >> r.op) & 1 != 0 && r.size >= 8 {
                look.pass(&r);
                continue;
            }
            if r.op == OP_BARRIER && crosses && r.size >= 8 {
                barriers += 1;
                look.pass(&r);
                continue;
            }
            if r.op == OP_RENDER_COND && r.size >= 8 {
                if !is_any {
                    // SAFETY: `r.size >= 12` covers `PRenderCond::mode`.
                    let mode = if r.size >= 12 {
                        unsafe { r.payload().cast::<i32>().read_unaligned() }
                    } else {
                        0
                    };
                    seen_rc = mode != 2;
                }
                look.pass(&r);
                continue;
            }
            if r.op == OP_SET_RT && r.size as usize >= 8 + size_of::<PSetRt>() {
                if let Some(same) = self.targets_same {
                    // SAFETY: `r.size` covers a full `PSetRt` payload.
                    if unsafe { same(r.payload()) } != 0 {
                        look.pass(&r);
                        continue;
                    }
                }
            }
            stop = if r.op < 64 && (MESH_NON_STOP_OPS >> r.op) & 1 != 0 {
                -1
            } else {
                pn_rg_mesh_stop(r.op)
            };
            if stop >= 0 {
                break;
            }
            if r.size < 8 {
                stop = STOP_OTHER;
                break;
            }
            if r.op == OP_DRAW {
                // `PDraw::prim` is the first `i32` (offset 0); avoid copying 48 bytes for non-mesh draws.
                let prim = if r.size >= 12 {
                    // SAFETY: `r.size >= 12` covers the 8-byte header and `PDraw::prim`.
                    unsafe { r.payload().cast::<i32>().read_unaligned() }
                } else {
                    0
                };
                if prim == PN_VKB_PRIM_MESH {
                    let draw = r.draw();
                    if draw.mdi_cnt == 0 {
                        if n == BATCH {
                            stop = STOP_FULL;
                            break;
                        }
                        let phase = match how {
                            #[cfg(test)]
                            Walk::Any => return 1,
                            Walk::AddLazy => {
                                if !started {
                                    // SAFETY: on the replay thread.
                                    unsafe { (self.state_begins)() };
                                    if let Some(l) = log.as_deref() {
                                        for &payload in &l.pre_progs {
                                            // SAFETY: immutable command-list payload met earlier in this walk.
                                            unsafe { (self.state_takes)(OP_BIND_PROGRAM, payload) };
                                        }
                                    }
                                    started = true;
                                }
                                BATCH_ADD
                            }
                            #[cfg(test)]
                            Walk::Phase(p) => p,
                        };
                        let p = (&raw const draw).cast();
                        // SAFETY: the draw and its record, for the call.
                        if unsafe {
                            (self.batch)(phase, p, r.at, n, barriers, c_int::from(seen_rc))
                        } == 0
                        {
                            stop = STOP_REFUSED;
                            break;
                        }
                        if let Some(l) = log.as_deref_mut() {
                            l.draws.push(DrawRec {
                                draw,
                                record: r.at,
                                index: n,
                                barriers,
                                rc: c_int::from(seen_rc),
                                state_end: l.states.len() as u32,
                            });
                        }
                        n += 1;
                        if limit == Some(n) {
                            break;
                        }
                    }
                }
            } else if r.op < 64
                && (MEMU_STATE_OPS >> r.op) & 1 != 0
                && !is_any
                && let Some(stage_mask) = memu_state_stage_mask(&r)
            {
                if r.op == OP_BIND_PROGRAM && how == Walk::AddLazy {
                    if started {
                        // SAFETY: a state record's payload.
                        unsafe { (self.state_takes)(OP_BIND_PROGRAM, r.payload()) };
                    } else if let Some(l) = log.as_deref_mut() {
                        l.push_pre_prog(&r);
                    }
                } else {
                    let forward = match how {
                        Walk::AddLazy => false,
                        #[cfg(test)]
                        Walk::Any => false,
                        #[cfg(test)]
                        Walk::Phase(_) => (stage_mask & want) != 0,
                    };
                    if started && forward {
                        // SAFETY: a state record's payload.
                        unsafe { (self.state_takes)(r.op, r.payload()) };
                    }
                    if let Some(l) = log.as_deref_mut() {
                        if stage_mask == STAGE_MASK_BOTH {
                            l.shared_dirty = true;
                        }
                        l.states.push(StateRec {
                            op: r.op,
                            stage_mask,
                            payload: r.payload(),
                        });
                    }
                }
            }
            look.pass(&r);
        }
        #[cfg(test)]
        let count_stop = matches!(how, Walk::Phase(BATCH_ADD) | Walk::AddLazy);
        #[cfg(not(test))]
        let count_stop = how == Walk::AddLazy;
        if count_stop && n != 0 && stop >= 0 {
            // SAFETY: the replay's statistics.
            unsafe { (*d.stops)[stop as usize] += 1 };
        }
        n
    }

    fn look(&self, d: &PnVkbMeshDraw) {
        let began = pn_vkb_work_begins();
        // SAFETY: the replay's flag.
        unsafe { *d.covered = true };
        // (also with no mesh draw ahead: a draw of the last batch that the replay passed over is not taken later)
        self.all(BATCH_BEGIN);
        if d.skip {
            pn_vkb_work_ends(PN_VKB_WORK_MEMU, began);
            return;
        }
        let mut guard = BatchLogGuard::take();
        let added = self.walk_inner(d, Walk::AddLazy, None, Some(&mut guard.0));
        if added == 0 {
            pn_vkb_work_ends(PN_VKB_WORK_MEMU, began);
            return;
        }
        let has_task = self.all(BATCH_SETUP) != 0;
        if has_task {
            // `AddLazy` already initialized `g_memu_st` and only mutated program bindings (`bst`/`cprog`/`pown`).
            self.replay_phase(BATCH_TASK, &guard.0, false);
            self.all(BATCH_DISTRIBUTE);
        }
        // Only reset `g_memu_st` if `BATCH_TASK` actually ran and mutated shared pool/push/short-record state.
        self.replay_phase(BATCH_RUN, &guard.0, has_task && guard.0.shared_dirty);
        self.all(BATCH_END);
        pn_vkb_work_ends(PN_VKB_WORK_MEMU, began);
    }

    fn before(&self, x: &Copying<'_>, d: &PnVkbMeshDraw) {
        let last = MESH_SUBMISSION.load(Relaxed);
        // SAFETY: the replay's flag; null or the draw; on the replay thread.
        unsafe {
            if last != d.submission {
                MESH_SUBMISSION.store(d.submission, Relaxed);
                *d.covered = false;
            }
            let is_mesh = d
                .draw
                .cast::<PDraw>()
                .as_ref()
                .is_some_and(|dw| dw.prim == PN_VKB_PRIM_MESH);
            if !is_mesh && *d.covered {
                return;
            }
            let pass_open = (x.p.pass_open)() != 0;
            let missing = || is_mesh && (self.has)(d.record) == 0;
            if !pass_open {
                if !*d.covered || missing() {
                    self.look(d);
                }
            } else if missing() {
                (x.c.end_pass)(PN_RG_END_MESH);
                (self.split)();
                self.look(d);
            }
            // (after the look: a record met twice in one has an entry for each time)
            if is_mesh {
                (self.reached)(d.record);
            }
        }
    }
}

/// Before a draw: looks ahead where a pass is about to open, and ends one for a mesh draw that no look has covered.
///
/// # Safety
///
/// `d` is what its type says; on the replay thread, with a command buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_before_draw(d: *const PnVkbMeshDraw) {
    // SAFETY: as documented.
    let d = unsafe { &*d };
    // Fast-exit hot non-mesh draws before acquiring `copying()` host OnceLocks or `COPIES`.
    // SAFETY: on the replay thread, `d.covered` is valid and `d.draw` is null or a `PDraw`.
    unsafe {
        let is_mesh = d
            .draw
            .cast::<PDraw>()
            .as_ref()
            .is_some_and(|dw| dw.prim == PN_VKB_PRIM_MESH);
        if !is_mesh {
            if d.compute {
                if MESH_SUBMISSION.load(Relaxed) == d.submission && *d.covered {
                    return;
                }
            } else if COPIES_SUBMISSION.load(Relaxed) == d.submission && COPIES_HOLD.load(Relaxed) {
                return;
            }
        }
    }
    let Some(host) = MESHES.get() else {
        return;
    };
    copying(Scale::default(), |x| {
        if d.compute {
            host.before(x, d);
        } else {
            let mut copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
            copies.before(x, host, d);
        }
    });
}

/// Non-indexed quad records converted together before the render pass.
pub const PN_VKB_QUAD_BATCH: usize = 256;

/// Collect distinct indirect quad addresses up to the next possible write.
///
/// # Safety
/// `host` and `draw` describe a live command stream and its return stack as for
/// [`pn_vkb_mesh_before_draw`]. `out` is a writable array of PN_VKB_QUAD_BATCH addresses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_quad_records(
    host: *const PnVkbMeshHost,
    draw: *const PnVkbMeshDraw,
    out: *mut [u64; PN_VKB_QUAD_BATCH],
) -> c_int {
    // SAFETY: the replay owns these records and the output for the duration of the walk.
    let (mut look, out) = unsafe { (Look::from(&*host, &*draw), &mut *out) };
    let mut n = 0;
    while n < out.len() {
        let Some(r) = look.record() else { break };
        if r.size < 8
            || matches!(
                r.op,
                OP_DISPATCH | OP_COPY_B2B | OP_CLEAR_BUF | OP_COPY_T2B | OP_UPDATE_UB
            )
        {
            break;
        }
        if r.op == OP_DRAW {
            let d = r.draw();
            // NVN_DRAW_PRIMITIVE_QUADS, excluding multi-draw counts.
            if d.prim == 7 && d.ind != 0 && d.mdi_cnt == 0 && !out[..n].contains(&d.ind) {
                out[n] = d.ind;
                n += 1;
            }
        }
        look.pass(&r);
    }
    n as c_int
}

/// Something is written that could be an indirect mesh draw's record.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_write() {
    super::quads::written();
    COPIES_HOLD.store(false, Relaxed);
}

/// Where an indirect mesh draw's `{count, 1, 1}` (1D) or `{x, y, z}` (3D) copy is; false: it was not copied.
///
/// # Safety
///
/// `buffer` and `offset` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_arguments_for(
    record: u64,
    instances: i32,
    buffer: *mut u64,
    offset: *mut u64,
) -> bool {
    let copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
    let place = copies.place(record, instances == PN_VKB_MESH_IND_3D);
    if let Some(p) = place {
        // SAFETY: as documented.
        unsafe { (*buffer, *offset) = p };
    }
    place.is_some()
}

/// Where a 1D indirect mesh draw's `{count, 1, 1}` copy is; false: it was not copied.
///
/// # Safety
///
/// `buffer` and `offset` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_arguments(
    record: u64,
    buffer: *mut u64,
    offset: *mut u64,
) -> bool {
    // SAFETY: as documented.
    unsafe { pn_vkb_mesh_arguments_for(record, 1, buffer, offset) }
}

/// Direct mesh draw workgroup counts `{x, y, z}` extracted from `PDraw` (`prim == PN_VKB_PRIM_MESH`, `ind == 0`).
/// Returns `false` when any count is invalid or exceeds `maxg`.
///
/// # Safety
///
/// `draw` must point to a readable `PDraw`, and `out` must be null or point to writable storage for `[u32; 3]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_direct_dims(
    draw: *const c_void,
    maxg: u32,
    out: *mut [u32; 3],
) -> bool {
    // SAFETY: caller guarantees `draw` points to a readable `PDraw`.
    let Some(d) = (unsafe { draw.cast::<PDraw>().as_ref() }) else {
        return false;
    };
    if d.count <= 0 || d.instances < 0 || d.base_instance < 0 || out.is_null() {
        return false;
    }
    let dims = [
        d.count as u32,
        if d.instances > 0 {
            d.instances as u32
        } else {
            1
        },
        if d.base_instance > 0 {
            d.base_instance as u32
        } else {
            1
        },
    ];
    // SAFETY: checked non-null.
    unsafe { out.write(dims) };
    dims[0] <= maxg && dims[1] <= maxg && dims[2] <= maxg
}

/// Bytes to copy from an indirect mesh record into compute mesh emulation's `{COUNT, FIRST}` words:
/// 8 for 1D `{count, first}`, 4 for 3D `{x, y, z}` so `y` is never copied into `VKA_MEMU_R_FIRST`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_memu_copy_bytes(instances: i32) -> u64 {
    if instances == PN_VKB_MESH_IND_3D {
        4
    } else {
        8
    }
}

/// `VkPipelineStageFlagBits` / `VkAccessFlagBits` for `memu_bar(1)`.
const STAGE_DRAW_INDIRECT: u32 = 0x0000_0002;
const STAGE_VERTEX_INPUT: u32 = 0x0000_0004;
const STAGE_VERTEX_SHADER: u32 = 0x0000_0008;
const STAGE_COMPUTE_SHADER: u32 = 0x0000_0800;
const STAGE_TRANSFER: u32 = 0x0000_1000;
const STAGE_ALL_COMMANDS: u32 = 0x0001_0000;
const ACCESS_INDIRECT_COMMAND_READ: u32 = 0x0000_0001;
const ACCESS_INDEX_READ: u32 = 0x0000_0002;
const ACCESS_VERTEX_ATTRIBUTE_READ: u32 = 0x0000_0004;
const ACCESS_SHADER_READ: u32 = 0x0000_0020;
const ACCESS_SHADER_WRITE: u32 = 0x0000_0040;
const ACCESS_TRANSFER_WRITE: u32 = 0x0000_1000;
const ACCESS_MEMORY_READ: u32 = 0x0000_8000;
const ACCESS_MEMORY_WRITE: u32 = 0x0001_0000;

/// Pure stage/access mask selection for the end barrier of a compute-mesh emulation batch (`memu_bar(1)`).
///
/// Returns `(src_stage, src_access, dst_stage, dst_access)`.
/// When `rw` is false and `did_transfer` is false, the batch wrote only the private emulation arena and
/// indirect records, which are consumed by indirect draw commands, index input, and the generated vertex shader.
/// When `rw` is true (any task/mesh shader in the batch binds writable storage memory, `GMEM_LOG`, or an
/// unknown binding kind) or `did_transfer` is true (the batch called `vka_tex_id_view` for a pending image
/// upload or layout transition), keep `ALL_COMMANDS` so later fragment, compute, or transfer work observes writes.
pub fn mesh_end_barrier(rw: bool, did_transfer: bool) -> (u32, u32, u32, u32) {
    let mut src_stage = STAGE_COMPUTE_SHADER;
    let mut src_access = ACCESS_SHADER_WRITE;
    if did_transfer {
        src_stage |= STAGE_TRANSFER;
        src_access |= ACCESS_TRANSFER_WRITE;
    }
    let (dst_stage, dst_access) = if rw || did_transfer {
        (STAGE_ALL_COMMANDS, ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE)
    } else {
        (
            STAGE_DRAW_INDIRECT | STAGE_VERTEX_INPUT | STAGE_VERTEX_SHADER,
            ACCESS_INDIRECT_COMMAND_READ
                | ACCESS_INDEX_READ
                | ACCESS_VERTEX_ATTRIBUTE_READ
                | ACCESS_SHADER_READ,
        )
    };
    (src_stage, src_access, dst_stage, dst_access)
}

/// `DMSH_VK_KIND_*` and `DMSH_VK_BF_*` constants not yet exported by `rt_pso::module::library`.
const KIND_TEX: u8 = 8;
const KIND_TBUF: u8 = 9;
const KIND_TEX_C2A: u8 = 16;
const KIND_TEX_POOL: u8 = 18;
const BF_ATOMIC: u8 = 2;

/// Classifies a task/mesh shader binding (`DMSH_VK_KIND_*`, `DMSH_VK_BF_*`):
/// - bit 0 (`1`): not hoistable past an intra-pass game barrier (writes memory or samples texture/image/tbuf)
/// - bit 1 (`2`): writes memory (`memu_bar(1)` must keep `VK_PIPELINE_STAGE_ALL_COMMANDS_BIT`)
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_bind_flags(kind: u8, flags: u8) -> u8 {
    use rt_pso::module::library::{
        GMEM_LOG, IMG, IMG_UBO, RW, SBUF, SBUF_UBO, TEX_DYN, TEX_UBO, UNKNOWN,
    };
    let writes = flags & (RW | BF_ATOMIC) != 0;
    match kind {
        SBUF | SBUF_UBO => {
            if writes {
                3
            } else {
                0
            }
        }
        IMG | IMG_UBO | KIND_TBUF => {
            if writes {
                3
            } else {
                1
            }
        }
        KIND_TEX | TEX_UBO | KIND_TEX_C2A | KIND_TEX_POOL | TEX_DYN => 1,
        GMEM_LOG | UNKNOWN => 3,
        _ => 0,
    }
}

/// Pure stage/access mask selection for compute-mesh emulation barriers (`memu_bar(mode)`).
///
/// - `kind == 0`: between compute-mesh steps (setup/task/distribute/mesh dispatches)
/// - `kind == 1`: end of batch (delegates to [`mesh_end_barrier`])
/// - `kind == 2`: `MEMU_SETUP` before `memu_helper(0)`; scoped waits on prior transfer/compute writes
///   consumed by the setup compute shader, unscoped keeps a full `ALL_COMMANDS` barrier
/// - any other `kind`: fail-closed to a full `ALL_COMMANDS` barrier
pub fn mesh_barrier(kind: u32, rw: bool, did_transfer: bool, scoped: bool) -> (u32, u32, u32, u32) {
    match kind {
        0 => (
            STAGE_COMPUTE_SHADER,
            ACCESS_SHADER_WRITE,
            STAGE_COMPUTE_SHADER | STAGE_DRAW_INDIRECT,
            ACCESS_SHADER_READ | ACCESS_SHADER_WRITE | ACCESS_INDIRECT_COMMAND_READ,
        ),
        1 => mesh_end_barrier(rw, did_transfer),
        2 if scoped => (
            STAGE_TRANSFER | STAGE_COMPUTE_SHADER,
            ACCESS_TRANSFER_WRITE | ACCESS_SHADER_WRITE,
            STAGE_COMPUTE_SHADER,
            ACCESS_SHADER_READ | ACCESS_SHADER_WRITE,
        ),
        _ => (
            STAGE_ALL_COMMANDS,
            ACCESS_MEMORY_WRITE,
            STAGE_ALL_COMMANDS,
            ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE,
        ),
    }
}

unsafe fn write_barrier_masks(
    masks: (u32, u32, u32, u32),
    src_stage: *mut u32,
    src_access: *mut u32,
    dst_stage: *mut u32,
    dst_access: *mut u32,
) {
    let (ss, sa, ds, da) = masks;
    // SAFETY: caller guarantees each non-null pointer is writable for one `u32`.
    unsafe {
        if !src_stage.is_null() {
            src_stage.write(ss);
        }
        if !src_access.is_null() {
            src_access.write(sa);
        }
        if !dst_stage.is_null() {
            dst_stage.write(ds);
        }
        if !dst_access.is_null() {
            dst_access.write(da);
        }
    }
}

/// Fills the Vulkan pipeline barrier stage and access masks for a compute-mesh emulation barrier (`memu_bar(mode)`).
///
/// # Safety
///
/// Each non-null output pointer must be valid and writable for one `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_barrier(
    kind: u32,
    rw: bool,
    did_transfer: bool,
    scoped: bool,
    src_stage: *mut u32,
    src_access: *mut u32,
    dst_stage: *mut u32,
    dst_access: *mut u32,
) {
    // SAFETY: as documented.
    unsafe {
        write_barrier_masks(
            mesh_barrier(kind, rw, did_transfer, scoped),
            src_stage,
            src_access,
            dst_stage,
            dst_access,
        );
    }
}

/// Fills the Vulkan pipeline barrier stage and access masks for the end of a compute-mesh emulation batch (`memu_bar(1)`).
///
/// # Safety
///
/// Each non-null output pointer must be valid and writable for one `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_end_barrier(
    rw: bool,
    did_transfer: bool,
    src_stage: *mut u32,
    src_access: *mut u32,
    dst_stage: *mut u32,
    dst_access: *mut u32,
) {
    // SAFETY: as documented.
    unsafe {
        write_barrier_masks(
            mesh_end_barrier(rw, did_transfer),
            src_stage,
            src_access,
            dst_stage,
            dst_access,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::PnVkbExecHost;
    use crate::exec::clears::PnVkbClearHost;
    use crate::exec::copies::{PnVkbCopyHost, PnVkbScratch};
    use crate::exec::vk::{Device, Handle};
    use std::cell::RefCell;

    #[test]
    fn direct_dims_and_memu_copy_bytes() {
        let mut g = [0u32; 3];
        let mk = |count, instances, base_instance| PDraw {
            prim: PN_VKB_PRIM_MESH,
            first: 0,
            count,
            instances,
            base_instance,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        };
        // SAFETY: `g` and `d` are valid storage.
        unsafe {
            let d = mk(5, 1, 0);
            assert!(pn_vkb_mesh_direct_dims((&raw const d).cast(), 64, &mut g));
            assert_eq!(g, [5, 1, 1]);
            let d = mk(7, 3, 2);
            assert!(pn_vkb_mesh_direct_dims((&raw const d).cast(), 64, &mut g));
            assert_eq!(g, [7, 3, 2]);
            assert!(!pn_vkb_mesh_direct_dims((&raw const d).cast(), 6, &mut g));
            assert_eq!(g, [7, 3, 2]);
            let d = mk(0, 1, 0);
            assert!(!pn_vkb_mesh_direct_dims((&raw const d).cast(), 64, &mut g));
            let d = mk(4, -1, 0);
            assert!(!pn_vkb_mesh_direct_dims((&raw const d).cast(), 64, &mut g));
            let d = mk(4, 1, -1);
            assert!(!pn_vkb_mesh_direct_dims((&raw const d).cast(), 64, &mut g));
            let d = mk(4, 1, 0);
            assert!(!pn_vkb_mesh_direct_dims(
                (&raw const d).cast(),
                64,
                std::ptr::null_mut()
            ));
            assert!(!pn_vkb_mesh_direct_dims(std::ptr::null(), 64, &mut g));
        }
        assert_eq!(pn_vkb_mesh_memu_copy_bytes(1), 8);
        assert_eq!(pn_vkb_mesh_memu_copy_bytes(0), 8);
        assert_eq!(pn_vkb_mesh_memu_copy_bytes(PN_VKB_MESH_IND_3D), 4);
    }

    #[test]
    fn mesh_end_barrier_scopes_by_rw_and_transfer() {
        let narrow_dst_stage = STAGE_DRAW_INDIRECT | STAGE_VERTEX_INPUT | STAGE_VERTEX_SHADER;
        let narrow_dst_access = ACCESS_INDIRECT_COMMAND_READ
            | ACCESS_INDEX_READ
            | ACCESS_VERTEX_ATTRIBUTE_READ
            | ACCESS_SHADER_READ;
        assert_eq!(
            mesh_end_barrier(false, false),
            (
                STAGE_COMPUTE_SHADER,
                ACCESS_SHADER_WRITE,
                narrow_dst_stage,
                narrow_dst_access
            )
        );
        assert_eq!(
            mesh_end_barrier(true, false),
            (
                STAGE_COMPUTE_SHADER,
                ACCESS_SHADER_WRITE,
                STAGE_ALL_COMMANDS,
                ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE
            )
        );
        assert_eq!(
            mesh_end_barrier(false, true),
            (
                STAGE_COMPUTE_SHADER | STAGE_TRANSFER,
                ACCESS_SHADER_WRITE | ACCESS_TRANSFER_WRITE,
                STAGE_ALL_COMMANDS,
                ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE
            )
        );
        assert_eq!(
            mesh_end_barrier(true, true),
            (
                STAGE_COMPUTE_SHADER | STAGE_TRANSFER,
                ACCESS_SHADER_WRITE | ACCESS_TRANSFER_WRITE,
                STAGE_ALL_COMMANDS,
                ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE
            )
        );
        let (mut ss, mut sa, mut ds, mut da) = (0, 0, 0, 0);
        // SAFETY: local `u32` variables are valid and writable; null checks are exercised too.
        unsafe {
            pn_vkb_mesh_end_barrier(false, false, &mut ss, &mut sa, &mut ds, &mut da);
            assert_eq!(
                (ss, sa, ds, da),
                (
                    STAGE_COMPUTE_SHADER,
                    ACCESS_SHADER_WRITE,
                    narrow_dst_stage,
                    narrow_dst_access
                )
            );
            pn_vkb_mesh_end_barrier(
                true,
                true,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }

    #[test]
    fn mesh_barrier_covers_all_kinds_and_null_pointers() {
        let step_masks = (
            STAGE_COMPUTE_SHADER,
            ACCESS_SHADER_WRITE,
            STAGE_COMPUTE_SHADER | STAGE_DRAW_INDIRECT,
            ACCESS_SHADER_READ | ACCESS_SHADER_WRITE | ACCESS_INDIRECT_COMMAND_READ,
        );
        let setup_scoped = (
            STAGE_TRANSFER | STAGE_COMPUTE_SHADER,
            ACCESS_TRANSFER_WRITE | ACCESS_SHADER_WRITE,
            STAGE_COMPUTE_SHADER,
            ACCESS_SHADER_READ | ACCESS_SHADER_WRITE,
        );
        let full = (
            STAGE_ALL_COMMANDS,
            ACCESS_MEMORY_WRITE,
            STAGE_ALL_COMMANDS,
            ACCESS_MEMORY_READ | ACCESS_MEMORY_WRITE,
        );
        for rw in [false, true] {
            for xfer in [false, true] {
                for scoped in [false, true] {
                    assert_eq!(mesh_barrier(0, rw, xfer, scoped), step_masks);
                    assert_eq!(
                        mesh_barrier(1, rw, xfer, scoped),
                        mesh_end_barrier(rw, xfer)
                    );
                    assert_eq!(
                        mesh_barrier(2, rw, xfer, scoped),
                        if scoped { setup_scoped } else { full }
                    );
                    assert_eq!(mesh_barrier(99, rw, xfer, scoped), full);
                }
            }
        }
        let (mut ss, mut sa, mut ds, mut da) = (0, 0, 0, 0);
        // SAFETY: local `u32` variables are valid and writable; null checks are exercised too.
        unsafe {
            pn_vkb_mesh_barrier(2, false, false, true, &mut ss, &mut sa, &mut ds, &mut da);
            assert_eq!((ss, sa, ds, da), setup_scoped);
            pn_vkb_mesh_barrier(2, false, false, false, &mut ss, &mut sa, &mut ds, &mut da);
            assert_eq!((ss, sa, ds, da), full);
            pn_vkb_mesh_barrier(
                99,
                true,
                true,
                true,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }

    #[test]
    fn mesh_bind_flags_classifies_all_kinds() {
        use rt_pso::module::library::{
            CBUF, DRVCB, GMEM_LOG, IMG, IMG_UBO, RW, SBUF, SBUF_UBO, TEX_DYN, TEX_UBO, UNKNOWN,
        };
        const GMEM_MAP: u8 = 20;
        assert_eq!(pn_vkb_mesh_bind_flags(CBUF, 0), 0);
        assert_eq!(pn_vkb_mesh_bind_flags(DRVCB, 0), 0);
        assert_eq!(pn_vkb_mesh_bind_flags(GMEM_MAP, 0), 0);
        assert_eq!(pn_vkb_mesh_bind_flags(SBUF, 0), 0);
        assert_eq!(pn_vkb_mesh_bind_flags(SBUF_UBO, 0), 0);
        assert_eq!(pn_vkb_mesh_bind_flags(SBUF, RW), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(SBUF_UBO, BF_ATOMIC), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(IMG, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(IMG, RW), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(IMG_UBO, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(IMG_UBO, BF_ATOMIC), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(KIND_TBUF, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(KIND_TBUF, RW), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(KIND_TEX, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(TEX_UBO, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(KIND_TEX_C2A, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(KIND_TEX_POOL, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(TEX_DYN, 0), 1);
        assert_eq!(pn_vkb_mesh_bind_flags(GMEM_LOG, 0), 3);
        assert_eq!(pn_vkb_mesh_bind_flags(UNKNOWN, 0), 3);
    }

    thread_local! {
        static TRACE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn stub_cmd() -> Handle {
        std::ptr::without_provenance_mut(0x10)
    }
    unsafe extern "C" fn stub_log(_: *const std::ffi::c_char) {}
    unsafe extern "C" fn stub_red(msg: *const std::ffi::c_char) {
        // SAFETY: valid NUL-terminated string.
        let s = unsafe { CStr::from_ptr(msg) }
            .to_string_lossy()
            .into_owned();
        TRACE.with(|t| t.borrow_mut().push(format!("red:{s}")));
    }
    unsafe extern "C" fn stub_red_repeat() -> c_int {
        1
    }
    unsafe extern "C" fn stub_barrier(_: Handle, _: *const std::ffi::c_char, _: c_int) {}
    unsafe extern "C" fn stub_gpu_run(
        addr: u64,
        len: u64,
        buffer: *mut u64,
        offset: *mut u64,
    ) -> u64 {
        // SAFETY: valid output pointers.
        unsafe {
            *buffer = 0x500;
            *offset = addr;
        }
        len
    }
    unsafe extern "C" fn stub_scratch(_: u64, _: u64, out: *mut PnVkbScratch) -> c_int {
        // SAFETY: valid output pointer.
        unsafe {
            *out = PnVkbScratch {
                buffer: 0x900,
                bytes: std::ptr::null_mut(),
                offset: 0x40,
            };
        }
        1
    }
    unsafe extern "C" fn stub_copy_buffer(
        _: Handle,
        src: u64,
        dst: u64,
        count: u32,
        regions: *const crate::texture::vk::BufferCopy,
    ) {
        assert_eq!(count, 1);
        // SAFETY: `count == 1`.
        let r = unsafe { &*regions };
        TRACE.with(|t| {
            t.borrow_mut().push(format!(
                "copy:{src:#x}+{}->{dst:#x}+{}:{}",
                r.from, r.to, r.size
            ))
        });
    }
    unsafe extern "C" fn stub_fill_buffer(_: Handle, dst: u64, off: u64, size: u64, val: u32) {
        TRACE.with(|t| {
            t.borrow_mut()
                .push(format!("fill:{dst:#x}+{off}:{size}={val}"))
        });
    }
    unsafe extern "C" fn stub_read(addr: u64, out: *mut c_void, bytes: usize) -> c_int {
        // Return {count=4, first=9} for 0x1000 so 1D logs once and 3D must not.
        if bytes == 8 && addr == 0x1000 {
            // SAFETY: caller provides 8 bytes.
            unsafe { out.cast::<[u32; 2]>().write([4, 9]) };
            return 1;
        }
        0
    }
    unsafe extern "C" fn stub_no_rec(_: *const u8) -> c_int {
        0
    }
    unsafe extern "C" fn stub_noop() {}
    unsafe extern "C" fn stub_state_takes(_: u32, _: *const c_void) {}
    unsafe extern "C" fn stub_batch(
        _: c_int,
        _: *const c_void,
        _: *const u8,
        _: c_int,
        _: c_int,
        _: c_int,
    ) -> c_int {
        1
    }
    unsafe extern "C" fn stub_has(_: *const u8) -> c_int {
        0
    }
    unsafe extern "C" fn stub_reached(_: *const u8) {}

    extern "C" fn stub_cfg() -> *const rt_config::PnEngineConfig {
        std::ptr::null()
    }
    extern "C" fn stub_live() -> *mut rt_config::PnLiveControls {
        std::ptr::null_mut()
    }
    extern "C" fn stub_u64() -> u64 {
        0
    }
    extern "C" fn stub_bool() -> bool {
        false
    }
    extern "C" fn stub_cint() -> c_int {
        0
    }
    extern "C" fn stub_done(_: c_int) {}
    extern "C" fn stub_span(_: u64, _: u64) {}
    extern "C" fn stub_shadow_done(_: u64) {}
    extern "C" fn stub_report_times(_: *mut u32) -> *const std::ffi::c_char {
        std::ptr::null()
    }
    unsafe extern "C" fn stub_store(_: u64, _: *const c_void, _: usize) {}
    unsafe extern "C" fn stub_event(_: *const crate::diag::PnVkbEffect) {}
    unsafe extern "C" fn stub_end_pass(_: u32) {}
    unsafe extern "C" fn stub_in_pass(_: *const crate::exec::clears::PnVkbClear) -> c_int {
        0
    }
    unsafe extern "C" fn stub_img(
        _: *const rt_ir::objects::PnNvnTexture,
        _: Handle,
    ) -> *mut rt_texture::image::PnTexImg {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn stub_img_copy(
        _: *const rt_ir::objects::PnNvnTexture,
        _: Handle,
        _: c_int,
    ) -> *mut rt_texture::image::PnTexImg {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn stub_own(_: *mut rt_texture::image::PnTexImg, _: Handle) {}
    unsafe extern "C" fn stub_view(
        _: *mut rt_texture::image::PnTexImg,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
    ) -> u64 {
        0
    }
    unsafe extern "C" fn stub_written(
        _: *mut rt_texture::image::PnTexImg,
        _: *const std::ffi::c_char,
        _: c_int,
    ) {
    }
    unsafe extern "C" fn stub_as_target(_: *mut rt_texture::image::PnTexImg, _: bool) {}
    unsafe extern "C" fn stub_barrier_from(
        _: Handle,
        _: u32,
        _: u32,
        _: *const std::ffi::c_char,
        _: c_int,
    ) {
    }
    unsafe extern "C" fn stub_clear_only(_: Handle, _: *const rt_texture::image::PnTexImg) {}
    unsafe extern "C" fn stub_clear_end(
        _: Handle,
        _: u32,
        _: u32,
        _: *const rt_texture::image::PnTexImg,
    ) {
    }
    unsafe extern "C" fn stub_gpu_copies(_: u64, _: u64, _: u64) {}
    unsafe extern "C" fn stub_gpu_fills(_: u64, _: u64, _: u32) {}
    unsafe extern "C" fn stub_gpu_updates(_: u64, _: u64, _: *const c_void) {}
    unsafe extern "C" fn stub_gpu_writes(_: u64, _: u64) {}
    unsafe extern "C" fn stub_read_addr(_: u64, _: u64, _: *mut c_void) -> c_int {
        0
    }
    unsafe extern "C" fn stub_shadow(_: u64, _: u64) {}
    unsafe extern "C" fn stub_make_plain(
        _: *mut rt_texture::image::PnTexImg,
        _: Handle,
        _: *const std::ffi::c_char,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn stub_unscale(
        _: *mut rt_texture::image::PnTexImg,
        _: Handle,
        _: u32,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn stub_scale(_: *mut rt_texture::image::PnTexImg, _: Handle) -> c_int {
        0
    }
    unsafe extern "C" fn stub_complete(_: *mut rt_texture::image::PnTexImg, _: c_int, _: Handle) {}
    unsafe extern "C" fn stub_mirror(
        _: Handle,
        _: *const rt_texture::image::PnTexImg,
        _: *const rt_ir::objects::PnNvnTexture,
        _: u32,
        _: u32,
        _: *const [i32; 6],
        _: u64,
        _: u64,
        _: usize,
        _: usize,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn stub_mirror_copy(
        _: *const c_void,
        _: *mut rt_texture::image::PnTexImg,
        _: *mut rt_texture::image::PnTexImg,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn stub_written_part(
        _: *mut rt_texture::image::PnTexImg,
        _: u32,
        _: u32,
        _: u32,
        _: *const crate::facts::PnVkbRect,
        _: *const std::ffi::c_char,
        _: c_int,
    ) {
    }
    unsafe extern "C" fn stub_lay_out(_: Handle, _: u64) {}
    unsafe extern "C" fn stub_decode(
        _: c_int,
        _: u32,
        _: u32,
        _: *const u8,
        _: usize,
        _: *mut u8,
        _: usize,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn stub_pass_open() -> c_int {
        0
    }

    fn copy_fixture() -> (PnVkbExecHost, PnVkbClearHost, PnVkbCopyHost, Device) {
        let exec = PnVkbExecHost {
            cfg: stub_cfg,
            live: stub_live,
            log: stub_log,
            red: stub_red,
            red_repeat: stub_red_repeat,
            now: stub_u64,
            guest_now: stub_u64,
            store: stub_store,
            event: stub_event,
            zero_counters: stub_bool,
            report_times: stub_report_times,
            floor_done: stub_done,
            floor_span: stub_span,
            sync_log: stub_bool,
            shadow_on: stub_cint,
            shadow_done: stub_shadow_done,
        };
        let clear = PnVkbClearHost {
            cmd: stub_cmd,
            end_pass: stub_end_pass,
            prepare: stub_noop,
            rescale: stub_pass_open,
            in_pass: stub_in_pass,
            image: stub_img,
            own: stub_own,
            view: stub_view,
            written: stub_written,
            operation: stub_noop,
            as_target: stub_as_target,
            barrier: stub_barrier,
            barrier_from: stub_barrier_from,
            clear_only: stub_clear_only,
            clear_end: stub_clear_end,
            pipeline_changed: stub_noop,
        };
        let copy_host = PnVkbCopyHost {
            gpu_run: stub_gpu_run,
            scratch: stub_scratch,
            gpu_copies: stub_gpu_copies,
            gpu_fills: stub_gpu_fills,
            gpu_updates: stub_gpu_updates,
            gpu_writes: stub_gpu_writes,
            read_as_gpu: stub_read_addr,
            read_now: stub_read_addr,
            shadow_reads: stub_shadow,
            shadow_writes: stub_shadow,
            image: stub_img_copy,
            make_plain: stub_make_plain,
            unscale: stub_unscale,
            scale: stub_scale,
            complete: stub_complete,
            mirror: stub_mirror,
            mirror_copy: stub_mirror_copy,
            written_part: stub_written_part,
            lay_out: stub_lay_out,
            decode: stub_decode,
            pass_open: stub_pass_open,
            flush_updates: stub_noop,
            submit_and_wait: stub_pass_open,
            decoded: std::ptr::null(),
        };
        let mut dev = Device {
            // SAFETY: all fields are integers, raw pointers, or Option<fn>; only copy_buffer/fill_buffer are invoked.
            ..unsafe { std::mem::zeroed::<Device>() }
        };
        dev.fns.copy_buffer = Some(stub_copy_buffer);
        dev.fns.fill_buffer = Some(stub_fill_buffer);
        (exec, clear, copy_host, dev)
    }

    #[test]
    fn buffer_notes_follow_recording_and_stop_at_a_placement_gap() {
        unsafe extern "C" fn placed(addr: u64, n: u64, buf: *mut u64, off: *mut u64) -> u64 {
            // SAFETY: the host receives writable placement outputs.
            unsafe { stub_gpu_run(addr, n.min(12u64.saturating_sub(addr)), buf, off) }
        }
        unsafe extern "C" fn copied(from: u64, to: u64, n: u64) {
            TRACE.with(|t| t.borrow_mut().push(format!("copied {from} {to} {n}")));
        }
        unsafe extern "C" fn filled(to: u64, n: u64, _: u32) {
            TRACE.with(|t| t.borrow_mut().push(format!("filled {to} {n}")));
        }
        unsafe extern "C" fn updated(to: u64, n: u64, _: *const c_void) {
            TRACE.with(|t| t.borrow_mut().push(format!("updated {to} {n}")));
        }
        unsafe extern "C" fn shadow(to: u64, n: u64) {
            TRACE.with(|t| t.borrow_mut().push(format!("shadow {to} {n}")));
        }
        unsafe extern "C" fn fail(_: u64, _: u64, _: *mut PnVkbScratch) -> c_int {
            0
        }
        let (exec, clear, mut host, dev) = copy_fixture();
        host.gpu_run = placed;
        host.gpu_copies = copied;
        host.gpu_fills = filled;
        host.gpu_updates = updated;
        host.shadow_reads = shadow;
        host.shadow_writes = shadow;
        host.scratch = fail;
        TRACE.with(|t| t.borrow_mut().clear());
        let ctx = Copying {
            h: &exec,
            c: &clear,
            p: &host,
            d: &dev,
            t: Scale::default(),
        };
        ctx.update(&[1; 8], 8);
        ctx.fill(1, 8, 3);
        ctx.fill(8, 8, 3);
        ctx.buffers(0, 8, 8);
        ctx.buffers(12, 0, 4);
        let mut events = TRACE.with(|t| t.borrow().clone());
        events.retain(|event| !event.starts_with("red:"));
        assert_eq!(
            events,
            [
                "fill:0x500+8:4=3",
                "filled 8 4",
                "shadow 8 4",
                "copy:0x500+0->0x500+8:4",
                "copied 0 8 4",
                "shadow 0 4",
                "shadow 8 4",
            ]
        );
    }

    #[test]
    fn copy_separates_1d_and_3d_indirect_records() {
        TRACE.with(|t| t.borrow_mut().clear());
        let (exec, clear, copy_host, dev) = copy_fixture();
        let ctx = Copying {
            h: &exec,
            c: &clear,
            p: &copy_host,
            d: &dev,
            t: Scale::default(),
        };
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: stub_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: None,
        };
        let mut copies = Copies {
            made: Vec::new(),
            submission: 1,
            copies: 0,
            copies_3d: 0,
            looks: 1,
            splits: 0,
        };
        COPIES_HOLD.store(true, Relaxed);
        copies.copy(&ctx, &host, &[(0x1000, true), (0x1000, false)]);
        assert_eq!(copies.place(0x1000, true), Some((0x900, 0x40)));
        assert_eq!(copies.place(0x1000, false), Some((0x900, 0x50)));
        assert_eq!(copies.copies, 2);
        assert_eq!(copies.copies_3d, 1);
        let trace = TRACE.with(|t| t.borrow().clone());
        assert_eq!(trace[0], "copy:0x500+4096->0x900+64:12");
        assert_eq!(trace[1], "copy:0x500+4096->0x900+80:4");
        assert_eq!(trace[2], "fill:0x900+84:8=1");
        assert!(
            trace
                .iter()
                .any(|l| l.starts_with("red:") && l.contains("first workgroup 9"))
        );
        assert_eq!(trace.iter().filter(|l| l.starts_with("red:")).count(), 1);
    }

    thread_local! {
        static WALK_CALLS: RefCell<Vec<(c_int, c_int, c_int)>> = const { RefCell::new(Vec::new()) };
        static WALK_REFUSE_RC: RefCell<Option<c_int>> = const { RefCell::new(None) };
        static WALK_SAME_RT: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn walk_batch(
        phase: c_int,
        _: *const c_void,
        _: *const u8,
        idx: c_int,
        bars: c_int,
        rc: c_int,
    ) -> c_int {
        if phase == BATCH_ADD {
            WALK_CALLS.with(|c| c.borrow_mut().push((idx, bars, rc)));
            if let Some(refuse_at) = WALK_REFUSE_RC.with(|r| *r.borrow()) {
                if rc != 0 && idx == refuse_at {
                    return 0;
                }
            }
        }
        1
    }

    unsafe extern "C" fn walk_targets_same(payload: *const c_void) -> c_int {
        // SAFETY: test builds full `PSetRt` payloads.
        let rt = unsafe { payload.cast::<PSetRt>().read_unaligned() };
        WALK_SAME_RT.with(|s| s.borrow_mut().push(rt.depth));
        c_int::from(rt.depth == 0xAA)
    }

    fn push_rec<T: Copy>(buf: &mut Vec<u8>, op: u32, payload: &T) {
        let size = (8 + size_of::<T>()) as u32;
        buf.extend_from_slice(&op.to_ne_bytes());
        buf.extend_from_slice(&size.to_ne_bytes());
        // SAFETY: plain repr(C) test payloads.
        let bytes = unsafe {
            std::slice::from_raw_parts((payload as *const T).cast::<u8>(), size_of::<T>())
        };
        buf.extend_from_slice(bytes);
    }

    fn mesh_draw_rec(count: i32) -> PDraw {
        PDraw {
            prim: PN_VKB_PRIM_MESH,
            first: 0,
            count,
            instances: 1,
            base_instance: 0,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        }
    }

    fn set_rt_rec(depth: u64) -> PSetRt {
        // SAFETY: plain data, zeroed.
        let mut rt: PSetRt = unsafe { std::mem::zeroed() };
        rt.depth = depth;
        rt
    }

    #[test]
    fn quad_records_deduplicate_and_stop_at_writes() {
        let mut stream = Vec::new();
        let mut q = mesh_draw_rec(1);
        q.prim = 7;
        for ind in [0, 16, 16, 32] {
            q.ind = ind;
            push_rec(&mut stream, OP_DRAW, &q);
        }
        q.ind = 48;
        q.mdi_cnt = 64;
        push_rec(&mut stream, OP_DRAW, &q);
        push_rec(&mut stream, OP_DISPATCH, &0u64);
        q.mdi_cnt = 0;
        push_rec(&mut stream, OP_DRAW, &q);
        push_rec(&mut stream, OP_END, &0u64);
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: walk_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: Some(walk_targets_same),
        };
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        let mut out = [0; PN_VKB_QUAD_BATCH];
        // SAFETY: the stream and the return stack stay valid for this walk.
        let n = unsafe { pn_vkb_quad_records(&host, &d, &mut out) };
        assert_eq!(&out[..n as usize], &[16, 32]);
    }

    #[test]
    fn walk_crosses_render_cond_and_stops_on_refused_rw_draw() {
        let mut stream = Vec::new();
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(1));
        push_rec(
            &mut stream,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 0,
                pad: 0,
                addr: 0x1000,
            },
        );
        push_rec(&mut stream, OP_BARRIER, &0i32);
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(2));
        push_rec(
            &mut stream,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 2,
                pad: 0,
                addr: 0,
            },
        );
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(3));
        push_rec(
            &mut stream,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 3,
                pad: 0,
                addr: 0,
            },
        );
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(4));
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());

        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: walk_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: Some(walk_targets_same),
        };
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        // RO draws cross mode=0, mode=2 resets rc to 0, mode=3 sets rc=1; bars stay independent.
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_REFUSE_RC.with(|r| *r.borrow_mut() = None);
        assert_eq!(host.walk(&d, Walk::Phase(BATCH_ADD), None), 4);
        assert_eq!(
            WALK_CALLS.with(|c| c.borrow().clone()),
            vec![(0, 0, 0), (1, 1, 1), (2, 1, 0), (3, 1, 1)]
        );
        assert_eq!(stops, [0; 10]);

        // RW draw under rc=1 is refused and records STOP_REFUSED (index 9).
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_REFUSE_RC.with(|r| *r.borrow_mut() = Some(1));
        assert_eq!(host.walk(&d, Walk::Phase(BATCH_ADD), None), 1);
        assert_eq!(
            WALK_CALLS.with(|c| c.borrow().clone()),
            vec![(0, 0, 0), (1, 1, 1)]
        );
        assert_eq!(stops[STOP_REFUSED as usize], 1);
    }

    #[test]
    fn walk_crosses_same_target_set_rt_only_when_callback_approves() {
        let mut stream = Vec::new();
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(1));
        push_rec(
            &mut stream,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 1,
                pad: 0,
                addr: 0x2000,
            },
        );
        push_rec(&mut stream, OP_SET_RT, &set_rt_rec(0xAA));
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(2));
        push_rec(&mut stream, OP_SET_RT, &set_rt_rec(0xBB));
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(3));
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());

        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        // With callback: crosses 0xAA (preserving seen_rc=1), stops at 0xBB (stop 2).
        let host_with = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: walk_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: Some(walk_targets_same),
        };
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_REFUSE_RC.with(|r| *r.borrow_mut() = None);
        WALK_SAME_RT.with(|s| s.borrow_mut().clear());
        assert_eq!(host_with.walk(&d, Walk::Phase(BATCH_ADD), None), 2);
        assert_eq!(
            WALK_CALLS.with(|c| c.borrow().clone()),
            vec![(0, 0, 0), (1, 0, 1)]
        );
        assert_eq!(WALK_SAME_RT.with(|s| s.borrow().clone()), vec![0xAA, 0xBB]);
        assert_eq!(stops[2], 1);

        // Without callback: stops at the first OP_SET_RT (0xAA).
        stops = [0u64; 10];
        let host_without = PnVkbMeshHost {
            targets_same: None,
            ..host_with
        };
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_SAME_RT.with(|s| s.borrow_mut().clear());
        assert_eq!(host_without.walk(&d, Walk::Phase(BATCH_ADD), None), 1);
        assert_eq!(WALK_CALLS.with(|c| c.borrow().clone()), vec![(0, 0, 0)]);
        assert!(WALK_SAME_RT.with(|s| s.borrow().is_empty()));
        assert_eq!(stops[2], 1);

        // Short OP_SET_RT never invokes targets_same and stops at 2.
        let mut short_stream = Vec::new();
        push_rec(&mut short_stream, OP_DRAW, &mesh_draw_rec(1));
        short_stream.extend_from_slice(&OP_SET_RT.to_ne_bytes());
        short_stream.extend_from_slice(&12u32.to_ne_bytes());
        short_stream.extend_from_slice(&0u32.to_ne_bytes());
        short_stream.extend_from_slice(&OP_END.to_ne_bytes());
        short_stream.extend_from_slice(&8u32.to_ne_bytes());
        stops = [0u64; 10];
        let d_short = PnVkbMeshDraw {
            record: short_stream.as_ptr(),
            stops: &mut stops,
            ..d
        };
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_SAME_RT.with(|s| s.borrow_mut().clear());
        assert_eq!(host_with.walk(&d_short, Walk::Phase(BATCH_ADD), None), 1);
        assert!(WALK_SAME_RT.with(|s| s.borrow().is_empty()));
        assert_eq!(stops[2], 1);
    }

    #[test]
    fn walk_records_duplicate_op_call_meetings_across_render_cond() {
        let mut callee = Vec::new();
        push_rec(&mut callee, OP_DRAW, &mesh_draw_rec(7));
        callee.extend_from_slice(&OP_END.to_ne_bytes());
        callee.extend_from_slice(&8u32.to_ne_bytes());
        let target = callee.as_ptr() as u64;

        let mut main = Vec::new();
        push_rec(
            &mut main,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 0,
                pad: 0,
                addr: 0x3000,
            },
        );
        push_rec(&mut main, OP_CALL, &target);
        push_rec(
            &mut main,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 2,
                pad: 0,
                addr: 0,
            },
        );
        push_rec(&mut main, OP_CALL, &target);
        main.extend_from_slice(&OP_END.to_ne_bytes());
        main.extend_from_slice(&8u32.to_ne_bytes());

        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: walk_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: None,
        };
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: main.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        // Both OP_CALL meetings of the same callee record pointer are added in order,
        // first with rc=1 (skipped at replay time via vka_memu_cur) and second with rc=0.
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_REFUSE_RC.with(|r| *r.borrow_mut() = None);
        assert_eq!(host.walk(&d, Walk::Phase(BATCH_ADD), None), 2);
        assert_eq!(
            WALK_CALLS.with(|c| c.borrow().clone()),
            vec![(0, 0, 1), (1, 0, 0)]
        );
        assert_eq!(stops, [0; 10]);
    }

    thread_local! {
        static LOOK_PHASES: RefCell<Vec<c_int>> = const { RefCell::new(Vec::new()) };
        static LOOK_STATE_BEGINS: RefCell<usize> = const { RefCell::new(0) };
        static LOOK_SETUP_RET: RefCell<c_int> = const { RefCell::new(1) };
    }

    unsafe extern "C" fn look_state_begins() {
        LOOK_STATE_BEGINS.with(|n| *n.borrow_mut() += 1);
    }

    unsafe extern "C" fn look_batch(
        phase: c_int,
        _: *const c_void,
        _: *const u8,
        _: c_int,
        _: c_int,
        _: c_int,
    ) -> c_int {
        LOOK_PHASES.with(|p| p.borrow_mut().push(phase));
        if phase == BATCH_SETUP {
            LOOK_SETUP_RET.with(|r| *r.borrow())
        } else {
            1
        }
    }

    #[test]
    fn look_skips_walk_any_on_direct_mesh_draw_and_skips_task_when_setup_zero() {
        let mut stream = Vec::new();
        push_rec(&mut stream, OP_SET_RT, &set_rt_rec(0xAA));
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(1));
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());

        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: look_state_begins,
            state_takes: stub_state_takes,
            batch: look_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: Some(walk_targets_same),
        };
        let reset = |setup_ret: c_int| {
            LOOK_PHASES.with(|p| p.borrow_mut().clear());
            LOOK_STATE_BEGINS.with(|n| *n.borrow_mut() = 0);
            LOOK_SETUP_RET.with(|r| *r.borrow_mut() = setup_ret);
            WALK_SAME_RT.with(|s| s.borrow_mut().clear());
        };
        let mesh_dw = mesh_draw_rec(1);
        let mut mdi_dw = mesh_draw_rec(1);
        mdi_dw.mdi_cnt = 1;
        let mut covered = false;
        let mut stops = [0u64; 10];
        let base = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        // d.skip returns immediately after BATCH_BEGIN even when starting on a mesh draw.
        reset(1);
        let d_skip = PnVkbMeshDraw {
            draw: (&raw const mesh_dw).cast(),
            skip: true,
            ..base
        };
        host.look(&d_skip);
        assert_eq!(LOOK_PHASES.with(|p| p.borrow().clone()), vec![BATCH_BEGIN]);
        assert_eq!(LOOK_STATE_BEGINS.with(|n| *n.borrow()), 0);
        assert!(WALK_SAME_RT.with(|s| s.borrow().is_empty()));

        // BATCH_SETUP == 1 with d.draw == null runs a single lazy AddLazy pass and replays TASK/RUN (1 walk over OP_SET_RT).
        reset(1);
        host.look(&base);
        assert_eq!(
            LOOK_PHASES.with(|p| p.borrow().clone()),
            vec![
                BATCH_BEGIN,
                BATCH_ADD,
                BATCH_SETUP,
                BATCH_TASK,
                BATCH_DISTRIBUTE,
                BATCH_RUN,
                BATCH_END,
            ]
        );
        assert_eq!(LOOK_STATE_BEGINS.with(|n| *n.borrow()), 1);
        let walks_with_any = WALK_SAME_RT.with(|s| s.borrow().len());
        assert_eq!(walks_with_any, 1);

        // Starting on a real OP_DRAW (size >= 8) mesh record (mdi_cnt == 0) runs one pass,
        // and replayed BATCH_TASK/BATCH_RUN stop right after the mesh draw before trailing OP_SET_RT.
        let mut draw_first = Vec::new();
        push_rec(&mut draw_first, OP_DRAW, &mesh_dw);
        push_rec(&mut draw_first, OP_SET_RT, &set_rt_rec(0xAA));
        draw_first.extend_from_slice(&OP_END.to_ne_bytes());
        draw_first.extend_from_slice(&8u32.to_ne_bytes());

        reset(1);
        let d_mesh = PnVkbMeshDraw {
            record: draw_first.as_ptr(),
            draw: (&raw const mesh_dw).cast(),
            ..base
        };
        host.look(&d_mesh);
        assert_eq!(
            LOOK_PHASES.with(|p| p.borrow().clone()),
            vec![
                BATCH_BEGIN,
                BATCH_ADD,
                BATCH_SETUP,
                BATCH_TASK,
                BATCH_DISTRIBUTE,
                BATCH_RUN,
                BATCH_END,
            ]
        );
        assert_eq!(LOOK_STATE_BEGINS.with(|n| *n.borrow()), 1);
        let walks_on_mesh = WALK_SAME_RT.with(|s| s.borrow().len());
        assert_eq!(walks_on_mesh, 1);

        // Non-OP_DRAW record header also scans once without re-walking for TASK/RUN.
        reset(1);
        let d_non_draw = PnVkbMeshDraw {
            draw: (&raw const mesh_dw).cast(),
            ..base
        };
        host.look(&d_non_draw);
        assert_eq!(WALK_SAME_RT.with(|s| s.borrow().len()), 1);

        // Non-zero mdi_cnt also scans once without re-walking for TASK/RUN.
        reset(1);
        let d_mdi = PnVkbMeshDraw {
            draw: (&raw const mdi_dw).cast(),
            ..base
        };
        host.look(&d_mdi);
        assert_eq!(WALK_SAME_RT.with(|s| s.borrow().len()), 1);

        // BATCH_SETUP == 0 skips BATCH_TASK and BATCH_DISTRIBUTE while keeping ADD, SETUP, RUN, and END.
        reset(0);
        host.look(&d_mesh);
        assert_eq!(
            LOOK_PHASES.with(|p| p.borrow().clone()),
            vec![BATCH_BEGIN, BATCH_ADD, BATCH_SETUP, BATCH_RUN, BATCH_END]
        );
        assert_eq!(LOOK_STATE_BEGINS.with(|n| *n.borrow()), 1);
        assert_eq!(WALK_SAME_RT.with(|s| s.borrow().len()), 1);

        // Synthetic/corrupt direct mesh draw with record size < 8 does NOT skip Walk::Any,
        // never calls state_begins, and returns cleanly after BATCH_BEGIN.
        let mut short_stream = Vec::new();
        short_stream.extend_from_slice(&OP_DRAW.to_ne_bytes());
        short_stream.extend_from_slice(&0u32.to_ne_bytes());
        short_stream.extend_from_slice(&OP_END.to_ne_bytes());
        short_stream.extend_from_slice(&8u32.to_ne_bytes());
        reset(1);
        let d_short = PnVkbMeshDraw {
            record: short_stream.as_ptr(),
            draw: (&raw const mesh_dw).cast(),
            ..base
        };
        host.look(&d_short);
        assert_eq!(LOOK_PHASES.with(|p| p.borrow().clone()), vec![BATCH_BEGIN]);
        assert_eq!(LOOK_STATE_BEGINS.with(|n| *n.borrow()), 0);
        assert!(WALK_SAME_RT.with(|s| s.borrow().is_empty()));
    }

    thread_local! {
        static TAKEN_OPS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static BEFORE_EVENTS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
        static PASS_OPEN_RET: std::cell::Cell<c_int> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "C" fn rec_state_takes(op: u32, _: *const c_void) {
        TAKEN_OPS.with(|v| v.borrow_mut().push(op));
    }
    unsafe extern "C" fn rec_pass_open() -> c_int {
        BEFORE_EVENTS.with(|v| v.borrow_mut().push("pass_open"));
        PASS_OPEN_RET.with(|c| c.get())
    }
    unsafe extern "C" fn rec_has(_: *const u8) -> c_int {
        BEFORE_EVENTS.with(|v| v.borrow_mut().push("has"));
        1
    }
    unsafe extern "C" fn rec_reached(_: *const u8) {
        BEFORE_EVENTS.with(|v| v.borrow_mut().push("reached"));
    }

    #[test]
    fn walk_skips_graphics_only_state_ops_and_keeps_memu_ops() {
        let kept = [
            OP_BIND_PROGRAM,
            OP_BIND_UBO,
            OP_BIND_UBO_SMALL,
            OP_BIND_SSBO,
            OP_BIND_TEX,
            OP_BIND_TEX1,
            OP_BIND_SAMP,
            OP_BIND_IMG,
            OP_SET_TEX_POOL,
            OP_SET_SAMP_POOL,
            OP_PUSH_CONST,
        ];
        let skipped = [
            OP_BIND_STATE,
            OP_BIND_VATTR,
            OP_BIND_VSTREAM,
            OP_BIND_VBUF,
            OP_BIND_VBUF1,
            OP_STENCIL,
            OP_POLY_OFFSET,
            OP_VIEWPORTS,
            OP_DEPTH_RANGE,
            OP_DEPTH_CLAMP,
            OP_VP_SWIZZLE,
            OP_BLEND_COLOR,
            OP_ALPHA_REF,
            OP_PRIM_RESTART,
            OP_PATCH_SIZE,
            OP_RAST_DISCARD,
            OP_TF_BIND,
            OP_SCISSOR,
        ];
        let mut stream = Vec::new();
        let dummy = 0u64;
        for &op in &skipped {
            push_rec(&mut stream, op, &dummy);
        }
        for &op in &kept {
            match op {
                OP_BIND_PROGRAM => push_rec(
                    &mut stream,
                    op,
                    &PBindProgram {
                        prog: 0,
                        stages: 1 << 7,
                    },
                ),
                OP_BIND_UBO_SMALL => push_rec(
                    &mut stream,
                    op,
                    &PBindUboSmall {
                        stage: 6,
                        index: 0,
                        size: 0,
                        addr: 0,
                    },
                ),
                OP_PUSH_CONST => push_rec(
                    &mut stream,
                    op,
                    &PPushConst {
                        compute: 0,
                        offset: 0,
                        size: 0,
                        data: [],
                    },
                ),
                OP_BIND_TEX1 => push_rec(
                    &mut stream,
                    op,
                    &PBindTex1 {
                        stage: 7 | TEX1_NOBASE,
                        slot: 0,
                        h: 0,
                        tbase: 0,
                        sbase: 0,
                    },
                ),
                OP_SET_TEX_POOL | OP_SET_SAMP_POOL => push_rec(&mut stream, op, &dummy),
                _ => push_rec(&mut stream, op, &6u64),
            }
        }
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(1));
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());

        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: rec_state_takes,
            batch: walk_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: None,
        };
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };
        TAKEN_OPS.with(|v| v.borrow_mut().clear());
        WALK_CALLS.with(|c| c.borrow_mut().clear());
        WALK_REFUSE_RC.with(|r| *r.borrow_mut() = None);
        assert_eq!(host.walk(&d, Walk::Phase(BATCH_ADD), None), 1);
        assert_eq!(TAKEN_OPS.with(|v| v.borrow().clone()), kept);
    }

    #[test]
    fn before_fast_exits_covered_non_mesh_and_reaches_mesh() {
        let mut stream = Vec::new();
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());

        let exec = PnVkbExecHost {
            cfg: stub_cfg,
            live: stub_live,
            log: stub_log,
            red: stub_red,
            red_repeat: stub_red_repeat,
            now: stub_u64,
            guest_now: stub_u64,
            store: stub_store,
            event: stub_event,
            zero_counters: stub_bool,
            report_times: stub_report_times,
            floor_done: stub_done,
            floor_span: stub_span,
            sync_log: stub_bool,
            shadow_on: stub_cint,
            shadow_done: stub_shadow_done,
        };
        let clear = PnVkbClearHost {
            cmd: stub_cmd,
            end_pass: stub_end_pass,
            prepare: stub_noop,
            rescale: stub_pass_open,
            in_pass: stub_in_pass,
            image: stub_img,
            own: stub_own,
            view: stub_view,
            written: stub_written,
            operation: stub_noop,
            as_target: stub_as_target,
            barrier: stub_barrier,
            barrier_from: stub_barrier_from,
            clear_only: stub_clear_only,
            clear_end: stub_clear_end,
            pipeline_changed: stub_noop,
        };
        let copy_host = PnVkbCopyHost {
            gpu_run: stub_gpu_run,
            scratch: stub_scratch,
            gpu_copies: stub_gpu_copies,
            gpu_fills: stub_gpu_fills,
            gpu_updates: stub_gpu_updates,
            gpu_writes: stub_gpu_writes,
            read_as_gpu: stub_read_addr,
            read_now: stub_read_addr,
            shadow_reads: stub_shadow,
            shadow_writes: stub_shadow,
            image: stub_img_copy,
            make_plain: stub_make_plain,
            unscale: stub_unscale,
            scale: stub_scale,
            complete: stub_complete,
            mirror: stub_mirror,
            mirror_copy: stub_mirror_copy,
            written_part: stub_written_part,
            lay_out: stub_lay_out,
            decode: stub_decode,
            pass_open: rec_pass_open,
            flush_updates: stub_noop,
            submit_and_wait: stub_pass_open,
            decoded: std::ptr::null(),
        };
        // SAFETY: plain function-pointer/integer struct, never invokes device fns.
        let dev: Device = unsafe { std::mem::zeroed() };
        let ctx = Copying {
            h: &exec,
            c: &clear,
            p: &copy_host,
            d: &dev,
            t: Scale::default(),
        };
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: stub_state_takes,
            batch: stub_batch,
            has: rec_has,
            reached: rec_reached,
            split: stub_noop,
            targets_same: None,
        };

        // First call on submission 42 with pass closed sets covered = true via look().
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d_idx = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 42,
            skip: true,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };
        PASS_OPEN_RET.with(|c| c.set(0));
        BEFORE_EVENTS.with(|v| v.borrow_mut().clear());
        host.before(&ctx, &d_idx);
        assert!(covered);
        assert_eq!(
            BEFORE_EVENTS.with(|v| v.borrow().clone()),
            vec!["pass_open"]
        );

        // Second call (same submission, pass open, covered non-mesh) fast-exits with zero callbacks.
        PASS_OPEN_RET.with(|c| c.set(1));
        BEFORE_EVENTS.with(|v| v.borrow_mut().clear());
        host.before(&ctx, &d_idx);
        assert_eq!(
            BEFORE_EVENTS.with(|v| v.borrow().clone()),
            Vec::<&str>::new()
        );

        // Third call (same submission, pass closed, covered non-mesh) also fast-exits with zero callbacks.
        PASS_OPEN_RET.with(|c| c.set(0));
        BEFORE_EVENTS.with(|v| v.borrow_mut().clear());
        host.before(&ctx, &d_idx);
        assert_eq!(
            BEFORE_EVENTS.with(|v| v.borrow().clone()),
            Vec::<&str>::new()
        );

        // Mesh draw on the same submission (pass open) checks pass_open, has, and reached.
        let mesh_dw = mesh_draw_rec(1);
        let d_mesh = PnVkbMeshDraw {
            draw: (&raw const mesh_dw).cast(),
            ..d_idx
        };
        PASS_OPEN_RET.with(|c| c.set(1));
        BEFORE_EVENTS.with(|v| v.borrow_mut().clear());
        host.before(&ctx, &d_mesh);
        assert_eq!(
            BEFORE_EVENTS.with(|v| v.borrow().clone()),
            vec!["pass_open", "has", "reached"]
        );
    }

    #[test]
    fn walk_stops_immediately_after_last_mesh_draw_when_bounded() {
        thread_local! {
            static STATE_OPS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
            static BATCH_HITS: std::cell::RefCell<Vec<c_int>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        unsafe extern "C" fn count_state(_op: u32, _data: *const c_void) {
            STATE_OPS.with(|c| c.set(c.get() + 1));
        }
        unsafe extern "C" fn record_batch(
            phase: c_int,
            _d: *const c_void,
            _at: *const u8,
            idx: c_int,
            _bar: c_int,
            _rc: c_int,
        ) -> c_int {
            if phase == BATCH_ADD || phase == BATCH_TASK || phase == BATCH_RUN {
                BATCH_HITS.with(|v| v.borrow_mut().push(idx));
            }
            1
        }
        fn push_rec(out: &mut Vec<u8>, op: u32, payload: &[u8]) {
            let size = (8 + payload.len()) as u32;
            out.extend_from_slice(&op.to_ne_bytes());
            out.extend_from_slice(&size.to_ne_bytes());
            out.extend_from_slice(payload);
        }
        let mesh_dw = mesh_draw_rec(1);
        let tri_dw = PDraw {
            prim: 4, // non-mesh triangle draw
            ..mesh_dw
        };
        // SAFETY: plain POD structs serialized into an aligned byte stream.
        let mesh_bytes = unsafe {
            std::slice::from_raw_parts((&raw const mesh_dw).cast::<u8>(), size_of::<PDraw>())
        };
        let tri_bytes = unsafe {
            std::slice::from_raw_parts((&raw const tri_dw).cast::<u8>(), size_of::<PDraw>())
        };
        let state_payload = 7u64.to_ne_bytes();
        let mut stream = Vec::new();
        push_rec(&mut stream, OP_DRAW, mesh_bytes);
        push_rec(&mut stream, OP_BIND_UBO, &state_payload);
        push_rec(&mut stream, OP_DRAW, mesh_bytes);
        // Trailing state records after the last mesh draw must be skipped when bounded.
        for _ in 0..8 {
            push_rec(&mut stream, OP_BIND_UBO, &state_payload);
            push_rec(&mut stream, OP_DRAW, tri_bytes);
        }
        push_rec(&mut stream, OP_DISPATCH, &state_payload);

        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: count_state,
            batch: record_batch,
            has: rec_has,
            reached: rec_reached,
            split: stub_noop,
            targets_same: None,
        };
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 99,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        STATE_OPS.with(|c| c.set(0));
        BATCH_HITS.with(|v| v.borrow_mut().clear());
        let added = host.walk(&d, Walk::Phase(BATCH_ADD), None);
        assert_eq!(added, 2);
        assert_eq!(STATE_OPS.with(|c| c.get()), 9); // 1 between meshes + 8 trailing
        assert_eq!(BATCH_HITS.with(|v| v.borrow().clone()), vec![0, 1]);

        STATE_OPS.with(|c| c.set(0));
        BATCH_HITS.with(|v| v.borrow_mut().clear());
        let ran = host.walk(&d, Walk::Phase(BATCH_RUN), Some(added));
        assert_eq!(ran, 2);
        assert_eq!(STATE_OPS.with(|c| c.get()), 1); // stops before all 8 trailing state ops
        assert_eq!(BATCH_HITS.with(|v| v.borrow().clone()), vec![0, 1]);
    }

    #[test]
    fn look_lazy_single_pass_matches_multi_walk_and_skips_state_on_miss() {
        thread_local! {
            static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            static STATE_SEQ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
            static RT_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
            static REFUSE_MATCH: RefCell<Option<(c_int, c_int)>> = const { RefCell::new(None) };
        }
        unsafe extern "C" fn ev_state_begins() {
            STATE_SEQ.with(|s| s.set(0));
            EVENTS.with(|e| e.borrow_mut().push("state_begins".into()));
        }
        unsafe extern "C" fn ev_state_takes(op: u32, payload: *const c_void) {
            // SAFETY: test writes a u64 tag into each state record payload.
            let tag = unsafe { payload.cast::<u64>().read_unaligned() };
            STATE_SEQ.with(|s| s.set(s.get() + 1));
            EVENTS.with(|e| e.borrow_mut().push(format!("state:{op}:{tag}")));
        }
        unsafe extern "C" fn ev_batch(
            phase: c_int,
            dw: *const c_void,
            rec: *const u8,
            idx: c_int,
            bars: c_int,
            rc: c_int,
        ) -> c_int {
            if dw.is_null() {
                EVENTS.with(|e| e.borrow_mut().push(format!("all:{phase}")));
                return 1;
            }
            let st = STATE_SEQ.with(|s| s.get());
            EVENTS.with(|e| {
                e.borrow_mut().push(format!(
                    "batch:{phase}:{idx}:{bars}:{rc}:st={st}:p={:?}",
                    !rec.is_null()
                ))
            });
            if REFUSE_MATCH.with(|r| *r.borrow()) == Some((phase, idx)) {
                0
            } else {
                1
            }
        }
        unsafe extern "C" fn ev_same_rt(payload: *const c_void) -> c_int {
            RT_CALLS.with(|c| c.set(c.get() + 1));
            // SAFETY: test pushes full `PSetRt`.
            let rt = unsafe { payload.cast::<PSetRt>().read_unaligned() };
            c_int::from(rt.depth == 0xAA)
        }
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: ev_state_begins,
            state_takes: ev_state_takes,
            batch: ev_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: Some(ev_same_rt),
        };
        let reset = |refuse: Option<(c_int, c_int)>| {
            EVENTS.with(|e| e.borrow_mut().clear());
            STATE_SEQ.with(|s| s.set(0));
            RT_CALLS.with(|c| c.set(0));
            REFUSE_MATCH.with(|r| *r.borrow_mut() = refuse);
        };

        // 1. Stream with NO mesh draw: zero state_begins, zero state_takes, single RT check.
        let mut miss = Vec::new();
        push_rec(&mut miss, OP_BIND_UBO, &[6u32, 1u32]);
        push_rec(&mut miss, OP_BARRIER, &0i32);
        push_rec(&mut miss, OP_SET_RT, &set_rt_rec(0xAA));
        push_rec(&mut miss, OP_BIND_SSBO, &[7u32, 2u32]);
        push_rec(
            &mut miss,
            OP_DRAW,
            &PDraw {
                prim: 4,
                ..mesh_draw_rec(1)
            },
        );
        miss.extend_from_slice(&OP_END.to_ne_bytes());
        miss.extend_from_slice(&8u32.to_ne_bytes());
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d_miss = PnVkbMeshDraw {
            record: miss.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 1,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };
        reset(None);
        host.look(&d_miss);
        assert_eq!(EVENTS.with(|e| e.borrow().clone()), vec!["all:0"]);
        assert_eq!(RT_CALLS.with(|c| c.get()), 1);

        // 2. Stream with OP_CALL, leading/middle/trailing state ops, and 2 mesh draws.
        // State tags are packed as `u64` with stage in the low `u32` (6 = task, 7 = mesh) and tag id in the high `u32`.
        let st_tag = |stage: u32, id: u32| (u64::from(id) << 32) | u64::from(stage);
        let t10 = st_tag(6, 10);
        let t20 = st_tag(7, 20);
        let t30 = st_tag(6, 30);
        let t40 = st_tag(7, 40);
        let mut callee = Vec::new();
        push_rec(&mut callee, OP_BIND_TEX, &t20);
        push_rec(&mut callee, OP_DRAW, &mesh_draw_rec(1));
        callee.extend_from_slice(&OP_END.to_ne_bytes());
        callee.extend_from_slice(&8u32.to_ne_bytes());
        let target = callee.as_ptr() as u64;

        let mut hit = Vec::new();
        push_rec(&mut hit, OP_BIND_UBO, &t10);
        push_rec(&mut hit, OP_SET_RT, &set_rt_rec(0xAA));
        push_rec(
            &mut hit,
            OP_RENDER_COND,
            &PRenderCond {
                mode: 0,
                pad: 0,
                addr: 0x4000,
            },
        );
        push_rec(&mut hit, OP_BARRIER, &0i32);
        push_rec(&mut hit, OP_CALL, &target);
        push_rec(&mut hit, OP_BIND_SSBO, &t30);
        push_rec(&mut hit, OP_DRAW, &mesh_draw_rec(2));
        push_rec(&mut hit, OP_BIND_IMG, &t40); // trailing: only seen in BATCH_ADD
        hit.extend_from_slice(&OP_END.to_ne_bytes());
        hit.extend_from_slice(&8u32.to_ne_bytes());
        let d_hit = PnVkbMeshDraw {
            record: hit.as_ptr(),
            stops: &mut stops,
            ..d_miss
        };

        // Compare `look()` against explicit multi-walk `walk(..., limit)`.
        // `AddLazy` initializes `g_memu_st` once, forwards only `OP_BIND_PROGRAM`, and omits redundant
        // `state_begins` resets before `BATCH_TASK` and clean `BATCH_RUN`.
        reset(None);
        host.look(&d_hit);
        let look_events = EVENTS.with(|e| e.borrow().clone());
        assert_eq!(RT_CALLS.with(|c| c.get()), 1);
        assert_eq!(
            look_events
                .iter()
                .filter(|s| s.as_str() == "state_begins")
                .count(),
            1
        );

        reset(None);
        host.all(BATCH_BEGIN);
        let added = host.walk(&d_hit, Walk::Phase(BATCH_ADD), None);
        assert_eq!(added, 2);
        assert_ne!(host.all(BATCH_SETUP), 0);
        host.walk(&d_hit, Walk::Phase(BATCH_TASK), Some(added));
        host.all(BATCH_DISTRIBUTE);
        host.walk(&d_hit, Walk::Phase(BATCH_RUN), Some(added));
        host.all(BATCH_END);
        let walk_events = EVENTS.with(|e| e.borrow().clone());
        let expected_from_walk: Vec<String> = {
            let mut phase = -1;
            let mut seen_begin = false;
            walk_events
                .into_iter()
                .filter(|ev| {
                    if let Some(p) = ev.strip_prefix("all:") {
                        phase = p.parse().unwrap_or(-1);
                        return true;
                    }
                    if ev == "state_begins" {
                        if seen_begin {
                            return false;
                        }
                        seen_begin = true;
                        return true;
                    }
                    !(ev.starts_with("state:") && phase == 0)
                })
                .collect()
        };
        let norm_st = |ev: &str| {
            if let Some(i) = ev.find(":st=")
                && let Some(j) = ev[i + 4..].find(':')
            {
                return format!("{}:st=*{}", &ev[..i], &ev[i + 4 + j..]);
            }
            ev.to_string()
        };
        let norm_look: Vec<String> = look_events.iter().map(|s| norm_st(s)).collect();
        let norm_expected: Vec<String> = expected_from_walk.iter().map(|s| norm_st(s)).collect();
        assert_eq!(norm_look, norm_expected);
        assert_eq!(
            look_events
                .iter()
                .filter(|s| s.starts_with("batch:"))
                .cloned()
                .collect::<Vec<_>>(),
            vec![
                "batch:1:0:1:1:st=0:p=true",
                "batch:1:1:1:1:st=0:p=true",
                "batch:3:0:1:1:st=1:p=true",
                "batch:3:1:1:1:st=2:p=true",
                "batch:5:0:1:1:st=3:p=true",
                "batch:5:1:1:1:st=3:p=true",
            ]
        );

        // 3. Refusing draw 0 in BATCH_ADD runs state_begins once, skips non-program states, records no stop, skips rest.
        stops = [0u64; 10];
        reset(Some((BATCH_ADD, 0)));
        host.look(&PnVkbMeshDraw {
            stops: &mut stops,
            ..d_hit
        });
        assert_eq!(stops, [0; 10]);
        assert_eq!(
            EVENTS.with(|e| e.borrow().clone()),
            vec![
                "all:0".to_string(),
                "state_begins".to_string(),
                "batch:1:0:1:1:st=0:p=true".to_string(),
            ]
        );

        // 4. Refusing draw 1 in BATCH_ADD records STOP_REFUSED and replays only draw 0 in TASK/RUN (stage-filtered, 1 state_begins).
        stops = [0u64; 10];
        reset(Some((BATCH_ADD, 1)));
        host.look(&PnVkbMeshDraw {
            stops: &mut stops,
            ..d_hit
        });
        assert_eq!(stops[STOP_REFUSED as usize], 1);
        assert_eq!(
            EVENTS.with(|e| e.borrow().clone()),
            vec![
                "all:0".to_string(),
                "state_begins".to_string(),
                "batch:1:0:1:1:st=0:p=true".to_string(),
                "batch:1:1:1:1:st=0:p=true".to_string(),
                "all:2".to_string(),
                format!("state:{OP_BIND_UBO}:{t10}"),
                "batch:3:0:1:1:st=1:p=true".to_string(),
                "all:4".to_string(),
                format!("state:{OP_BIND_TEX}:{t20}"),
                "batch:5:0:1:1:st=2:p=true".to_string(),
                "all:6".to_string(),
            ]
        );

        // 5. Early refusal in BATCH_TASK stops replay before draw 1's state op.
        stops = [0u64; 10];
        reset(Some((BATCH_TASK, 0)));
        host.look(&PnVkbMeshDraw {
            stops: &mut stops,
            ..d_hit
        });
        let task_ev = EVENTS.with(|e| e.borrow().clone());
        assert!(!task_ev.iter().any(|s| s == "batch:3:1:1:1:st=2:p=true"));
        assert!(task_ev.iter().any(|s| s == "batch:5:1:1:1:st=2:p=true"));
    }

    #[test]
    fn memu_state_stage_filter_and_phase_routing() {
        fn make_rec<T: Copy>(op: u32, payload: &T) -> (Vec<u8>, Record) {
            let mut buf = Vec::new();
            push_rec(&mut buf, op, payload);
            let r = Record {
                op,
                size: buf.len() as u32,
                at: buf.as_ptr(),
            };
            (buf, r)
        }

        // Stages 0..5 filtered out, stage 6 -> task (1), stage 7 -> mesh (2) for all stage-scoped ops.
        for op in [
            OP_BIND_UBO,
            OP_BIND_SSBO,
            OP_BIND_TEX,
            OP_BIND_SAMP,
            OP_BIND_IMG,
        ] {
            for stage in 0..=5 {
                let (buf, r) = make_rec(op, &stage);
                let r = Record {
                    at: buf.as_ptr(),
                    ..r
                };
                assert_eq!(memu_state_stage_mask(&r), None, "op={op} stage={stage}");
            }
            let (b6, r6) = make_rec(op, &6i32);
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: b6.as_ptr(),
                    ..r6
                }),
                Some(STAGE_MASK_TASK)
            );
            let (b7, r7) = make_rec(op, &7i32);
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: b7.as_ptr(),
                    ..r7
                }),
                Some(STAGE_MASK_MESH)
            );
        }

        // OP_BIND_UBO_SMALL uses u16 stage at offset 0.
        for stage in 0u16..=5 {
            let (buf, r) = make_rec(
                OP_BIND_UBO_SMALL,
                &PBindUboSmall {
                    stage,
                    index: 1,
                    size: 16,
                    addr: 0x1000,
                },
            );
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: buf.as_ptr(),
                    ..r
                }),
                None
            );
        }
        let (b6, r6) = make_rec(
            OP_BIND_UBO_SMALL,
            &PBindUboSmall {
                stage: 6,
                index: 1,
                size: 16,
                addr: 0x1000,
            },
        );
        assert_eq!(
            memu_state_stage_mask(&Record {
                at: b6.as_ptr(),
                ..r6
            }),
            Some(STAGE_MASK_TASK)
        );
        let (b7, r7) = make_rec(
            OP_BIND_UBO_SMALL,
            &PBindUboSmall {
                stage: 7,
                index: 1,
                size: 16,
                addr: 0x1000,
            },
        );
        assert_eq!(
            memu_state_stage_mask(&Record {
                at: b7.as_ptr(),
                ..r7
            }),
            Some(STAGE_MASK_MESH)
        );

        // OP_BIND_TEX1 masks TEX1_NOBASE (0x100).
        for stage in 0..=5 {
            for flag in [0, TEX1_NOBASE] {
                let (buf, r) = make_rec(
                    OP_BIND_TEX1,
                    &PBindTex1 {
                        stage: stage | flag,
                        slot: 0,
                        h: 1,
                        tbase: 0,
                        sbase: 0,
                    },
                );
                assert_eq!(
                    memu_state_stage_mask(&Record {
                        at: buf.as_ptr(),
                        ..r
                    }),
                    None
                );
            }
        }
        for flag in [0, TEX1_NOBASE] {
            let (b6, r6) = make_rec(
                OP_BIND_TEX1,
                &PBindTex1 {
                    stage: 6 | flag,
                    slot: 0,
                    h: 1,
                    tbase: 0,
                    sbase: 0,
                },
            );
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: b6.as_ptr(),
                    ..r6
                }),
                Some(STAGE_MASK_TASK)
            );
            let (b7, r7) = make_rec(
                OP_BIND_TEX1,
                &PBindTex1 {
                    stage: 7 | flag,
                    slot: 0,
                    h: 1,
                    tbase: 0,
                    sbase: 0,
                },
            );
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: b7.as_ptr(),
                    ..r7
                }),
                Some(STAGE_MASK_MESH)
            );
        }

        // OP_PUSH_CONST skips compute (bit 0 set), keeps graphics (including deferred flag 0x8000).
        for (compute, want) in [
            (0u16, Some(STAGE_MASK_BOTH)),
            (0x8000u16, Some(STAGE_MASK_BOTH)),
            (1u16, None),
            (0x8001u16, None),
        ] {
            let (buf, r) = make_rec(
                OP_PUSH_CONST,
                &PPushConst {
                    compute,
                    offset: 0,
                    size: 4,
                    data: [],
                },
            );
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: buf.as_ptr(),
                    ..r
                }),
                want
            );
        }

        // OP_BIND_PROGRAM stays shared (STAGE_MASK_BOTH) for c_replay parity with the old C look.
        for stages in [
            0i32,
            1 << 0,
            1 << 2,
            1 << 5,
            (1 << 0) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5),
            1 << 1,
            1 << 6,
            1 << 7,
            (1 << 0) | (1 << 1),
        ] {
            let (buf, r) = make_rec(OP_BIND_PROGRAM, &PBindProgram { prog: 0, stages });
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: buf.as_ptr(),
                    ..r
                }),
                Some(STAGE_MASK_BOTH),
                "stages={stages:#x}"
            );
        }

        // Pool binds are shared (stage_mask = 3).
        for op in [OP_SET_TEX_POOL, OP_SET_SAMP_POOL] {
            let (buf, r) = make_rec(op, &0u64);
            assert_eq!(
                memu_state_stage_mask(&Record {
                    at: buf.as_ptr(),
                    ..r
                }),
                Some(STAGE_MASK_BOTH)
            );
        }

        // Verify replay_phase routes st6 only to BATCH_TASK, st7 only to BATCH_RUN, shared to both.
        thread_local! {
            static PHASE_TAGS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        }
        unsafe extern "C" fn rec_phase_tag(_op: u32, payload: *const c_void) {
            // SAFETY: test stores u32 tag in payload.
            let tag = unsafe { payload.cast::<u32>().read_unaligned() };
            PHASE_TAGS.with(|v| v.borrow_mut().push(tag));
        }
        unsafe extern "C" fn phase_batch_ok(
            _: c_int,
            _: *const c_void,
            _: *const u8,
            _: c_int,
            _: c_int,
            _: c_int,
        ) -> c_int {
            1
        }
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: stub_noop,
            state_takes: rec_phase_tag,
            batch: phase_batch_ok,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: None,
        };
        let tags = [101u32, 102u32, 103u32, 104u32];
        let log = BatchLog {
            states: vec![
                StateRec {
                    op: OP_BIND_UBO,
                    stage_mask: STAGE_MASK_TASK,
                    payload: (&raw const tags[0]).cast(),
                },
                StateRec {
                    op: OP_BIND_SSBO,
                    stage_mask: STAGE_MASK_MESH,
                    payload: (&raw const tags[1]).cast(),
                },
                StateRec {
                    op: OP_PUSH_CONST,
                    stage_mask: STAGE_MASK_BOTH,
                    payload: (&raw const tags[2]).cast(),
                },
                StateRec {
                    op: OP_SET_TEX_POOL,
                    stage_mask: STAGE_MASK_BOTH,
                    payload: (&raw const tags[3]).cast(),
                },
            ],
            draws: vec![DrawRec {
                draw: mesh_draw_rec(1),
                record: std::ptr::null(),
                index: 0,
                barriers: 0,
                rc: 0,
                state_end: 4,
            }],
            shared_dirty: true,
            ..BatchLog::default()
        };

        PHASE_TAGS.with(|v| v.borrow_mut().clear());
        host.replay_phase(BATCH_TASK, &log, false);
        assert_eq!(PHASE_TAGS.with(|v| v.borrow().clone()), vec![101, 103, 104]);

        PHASE_TAGS.with(|v| v.borrow_mut().clear());
        host.replay_phase(BATCH_RUN, &log, true);
        assert_eq!(PHASE_TAGS.with(|v| v.borrow().clone()), vec![102, 103, 104]);
    }

    #[test]
    fn shared_dirty_resets_state_only_when_task_runs_and_skips_bind_program() {
        thread_local! {
            static SEQ: RefCell<Vec<(c_int, u32)>> = const { RefCell::new(Vec::new()) };
            static CUR_PHASE: std::cell::Cell<c_int> = const { std::cell::Cell::new(BATCH_ADD) };
            static SETUP_HAS_TASK: std::cell::Cell<c_int> = const { std::cell::Cell::new(1) };
        }
        unsafe extern "C" fn s_begin() {
            SEQ.with(|v| v.borrow_mut().push((CUR_PHASE.get(), 0)));
        }
        unsafe extern "C" fn s_take(op: u32, _: *const c_void) {
            SEQ.with(|v| v.borrow_mut().push((CUR_PHASE.get(), op)));
        }
        unsafe extern "C" fn s_batch(
            phase: c_int,
            _: *const c_void,
            _: *const u8,
            _: c_int,
            _: c_int,
            _: c_int,
        ) -> c_int {
            CUR_PHASE.set(phase);
            if phase == BATCH_SETUP {
                SETUP_HAS_TASK.get()
            } else {
                1
            }
        }
        let host = PnVkbMeshHost {
            no_record: stub_no_rec,
            read: stub_read,
            state_begins: s_begin,
            state_takes: s_take,
            batch: s_batch,
            has: stub_has,
            reached: stub_reached,
            split: stub_noop,
            targets_same: None,
        };
        let mut stream = Vec::new();
        push_rec(&mut stream, OP_BIND_PROGRAM, &[0u64, 0u64]);
        push_rec(&mut stream, OP_SET_TEX_POOL, &0u64);
        push_rec(&mut stream, OP_DRAW, &mesh_draw_rec(1));
        stream.extend_from_slice(&OP_END.to_ne_bytes());
        stream.extend_from_slice(&8u32.to_ne_bytes());
        let mut covered = false;
        let mut stops = [0u64; 10];
        let d = PnVkbMeshDraw {
            record: stream.as_ptr(),
            draw: std::ptr::null(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 7,
            skip: false,
            compute: true,
            covered: &mut covered,
            stops: &mut stops,
        };

        // With task draws and shared OP_SET_TEX_POOL: AddLazy calls state_begins + OP_BIND_PROGRAM,
        // BATCH_TASK skips state_begins and OP_BIND_PROGRAM, BATCH_RUN resets state_begins and skips OP_BIND_PROGRAM.
        SEQ.with(|v| v.borrow_mut().clear());
        CUR_PHASE.set(BATCH_ADD);
        SETUP_HAS_TASK.set(1);
        host.look(&d);
        let evs = SEQ.with(|v| v.borrow().clone());
        assert_eq!(evs.iter().filter(|e| e.1 == 0).count(), 2);
        assert_eq!(evs.iter().filter(|e| e.1 == OP_BIND_PROGRAM).count(), 1);
        assert_eq!(evs.iter().filter(|e| e.1 == OP_SET_TEX_POOL).count(), 2);

        // Without task draws (BATCH_SETUP == 0): BATCH_RUN skips state_begins even with shared_dirty.
        SEQ.with(|v| v.borrow_mut().clear());
        CUR_PHASE.set(BATCH_ADD);
        SETUP_HAS_TASK.set(0);
        host.look(&d);
        let evs_no_task = SEQ.with(|v| v.borrow().clone());
        assert_eq!(evs_no_task.iter().filter(|e| e.1 == 0).count(), 1);
        assert_eq!(
            evs_no_task
                .iter()
                .filter(|e| e.1 == OP_SET_TEX_POOL)
                .count(),
            1
        );
    }

    #[test]
    fn non_mesh_before_draw_fast_exits_when_copies_hold_same_submission() {
        let _guard = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
        let prev_sub = COPIES_SUBMISSION.swap(42, Relaxed);
        let prev_hold = COPIES_HOLD.swap(true, Relaxed);
        let mut covered = false;
        let mut stops = [0u64; 10];
        let draw = PDraw {
            prim: 4, // triangles, non-mesh
            ..mesh_draw_rec(1)
        };
        let d = PnVkbMeshDraw {
            record: std::ptr::null(),
            draw: (&raw const draw).cast(),
            returns: std::ptr::null(),
            depth: 0,
            submission: 42,
            skip: false,
            compute: false,
            covered: &mut covered,
            stops: &mut stops,
        };
        // Fast-exit returns before consulting MESHES or locking COPIES.
        // SAFETY: valid `d` and `draw` pointers; fast-exit does not dereference `record`.
        unsafe { pn_vkb_mesh_before_draw(&d) };
        assert!(!covered);
        COPIES_SUBMISSION.store(prev_sub, Relaxed);
        COPIES_HOLD.store(prev_hold, Relaxed);
    }

    #[test]
    fn mesh_non_stop_mask_matches_rendergraph() {
        for op in 0u32..64 {
            let expected = pn_rg_mesh_stop(op) == -1;
            let got = (MESH_NON_STOP_OPS >> op) & 1 != 0;
            assert_eq!(got, expected, "op {op} mismatch");
        }
    }

    #[test]
    fn batch_log_separates_pre_progs_from_states() {
        let mut log = BatchLog::default();
        let make_bp = |prog: u64, stages: i32| {
            let len = 8 + size_of::<PBindProgram>();
            let mut buf = vec![0u8; len];
            buf[0..4].copy_from_slice(&OP_BIND_PROGRAM.to_le_bytes());
            buf[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            buf[8..16].copy_from_slice(&prog.to_le_bytes());
            buf[16..20].copy_from_slice(&stages.to_le_bytes());
            buf
        };
        let b1 = make_bp(0x1000, 0x1);
        let b2 = make_bp(0x2000, 0x2);
        let r1 = Record {
            op: OP_BIND_PROGRAM,
            size: b1.len() as u32,
            at: b1.as_ptr(),
        };
        let r2 = Record {
            op: OP_BIND_PROGRAM,
            size: b2.len() as u32,
            at: b2.as_ptr(),
        };
        log.push_pre_prog(&r1);
        log.push_pre_prog(&r1);
        log.push_pre_prog(&r2);
        log.push_pre_prog(&r1);
        assert_eq!(
            log.pre_progs,
            vec![r1.payload(), r1.payload(), r2.payload(), r1.payload()]
        );
        assert!(log.states.is_empty());

        log.shared_dirty = true;
        log.clear();
        assert!(log.pre_progs.is_empty());
        assert!(!log.shared_dirty);
    }
}
