// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The NVN state a queue keeps between submissions, and the state records that change it.
//!
//! The state lives in the replay's `vka_dstate` (`vka.h`), whose first part is a [`PnVkbState`] read and written in place:
//! no record and no draw copies it. A record that changes what a draw derives something from (the vertex formats, the
//! vertex buffers, a stage's storage buffers or handles, the pushed constants) gives that part a new stamp, and one that
//! repeats what is bound does not, so a draw can keep what it derived.
//!
//! Records are in the game's command memory, which it may overwrite after recording: every range and index is checked
//! here again.

use crate::diag;
use rt_ir::*;
use std::ffi::{c_int, c_void};
use std::ops::Range;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

/// Bit in `PPushConst::compute` indicating `data[0..8]` holds a little-endian `u64` source address resolved at replay time
/// instead of inline constant bytes (matches `PN_NVN_PUSH_DEFERRED` in `rt-nvn`).
pub const PN_VKB_PUSH_CONST_DEFERRED: u16 = 0x8000;

/// NVN stages: 0 vertex, 1 fragment, 2 geometry, 3 tess control, 4 tess evaluation, 5 compute, 6 task, 7 mesh.
const STAGES: usize = 8;

/// A buffer range in guest memory.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRange {
    pub addr: u64,
    pub size: u64,
}

/// What is bound for the shaders, by stage: `vka_bstate` (`vka_bind.h`), read in place.
#[repr(C)]
#[derive(Clone)]
pub struct PnVkbBindings {
    pub ubo: [[PnVkbRange; 16]; 8],
    pub ssbo: [[PnVkbRange; 16]; 8],
    pub tex: [[u64; 256]; 8],
    pub samp: [[u64; 128]; 8],
    pub img: [[u64; 32]; 8],
    pub push: [[u8; 256]; 2],
    pub tex_base: i32,
    pub samp_base: i32,
    pub tex_first: i32,
    pub samp_first: i32,
    pub base_instance: u32,
    pub dispatch: [u32; 3],
    pub nvn2: u32,
    pub samples: u32,
}

/// The state records' part of `vka_dstate` (`vka.h`), read and written in place. The packed words are NVN's state objects
/// as `nvn_obj.h` lays them out ([`Blend`], [`Color`], [`Polygon`], [`DepthStencil`]).
#[repr(C)]
#[derive(Clone)]
pub struct PnVkbState {
    pub b: PnVkbBindings,
    pub blend: [u64; 8],
    pub color: u32,
    pub chmask: u32,
    pub ms: [u8; 10],
    pub poly: u32,
    pub ds: u64,
    pub attr: [u32; 16],
    pub nattr: i32,
    pub stream: [[u32; 2]; 16],
    pub nstream: i32,
    pub vbuf: [PnVkbRange; 16],
    pub st_vmask: [u32; 2],
    pub st_wmask: [u32; 2],
    pub st_ref: [u32; 2],
    /// The polygon offset: factor, units, clamp.
    pub po: [f32; 3],
    pub vp: [[f32; 4]; 16],
    pub dr: [f32; 2],
    pub has_vp: i32,
    pub depth_clamp: i32,
    pub vp_sw: [[u8; 4]; 16],
    pub blend_color: [f32; 4],
    pub alpha_ref: f32,
    /// Primitive restart: on, the index.
    pub restart: [u32; 2],
    pub rast_discard: i32,
    pub tf_on: i32,
    pub patch: i32,
    /// The transform feedback buffers: index, address, size.
    pub tf: [[u64; 3]; 4],
    pub inited: i32,
    pub s_vfmt: u64,
    pub s_vbuf: u64,
    pub s_ssbo: [u64; 8],
    pub s_tex: [u64; 8],
    pub s_push: u64,
}

fn bits(word: u64, at: u32, n: u32) -> u32 {
    (word >> at) as u32 & ((1 << n) - 1)
}

/// `blend_st`: one target's blend state.
#[derive(Clone, Copy)]
pub(crate) struct Blend(pub u64);

impl Blend {
    pub fn target(self) -> usize {
        bits(self.0, 0, 3) as usize
    }
    /// The factors: source and destination colour, source and destination alpha.
    pub fn factors(self) -> [u32; 4] {
        [3, 10, 17, 24].map(|at| bits(self.0, at, 7))
    }
    /// The equations: colour, alpha.
    pub fn equations(self) -> [u32; 2] {
        [bits(self.0, 31, 3), bits(self.0, 34, 3)]
    }
    /// The advanced blend mode, 0 = none.
    pub fn advanced(self) -> u32 {
        bits(self.0, 37, 6)
    }
    /// The advanced mode's source is not premultiplied.
    pub fn not_premultiplied(self) -> bool {
        bits(self.0, 43, 1) != 0
    }
    /// The advanced mode's overlap, 0 = uncorrelated.
    pub fn overlap(self) -> u32 {
        bits(self.0, 44, 2)
    }
}

/// `color_st`: which targets blend, the logic operation, the alpha test.
#[derive(Clone, Copy)]
pub(crate) struct Color(pub u32);

impl Color {
    pub fn blends(self, target: u32) -> bool {
        self.0 >> target & 1 != 0
    }
    pub fn logic_op(self) -> u32 {
        self.0 >> 8 & 0xf
    }
    pub fn alpha_func(self) -> u32 {
        self.0 >> 12 & 0xf
    }
}

/// `poly_st`: culling, winding, fill mode and which modes are offset.
#[derive(Clone, Copy)]
pub(crate) struct Polygon(pub u32);

impl Polygon {
    pub fn cull(self) -> u32 {
        self.0 & 3
    }
    pub fn front(self) -> u32 {
        self.0 >> 2 & 1
    }
    pub fn mode(self) -> u32 {
        self.0 >> 3 & 3
    }
    pub fn offsets(self) -> u32 {
        self.0 >> 5 & 7
    }
}

/// `ds_st`: the depth and stencil tests.
#[derive(Clone, Copy)]
pub(crate) struct DepthStencil(pub u64);

impl DepthStencil {
    pub fn depth_test(self) -> bool {
        self.0 & 1 != 0
    }
    pub fn depth_write(self) -> bool {
        self.0 & 2 != 0
    }
    pub fn depth_func(self) -> u32 {
        bits(self.0, 2, 4)
    }
    pub fn stencil_test(self) -> bool {
        self.0 & 0x40 != 0
    }
    /// The stencil functions: front, back.
    pub fn stencil_funcs(self) -> [u32; 2] {
        [bits(self.0, 7, 4), bits(self.0, 11, 4)]
    }
    /// The stencil operations of the front face, then of the back face: stencil fail, depth fail, pass.
    pub fn stencil_ops(self) -> [[u32; 3]; 2] {
        [[15, 19, 23], [27, 31, 35]].map(|face| face.map(|at| bits(self.0, at, 4)))
    }
}

/// `NVN_BLEND_FUNC_ONE`, `NVN_BLEND_FUNC_ZERO` for colour and alpha, both equations ADD, in the place of target 0.
const BLEND_DEFAULT: u64 = 2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34;
/// `NVN_LOGIC_OP_COPY`, `NVN_ALPHA_FUNC_ALWAYS`, no target blends.
const COLOR_DEFAULT: u32 = 3 << 8 | 8 << 12;
/// No culling, `NVN_FRONT_FACE_CCW`, `NVN_POLYGON_MODE_FILL`, no offset.
const POLY_DEFAULT: u32 = 1 << 2 | 2 << 3;
/// No tests, depth written, `NVN_DEPTH_FUNC_LESS`, `NVN_STENCIL_FUNC_ALWAYS`, every operation `NVN_STENCIL_OP_KEEP`.
const DS_DEFAULT: u64 =
    1 << 1 | 2 << 2 | 8 << 7 | 8 << 11 | 1 << 15 | 1 << 19 | 1 << 23 | 1 << 27 | 1 << 31 | 1 << 35;

/// A record names no pool bases (`BIND_TEX1_NOBASE`, `nvn_obj.h`): it ends after the handle.
const TEX1_NOBASE: i32 = 0x100;

/// A new stamp, never 0 and never given twice, whichever queue's state asks.
/// Allocates thread-local chunks of 4096 stamps from a global atomic counter to avoid
/// per-bind atomic RMWs while remaining globally unique and strictly monotonic per thread.
fn stamp() -> u64 {
    const CHUNK: u64 = 4096;
    static LAST: AtomicU64 = AtomicU64::new(0);
    thread_local! {
        static LOCAL: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    }
    LOCAL.with(|cell| {
        let (mut next, mut end) = cell.get();
        if next == end {
            let base = LAST.fetch_add(CHUNK, Relaxed);
            next = base + 1;
            end = base + CHUNK + 1;
        }
        cell.set((next + 1, end));
        next
    })
}

/// `first .. first + n` when it lies inside `max` slots.
fn span(first: i32, n: i32, max: usize) -> Option<Range<usize>> {
    let (first, n) = (usize::try_from(first).ok()?, usize::try_from(n).ok()?);
    (first <= max && n <= max - first).then(|| first..first + n)
}

/// A stage and a slot below `slots`, as a record names them.
fn slot(stage: i32, index: i32, slots: usize) -> Option<(usize, usize)> {
    let (stage, index) = (usize::try_from(stage).ok()?, usize::try_from(index).ok()?);
    (stage < STAGES && index < slots).then_some((stage, index))
}

/// Takes `new` over; true when something changed.
fn replace<T: Copy + PartialEq>(old: &mut [T], new: &[T]) -> bool {
    let changed = *old != *new;
    if changed {
        old.copy_from_slice(new);
    }
    changed
}

/// Takes over the slots at `at`, of which the first `count` are in use; true when a slot or the count changed.
fn replace_counted<T: Copy + PartialEq>(
    old: &mut [T; 16],
    at: Range<usize>,
    new: &[T],
    count: &mut i32,
) -> bool {
    let end = at.end as i32;
    let grown = end > *count;
    *count = end.max(*count);
    replace(&mut old[at], new) | grown
}

/// The handles of a stage at `first`, when they are inside its table of `N`; a new stamp when one changed.
fn bind_handles<const N: usize>(
    table: &mut [[u64; N]; STAGES],
    stamps: &mut [u64; STAGES],
    stage: i32,
    first: i32,
    handles: &[u64],
) {
    if let (Ok(stage), Some(at)) = (
        usize::try_from(stage),
        span(first, handles.len() as i32, N).filter(|at| !at.is_empty()),
    ) && stage < STAGES
        && replace(&mut table[stage][at], handles)
    {
        stamps[stage] = stamp();
    }
}

impl PnVkbState {
    /// NVN's defaults (`nvn_mtl.m` `state_reset`) in a zeroed state.
    fn defaults(&mut self) {
        self.inited = 1;
        self.patch = 3;
        self.blend = std::array::from_fn(|target| BLEND_DEFAULT | target as u64);
        self.color = COLOR_DEFAULT;
        self.chmask = !0;
        self.poly = POLY_DEFAULT;
        self.ds = DS_DEFAULT;
        self.st_vmask = [0xff; 2];
        self.st_wmask = [0xff; 2];
        self.dr[1] = 1.0;
        self.b.samples = 1;
        self.s_vfmt = stamp();
        self.s_vbuf = stamp();
        self.s_push = stamp();
        for stage in 0..STAGES {
            self.s_ssbo[stage] = stamp();
            self.s_tex[stage] = stamp();
        }
    }

    fn uniform_buffer(&mut self, stage: i32, index: i32, range: PnVkbRange) {
        if let Some((stage, index)) = slot(stage, index, 16) {
            self.b.ubo[stage][index] = range;
        }
    }

    fn vertex_buffers(&mut self, at: Range<usize>, ranges: &[PnVkbRange]) {
        if replace(&mut self.vbuf[at], ranges) {
            self.s_vbuf = stamp();
        }
    }

    /// Attributes from `at.start`: with `whole` they are the whole attribute state, as in the Metal backend, and the
    /// inputs past them read (0, 0, 0, 1); without, the attributes past them keep the earlier binds' formats and offsets.
    fn vertex_attributes(&mut self, at: Range<usize>, attrs: &[u32], whole: bool) {
        let changed = if whole {
            let count = at.end as i32;
            let prev = usize::try_from(self.nattr)
                .unwrap_or(0)
                .min(self.attr.len());
            let tail_end = prev.max(at.end);
            let same = self.attr[..at.start].iter().all(|&v| v == 0)
                && self.attr[at.start..at.end] == *attrs
                && self.attr[at.end..tail_end].iter().all(|&v| v == 0);
            if !same {
                self.attr[..at.start].fill(0);
                self.attr[at.start..at.end].copy_from_slice(attrs);
                self.attr[at.end..tail_end].fill(0);
            }
            let changed = self.nattr != count || !same;
            self.nattr = count;
            changed
        } else {
            replace_counted(&mut self.attr, at, attrs, &mut self.nattr)
        };
        if changed {
            self.s_vfmt = stamp();
        }
    }

    /// Takes one record. False: its op is no state record.
    ///
    /// # Safety
    ///
    /// `a` points to the payload of an `op` record, which holds as many items as it says when that is a valid count.
    unsafe fn take(&mut self, op: u32, a: *const c_void, whole_attributes: bool) -> bool {
        /// The first `n` items of a record's array, which ends with them. Records are 8-byte aligned.
        unsafe fn items<'a, T, U>(array: *const T, n: usize) -> &'a [U] {
            // SAFETY: the record holds them, and T is an array of plain data laid out as U.
            unsafe { std::slice::from_raw_parts(array.cast(), n) }
        }
        // SAFETY: the payload types are those of the op, and only what the record holds is read: the arrays through their
        // count, a state object by its kind, the bases of a handle when it has them.
        unsafe {
            match op {
                // the replay has put these into the state: they name the host's pools and the shaders of a program
                OP_SET_TEX_POOL | OP_SET_SAMP_POOL | OP_BIND_PROGRAM => {}
                OP_BIND_STATE => {
                    let a = a.cast::<PBindState>();
                    let state = (&raw const (*a).bytes).cast::<u8>();
                    match (*a).kind {
                        0 => {
                            let blend = state.cast::<u64>().read_unaligned();
                            self.blend[Blend(blend).target()] = blend;
                        }
                        1 => self.color = state.cast::<u32>().read_unaligned(),
                        2 => self.chmask = state.cast::<u32>().read_unaligned(),
                        3 => self.ms = state.cast::<[u8; 10]>().read(),
                        4 => self.poly = state.cast::<u32>().read_unaligned(),
                        5 => self.ds = state.cast::<u64>().read_unaligned(),
                        _ => {}
                    }
                }
                OP_BIND_VATTR => {
                    let a = a.cast::<PBindVattr>();
                    if let Some(at) = span((*a).first, (*a).n, 16) {
                        let attrs = items(&raw const (*a).st, at.len());
                        self.vertex_attributes(at, attrs, whole_attributes);
                    }
                }
                OP_BIND_VSTREAM => {
                    let a = a.cast::<PBindVstream>();
                    if let Some(at) = span((*a).first, (*a).n, 16) {
                        let streams = items(&raw const (*a).st, at.len());
                        if replace_counted(&mut self.stream, at, streams, &mut self.nstream) {
                            self.s_vfmt = stamp();
                        }
                    }
                }
                OP_BIND_VBUF => {
                    let a = a.cast::<PBindVbuf>();
                    if let Some(at) = span((*a).first, (*a).n, 16) {
                        let ranges = items(&raw const (*a).r, at.len());
                        self.vertex_buffers(at, ranges);
                    }
                }
                OP_BIND_VBUF1 => {
                    let PBindVbuf1 { index, size, addr } = a.cast::<PBindVbuf1>().read();
                    let index = index as usize;
                    if index < 16 {
                        let r = PnVkbRange {
                            addr,
                            size: u64::from(size),
                        };
                        if self.vbuf[index] != r {
                            self.vbuf[index] = r;
                            self.s_vbuf = stamp();
                        }
                    }
                }
                OP_BIND_UBO => {
                    let a = a.cast::<PBindBuf>().read();
                    let (addr, size) = (a.addr, a.size);
                    self.uniform_buffer(a.stage, a.index, PnVkbRange { addr, size });
                }
                OP_BIND_UBO_SMALL => {
                    let a = a.cast::<PBindUboSmall>().read();
                    let (addr, size) = (a.addr, u64::from(a.size));
                    self.uniform_buffer(a.stage.into(), a.index.into(), PnVkbRange { addr, size });
                }
                OP_BIND_SSBO => {
                    let a = a.cast::<PBindBuf>().read();
                    let (addr, size) = (a.addr, a.size);
                    if let Some((stage, index)) = slot(a.stage, a.index, 16)
                        && self.b.ssbo[stage][index] != (PnVkbRange { addr, size })
                    {
                        self.b.ssbo[stage][index] = PnVkbRange { addr, size };
                        self.s_ssbo[stage] = stamp();
                    }
                }
                OP_BIND_TEX | OP_BIND_SAMP | OP_BIND_IMG => {
                    let a = a.cast::<PBindHandles>();
                    let (stage, first, n) = ((*a).stage, (*a).first, (*a).n);
                    let table = if op == OP_BIND_SAMP { 128 } else { 32 };
                    if !(0..=table).contains(&n) {
                        if op == OP_BIND_TEX {
                            static SAID: AtomicI32 = AtomicI32::new(0);
                            diag::red_once(&SAID, || {
                                format!(
                                    "texture bind record with count {n}: overwritten after recording"
                                )
                            });
                        }
                        return true;
                    }
                    let handles = items(&raw const (*a).h, n as usize);
                    let stamps = &mut self.s_tex;
                    match op {
                        OP_BIND_TEX => bind_handles(&mut self.b.tex, stamps, stage, first, handles),
                        OP_BIND_SAMP => {
                            bind_handles(&mut self.b.samp, stamps, stage, first, handles);
                        }
                        _ => bind_handles(&mut self.b.img, stamps, stage, first, handles),
                    }
                }
                OP_BIND_TEX1 => {
                    let a = a.cast::<PBindTex1>();
                    let (stage, h) = ((*a).stage, (*a).h);
                    let (textures, samplers) = if stage & TEX1_NOBASE != 0 {
                        (0, 0)
                    } else {
                        ((*a).tbase, (*a).sbase)
                    };
                    let id = |id: u64, base: i32| match id {
                        0 => 0,
                        _ => id.wrapping_add_signed(base.into()),
                    };
                    let handle = id(h & 0xfffff, textures) | id(h >> 20 & 0xfff, samplers) << 20;
                    if let Some((stage, index)) = slot(stage & !TEX1_NOBASE, (*a).slot, 256)
                        && self.b.tex[stage][index] != handle
                    {
                        self.b.tex[stage][index] = handle;
                        self.s_tex[stage] = stamp();
                    }
                }
                OP_STENCIL => {
                    let a = a.cast::<PStencil>().read();
                    for face in (0..2).filter(|face| a.face >> face & 1 != 0) {
                        match a.which {
                            0 => self.st_vmask[face] = a.value_mask as u32,
                            1 => self.st_wmask[face] = a.mask as u32,
                            _ => self.st_ref[face] = a.r#ref as u32,
                        }
                    }
                }
                OP_POLY_OFFSET => self.po = a.cast::<[f32; 3]>().read(),
                OP_VIEWPORTS => {
                    let a = a.cast::<PViewports>();
                    if let Some(at) = span((*a).first, (*a).n, 16) {
                        let rects: &[[f32; 6]] = items(&raw const (*a).v, at.len());
                        for (old, [x, y, w, h, ..]) in self.vp[at].iter_mut().zip(rects) {
                            *old = [*x, *y, *w, *h];
                        }
                        self.has_vp = 1;
                    }
                }
                OP_DEPTH_RANGE => self.dr = a.cast::<[f32; 2]>().read(),
                OP_DEPTH_CLAMP => self.depth_clamp = a.cast::<PDepthClamp>().read().on,
                OP_VP_SWIZZLE => {
                    let a = a.cast::<PVpSwizzle>();
                    if let Some(at) = span((*a).first, (*a).n, 16) {
                        let swizzles = items(&raw const (*a).sw, at.len());
                        self.vp_sw[at].copy_from_slice(swizzles);
                    }
                }
                OP_BLEND_COLOR => self.blend_color = a.cast::<PBlendColor>().read().rgba,
                OP_ALPHA_REF => self.alpha_ref = a.cast::<PAlphaRef>().read().r#ref,
                OP_PUSH_CONST => {
                    let a = a.cast::<PPushConst>();
                    let raw_compute = (*a).compute;
                    if raw_compute & PN_VKB_PUSH_CONST_DEFERRED != 0 {
                        // Deferred address records must be resolved via `pn_vkb_state_push_deferred`.
                        return true;
                    }
                    let (compute, at) = (raw_compute != 0, usize::from((*a).offset));
                    let size = (*a).size as usize;
                    if at + size <= self.b.push[0].len() {
                        let bytes = items(&raw const (*a).data, size);
                        let block = &mut self.b.push[usize::from(compute)];
                        if replace(&mut block[at..at + size], bytes) && !compute {
                            self.s_push = stamp();
                        }
                    }
                }
                OP_TF_BIND => {
                    let index = a.cast::<PTfBind>().read().index;
                    if let Some(old) = usize::try_from(index).ok().and_then(|i| self.tf.get_mut(i))
                    {
                        *old = a.cast::<[u64; 3]>().read();
                    }
                }
                OP_TF_STATE => {
                    self.tf_on = c_int::from(matches!((*a.cast::<PTfState>()).what, 0 | 3));
                }
                OP_PRIM_RESTART => self.restart = a.cast::<[u32; 2]>().read(),
                OP_PATCH_SIZE => self.patch = a.cast::<PPatchSize>().read().size,
                OP_RAST_DISCARD => self.rast_discard = a.cast::<PRastDiscard>().read().on,
                _ => return false,
            }
        }
        true
    }
}

/// Applies a deferred `OP_PUSH_CONST` record by reading `size` bytes from its stored `u64` source address at replay time.
/// Tries `read_gpu` first (non-zero = read, covering placed/virtual GPU pools), then `read_mem` (0 = read, fault-safe host
/// pointer read). Null, out-of-bounds, and unreadable records are logged once and dropped cleanly.
///
/// # Safety
///
/// `d` must point to a valid [`PnVkbState`] and `a` must point to a readable `PPushConst` with 8 bytes of payload when
/// `PN_VKB_PUSH_CONST_DEFERRED` is set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_push_deferred(
    d: *mut PnVkbState,
    a: *const c_void,
    read_gpu: Option<unsafe extern "C" fn(addr: u64, size: u64, out: *mut c_void) -> c_int>,
    read_mem: Option<unsafe extern "C" fn(addr: u64, out: *mut c_void, size: usize) -> c_int>,
) -> bool {
    // SAFETY: caller guarantees `d` and `a` are valid.
    let (Some(d), Some(pc)) = (unsafe { d.as_mut() }, unsafe {
        a.cast::<PPushConst>().as_ref()
    }) else {
        return false;
    };
    let raw_compute = pc.compute;
    if raw_compute & PN_VKB_PUSH_CONST_DEFERRED == 0 {
        // SAFETY: inline record forwarded directly.
        return unsafe { pn_vkb_state_op(d, OP_PUSH_CONST, a, false) != 0 };
    }
    let compute = (raw_compute & 1) != 0;
    let at = usize::from(pc.offset);
    let size = pc.size as usize;
    let block_len = d.b.push[0].len();
    if at > block_len || size > block_len - at {
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red_once(&SAID, || {
            format!(
                "deferred push constants at {at:#x} + {size:#x}: beyond {block_len:#x}-byte block, dropped"
            )
        });
        return true;
    }
    if size == 0 {
        return true;
    }
    let mut addr_bytes = [0u8; 8];
    // SAFETY: deferred records carry an 8-byte little-endian source address in `data[0..8]`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const pc.data).cast::<u8>(),
            addr_bytes.as_mut_ptr(),
            8,
        );
    }
    let src = u64::from_le_bytes(addr_bytes);
    if src == 0 {
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red_once(&SAID, || {
            "deferred push constants: null source address, dropped".into()
        });
        return true;
    }
    let mut buf = [0u8; 256];
    let ok_gpu = read_gpu
        // SAFETY: `buf` has room for `size <= 256` bytes.
        .is_some_and(|f| unsafe { f(src, size as u64, buf.as_mut_ptr().cast()) } != 0);
    let ok = ok_gpu
        || read_mem
            // SAFETY: `buf` has room for `size <= 256` bytes.
            .is_some_and(|f| unsafe { f(src, buf.as_mut_ptr().cast(), size) } == 0);
    if !ok {
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red_once(&SAID, || {
            format!(
                "deferred push constants at {src:#x} (+{size} bytes) are unreadable at replay: dropped"
            )
        });
        return true;
    }
    let block = &mut d.b.push[usize::from(compute)];
    if replace(&mut block[at..at + size], &buf[..size]) && !compute {
        d.s_push = stamp();
    }
    true
}

/// NVN's defaults in a zeroed state, with new stamps.
///
/// # Safety
///
/// `d` is null or points to a zeroed state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_defaults(d: *mut PnVkbState) {
    // SAFETY: as documented; zeros are a valid state.
    if let Some(d) = unsafe { d.as_mut() } {
        d.defaults();
    }
}

/// The records that are state and nothing else, a bit for each `OP_*`: no pass ends at one, and the replay looks nothing up
/// for them.
const PLAIN: u64 = {
    let ops = [
        OP_BIND_STATE,
        OP_BIND_VATTR,
        OP_BIND_VSTREAM,
        OP_BIND_VBUF,
        OP_BIND_VBUF1,
        OP_BIND_UBO,
        OP_BIND_UBO_SMALL,
        OP_BIND_SSBO,
        OP_BIND_TEX,
        OP_BIND_TEX1,
        OP_BIND_SAMP,
        OP_BIND_IMG,
        OP_STENCIL,
        OP_POLY_OFFSET,
        OP_VIEWPORTS,
        OP_DEPTH_RANGE,
        OP_DEPTH_CLAMP,
        OP_VP_SWIZZLE,
        OP_BLEND_COLOR,
        OP_ALPHA_REF,
        OP_PUSH_CONST,
        OP_TF_BIND,
        OP_PRIM_RESTART,
        OP_PATCH_SIZE,
        OP_RAST_DISCARD,
    ];
    let (mut set, mut i) = (0, 0);
    while i < ops.len() {
        set |= 1 << ops[i];
        i += 1;
    }
    set
};

/// Takes the state records from `p` on, up to the first that is anything else, and returns that one; `n` grows by those
/// taken. A draw has some 20 of them before it, so they are not worth a trip through the replay's record loop each. Textures
/// whose handles are read at the replay end it too: only the replay can read them.
///
/// # Safety
///
/// `d` points to a state, `p` to a record of a list that ends (`OP_END`, `OP_JUMP`), `n` to a number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_run(
    d: *mut PnVkbState,
    p: *const u8,
    whole_attributes: bool,
    n: *mut u32,
) -> *const u8 {
    // SAFETY: null `scissor`/`has_sc` preserves the legacy stop-at-OP_SCISSOR behavior.
    unsafe {
        pn_vkb_state_run_sc(
            d,
            p,
            whole_attributes,
            n,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
}

/// Like [`pn_vkb_state_run`], but also consumes `OP_SCISSOR` directly into `scissor` (16-byte `PScissor`) and sets
/// `*has_sc = 1` without leaving the fast loop. Stops at `OP_SCISSOR` when `scissor`/`has_sc` is null or the record is
/// shorter than `8 + sizeof(PScissor)`.
///
/// # Safety
///
/// As [`pn_vkb_state_run`]; when non-null, `scissor` must hold at least 16 writable bytes and `has_sc` a writable `c_int`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_run_sc(
    d: *mut PnVkbState,
    mut p: *const u8,
    whole_attributes: bool,
    n: *mut u32,
    scissor: *mut c_void,
    has_sc: *mut c_int,
) -> *const u8 {
    // SAFETY: as documented: a record's header, then its payload.
    unsafe {
        let d = &mut *d;
        if d.inited == 0 {
            return p;
        }
        let mut taken_n = 0u32;
        loop {
            let [op, size] = p.cast::<[u32; 2]>().read_unaligned();
            let a = p.add(8).cast::<c_void>();
            if op == OP_SCISSOR {
                let need = 8 + std::mem::size_of::<PScissor>() as u32;
                if scissor.is_null() || has_sc.is_null() || size < need {
                    *n += taken_n;
                    return p;
                }
                std::ptr::copy_nonoverlapping(
                    a.cast::<u8>(),
                    scissor.cast::<u8>(),
                    std::mem::size_of::<PScissor>(),
                );
                *has_sc = 1;
                p = p.add(size as usize);
                taken_n += 1;
                continue;
            }
            if op >= 64
                || PLAIN >> op & 1 == 0
                || size < 8
                || op == OP_BIND_TEX && (*a.cast::<PBindHandles>()).defer != 0
            {
                *n += taken_n;
                return p;
            }
            let taken = d.take(op, a, whole_attributes);
            debug_assert!(taken);
            p = p.add(size as usize);
            taken_n += 1;
        }
    }
}

/// Takes a record of a list: 1 = a state record, taken; 0 = any other. `whole_attributes` is `DM_VK_VATTR_CLEAR`.
///
/// # Safety
///
/// `d` points to an initialised state and `a` to the payload of a record of `op`, 8-byte aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_op(
    d: *mut PnVkbState,
    op: u32,
    a: *const c_void,
    whole_attributes: bool,
) -> c_int {
    // SAFETY: as documented.
    let d = unsafe { &mut *d };
    // SAFETY: as documented.
    c_int::from(unsafe { d.take(op, a, whole_attributes) })
}

#[cfg(test)]
impl PnVkbState {
    /// A queue's state before its first record.
    pub(crate) fn fresh() -> Box<Self> {
        let mut d = Box::<Self>::new_uninit();
        // SAFETY: zeros are a valid state, and what the defaults start from.
        let mut d = unsafe {
            d.as_mut_ptr().write_bytes(0, 1);
            d.assume_init()
        };
        d.defaults();
        d
    }
}

// What the C made of 200,000 records is compared in tests/c_state.rs.
#[cfg(test)]
mod tests {
    use super::*;

    fn op<T>(d: &mut PnVkbState, op: u32, a: &T) -> c_int {
        // SAFETY: a record's payload.
        unsafe { pn_vkb_state_op(d, op, std::ptr::from_ref(a).cast(), true) }
    }

    /// Records one after the other as a list has them, and where the last one, the END, is.
    fn list(records: &[(u32, Vec<u32>)]) -> (Vec<u64>, Vec<usize>) {
        let (mut words, mut starts) = (Vec::new(), Vec::new());
        for (op, payload) in records {
            starts.push(words.len());
            let size = 8 + payload.len().next_multiple_of(2) as u64 * 4;
            words.push(size << 32 | u64::from(*op));
            let pair =
                |p: &[u32]| u64::from(p[0]) | u64::from(p.get(1).copied().unwrap_or(0)) << 32;
            words.extend(payload.chunks(2).map(pair));
        }
        (words, starts)
    }

    #[test]
    fn a_run_takes_what_the_records_one_by_one_do_and_ends_where_state_does() {
        let handles = |defer: u32| {
            let mut a = vec![1, 0, 2, defer, 0, 0, 0, 0];
            a.resize(std::mem::offset_of!(PBindHandles, h) / 4 + 4, 7);
            a
        };
        let states = [
            (OP_BIND_STATE, vec![1, 0x1234]),
            (OP_BLEND_COLOR, vec![1, 2, 3, 4]),
            (OP_BIND_TEX, handles(0)),
            (OP_BIND_VBUF1, vec![3, 64, 0x1000, 0]),
            (OP_PATCH_SIZE, vec![9]),
        ];
        for end in [
            (OP_END, vec![]),
            (OP_DRAW, vec![4; 6]),
            (OP_BIND_TEX, handles(1)),
            (OP_SET_TEX_POOL, vec![0, 0]),
            (OP_BIND_PROGRAM, vec![0; 4]),
            (OP_SCISSOR, vec![0; 4]),
            (OP_TF_STATE, vec![0; 4]),
            (70, vec![]),
        ] {
            let mut records = states.to_vec();
            records.push(end);
            let (words, starts) = list(&records);
            let (mut run, mut single) = (PnVkbState::fresh(), PnVkbState::fresh());
            let (p, mut n) = (words.as_ptr().cast::<u8>(), 7);
            // SAFETY: the list ends with a record that is no state.
            let at = unsafe { pn_vkb_state_run(&mut *run, p, true, &mut n) };
            assert_eq!(at.addr() - p.addr(), starts[5] * 8);
            assert_eq!(n, 12);
            for &start in &starts[..5] {
                // SAFETY: a state record's payload.
                let taken = unsafe {
                    pn_vkb_state_op(
                        &mut *single,
                        words[start] as u32,
                        words[start + 1..].as_ptr().cast(),
                        true,
                    )
                };
                assert_eq!(taken, 1);
            }
            assert_eq!(run.color, 0x1234);
            assert_eq!(run.patch, 9);
            let seen = |d: &PnVkbState| {
                (
                    d.color,
                    d.blend_color.map(|c| c.to_bits()),
                    d.b.tex,
                    d.vbuf[3].addr,
                    d.patch,
                )
            };
            assert!(seen(&run) == seen(&single));
        }
    }

    #[test]
    fn a_run_takes_every_state_record_but_those_the_replay_looks_up() {
        const LOOKED_UP: [u32; 4] = [
            OP_SET_TEX_POOL,
            OP_SET_SAMP_POOL,
            OP_BIND_PROGRAM,
            OP_TF_STATE,
        ];
        for op in 0..OP_COUNT {
            let (words, starts) = list(&[(op, vec![0; 128]), (OP_END, vec![])]);
            let (p, mut n) = (words.as_ptr().cast::<u8>(), 0);
            // SAFETY: a payload of zeros, longer than any, and a list that ends.
            let (state, at) = unsafe {
                (
                    pn_vkb_state_op(&mut *PnVkbState::fresh(), op, p.add(8).cast(), true) != 0,
                    pn_vkb_state_run(&mut *PnVkbState::fresh(), p, true, &mut n),
                )
            };
            let taken = state && !LOOKED_UP.contains(&op);
            assert_eq!(n, u32::from(taken), "{}", OP_NAMES[op as usize]);
            assert_eq!(at.addr() - p.addr(), if taken { starts[1] * 8 } else { 0 });
        }
    }

    #[test]
    fn a_record_that_cannot_be_one_ends_the_run() {
        let words = [u64::from(OP_PATCH_SIZE) | 4 << 32, 0];
        let (p, mut n) = (words.as_ptr().cast(), 0);
        // SAFETY: only the header is read.
        assert_eq!(
            unsafe { pn_vkb_state_run(&mut *PnVkbState::fresh(), p, true, &mut n) },
            p
        );
        assert_eq!(n, 0);
    }

    #[test]
    fn a_queue_that_was_not_set_up_is_left_to_the_replay() {
        let (words, _) = list(&[(OP_PATCH_SIZE, vec![9]), (OP_END, vec![])]);
        let mut d = PnVkbState::fresh();
        d.inited = 0;
        let (p, mut n) = (words.as_ptr().cast(), 0);
        // SAFETY: the list ends.
        assert_eq!(unsafe { pn_vkb_state_run(&mut *d, p, true, &mut n) }, p);
        assert_eq!((n, d.patch), (0, 3));
    }

    #[test]
    fn a_queue_starts_with_nvns_defaults() {
        let d = PnVkbState::fresh();
        assert_eq!(d.patch, 3, "a patch has 3 control points");
        for (target, blend) in d.blend.map(Blend).into_iter().enumerate() {
            assert_eq!(blend.target(), target);
            assert_eq!(blend.factors(), [2, 1, 2, 1], "ONE, ZERO");
            assert_eq!(blend.equations(), [1, 1], "ADD");
            assert_eq!(blend.advanced(), 0);
        }
        let color = Color(d.color);
        assert_eq!((color.logic_op(), color.alpha_func()), (3, 8));
        assert!((0..8).all(|target| !color.blends(target)));
        let poly = Polygon(d.poly);
        assert_eq!((poly.cull(), poly.front(), poly.mode()), (0, 1, 2));
        let ds = DepthStencil(d.ds);
        assert!(!ds.depth_test() && ds.depth_write() && !ds.stencil_test());
        assert_eq!((ds.depth_func(), ds.stencil_funcs()), (2, [8, 8]));
        assert_eq!(ds.stencil_ops(), [[1; 3]; 2]);
        assert_eq!((d.dr, d.chmask, d.b.samples), ([0.0, 1.0], !0, 1));
    }

    #[test]
    fn only_a_record_that_changes_something_gives_a_new_stamp() {
        let mut d = PnVkbState::fresh();
        let mut a = PBindVbuf {
            first: 2,
            n: 1,
            r: [[0; 2]; 16],
        };
        a.r[0] = [0x1000, 64];
        let first = d.s_vbuf;
        assert_eq!(op(&mut d, OP_BIND_VBUF, &a), 1);
        let bound = d.s_vbuf;
        assert!(bound > first);
        op(&mut d, OP_BIND_VBUF, &a);
        assert_eq!(d.s_vbuf, bound);
        let uniform = PBindBuf {
            stage: 1,
            index: 3,
            addr: 0x2000,
            size: 16,
        };
        op(&mut d, OP_BIND_UBO, &uniform);
        let range = d.b.ubo[1][3];
        assert_eq!((range.addr, range.size), (0x2000, 16));
        assert_eq!(op(&mut d, OP_DRAW, &0u64), 0, "no state record");
    }

    #[test]
    fn a_range_that_leaves_its_table_is_not_taken() {
        let mut d = PnVkbState::fresh();
        for (first, n) in [
            (-1, 1),
            (17, 0),
            (16, 1),
            (1, 16),
            (0, -1),
            (i32::MAX, i32::MAX),
        ] {
            let a = PViewports {
                first,
                n,
                v: [[1.0; 6]; 16],
            };
            op(&mut d, OP_VIEWPORTS, &a);
            assert_eq!(d.has_vp, 0, "{first} {n}");
        }
        let a = PBindHandles {
            stage: 0,
            first: i32::MAX,
            n: 1,
            defer: 0,
            src: 0,
            h: [7; 32],
        };
        op(&mut d, OP_BIND_TEX, &a);
        let push = PPushConst {
            compute: 0,
            offset: 1,
            size: u32::MAX,
            data: [],
        };
        op(&mut d, OP_PUSH_CONST, &push);
        assert!(d.b.tex.as_flattened().iter().all(|h| *h == 0));
    }

    #[repr(C, align(8))]
    struct DeferredPush {
        hdr: PPushConst,
        src: u64,
    }

    unsafe extern "C" fn mock_read_gpu(addr: u64, size: u64, out: *mut c_void) -> c_int {
        if addr == 0x2000 && size <= 8 {
            let bytes = [0xAAu8, 0xBB, 0xCC, 0xDD, 0x11, 0x22, 0x33, 0x44];
            // SAFETY: caller provides `size` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), size as usize);
            }
            return 1;
        }
        0
    }

    unsafe extern "C" fn mock_read_mem(addr: u64, out: *mut c_void, size: usize) -> c_int {
        if addr == 0 || addr == 0xDEAD {
            return -1;
        }
        // SAFETY: test passes a valid stack slice pointer as `addr`.
        unsafe {
            std::ptr::copy_nonoverlapping(addr as *const u8, out.cast::<u8>(), size);
        }
        0
    }

    #[test]
    fn deferred_push_constants_resolve_at_replay_and_guard_bad_inputs() {
        let mut d = PnVkbState::fresh();
        let mut host_buf = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let gfx_stamp_before = d.s_push;

        // Mutate after constructing record; replay must see mutated bytes.
        let gfx = DeferredPush {
            hdr: PPushConst {
                compute: PN_VKB_PUSH_CONST_DEFERRED,
                offset: 16,
                size: 8,
                data: [],
            },
            src: host_buf.as_ptr().addr() as u64,
        };
        host_buf.copy_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]);
        // Calling `pn_vkb_state_op` directly must ignore deferred records without dereferencing `src`.
        op(&mut d, OP_PUSH_CONST, &gfx);
        assert_eq!(&d.b.push[0][16..24], &[0; 8]);
        assert_eq!(d.s_push, gfx_stamp_before);

        // Resolving via host callback reads updated bytes and bumps `s_push`.
        // SAFETY: valid state and `DeferredPush`.
        let ok = unsafe {
            pn_vkb_state_push_deferred(
                &mut *d,
                (&raw const gfx).cast(),
                Some(mock_read_gpu),
                Some(mock_read_mem),
            )
        };
        assert!(ok);
        assert_eq!(&d.b.push[0][16..24], &[9, 8, 7, 6, 5, 4, 3, 2]);
        assert_ne!(d.s_push, gfx_stamp_before);

        // Compute deferred push reads from GPU reader first and does not bump graphics `s_push`.
        let gfx_stamp_mid = d.s_push;
        let cs = DeferredPush {
            hdr: PPushConst {
                compute: 1 | PN_VKB_PUSH_CONST_DEFERRED,
                offset: 32,
                size: 4,
                data: [],
            },
            src: 0x2000,
        };
        // SAFETY: valid state and `DeferredPush`.
        assert!(unsafe {
            pn_vkb_state_push_deferred(
                &mut *d,
                (&raw const cs).cast(),
                Some(mock_read_gpu),
                Some(mock_read_mem),
            )
        });
        assert_eq!(&d.b.push[1][32..36], &[0xAA, 0xBB, 0xCC, 0xDD]);
        assert_eq!(d.s_push, gfx_stamp_mid);

        // Null, unreadable, and out-of-bounds records are dropped cleanly.
        for bad in [
            DeferredPush {
                hdr: PPushConst {
                    compute: PN_VKB_PUSH_CONST_DEFERRED,
                    offset: 0,
                    size: 4,
                    data: [],
                },
                src: 0,
            },
            DeferredPush {
                hdr: PPushConst {
                    compute: PN_VKB_PUSH_CONST_DEFERRED,
                    offset: 0,
                    size: 4,
                    data: [],
                },
                src: 0xDEAD,
            },
            DeferredPush {
                hdr: PPushConst {
                    compute: PN_VKB_PUSH_CONST_DEFERRED,
                    offset: 256,
                    size: 4,
                    data: [],
                },
                src: 0x2000,
            },
            DeferredPush {
                hdr: PPushConst {
                    compute: PN_VKB_PUSH_CONST_DEFERRED,
                    offset: 4,
                    size: u32::MAX,
                    data: [],
                },
                src: 0x2000,
            },
        ] {
            // SAFETY: valid state and `DeferredPush`.
            assert!(unsafe {
                pn_vkb_state_push_deferred(
                    &mut *d,
                    (&raw const bad).cast(),
                    Some(mock_read_gpu),
                    Some(mock_read_mem),
                )
            });
        }
        assert_eq!(&d.b.push[0][0..4], &[0; 4]);
    }

    #[test]
    fn stamp_allocator_is_unique_across_threads_and_monotonic_per_thread() {
        let mut prev = 0u64;
        let mut main_stamps = Vec::with_capacity(5000);
        for _ in 0..5000 {
            let s = stamp();
            assert!(s > prev);
            prev = s;
            main_stamps.push(s);
        }
        let handles: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    let mut out = Vec::with_capacity(200);
                    let mut last = 0u64;
                    for _ in 0..200 {
                        let s = stamp();
                        assert!(s > last);
                        last = s;
                        out.push(s);
                    }
                    out
                })
            })
            .collect();
        let mut all: std::collections::HashSet<u64> = main_stamps.into_iter().collect();
        for h in handles {
            for s in h.join().expect("thread finished") {
                assert!(all.insert(s), "duplicate stamp {s}");
            }
        }
        assert_eq!(all.len(), 5000 + 4 * 200);
    }

    #[test]
    fn vattr_whole_and_single_slot_fast_paths_preserve_stamps() {
        let mut d = PnVkbState::fresh();
        let mut vattr = PBindVattr {
            first: 1,
            n: 2,
            st: [0; 16],
        };
        vattr.st[0] = 0x11;
        vattr.st[1] = 0x22;
        let s0 = d.s_vfmt;
        assert_eq!(op(&mut d, OP_BIND_VATTR, &vattr), 1);
        let s1 = d.s_vfmt;
        assert!(s1 > s0);
        assert_eq!(d.nattr, 3);
        assert_eq!(&d.attr[..4], &[0, 0x11, 0x22, 0]);
        // Repeating the exact same whole bind must not bump stamp.
        assert_eq!(op(&mut d, OP_BIND_VATTR, &vattr), 1);
        assert_eq!(d.s_vfmt, s1);
        // Slots at or beyond `nattr` are already zeroed by defaults/prior binds and are not scanned on `whole: true`.
        d.attr[7] = 0x99;
        assert_eq!(op(&mut d, OP_BIND_VATTR, &vattr), 1);
        assert_eq!(d.s_vfmt, s1);
        assert_eq!(d.attr[7], 0x99);
        // Reset and prove a `whole: false` bind raising `nattr` is cleared on the next `whole: true` bind.
        d.attr[7] = 0;
        let mut partial = PBindVattr {
            first: 7,
            n: 1,
            st: [0; 16],
        };
        partial.st[0] = 0x99;
        assert_eq!(
            unsafe {
                pn_vkb_state_op(
                    &mut *d,
                    OP_BIND_VATTR,
                    std::ptr::from_ref(&partial).cast(),
                    false,
                )
            },
            1
        );
        assert_eq!(d.nattr, 8);
        assert_eq!(d.attr[7], 0x99);
        let s2 = d.s_vfmt;
        assert_eq!(op(&mut d, OP_BIND_VATTR, &vattr), 1);
        assert!(d.s_vfmt > s2);
        assert_eq!(d.nattr, 3);
        assert_eq!(&d.attr[..8], &[0, 0x11, 0x22, 0, 0, 0, 0, 0]);

        // OP_BIND_VBUF1 fast path.
        let vb = PBindVbuf1 {
            index: 4,
            size: 128,
            addr: 0x4000,
        };
        let vs0 = d.s_vbuf;
        assert_eq!(op(&mut d, OP_BIND_VBUF1, &vb), 1);
        let vs1 = d.s_vbuf;
        assert!(vs1 > vs0);
        assert_eq!(
            d.vbuf[4],
            PnVkbRange {
                addr: 0x4000,
                size: 128
            }
        );
        assert_eq!(op(&mut d, OP_BIND_VBUF1, &vb), 1);
        assert_eq!(d.s_vbuf, vs1);

        // OP_BIND_TEX1 fast path (with and without TEX1_NOBASE).
        let t1 = PBindTex1 {
            stage: 1 | TEX1_NOBASE,
            slot: 3,
            h: 0x0020_0005,
            tbase: 100,
            sbase: 10,
        };
        let ts0 = d.s_tex[1];
        assert_eq!(op(&mut d, OP_BIND_TEX1, &t1), 1);
        let ts1 = d.s_tex[1];
        assert!(ts1 > ts0);
        assert_eq!(d.b.tex[1][3], 0x0020_0005);
        assert_eq!(op(&mut d, OP_BIND_TEX1, &t1), 1);
        assert_eq!(d.s_tex[1], ts1);
        let t2 = PBindTex1 {
            stage: 1,
            slot: 3,
            h: 0x0020_0005,
            tbase: 100,
            sbase: 10,
        };
        assert_eq!(op(&mut d, OP_BIND_TEX1, &t2), 1);
        assert!(d.s_tex[1] > ts1);
        assert_eq!(d.b.tex[1][3], 105 | (12 << 20));
    }

    #[test]
    fn state_run_sc_consumes_scissor_and_keeps_running() {
        let records = [
            (OP_BIND_STATE, vec![1, 0x1234]),
            (OP_SCISSOR, vec![10, 20, 320, 240]),
            (OP_PATCH_SIZE, vec![9]),
            (OP_SCISSOR, vec![1, 2, 1280, 720]),
            (OP_DRAW, vec![4; 6]),
        ];
        let (words, starts) = list(&records);
        let mut d = PnVkbState::fresh();
        let mut sc = PScissor {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        let mut has_sc = 0;
        let (p, mut n) = (words.as_ptr().cast::<u8>(), 0u32);
        // SAFETY: `words` holds valid records ending in OP_DRAW; `sc` is a writable PScissor.
        let at = unsafe {
            pn_vkb_state_run_sc(
                &mut *d,
                p,
                true,
                &mut n,
                std::ptr::from_mut(&mut sc).cast(),
                &mut has_sc,
            )
        };
        assert_eq!(at.addr() - p.addr(), starts[4] * 8);
        assert_eq!(n, 4);
        assert_eq!(has_sc, 1);
        assert_eq!((sc.x, sc.y, sc.w, sc.h), (1, 2, 1280, 720));
        assert_eq!((d.color, d.patch), (0x1234, 9));

        // Truncated OP_SCISSOR (< 24 bytes) must stop without overwriting `sc` or `has_sc`.
        let short = [u64::from(OP_SCISSOR) | 16 << 32, 0, 0];
        let (sp, mut sn, mut sh) = (short.as_ptr().cast::<u8>(), 0u32, 0);
        let mut keep = PScissor {
            x: 7,
            y: 8,
            w: 9,
            h: 10,
        };
        // SAFETY: only the header is inspected before stopping.
        let sat = unsafe {
            pn_vkb_state_run_sc(
                &mut *d,
                sp,
                true,
                &mut sn,
                std::ptr::from_mut(&mut keep).cast(),
                &mut sh,
            )
        };
        assert_eq!(sat, sp);
        assert_eq!((sn, sh), (0, 0));
        assert_eq!((keep.x, keep.y, keep.w, keep.h), (7, 8, 9, 10));

        // Null scissor pointers preserve legacy stop-at-OP_SCISSOR behavior.
        let (np, mut nn) = (words.as_ptr().cast::<u8>(), 0u32);
        // SAFETY: null pointers trigger early stop before OP_SCISSOR payload read.
        let nat = unsafe {
            pn_vkb_state_run_sc(
                &mut *PnVkbState::fresh(),
                np,
                true,
                &mut nn,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(nat.addr() - np.addr(), starts[1] * 8);
        assert_eq!(nn, 1);
    }
}
