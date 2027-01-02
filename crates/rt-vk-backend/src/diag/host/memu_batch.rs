// SPDX-License-Identifier: GPL-3.0-or-later
//! The compute work of NVN2 task and mesh draws drawn through compute
//! (peanuts-docs/reference/rendering.md "Mesh draws through compute"; `memu.rs`).
//!
//! After the compute mesh emulation of Hokkaido (pavelgajdo/Hokkaido #569, its arena, and #642, its descriptor budget),
//! which Banana Native brought to this host. GPL-3.0-or-later: `engine/gfx/vk_android/vka_memu_abi.h` has the notices in full.
//!
//! `vka_exec.c`'s look-ahead (`exec/meshes.rs`) finds, when a render pass is about to open, every
//! mesh draw from there to the next record that could change what they read or the pass's targets,
//! and walks those records across the batch phases: `MEMU_ADD` records each draw's shaders,
//! compute pipelines and arguments; `MEMU_SETUP` runs the setup pass; `MEMU_TASK` dispatches each
//! task draw's task workgroups; `MEMU_DIST` runs the distribution pass; `MEMU_MESH` dispatches
//! each draw's mesh workgroups. A single barrier between steps orders the batch's compute work so
//! the pass opens with no render pass break.
//!
//! A draw's entry is the next one of its record in walk order, not the first one of its record
//! (`vka_memu_order.h`: one look-ahead can meet a record more than once). The look-ahead also
//! crosses game barriers (`DM_VK_MESH_EMU_BAR`): each entry keeps how many it crossed before its
//! draw (`bar`); the replay counts the barriers it meets (`vka_memu_bar_met`) and drops the entries
//! past one it did not take inside the pass.

use super::memu::{
    note_batch, note_skip, vka_memu_arena, vka_memu_cs_of, vka_memu_helpers, vka_memu_of,
    vka_memu_vs_of,
};
use super::red;
use super::replay::{vka_depth_zero, vka_replay_device, vka_rt_live};
use super::vk::{
    BIND_COMPUTE, BufferCopy, BufferPart, Handle, MemoryBarrier, STAGE_COMPUTE_SHADER, WriteSet,
    vkCmdBindDescriptorSets, vkCmdBindPipeline, vkCmdCopyBuffer, vkCmdDispatch,
    vkCmdDispatchIndirect, vkCmdPipelineBarrier, vkCmdPushConstants, vkCmdPushDescriptorSetKHR,
    vkUpdateDescriptorSets,
};
use crate::bind_reuse::pn_vkb_bind_reuse_invalidate_push;
use crate::diag::gpu_marks::{pn_vkb_gp_active, pn_vkb_gp_mark, pn_vkb_gp_recorded};
use crate::diag::{PN_VKB_DESC_STORAGE_BUFFER, PnVkbRes};
use crate::drawcall::{PnVkbCallHost, pn_vkb_draw_arena};
use crate::exec::copies::PnVkbScratch;
use crate::exec::meshes::{
    pn_vkb_mesh_barrier, pn_vkb_mesh_bind_flags, pn_vkb_mesh_memu_copy_bytes,
};
use crate::index::PnVkbIndex;
use crate::pipeline::layouts::PnVkbLayout;
use crate::pipeline::shaders::PnVkbReplayShader;
use rt_ir::PDraw;
use rt_pso::{PnMemuLayout, pn_pso_memu_record};
use rt_texture::writeback::pn_tex_wbf_view_of_binding;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// `VKA_MEMU_ORDER_MAX` / `MEMU_MAX`.
const MEMU_MAX: usize = 128;
/// `vka_memu_abi.h` constants.
const REC_WORDS: usize = 32;
const R_TASK_X: u32 = 0;
const R_MESH_X: u32 = 3;
const R_DRAW: u64 = 6;
const R_COUNT: usize = 11;
const R_FIRST: usize = 12;
const R_FLAGS: usize = 13;
const R_WT: usize = 14;
const R_MAXG: usize = 20;
const R_MESH_XA: u32 = 28;
const F_TASK: u32 = 1;
const ARENA_BINDING: u32 = 382;
const REC_BINDING: u32 = 383;
const PUSH_BYTES: u32 = 16;
const VK_WHOLE_SIZE: u64 = u64::MAX;

/// `VKA_R_TEX`, `VKA_R_IMG`, `DMSH_VK_BF_RW` (`vka_bind.h`, `dmsh_abi_vk.h`).
const VKA_R_TEX: u8 = 5;
const VKA_R_IMG: u8 = 6;
const DMSH_VK_BF_RW: u32 = 1;

/// `MEMU_*` batch phases (`meshes.rs`).
const MEMU_BEGIN: c_int = 0;
const MEMU_ADD: c_int = 1;
const MEMU_SETUP: c_int = 2;
const MEMU_TASK: c_int = 3;
const MEMU_DIST: c_int = 4;
const MEMU_MESH: c_int = 5;
const MEMU_END: c_int = 6;

const VKA_NSTAGE: usize = 8;
const REC_BYTES: u64 = (MEMU_MAX * REC_WORDS * 4) as u64;

/// Entries made past a game barrier, entries dropped at a barrier not taken in the pass, and the
/// batches' own barriers. Defined here as plain C globals so `memu.rs` and `compare_memu_host.c`
/// link against the exact same symbols as `vka_memu_draw.inc`.
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
static mut vka_memu_n_cross: u64 = 0;
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
static mut vka_memu_n_dropped: u64 = 0;
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
static mut vka_memu_n_nbar: u64 = 0;

unsafe extern "C" {
    // vka_draw.c
    fn vka_draw_memu_ctx(memu: *mut c_int, cs_groups: *mut u32, res: *mut *mut PnVkbRes) -> Handle;
    fn vka_draw_memu_write(binding: u32, buf: u64, off: u64, range: u64);
    fn vka_draw_memu_resolve(
        d: *const c_void,
        ts: *mut *mut PnVkbReplayShader,
        ms: *mut *mut PnVkbReplayShader,
    ) -> c_int;
    fn walk(
        d: *const c_void,
        st: c_int,
        s: *const PnVkbReplayShader,
        dev_align: u64,
        out: *mut PnVkbRes,
        max: c_int,
        uses_pool: *mut c_int,
        why: *mut c_char,
        whyn: usize,
    ) -> c_int;
    fn stage_writes(
        d: *const c_void,
        st: c_int,
        sh: *const PnVkbReplayShader,
        r: *const PnVkbRes,
        n: c_int,
        pool: c_int,
        c0: *mut c_void,
    ) -> c_int;
    fn sets_push(lay: *const PnVkbLayout, bp: c_int, any_pool: c_int) -> c_int;
    // replay_pipelines.rs
    fn vka_layout_of(
        shaders: *const [*mut PnVkbReplayShader; 8],
        compute: c_int,
        out: *mut PnVkbLayout,
    ) -> c_int;
    fn vka_cs_pipeline(cs: *mut PnVkbReplayShader, lay: *const PnVkbLayout) -> u64;
    // vka_dev.c
    fn vka_scratch(n: u64, align: u64, out: *mut PnVkbScratch) -> c_int;
    fn vka_aux_desc_alloc(dsl: u64) -> u64;
    // vka_exec.c
    fn vka_disp_settle(cb: Handle);
    fn vka_bar_scoped() -> c_int;
    // vka_mem.c
    fn vka_gpu_addr_run(addr: u64, len: u64, buf: *mut u64, off: *mut u64) -> u64;
    // vka_tex.c
    fn vka_tex_id_pending_rec(id: c_int, dim: u8) -> c_int;
    fn vka_tex_id_storage_pending(id: c_int) -> c_int;
    fn vka_tex_id_view(id: c_int, cb: Handle, dim: u8, storage: c_int, layout: *mut i32) -> u64;
}

/// Walk-order record list matching `vka_memu_order.h`.
struct Order {
    p: [*const u8; MEMU_MAX],
    n: usize,
    next: usize,
}

impl Order {
    const fn new() -> Self {
        Self {
            p: [null(); MEMU_MAX],
            n: 0,
            next: 0,
        }
    }

    fn reset(&mut self) {
        self.n = 0;
        self.next = 0;
    }

    fn add(&mut self, rec: *const u8) -> Option<usize> {
        if self.n >= MEMU_MAX {
            return None;
        }
        let i = self.n;
        self.p[i] = rec;
        self.n += 1;
        Some(i)
    }

    fn find(&self, rec: *const u8) -> Option<usize> {
        (self.next..self.n).find(|&i| self.p[i] == rec)
    }

    fn take(&mut self, rec: *const u8) -> Option<usize> {
        let i = self.find(rec)?;
        self.next = i + 1;
        Some(i)
    }

    fn cut(&mut self, bar: &[u16; MEMU_MAX], bars: i32) -> usize {
        let end = self.n;
        while self.n > 0 && i32::from(bar[self.n - 1]) > bars {
            self.n -= 1;
        }
        self.next = self.next.min(self.n);
        end - self.n
    }
}

#[derive(Clone, Copy)]
struct MemuEnt {
    ok: bool,
    rec: usize,
    indexed: bool,
    points: bool,
    task: bool,
    mesh: bool,
    vs: *mut PnVkbReplayShader,
    ts: *mut PnVkbReplayShader,
    ms: *mut PnVkbReplayShader,
    tcs: *mut PnVkbReplayShader,
    mcs: *mut PnVkbReplayShader,
    tl: PnVkbLayout,
    ml: PnVkbLayout,
    tp: u64,
    mp: u64,
}

impl MemuEnt {
    const fn empty() -> Self {
        Self {
            ok: false,
            rec: 0,
            indexed: false,
            points: false,
            task: false,
            mesh: false,
            vs: null_mut(),
            ts: null_mut(),
            ms: null_mut(),
            tcs: null_mut(),
            mcs: null_mut(),
            tl: PnVkbLayout {
                layout: 0,
                set0: 0,
                push: 0,
                descriptors: 0,
            },
            ml: PnVkbLayout {
                layout: 0,
                set0: 0,
                push: 0,
                descriptors: 0,
            },
            tp: 0,
            mp: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct PipeCacheSlot {
    dev: Handle,
    cs: *const PnVkbReplayShader,
    key: u64,
    lay: PnVkbLayout,
    pipe: u64,
}

impl PipeCacheSlot {
    const fn empty() -> Self {
        Self {
            dev: null_mut(),
            cs: null(),
            key: 0,
            lay: PnVkbLayout {
                layout: 0,
                set0: 0,
                push: 0,
                descriptors: 0,
            },
            pipe: 0,
        }
    }
}

struct Batch {
    live: i32,
    ntask: i32,
    bars: i32,
    rw: bool,
    xfer: bool,
    setup: bool,
    dist: bool,
    order: Order,
    entries: [MemuEnt; MEMU_MAX],
    bar: [u16; MEMU_MAX],
    rec: PnVkbScratch,
    arena: u64,
    ctl: u64,
    cap: u32,
    cur: Option<usize>,
    pipes: [PipeCacheSlot; 64],
}

// SAFETY: replay-thread-only access protected by `BATCH`.
unsafe impl Send for Batch {}

impl Batch {
    const fn new() -> Self {
        Self {
            live: 0,
            ntask: 0,
            bars: 0,
            rw: false,
            xfer: false,
            setup: false,
            dist: false,
            order: Order::new(),
            entries: [MemuEnt::empty(); MEMU_MAX],
            bar: [0; MEMU_MAX],
            rec: PnVkbScratch {
                buffer: 0,
                bytes: null_mut(),
                offset: 0,
            },
            arena: 0,
            ctl: 0,
            cap: 0,
            cur: None,
            pipes: [PipeCacheSlot::empty(); 64],
        }
    }

    fn begin(&mut self) {
        self.order.reset();
        self.live = 0;
        self.ntask = 0;
        self.bars = 0;
        self.rw = false;
        self.xfer = false;
        self.setup = false;
        self.dist = false;
        self.cur = None;
    }

    fn bar_met(&mut self, kept: bool) -> usize {
        if kept {
            if self.bars < 65535 {
                self.bars += 1;
            }
            return 0;
        }
        self.order.cut(&self.bar, self.bars)
    }

    fn cached_pipe(
        &mut self,
        cs: *mut PnVkbReplayShader,
        dev: Handle,
    ) -> Option<(PnVkbLayout, u64)> {
        // SAFETY: `cs` is a live replay shader.
        let key = unsafe { (*cs).drawn.key() };
        let slot = &mut self.pipes[((key ^ (key >> 6)) & 63) as usize];
        if slot.dev == dev && slot.cs == cs && slot.key == key && slot.pipe != 0 {
            return Some((slot.lay, slot.pipe));
        }
        let mut c5: [*mut PnVkbReplayShader; VKA_NSTAGE] = [null_mut(); VKA_NSTAGE];
        c5[5] = cs;
        let mut lay = PnVkbLayout::default();
        // SAFETY: `vka_layout_of` and `vka_cs_pipeline` are replay-side C functions.
        let pipe = unsafe {
            if vka_layout_of(&c5, 1, &mut lay) == 0 {
                return None;
            }
            vka_cs_pipeline(cs, &lay)
        };
        if pipe == 0 {
            return None;
        }
        *slot = PipeCacheSlot {
            dev,
            cs,
            key,
            lay,
            pipe,
        };
        Some((lay, pipe))
    }

    fn bar(&self, cb: Handle, mode: c_int) {
        let (mut ss, mut sa, mut ds, mut da) = (0u32, 0u32, 0u32, 0u32);
        // SAFETY: `vka_bar_scoped` and output pointers are valid.
        unsafe {
            pn_vkb_mesh_barrier(
                mode as u32,
                self.rw,
                self.xfer,
                vka_bar_scoped() != 0,
                &mut ss,
                &mut sa,
                &mut ds,
                &mut da,
            );
            let mb = MemoryBarrier {
                src_access: sa,
                dst_access: da,
                ..Default::default()
            };
            vkCmdPipelineBarrier(cb, ss, ds, 0, 1, &mb, 0, null(), 0, null());
            vka_memu_n_nbar += 1;
            if pn_vkb_gp_active != 0 {
                pn_vkb_gp_mark(cb, c"memu_batch.rs".as_ptr(), line!() as c_int + mode);
            }
        }
    }

    fn helper(&mut self, cb: Handle, dist: bool) -> bool {
        let dev = vka_replay_device();
        let (mut ps, mut pd, mut pl, mut sl) = (0u64, 0u64, 0u64, 0u64);
        // SAFETY: output pointers are valid.
        if unsafe { vka_memu_helpers(&mut ps, &mut pd, &mut pl, &mut sl) } == 0 {
            return false;
        }
        let mut set = 0u64;
        if dev.push_descriptors == 0 {
            // SAFETY: allocates a descriptor set for this submission slot.
            set = unsafe { vka_aux_desc_alloc(sl) };
            if set == 0 {
                return false;
            }
        }
        let bi = [
            BufferPart {
                buffer: self.rec.buffer,
                offset: self.rec.offset,
                range: REC_BYTES,
            },
            BufferPart {
                buffer: self.ctl,
                offset: 0,
                range: 64,
            },
            BufferPart {
                buffer: self.arena,
                offset: 0,
                range: VK_WHOLE_SIZE,
            },
        ];
        let w: [WriteSet; 3] = std::array::from_fn(|i| WriteSet {
            set,
            binding: i as u32,
            count: 1,
            kind: i32::from(PN_VKB_DESC_STORAGE_BUFFER),
            buffers: &bi[i],
            ..Default::default()
        });
        // SAFETY: `cb`, pipelines, layout and descriptor arrays stay valid through the calls.
        unsafe {
            vkCmdBindPipeline(cb, BIND_COMPUTE, if dist { pd } else { ps });
            if dev.push_descriptors != 0 {
                vkCmdPushDescriptorSetKHR(cb, BIND_COMPUTE, pl, 0, 3, w.as_ptr());
            } else {
                vkUpdateDescriptorSets(dev.device, 3, w.as_ptr(), 0, null());
                vkCmdBindDescriptorSets(cb, BIND_COMPUTE, pl, 0, 1, &set, 0, null());
            }
            pn_vkb_bind_reuse_invalidate_push(1);
        }
        let mut first = 0usize;
        while first < self.order.n {
            if dist
                && self.entries[first].ok
                && !self.entries[first].ts.is_null()
                && !self.entries[first].task
            {
                first += 1;
                continue;
            }
            let mut end = first + 1;
            while dist
                && end < self.order.n
                && !(self.entries[end].ok
                    && !self.entries[end].ts.is_null()
                    && !self.entries[end].task)
            {
                end += 1;
            }
            let n = if dist {
                (end - first) as u32
            } else {
                self.order.n as u32
            };
            let pc = [first as u32, n, self.cap, 0u32];
            // SAFETY: command buffer and helper layout are valid.
            unsafe {
                vkCmdPushConstants(cb, pl, STAGE_COMPUTE_SHADER, 0, 16, pc.as_ptr().cast());
                vkCmdDispatch(cb, if dist { n } else { n.div_ceil(64) }, 1, 1);
            }
            first = if dist { end } else { self.order.n };
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &mut self,
        cb: Handle,
        res: *mut PnVkbRes,
        sb_align: u64,
        d: *const c_void,
        st: c_int,
        cs: *mut PnVkbReplayShader,
        lay: &PnVkbLayout,
        pipe: u64,
        idx: usize,
        argw: u32,
    ) -> bool {
        let mut pool = 0i32;
        let mut why = [0 as c_char; 200];
        // SAFETY: `d`, `cs`, `res` and `why` are valid for the duration of `walk`.
        let n = unsafe {
            walk(
                d,
                st,
                cs,
                sb_align,
                res,
                512,
                &mut pool,
                why.as_mut_ptr(),
                why.len(),
            )
        };
        if n < 0 {
            static LOGGED: AtomicI32 = AtomicI32::new(0);
            if LOGGED.fetch_add(1, Relaxed) < 8 {
                let stage = if st == 6 { "task" } else { "mesh" };
                // SAFETY: `cs` is live and `why` is NUL-terminated by `walk`.
                let (key, msg) = unsafe {
                    (
                        (*cs).drawn.key(),
                        std::ffi::CStr::from_ptr(why.as_ptr()).to_string_lossy(),
                    )
                };
                red!("{stage} shader through compute {key:016x}: {msg}; skipped");
            }
            return false;
        }
        // SAFETY: `walk` wrote `n` entries into `res`.
        let entries = unsafe { std::slice::from_raw_parts(res, n as usize) };
        for ri in entries {
            if (ri.what == VKA_R_TEX || ri.what == VKA_R_IMG) && ri.tid != 0 {
                // SAFETY: texture lookup functions accept the replay command buffer and resource id.
                let pending = unsafe {
                    vka_tex_id_pending_rec(ri.tid, ri.dim) != 0
                        || (ri.what == VKA_R_IMG && vka_tex_id_storage_pending(ri.tid) != 0)
                };
                if pending {
                    self.xfer = true;
                    let storage = pn_tex_wbf_view_of_binding(
                        ri.what == VKA_R_IMG,
                        u32::from(ri.flags),
                        DMSH_VK_BF_RW,
                    );
                    // SAFETY: creates the image view outside the open render pass.
                    unsafe { vka_tex_id_view(ri.tid, cb, ri.dim, storage, null_mut()) };
                }
            }
        }
        // SAFETY: clears `g_w.n`, writes stage descriptors, appends arena and record bindings, and pushes/binds.
        unsafe {
            vka_draw_memu_write(u32::MAX, 0, 0, 0);
            if stage_writes(d, st, cs, res, n, pool, null_mut()) == 0 {
                return false;
            }
            vka_draw_memu_write(ARENA_BINDING, self.arena, 0, VK_WHOLE_SIZE);
            vka_draw_memu_write(REC_BINDING, self.rec.buffer, self.rec.offset, REC_BYTES);
            if sets_push(lay, BIND_COMPUTE, pool) == 0 {
                return false;
            }
            let pc = [idx as u32, 0, 0, 0];
            vkCmdPushConstants(
                cb,
                lay.layout,
                STAGE_COMPUTE_SHADER,
                0,
                PUSH_BYTES,
                pc.as_ptr().cast(),
            );
            vkCmdBindPipeline(cb, BIND_COMPUTE, pipe);
            if pn_vkb_gp_active != 0 {
                pn_vkb_gp_recorded(b'c' as c_char, (*cs).drawn.key(), 0, 0);
            }
            let arg_off = self.rec.offset + ((idx * REC_WORDS + argw as usize) * 4) as u64;
            vkCmdDispatchIndirect(cb, self.rec.buffer, arg_off);
        }
        true
    }
}

static BATCH: Mutex<Batch> = Mutex::new(Batch::new());

fn bflags(s: *const PnVkbReplayShader) -> c_int {
    // SAFETY: null or a shader living for the process lifetime.
    let Some(s) = (unsafe { s.as_ref() }) else {
        return 0;
    };
    let drawn = &s.drawn;
    if drawn.shader.entry.is_null() {
        return 0;
    }
    if drawn.shader.binds.is_null() {
        return if drawn.entry().bind_count != 0 { 3 } else { 0 };
    }
    drawn.binds().iter().fold(0, |f, b| {
        f | c_int::from(pn_vkb_mesh_bind_flags(b.kind, b.flags))
    })
}

fn can_hoist(bars: c_int, rw: bool, bf: c_int, rc: c_int) -> bool {
    !((bars > 0 && (rw || (bf & 1) != 0)) || (rc != 0 && (bf & 2) != 0))
}

fn memu_arg_align() -> bool {
    // SAFETY: `vka_rt_live()` returns null or the process-lifetime live controls.
    unsafe { vka_rt_live().as_ref() }.is_none_or(|l| l.memu_arg_align.load(Relaxed))
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_bar_met(kept: c_int) {
    let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
    let dropped = mb.bar_met(kept != 0);
    if dropped > 0 {
        // SAFETY: replay-thread-only counter matching `vka_memu_draw.inc`.
        unsafe { vka_memu_n_dropped += dropped as u64 };
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_cur(p: *const u8) {
    let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
    mb.cur = mb.order.take(p);
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_on() -> c_int {
    let (mut memu, mut csg, mut res) = (0, 0, null_mut());
    // SAFETY: replay-thread context query.
    unsafe { vka_draw_memu_ctx(&mut memu, &mut csg, &mut res) };
    memu
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_has(p: *const u8) -> c_int {
    let mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
    c_int::from(mb.order.find(p).is_some())
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_bind_arena() {
    let arena = BATCH.lock().unwrap_or_else(|e| e.into_inner()).arena;
    // SAFETY: appends the arena storage buffer binding to `g_w`.
    unsafe { vka_draw_memu_write(ARENA_BINDING, arena, 0, VK_WHOLE_SIZE) };
}

/// Selects the current prepared mesh entry for `draw_body`. Returns `1` on match (writing `points`
/// and `vs_out`), or `0` after updating `skipped`/`skip_shader` and logging when skipped.
///
/// # Safety
/// `points`, `vs_out`, `skipped`, and `skip_shader` are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_pick(
    ms: *mut PnVkbReplayShader,
    ts: *mut PnVkbReplayShader,
    points: *mut c_int,
    vs_out: *mut *mut PnVkbReplayShader,
    skipped: *mut u64,
    skip_shader: *mut u64,
) -> c_int {
    let ent = {
        let mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
        mb.cur.map(|i| mb.entries[i])
    };
    let Some(e) = ent else {
        note_skip();
        red!("mesh draw through compute that the look-ahead did not prepare: skipped");
        // SAFETY: caller's counter pointer.
        unsafe { *skipped += 1 };
        return 0;
    };
    if !e.ok {
        // SAFETY: caller's counter pointers.
        unsafe {
            *skipped += 1;
            *skip_shader += 1;
        }
        return 0;
    }
    if e.ms != ms || e.ts != ts {
        note_skip();
        // SAFETY: live replay shader pointers or null.
        let (prep, cur) = unsafe {
            (
                e.ms.as_ref().map_or(0, |s| s.drawn.key()),
                ms.as_ref().map_or(0, |s| s.drawn.key()),
            )
        };
        red!(
            "mesh draw through compute prepared for mesh {prep:016x}, drawn with mesh {cur:016x} (the look-ahead's state differed): skipped"
        );
        // SAFETY: caller's counter pointer.
        unsafe { *skipped += 1 };
        return 0;
    }
    // SAFETY: caller's output pointers.
    unsafe {
        *points = c_int::from(e.points);
        *vs_out = e.vs;
    }
    1
}

/// Records the current prepared mesh entry's arena draw.
///
/// # Safety
/// `host`, `held`, and `cmd` come from `vka_draw.c`'s `draw_body`.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_draw_arena(
    host: *const PnVkbCallHost,
    held: *mut PnVkbIndex,
    cmd: Handle,
    flags: u32,
) {
    let (arena, args, ro) = {
        let mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = mb.cur.map(|i| mb.entries[i]) else {
            return;
        };
        let ro = mb.rec.offset + ((e.rec * REC_WORDS) as u64 + R_DRAW) * 4;
        let arena = if e.indexed { mb.arena } else { 0 };
        (arena, mb.rec.buffer, ro)
    };
    // SAFETY: delegates to `pn_vkb_draw_arena` with the active arena and record buffer handles.
    unsafe {
        pn_vkb_draw_arena(
            host,
            held,
            cmd,
            flags,
            arena as usize as *mut c_void,
            args as usize as *mut c_void,
            ro,
        );
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_batch(
    phase: c_int,
    d: *const c_void,
    dw: *const PDraw,
    p: *const u8,
    idx: c_int,
    bars: c_int,
    rc: c_int,
) -> c_int {
    let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
    if phase == MEMU_BEGIN {
        mb.begin();
        return 1;
    }
    let (mut memu, mut cs_groups, mut res_buf) = (0, 0, null_mut());
    // SAFETY: replay-thread context query.
    let cb = unsafe { vka_draw_memu_ctx(&mut memu, &mut cs_groups, &mut res_buf) };
    let dev = vka_replay_device();
    if phase == MEMU_ADD {
        if mb.order.n == MEMU_MAX || cb.is_null() {
            return 1;
        }
        let (mut ts, mut ms) = (null_mut(), null_mut());
        // SAFETY: `d` is valid during `MEMU_ADD`.
        let resolved = unsafe { vka_draw_memu_resolve(d, &mut ts, &mut ms) != 0 };
        let bf = if resolved { bflags(ts) | bflags(ms) } else { 1 };
        if !can_hoist(bars, mb.rw, bf, rc) {
            return 0;
        }
        if mb.live == 0 {
            mb.live = -1;
            let sa = dev.storage_align.max(64);
            // SAFETY: allocates batch record scratch and submission arena.
            let ok = unsafe {
                vka_scratch(REC_BYTES, sa, &mut mb.rec) != 0
                    && vka_memu_arena(cb, &mut mb.arena, &mut mb.ctl, &mut mb.cap) != 0
            };
            if !ok {
                return 1;
            }
            // SAFETY: orders prior dispatches before batch reads.
            unsafe { vka_disp_settle(cb) };
            mb.live = 1;
        }
        if mb.live < 0 {
            return 1;
        }
        let Some(ei) = mb.order.add(p) else {
            return 1;
        };
        let mut ent = MemuEnt::empty();
        ent.rec = ei;
        mb.entries[ei] = ent;
        mb.bar[ei] = bars.clamp(0, 65535) as u16;
        if bars > 0 {
            // SAFETY: replay-thread-only counter matching `vka_memu_draw.inc`.
            unsafe { vka_memu_n_cross += 1 };
        }
        // SAFETY: `vka_scratch` returned writable memory for `MEMU_MAX * REC_WORDS` u32 words.
        let rec = unsafe {
            let ptr = mb.rec.bytes.add(ei * REC_WORDS * 4).cast::<u32>();
            std::slice::from_raw_parts_mut(ptr, REC_WORDS)
        };
        rec.fill(0);
        if !resolved {
            return 1;
        }
        let mi = vka_memu_of(ms);
        let ti = if ts.is_null() {
            null()
        } else {
            vka_memu_of(ts)
        };
        if mi.is_null() || (!ts.is_null() && ti.is_null()) {
            return 1;
        }
        ent.ts = ts;
        ent.ms = ms;
        ent.vs = vka_memu_vs_of(ms);
        // SAFETY: `vka_depth_zero` is a replay query.
        ent.mcs = vka_memu_cs_of(ms, c_int::from(vka_depth_zero() == 0));
        ent.tcs = if ts.is_null() {
            null_mut()
        } else {
            vka_memu_cs_of(ts, 0)
        };
        if ent.vs.is_null() || ent.mcs.is_null() || (!ts.is_null() && ent.tcs.is_null()) {
            mb.entries[ei] = ent;
            return 1;
        }
        let Some((ml, mp)) = mb.cached_pipe(ent.mcs, dev.device) else {
            mb.entries[ei] = ent;
            return 1;
        };
        ent.ml = ml;
        ent.mp = mp;
        if !ts.is_null() {
            let Some((tl, tp)) = mb.cached_pipe(ent.tcs, dev.device) else {
                mb.entries[ei] = ent;
                return 1;
            };
            ent.tl = tl;
            ent.tp = tp;
        }
        // SAFETY: `mi` and `rec` are valid; `ti` is non-null when `ts` is non-null.
        let (indexed, points, wt) = unsafe {
            pn_pso_memu_record(mi, rec.as_mut_ptr());
            let mi_ref: &PnMemuLayout = &*mi;
            let wt = if ti.is_null() { 0 } else { (*ti).payload_words };
            (mi_ref.indexed != 0, mi_ref.points != 0, wt)
        };
        if !ts.is_null() {
            rec[R_FLAGS] |= F_TASK;
        }
        rec[R_WT] = wt;
        rec[R_MAXG] = cs_groups.min(65535);
        // SAFETY: `dw` is valid during `MEMU_ADD`.
        let draw = unsafe { &*dw };
        if draw.ind != 0 {
            let (mut b, mut o) = (0u64, 0u64);
            // SAFETY: checks placed guest memory for indirect `{count, first}` record.
            let placed =
                unsafe { vka_gpu_addr_run(draw.ind, 8, &mut b, &mut o) == 8 && (o & 3) == 0 };
            if !placed {
                static LOGGED: AtomicI32 = AtomicI32::new(0);
                if LOGGED.fetch_add(1, Relaxed) < 4 {
                    red!(
                        "indirect mesh draw record at {:#x} not in placed guest RAM: skipped",
                        draw.ind
                    );
                }
                mb.entries[ei] = ent;
                return 1;
            }
            let copy = BufferCopy {
                from: o,
                to: mb.rec.offset + ((ei * REC_WORDS + R_COUNT) * 4) as u64,
                size: pn_vkb_mesh_memu_copy_bytes(draw.instances),
            };
            // SAFETY: copies indirect record into the batch scratch buffer.
            unsafe { vkCmdCopyBuffer(cb, b, mb.rec.buffer, 1, &copy) };
        } else {
            rec[R_COUNT] = draw.count.max(0) as u32;
            rec[R_FIRST] = draw.first.max(0) as u32;
        }
        ent.indexed = indexed;
        ent.points = points;
        ent.ok = true;
        mb.entries[ei] = ent;
        mb.ntask += c_int::from(!ts.is_null());
        mb.rw |= (bf & 2) != 0;
        return 1;
    }
    if mb.live <= 0 || mb.order.n == 0 {
        return 1;
    }
    match phase {
        MEMU_SETUP => {
            mb.bar(cb, 2);
            mb.setup = mb.helper(cb, false);
            mb.bar(cb, 0);
            c_int::from(mb.setup && mb.ntask > 0)
        }
        MEMU_TASK => {
            let i = idx as usize;
            if mb.setup && i < mb.order.n && mb.entries[i].ok && !mb.entries[i].tcs.is_null() {
                let (tcs, tl, tp) = (mb.entries[i].tcs, mb.entries[i].tl, mb.entries[i].tp);
                mb.entries[i].task = mb.dispatch(
                    cb,
                    res_buf,
                    dev.storage_align,
                    d,
                    6,
                    tcs,
                    &tl,
                    tp,
                    i,
                    R_TASK_X,
                );
            }
            1
        }
        MEMU_DIST => {
            if mb.setup && mb.ntask > 0 {
                mb.bar(cb, 0);
                mb.dist = mb.helper(cb, true);
                mb.bar(cb, 0);
            }
            1
        }
        MEMU_MESH => {
            let i = idx as usize;
            if i < mb.order.n && mb.entries[i].ok {
                let e = mb.entries[i];
                let ok = mb.setup && (e.ts.is_null() || (e.task && mb.dist));
                let argw = if memu_arg_align() {
                    R_MESH_XA
                } else {
                    R_MESH_X
                };
                let dispatched = ok
                    && mb.dispatch(
                        cb,
                        res_buf,
                        dev.storage_align,
                        d,
                        7,
                        e.mcs,
                        &e.ml,
                        e.mp,
                        i,
                        argw,
                    );
                mb.entries[i].mesh = dispatched;
                if !dispatched {
                    mb.entries[i].ok = false;
                }
            }
            1
        }
        MEMU_END => {
            mb.bar(cb, 1);
            note_batch(mb.order.n as u64);
            1
        }
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_duplicate_records_and_cut() {
        let mut o = Order::new();
        let mut bar = [0u16; MEMU_MAX];
        let a = 0x10usize as *const u8;
        let b = 0x20usize as *const u8;
        let i0 = o.add(a).unwrap();
        let i1 = o.add(b).unwrap();
        let i2 = o.add(a).unwrap();
        bar[i0] = 0;
        bar[i1] = 1;
        bar[i2] = 2;
        assert_eq!((i0, i1, i2), (0, 1, 2));
        assert_eq!(o.take(a), Some(0));
        assert_eq!(o.find(a), Some(2));
        assert_eq!(o.cut(&bar, 1), 1);
        assert_eq!(o.n, 2);
        assert_eq!(o.next, 1);
        assert_eq!(o.find(a), None);
        assert_eq!(o.take(b), Some(1));
        assert_eq!(o.cut(&bar, 0), 1);
        assert_eq!(o.n, 1);
        assert_eq!(o.next, 1);
    }

    #[test]
    fn batch_begin_resets_state_and_bar_met_cuts_tail() {
        let mut mb = Batch::new();
        mb.live = 1;
        mb.ntask = 2;
        mb.bars = 3;
        mb.rw = true;
        mb.xfer = true;
        mb.setup = true;
        mb.dist = true;
        mb.cur = Some(0);
        let _ = mb.order.add(0x100usize as *const u8);
        mb.begin();
        assert_eq!(mb.live, 0);
        assert_eq!(mb.ntask, 0);
        assert_eq!(mb.bars, 0);
        assert!(!mb.rw && !mb.xfer && !mb.setup && !mb.dist);
        assert_eq!(mb.cur, None);
        assert_eq!(mb.order.n, 0);

        let e0 = mb.order.add(0x100usize as *const u8).unwrap();
        let e1 = mb.order.add(0x200usize as *const u8).unwrap();
        mb.bar[e0] = 0;
        mb.bar[e1] = 1;
        assert_eq!(mb.bar_met(true), 0);
        assert_eq!(mb.bars, 1);
        assert_eq!(mb.bar_met(false), 0);
        let e2 = mb.order.add(0x300usize as *const u8).unwrap();
        mb.bar[e2] = 2;
        assert_eq!(mb.bar_met(false), 1);
        assert_eq!(mb.order.n, 2);

        mb.bars = 65535;
        assert_eq!(mb.bar_met(true), 0);
        assert_eq!(mb.bars, 65535);
    }

    #[test]
    fn hoist_policy_rejects_barrier_and_rc_hazards() {
        assert!(can_hoist(0, false, 1, 0));
        assert!(can_hoist(0, true, 0, 0));
        assert!(!can_hoist(1, true, 0, 0));
        assert!(!can_hoist(1, false, 1, 0));
        assert!(can_hoist(1, false, 0, 0));
        assert!(can_hoist(0, false, 1, 1));
        assert!(!can_hoist(0, false, 2, 1));
        assert!(!can_hoist(0, false, 3, 1));
    }

    #[test]
    fn bflags_handles_null_shader() {
        assert_eq!(bflags(null()), 0);
    }

    #[test]
    fn pick_reports_missing_failed_and_mismatched_entries() {
        let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
        mb.begin();
        drop(mb);

        let (mut points, mut skipped, mut skip_shader) = (0, 0, 0);
        let mut vs: *mut PnVkbReplayShader = null_mut();
        // SAFETY: local output pointers.
        let r0 = unsafe {
            vka_memu_pick(
                null_mut(),
                null_mut(),
                &mut points,
                &mut vs,
                &mut skipped,
                &mut skip_shader,
            )
        };
        assert_eq!((r0, skipped, skip_shader), (0, 1, 0));

        let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
        mb.entries[0] = MemuEnt::empty();
        mb.cur = Some(0);
        drop(mb);

        let r1 = unsafe {
            vka_memu_pick(
                null_mut(),
                null_mut(),
                &mut points,
                &mut vs,
                &mut skipped,
                &mut skip_shader,
            )
        };
        assert_eq!((r1, skipped, skip_shader), (0, 2, 1));

        let mut mb = BATCH.lock().unwrap_or_else(|e| e.into_inner());
        mb.entries[0].ok = true;
        mb.entries[0].points = true;
        mb.entries[0].vs = 0x1234usize as *mut PnVkbReplayShader;
        mb.cur = Some(0);
        drop(mb);

        let r2 = unsafe {
            vka_memu_pick(
                null_mut(),
                null_mut(),
                &mut points,
                &mut vs,
                &mut skipped,
                &mut skip_shader,
            )
        };
        assert_eq!(r2, 1);
        assert_eq!(points, 1);
        assert_eq!(vs, 0x1234usize as *mut PnVkbReplayShader);
    }

    #[test]
    fn layout_size_matches_vka_layout() {
        assert_eq!(size_of::<PnVkbLayout>(), 24);
        assert_eq!(size_of::<WriteSet>(), 64);
        assert_eq!(size_of::<BufferPart>(), 24);
    }
}
