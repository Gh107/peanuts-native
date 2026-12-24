// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_BIND_REUSE`: a shader stage of a draw keeps what the draw before it resolved and wrote for the same inputs.
//!
//! The replay resolves every binding of every stage for each draw (the lookup) and then makes the descriptors. Both give
//! what they gave before when nothing they read has changed. The lookup reads the shader's records, the uniform ranges, the
//! texture, sampler and image handles and the storage ranges of [`crate::state`]. The descriptors also read the pushed
//! constants, the base instance, the sample count (set between the two) and the alpha test.
//!
//! What the inputs cannot tell is looked at each time, or the stage takes the whole way:
//! - A handle or an address read from guest memory changes without a bind: such a stage is never kept.
//! - An inline update that waits over a uniform buffer: the buffer's address is the same and its content is not in guest
//!   memory yet, so the draw needs a copy with the update in it. The copy the replay made for a draw before is taken while
//!   no update or other write came over it since, as the replay itself does; else the stage takes the whole way. So it does
//!   when the updates are in guest memory and the buffer is bound in place again. (Pokémon Brilliant Diamond makes about
//!   320 such updates a frame.)
//! - A texture's view is asked for again, which also marks its image as used by the submission.
//! - Each buffer's range is told to the hazard tracker again, for a barrier may have emptied it.
//! - What the shader writes, texel buffers and raw global memory are noted where they are bound: their descriptors are made
//!   again.
//!
//! The kept writes stay where they are in the replay's array, so they hold only for a stage that comes at the same place in
//! the very next set. Nothing is kept from one submission to the next.
//!
//! `DM_VK_BIND_REUSE=2` checks the rule: every stage takes the whole way, and what would have been kept is compared with it.

use crate::diag::{self, PN_VKB_RES_BUF, PN_VKB_RES_DRV, PN_VKB_RES_WRITE, PnVkbRes};
use crate::state::{Color, PnVkbRange, PnVkbState};
use crate::texture::vk::{
    DescriptorWords, UNIFORM_BUFFER, buffer_range, descriptor_words, set_buffer, set_image,
};
use rt_pso::module::library::{
    Bind, CBUF, DRVCB, IMG_UBO, SAMP_ID, SAMP_UBO, SET_DRAW, TEX_UBO, UBO_PTR,
};
use rt_rendergraph::ubtrk::{PnRgUbTracker, pn_rg_ubtrk_add};
use rt_rendergraph::{PnRgUbQueue, pn_rg_ub_memo_find, pn_rg_ub_overlaps};
use std::cell::UnsafeCell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::Ordering::Relaxed;

/// `DMSH_VK_KIND_SUPPORT`, `_SBUF`, `_SBUF_UBO`.
pub(crate) const SUPPORT: u8 = 4;
pub(crate) const SBUF: u8 = 5;
pub(crate) const SBUF_UBO: u8 = 6;
/// `DMSH_VK_BF_ATOMIC`.
pub(crate) const ATOMIC: u8 = 2;
/// `DMSH_PUSH_BANK`.
pub(crate) const PUSH_BANK: i16 = 24;
/// `VKA_R_*`: nothing bound, the shader's constants, the support buffer, a texture, an image, a buffer texture, and raw global
/// memory's table with what follows it (the write log and the shared memory's spill).
const RES_NULL: u8 = 0;
const RES_C1: u8 = 2;
const RES_SUPPORT: u8 = 3;
const RES_TEX: u8 = 5;
const RES_IMG: u8 = 6;
pub(crate) const RES_TBUF: u8 = 7;
pub(crate) const RES_GMEM_MAP: u8 = 8;
/// `VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER`, `_UNIFORM_TEXEL_BUFFER`, `_STORAGE_TEXEL_BUFFER`, `_STORAGE_BUFFER`.
const COMBINED: u8 = 1;
const TEXEL_BUFFERS: [u8; 2] = [4, 5];
const STORAGE_BUFFER: u8 = 7;
const FRAGMENT: usize = 1;
const COMPUTE: usize = 5;
const STAGES: usize = 8;

/// What a shader's records take from the state besides the uniform buffers, and what they rule out.
#[derive(Clone, Copy, Default)]
pub(crate) struct Uses {
    /// The uniform slots bound as buffers.
    pub uniforms: u16,
    /// The storage buffers' ranges, as descriptors or in c0.
    pub storage: bool,
    /// Texture, sampler or image handles, in c2 too.
    pub handles: bool,
    /// c0, which holds the base instance and the sample count.
    c0: bool,
    pushed: bool,
    support: bool,
    /// A handle or an address is read from guest memory.
    pub from_memory: bool,
}

impl Uses {
    pub fn of(binds: &[Bind]) -> Self {
        let mut u = Uses::default();
        for b in binds.iter().filter(|b| b.set == SET_DRAW) {
            match b.kind {
                CBUF | UBO_PTR => {
                    if let 0..16 = b.reg {
                        u.uniforms |= 1 << b.reg;
                    }
                }
                DRVCB => match b.reg {
                    0 => (u.c0, u.storage) = (true, true),
                    PUSH_BANK => u.pushed = true,
                    _ => u.handles = true,
                },
                SUPPORT => u.support = true,
                SBUF => u.storage = true,
                SBUF_UBO | TEX_UBO | SAMP_UBO | IMG_UBO => u.from_memory = true,
                // the shader's own constants, a constant sampler
                2 | SAMP_ID => {}
                // raw global memory and the spill are ruled out by what they resolve to
                20..=22 => {}
                _ => u.handles = true,
            }
            u.from_memory |= b.skind == SAMP_UBO;
        }
        u
    }
}

/// The handles' stamp, the pools' first IDs in the host's tables and the lowest that has one.
pub(crate) type Handles = (u64, [i32; 4]);

pub(crate) fn handles(s: &PnVkbState, stage: usize, u: &Uses) -> Handles {
    if !u.handles {
        return Default::default();
    }
    let b = &s.b;
    let pools = [b.tex_base, b.samp_base, b.tex_first, b.samp_first];
    (s.s_tex[stage], pools)
}

/// The pushed constants' stamp, the base instance and the sample count, the alpha test's function and reference.
pub(crate) type Values = (u64, [u32; 2], [u32; 2]);

pub(crate) fn values(s: &PnVkbState, stage: usize, u: &Uses) -> Values {
    let mut v = Values::default();
    if u.pushed {
        v.0 = s.s_push;
    }
    if u.c0 {
        v.1 = [s.b.base_instance, s.b.samples];
    }
    if u.support && stage == FRAGMENT {
        v.2 = [Color(s.color).alpha_func(), s.alpha_ref.to_bits()];
    }
    v
}

/// Whether the replay notes this binding each time it makes its descriptor.
pub(crate) fn noted(r: &PnVkbRes) -> bool {
    r.flags & (PN_VKB_RES_WRITE | ATOMIC) != 0
        || r.what == RES_TBUF
        || r.what >= RES_GMEM_MAP
        || TEXEL_BUFFERS.contains(&r.desc)
}

/// `n` values at `at`; none when it is null.
///
/// # Safety
///
/// `at` is null or holds `n` values that nothing writes during `'a`.
pub(crate) unsafe fn items<'a, T>(at: *const T, n: u32) -> &'a [T] {
    if at.is_null() {
        return &[];
    }
    // SAFETY: as documented.
    unsafe { std::slice::from_raw_parts(at, n as usize) }
}

/// Scratch memory of the submission being recorded (`vka_span`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbReuseCopy {
    pub buffer: u64,
    pub bytes: *mut u8,
    pub offset: u64,
}

/// What a kept stage still needs of the replay.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbReuseHost {
    /// The inline updates that are not in guest memory yet.
    pub updates: *mut PnRgUbQueue,
    /// The copy of a uniform buffer with those updates in it, for each place of the queue's memo.
    pub copies: *const PnVkbReuseCopy,
    /// How many writes besides inline updates there were: a copy holds only while no other came.
    pub other_writes: Option<unsafe extern "C" fn() -> u64>,
    pub tracker: *mut PnRgUbTracker,
    /// The view and the sampler of a texture and a sampler ID, whose image is then used by the submission; 0 = the descriptor
    /// has to be made the long way.
    pub image: Option<
        unsafe extern "C" fn(
            tid: c_int,
            sid: c_int,
            cb: *mut c_void,
            dim: u8,
            frame: u64,
            fence: u64,
            view: *mut u64,
            sampler: *mut u64,
        ) -> c_int,
    >,
}

impl PnVkbReuseHost {
    /// Whether an inline update waits over a uniform buffer.
    ///
    /// # Safety
    ///
    /// The host's queue is null or valid.
    unsafe fn waits(&self, addr: u64, range: u64) -> bool {
        // SAFETY: as documented.
        unsafe { pn_rg_ub_overlaps(self.updates, addr, range) }
    }

    /// The copy with the updates in it that is still right, as the replay's `ubo_desc` looks for it.
    ///
    /// # Safety
    ///
    /// The host's pointers are null or valid, and nothing else uses its queue now.
    unsafe fn copy(&self, addr: u64, range: u64) -> Option<PnVkbReuseCopy> {
        let other = self.other_writes?;
        if self.copies.is_null() {
            return None;
        }
        // SAFETY: as documented; the copies have a place for each of the memo's.
        unsafe {
            let at = pn_rg_ub_memo_find(self.updates, addr, range, other());
            Some(*self.copies.add(usize::try_from(at).ok()?))
        }
    }
}

/// The set about to be written, for a draw or a dispatch.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbReuseSet {
    pub cb: *mut c_void,
    pub frame: u64,
    pub fence: u64,
    /// The generations of the placed segments and of the virtual pools: where a guest address lies.
    pub segments: u64,
    pub pools: u64,
    /// Descriptors may be kept: nothing that has to see each of them is on.
    pub open: bool,
}

/// How a kept descriptor is looked at again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// Guest memory in place.
    Uniform,
    Storage,
    /// A copy of a uniform buffer with the updates that wait over it.
    Updated,
    /// Scratch or static memory of the same content, or nothing bound.
    Fixed,
    Texture,
}

/// The descriptors a stage has in the replay's array.
#[derive(Default)]
struct Writes {
    /// The lookup they were made from, 0 = none are there to keep.
    lookup: u64,
    /// The set they were last part of, and their place in the array.
    set: u64,
    at: u32,
    values: Values,
    generations: [u64; 2],
    classes: Vec<Class>,
    /// While checking: what would have been kept.
    expected: Option<Vec<DescriptorWords>>,
}

#[derive(Default)]
struct Stage {
    /// The shader object, its records and their number.
    shader: (usize, usize, u32),
    uses: Uses,
    uniforms: [PnVkbRange; 16],
    handles: Handles,
    storage: u64,
    /// Counts the lookups whose result is another; 0 = none yet.
    lookup: u64,
    /// The result can be kept.
    kept: bool,
    /// While checking: the lookup about to run should give the same.
    expected: bool,
    res: Vec<PnVkbRes>,
    pool: c_int,
    writes: Writes,
}

impl Stage {
    fn unchanged(&self, s: &PnVkbState, stage: usize) -> bool {
        let mut slots = self.uses.uniforms;
        while slots != 0 {
            let slot = slots.trailing_zeros() as usize;
            if self.uniforms[slot] != s.b.ubo[stage][slot] {
                return false;
            }
            slots &= slots - 1;
        }
        self.handles == handles(s, stage, &self.uses)
            && (!self.uses.storage || self.storage == s.s_ssbo[stage])
    }

    fn take(&mut self, s: &PnVkbState, stage: usize) {
        let mut slots = self.uses.uniforms;
        while slots != 0 {
            let slot = slots.trailing_zeros() as usize;
            self.uniforms[slot] = s.b.ubo[stage][slot];
            slots &= slots - 1;
        }
        self.handles = handles(s, stage, &self.uses);
        self.storage = s.s_ssbo[stage];
    }
}

/// Which records a shader has, by its object: asked for at each change of shader.
#[derive(Clone, Copy, Default)]
struct Known {
    /// The submission it was looked at in: a shader object does not end within one.
    submission: u64,
    shader: (usize, usize, u32),
    uses: Uses,
}
const KNOWN: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    stages: u64,
    lookups: u64,
    writes: u64,
    /// The lookup was kept and the descriptors were not: a uniform buffer needs another copy, or its place in guest memory
    /// again; a texture has no view at hand.
    updated: u64,
    textures: u64,
    /// While checking: lookups and stages of descriptors that came out otherwise, and copies of the same content elsewhere.
    wrong_lookups: u64,
    wrong_writes: u64,
    copied: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Off,
    On,
    Check,
}

struct Reuse {
    mode: Mode,
    host: PnVkbReuseHost,
    set: PnVkbReuseSet,
    /// The number of `set`; every set of the replay's array counts.
    sets: u64,
    stages: [Stage; STAGES],
    known: Box<[Known; KNOWN]>,
    submission: u64,
    counts: Counts,
    frame: Option<u64>,
    frames: u64,
}

/// Frames between two lines.
const EVERY: u64 = 300;
/// The mismatches of a run that are logged one by one.
const NAMED: u64 = 32;

impl Reuse {
    fn new(host: PnVkbReuseHost) -> Self {
        Reuse {
            mode: Mode::Off,
            host,
            set: PnVkbReuseSet {
                cb: std::ptr::null_mut(),
                frame: 0,
                fence: 0,
                segments: 0,
                pools: 0,
                open: false,
            },
            sets: 0,
            stages: Default::default(),
            known: Box::new([Known::default(); KNOWN]),
            submission: 0,
            counts: Counts::default(),
            frame: None,
            frames: 0,
        }
    }

    /// A submission begins: the last one's descriptors go with its memory. A line when enough frames are over.
    fn begin(&mut self, mode: Mode, frame: u64) -> Option<String> {
        self.mode = mode;
        self.submission += 1;
        for s in &mut self.stages {
            (s.kept, s.expected) = (false, false);
            s.writes.lookup = 0;
            s.writes.expected = None;
        }
        if self.frame == Some(frame) {
            return None;
        }
        let line = (self.frames >= EVERY).then(|| {
            let line = self.line();
            (self.counts, self.frames) = Default::default();
            line
        });
        self.frame = Some(frame);
        self.frames += 1;
        line.flatten()
    }

    fn line(&self) -> Option<String> {
        let c = &self.counts;
        if c.stages == 0 {
            return None;
        }
        let of = |n: u64| 100.0 * n as f64 / c.stages as f64;
        let mode = if self.mode == Mode::Check { 2 } else { 1 };
        let checked = match self.mode {
            Mode::Check => format!(
                "; checked: {} lookups and {} stages of descriptors WRONG, {} copies of the same content",
                c.wrong_lookups, c.wrong_writes, c.copied
            ),
            _ => String::new(),
        };
        Some(format!(
            "bind reuse (DM_VK_BIND_REUSE={mode}, over {} frames): {:.0} stages a frame; lookup kept {:.1} %, descriptors kept {:.1} %; lookup kept and descriptors made: uniform updates {:.1} %, no view at hand {:.1} %, other {:.1} %{checked}",
            self.frames,
            c.stages as f64 / self.frames.max(1) as f64,
            of(c.lookups),
            of(c.writes),
            of(c.updated),
            of(c.textures),
            of(c.lookups.saturating_sub(c.writes + c.updated + c.textures)),
        ))
    }

    fn uses(&mut self, shader: (usize, usize, u32), binds: &[Bind]) -> Uses {
        let at = (shader.0 >> 4 ^ shader.0 >> 13) % KNOWN;
        let k = &mut self.known[at];
        if k.submission != self.submission || k.shader != shader {
            *k = Known {
                submission: self.submission,
                shader,
                uses: Uses::of(binds),
            };
        }
        k.uses
    }

    /// The number of bindings kept; none: the lookup has to run, and [`Self::walked`] be told.
    fn walk(
        &mut self,
        state: &PnVkbState,
        stage: usize,
        shader: usize,
        binds: &[Bind],
    ) -> Option<(&[PnVkbRes], c_int)> {
        if stage >= STAGES || stage == COMPUTE {
            return None;
        }
        self.counts.stages += 1;
        let shader = (shader, binds.as_ptr().addr(), binds.len() as u32);
        let s = &self.stages[stage];
        if s.kept && s.shader == shader && s.unchanged(state, stage) {
            self.counts.lookups += 1;
            let s = &mut self.stages[stage];
            if self.mode == Mode::Check {
                s.expected = true;
                return None;
            }
            return Some((&s.res, s.pool));
        }
        let uses = self.uses(shader, binds);
        let s = &mut self.stages[stage];
        (s.shader, s.uses, s.kept, s.expected) = (shader, uses, false, false);
        if !uses.from_memory {
            s.take(state, stage);
        }
        None
    }

    /// The lookup ran. `res` is `None` when it was refused.
    fn walked(&mut self, stage: usize, key: u64, res: Option<&[PnVkbRes]>, pool: c_int) {
        if stage >= STAGES || stage == COMPUTE {
            return;
        }
        let s = &mut self.stages[stage];
        if std::mem::take(&mut s.expected) {
            if res == Some(&s.res[..]) && pool == s.pool {
                return;
            }
            self.counts.wrong_lookups += 1;
            let wrong = self.counts.wrong_lookups;
            if wrong <= NAMED {
                let (old, new) = (s.res.len(), res.map(<[_]>::len));
                let at = res.and_then(|r| r.iter().zip(&s.res).position(|(a, b)| a != b));
                diag::log(move || {
                    format!(
                        "bind reuse check: shader {key:016x} stage {stage}: the lookup gives other bindings ({old} kept, {new:?} now, first other {at:?})"
                    )
                });
            }
        }
        s.lookup += 1;
        s.writes.lookup = 0;
        s.kept = false;
        if let (Some(res), false) = (res, s.uses.from_memory) {
            s.res.clear();
            s.res.extend_from_slice(res);
            (s.pool, s.kept) = (pool, true);
        }
    }

    fn next_set(&mut self, set: &PnVkbReuseSet) {
        self.set = *set;
        self.sets += 1;
    }

    /// Whether the stage's descriptors in the array at `at` hold for this draw, after what has to be looked at again.
    ///
    /// # Safety
    ///
    /// `writes` is where the replay writes its next `VkWriteDescriptorSet`; those this stage left there are whole. The host's
    /// pointers are valid.
    unsafe fn writes(
        &mut self,
        state: &PnVkbState,
        stage: usize,
        writes: *mut c_void,
        at: u32,
        res: &[PnVkbRes],
    ) -> bool {
        let Some(s) = self.stages.get_mut(stage) else {
            return false;
        };
        let w = &mut s.writes;
        w.expected = None;
        if !self.set.open
            || !s.kept
            || w.lookup != s.lookup
            || w.set + 1 != self.sets
            || w.at != at
            || w.classes.len() != res.len()
            || w.generations != [self.set.segments, self.set.pools]
            || w.values != values(state, stage, &s.uses)
        {
            return false;
        }
        for (i, (r, class)) in res.iter().zip(&mut w.classes).enumerate() {
            match class {
                Class::Fixed => {}
                Class::Uniform | Class::Storage | Class::Updated => {
                    // SAFETY: as documented; these are writes of a buffer.
                    let Some(range) = (unsafe { buffer_range(writes, i) }) else {
                        return false;
                    };
                    // SAFETY: the host's queue, which nothing else uses during a draw.
                    if *class != Class::Storage && unsafe { self.host.waits(r.addr, range) } {
                        // SAFETY: as above, and as documented.
                        let taken = unsafe { self.host.copy(r.addr, range) }
                            .is_some_and(|c| unsafe { set_buffer(writes, i, c.buffer, c.offset) });
                        if !taken {
                            self.counts.updated += 1;
                            return false;
                        }
                        *class = Class::Updated;
                        continue;
                    }
                    if *class == Class::Updated {
                        // the updates are in guest memory: it is bound there
                        self.counts.updated += 1;
                        return false;
                    }
                    // SAFETY: the host's tracker, which only this thread uses.
                    unsafe { pn_rg_ubtrk_add(self.host.tracker, r.addr, range) };
                }
                Class::Texture => {
                    let (mut view, mut sampler) = (0, 0);
                    // SAFETY: the replay's function for a texture of the draw being recorded.
                    let found = self.host.image.is_some_and(|f| unsafe {
                        let set = &self.set;
                        let to = (&mut view, &mut sampler);
                        f(
                            r.tid, r.sid, set.cb, r.dim, set.frame, set.fence, to.0, to.1,
                        ) != 0
                    });
                    // SAFETY: as documented.
                    if !found || !unsafe { set_image(writes, i, sampler, view) } {
                        self.counts.textures += 1;
                        return false;
                    }
                }
            }
        }
        self.counts.writes += 1;
        if self.mode == Mode::Check {
            // SAFETY: as documented.
            w.expected = Some(unsafe { descriptor_words(writes, res.len() as u32) });
            return false;
        }
        w.set = self.sets;
        true
    }

    /// The stage's descriptors were made. `in_place`: how many uniform buffers were bound where they lie in guest memory.
    ///
    /// # Safety
    ///
    /// `writes` holds a `VkWriteDescriptorSet` for each of `res`.
    unsafe fn written(
        &mut self,
        state: &PnVkbState,
        stage: usize,
        key: u64,
        (writes, at): (*const c_void, u32),
        res: &[PnVkbRes],
        in_place: u64,
    ) {
        let Some(s) = self.stages.get_mut(stage) else {
            return;
        };
        let w = &mut s.writes;
        if let Some(expected) = w.expected.take() {
            // SAFETY: as documented.
            let made = unsafe { descriptor_words(writes, res.len() as u32) };
            let other = expected.iter().zip(&made).position(|(a, b)| a != b);
            if let Some(i) = other.or((expected.len() != made.len()).then_some(0)) {
                // the replay's own segments come from a few kept copies: another copy holds the same
                let copied = expected.len() == made.len()
                    && (0..made.len()).all(|i| {
                        expected[i] == made[i]
                            || w.classes[i] == Class::Fixed && res[i].what != RES_NULL
                    });
                if copied {
                    self.counts.copied += 1;
                } else {
                    self.counts.wrong_writes += 1;
                    if self.counts.wrong_writes <= NAMED {
                        let class = w.classes[i];
                        let (r, old, new) = (res[i], expected[i], made.get(i).copied());
                        diag::log(move || {
                            format!(
                                "bind reuse check: shader {key:016x} stage {stage} binding {}: {class:?} kept as {:x?}, made as {:x?}",
                                r.binding,
                                old.values,
                                new.map(|n| n.values)
                            )
                        });
                    }
                }
            }
        }
        w.lookup = 0;
        if !self.set.open || !s.kept {
            return;
        }
        let virtual_pools = self.set.pools != 0;
        w.classes.clear();
        let mut uniforms = 0;
        for (i, r) in res.iter().enumerate() {
            let class = match (r.what, r.desc) {
                _ if noted(r) => None,
                (PN_VKB_RES_BUF, d) if i32::from(d) == UNIFORM_BUFFER => {
                    // SAFETY: as documented, and the host's queue.
                    let waits = unsafe { buffer_range(writes, i) }
                        .map(|range| unsafe { self.host.waits(r.addr, range) });
                    uniforms += u64::from(waits == Some(false));
                    waits.map(|w| if w { Class::Updated } else { Class::Uniform })
                }
                // a window over a virtual pool's runs is asked for at each use
                (PN_VKB_RES_BUF, STORAGE_BUFFER) if !virtual_pools => Some(Class::Storage),
                (RES_NULL | RES_C1 | RES_SUPPORT | PN_VKB_RES_DRV, _) => Some(Class::Fixed),
                (RES_TEX | RES_IMG, COMBINED) if r.tid > 0 => Some(Class::Texture),
                _ => None,
            };
            let Some(class) = class else {
                return;
            };
            w.classes.push(class);
        }
        if uniforms != in_place {
            return;
        }
        w.lookup = s.lookup;
        w.set = self.sets;
        w.at = at;
        w.values = values(state, stage, &s.uses);
        w.generations = [self.set.segments, self.set.pools];
    }
}

struct Shelf(UnsafeCell<Option<Box<Reuse>>>);
// SAFETY: only the thread that records takes it out (`reuse`), and submissions are recorded one after the other.
unsafe impl Sync for Shelf {}
static REUSE: Shelf = Shelf(UnsafeCell::new(None));

/// The state, once a submission began with the switch on.
///
/// # Safety
///
/// This thread records, and the caller does not keep the reference beyond its call.
unsafe fn reuse<'a>() -> Option<&'a mut Reuse> {
    // SAFETY: as documented.
    unsafe { (*REUSE.0.get()).as_deref_mut() }
}

/// A submission begins on this thread. False: the switch is off (`DM_VK_BIND_REUSE`), and nothing else here is called for it.
///
/// # Safety
///
/// `host` is null or valid, and its pointers stay valid for the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_begin(host: *const PnVkbReuseHost) -> bool {
    let set = diag::host()
        .and_then(|h| h.live())
        .map_or(0, |l| l.bind_reuse.load(Relaxed));
    let mode = match set {
        ..=0 => return false,
        2 => Mode::Check,
        _ => Mode::On,
    };
    // SAFETY: as documented.
    let Some(host) = (unsafe { host.as_ref() }) else {
        return false;
    };
    // SAFETY: this thread records.
    let r = unsafe { &mut *REUSE.0.get() }.get_or_insert_with(|| Box::new(Reuse::new(*host)));
    if let Some(line) = r.begin(mode, diag::host().map_or(0, |h| h.sub_frame())) {
        diag::log(move || line);
    }
    true
}

/// The bindings of a stage without a lookup: their number, with `res` and `pool` filled; -1: the lookup has to run, and
/// [`pn_vkb_reuse_walked`] be called with what it gives.
///
/// # Safety
///
/// `state` is valid, `binds` holds `n_binds` `dmsh_vk_bind`, `res` has room for the most bindings a lookup gives, `pool` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_walk(
    state: *const PnVkbState,
    stage: u32,
    shader: *const c_void,
    binds: *const c_void,
    n_binds: u32,
    res: *mut PnVkbRes,
    pool: *mut c_int,
) -> c_int {
    // SAFETY: as documented; a `Bind` is a `dmsh_vk_bind`.
    unsafe {
        let (Some(r), Some(state)) = (reuse(), state.as_ref()) else {
            return -1;
        };
        let binds = items(binds.cast::<Bind>(), n_binds);
        match r.walk(state, stage as usize, shader.addr(), binds) {
            Some((kept, bits)) => {
                std::ptr::copy_nonoverlapping(kept.as_ptr(), res, kept.len());
                *pool = bits;
                kept.len() as c_int
            }
            None => -1,
        }
    }
}

/// What the lookup of a stage gave: `n` bindings (less than 0: refused).
///
/// # Safety
///
/// `res` holds them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_walked(
    stage: u32,
    key: u64,
    res: *const PnVkbRes,
    n: c_int,
    pool: c_int,
) {
    // SAFETY: as documented.
    unsafe {
        if let Some(r) = reuse() {
            let res = u32::try_from(n).ok().map(|n| items(res, n));
            r.walked(stage as usize, key, res, pool);
        }
    }
}

/// The replay starts to write a set, a dispatch's too.
///
/// # Safety
///
/// `set` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_set(set: *const PnVkbReuseSet) {
    // SAFETY: as documented.
    unsafe {
        if let (Some(r), Some(set)) = (reuse(), set.as_ref()) {
            r.next_set(set);
        }
    }
}

/// Whether the `n` descriptors of a stage that lie at `writes`, place `at` of the replay's array, are this draw's too. False: they
/// have to be made, and [`pn_vkb_reuse_written`] be called.
///
/// # Safety
///
/// `state` is valid, `res` holds the stage's `n` bindings, `writes` is that place in the array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_writes(
    state: *const PnVkbState,
    stage: u32,
    writes: *mut c_void,
    at: u32,
    res: *const PnVkbRes,
    n: u32,
) -> bool {
    // SAFETY: as documented.
    unsafe {
        let (Some(r), Some(state)) = (reuse(), state.as_ref()) else {
            return false;
        };
        stage as usize != COMPUTE && r.writes(state, stage as usize, writes, at, items(res, n))
    }
}

/// The descriptors of a stage were made. `in_place`: how many of its uniform buffers were bound where they lie in guest memory.
///
/// # Safety
///
/// As [`pn_vkb_reuse_writes`], with the descriptors in place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reuse_written(
    state: *const PnVkbState,
    stage: u32,
    key: u64,
    writes: *const c_void,
    at: u32,
    res: *const PnVkbRes,
    n: u32,
    in_place: u64,
) {
    // SAFETY: as documented.
    unsafe {
        if let (Some(r), Some(state)) = (reuse(), state.as_ref())
            && stage as usize != COMPUTE
        {
            let res = items(res, n);
            r.written(state, stage as usize, key, (writes, at), res, in_place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::testhost::World;
    use std::cell::Cell;

    /// `VkWriteDescriptorSet` as C has it.
    #[repr(C)]
    struct Write {
        stype: i32,
        next: usize,
        set: u64,
        at: [u32; 3],
        kind: i32,
        image: *mut [u64; 3],
        buffer: *mut [u64; 3],
        texels: usize,
    }

    thread_local! {
        /// What the replay answers for a texture: found, view, sampler; and how often it was asked.
        static TEXTURE: Cell<(bool, u64, u64)> = const { Cell::new((true, 70, 80)) };
        static ASKED: Cell<u32> = const { Cell::new(0) };
        static OTHER_WRITES: Cell<u64> = const { Cell::new(0) };
    }

    unsafe extern "C" fn other_writes() -> u64 {
        OTHER_WRITES.get()
    }

    unsafe extern "C" fn image(
        tid: c_int,
        sid: c_int,
        _cb: *mut c_void,
        dim: u8,
        frame: u64,
        fence: u64,
        view: *mut u64,
        sampler: *mut u64,
    ) -> c_int {
        assert_eq!((tid, sid, dim, frame, fence), (77, 5, 1, 9, 10));
        ASKED.set(ASKED.get() + 1);
        let (found, v, s) = TEXTURE.get();
        // SAFETY: the caller's two values.
        unsafe { (*view, *sampler) = (v, s) };
        found.into()
    }

    const UNIFORMS: u64 = 0x4000;

    /// A replay that draws with one pixel shader: a uniform buffer in slot 3, a texture and c0.
    struct Replay {
        reuse: Reuse,
        updates: Box<PnRgUbQueue>,
        copies: Vec<PnVkbReuseCopy>,
        /// The bytes of scratch memory taken, and of the last update.
        scratch: u64,
        update: u8,
        tracker: Box<PnRgUbTracker>,
        state: Box<PnVkbState>,
        binds: Vec<Bind>,
        res: Vec<PnVkbRes>,
        infos: Box<[[u64; 3]; 4]>,
        array: Vec<Write>,
        set: PnVkbReuseSet,
        shader: usize,
        at: u32,
        in_place: u64,
    }

    /// Whether the lookup and the descriptors were kept.
    type Kept = (bool, bool);

    impl Replay {
        fn new(mode: Mode) -> Box<Self> {
            TEXTURE.set((true, 70, 80));
            ASKED.set(0);
            OTHER_WRITES.set(0);
            let bind = |kind, reg| Bind {
                kind,
                reg,
                count: 1,
                ..Default::default()
            };
            let res = |what, desc| PnVkbRes {
                what,
                desc,
                ..Default::default()
            };
            let host = PnVkbReuseHost {
                updates: std::ptr::null_mut(),
                copies: std::ptr::null(),
                other_writes: Some(other_writes),
                tracker: std::ptr::null_mut(),
                image: Some(image),
            };
            // SAFETY: integers, floats and booleans, all of them.
            let (updates, tracker, state) = unsafe {
                (
                    Box::new(std::mem::zeroed()),
                    Box::new(std::mem::zeroed()),
                    Box::<PnVkbState>::new(std::mem::zeroed()),
                )
            };
            let updates: Box<PnRgUbQueue> = updates;
            let updates_memo = updates.m.len();
            let mut r = Box::new(Replay {
                reuse: Reuse::new(host),
                copies: vec![
                    PnVkbReuseCopy {
                        buffer: 0,
                        bytes: std::ptr::null_mut(),
                        offset: 0,
                    };
                    updates_memo
                ],
                scratch: 0,
                update: 0,
                updates,
                tracker,
                state,
                binds: vec![bind(CBUF, 3), bind(8, 0), bind(DRVCB, 0)],
                res: vec![
                    PnVkbRes {
                        addr: UNIFORMS,
                        size: 256,
                        ..res(PN_VKB_RES_BUF, 6)
                    },
                    PnVkbRes {
                        tid: 77,
                        sid: 5,
                        dim: 1,
                        ..res(RES_TEX, COMBINED)
                    },
                    res(PN_VKB_RES_DRV, 6),
                ],
                infos: Box::new([[1, UNIFORMS, 256], [80, 70, 1], [2, 0x100, 256], [0; 3]]),
                array: vec![],
                set: PnVkbReuseSet {
                    cb: std::ptr::null_mut(),
                    frame: 9,
                    fence: 10,
                    segments: 1,
                    pools: 0,
                    open: true,
                },
                shader: 1,
                at: 0,
                in_place: 1,
            });
            r.state.b.ubo[FRAGMENT][3] = PnVkbRange {
                addr: UNIFORMS,
                size: 256,
            };
            r.reuse.host.updates = &raw mut *r.updates;
            r.reuse.host.copies = r.copies.as_ptr();
            r.reuse.host.tracker = &raw mut *r.tracker;
            r.submission(mode);
            r
        }

        fn submission(&mut self, mode: Mode) {
            self.reuse.begin(mode, 0);
        }

        /// The lookup of a draw.
        fn walk(&mut self) -> bool {
            let (state, binds) = (&self.state, &self.binds);
            if let Some((res, pool)) = self.reuse.walk(state, FRAGMENT, self.shader, binds) {
                assert_eq!((res, pool), (&self.res[..], 0));
                return true;
            }
            self.reuse.walked(FRAGMENT, 0xabc, Some(&self.res), 0);
            false
        }

        /// The uniform buffer as `ubo_desc` binds it: in place, or a copy while an update waits over it.
        fn uniform(&mut self) {
            let (addr, range) = (self.res[0].addr, self.infos[0][2]);
            let q = &raw mut *self.updates;
            // SAFETY: this replay's queue.
            unsafe {
                self.in_place = u64::from(!pn_rg_ub_overlaps(q, addr, range));
                if self.in_place == 1 {
                    self.infos[0] = [1, addr, range];
                    return;
                }
                let other = OTHER_WRITES.get();
                let mut at = pn_rg_ub_memo_find(q, addr, range, other);
                if at < 0 {
                    at = rt_rendergraph::pn_rg_ub_memo_put(q, addr, range, other);
                    self.scratch += 256;
                    let copy = &mut self.copies[at as usize];
                    (copy.buffer, copy.offset) = (3, self.scratch);
                }
                self.infos[0] = [3, self.copies[at as usize].offset, range];
            }
        }

        /// What the replay writes for the bindings.
        fn make(&mut self) {
            let (found, view, sampler) = TEXTURE.get();
            self.infos[1] = [sampler, if found { view } else { 0 }, 1];
            self.uniform();
            let infos = self.infos.as_mut_ptr();
            let write = |(i, r): (usize, &PnVkbRes)| {
                // SAFETY: there are as many as bindings.
                let info = unsafe { infos.add(i) };
                let texture = r.desc == COMBINED;
                Write {
                    stype: 35,
                    next: 0,
                    set: 0,
                    at: [i as u32, 0, 1],
                    kind: r.desc.into(),
                    image: if texture { info } else { std::ptr::null_mut() },
                    buffer: if texture { std::ptr::null_mut() } else { info },
                    texels: 0,
                }
            };
            self.array = self.res.iter().enumerate().map(write).collect();
        }

        fn bind(&mut self) -> bool {
            self.reuse.next_set(&self.set);
            let array = self.array.as_mut_ptr().cast();
            // SAFETY: the array of this replay.
            let kept = unsafe {
                self.reuse
                    .writes(&self.state, FRAGMENT, array, self.at, &self.res)
            };
            if !kept {
                self.make();
                let array = (self.array.as_ptr().cast(), self.at);
                // SAFETY: as above.
                unsafe {
                    self.reuse.written(
                        &self.state,
                        FRAGMENT,
                        0xabc,
                        array,
                        &self.res,
                        self.in_place,
                    );
                }
            }
            kept
        }

        fn draw(&mut self) -> Kept {
            (self.walk(), self.bind())
        }

        /// An inline update of `n` bytes that waits.
        fn update(&mut self, addr: u64, n: u64) {
            self.update += 1;
            let data = vec![self.update; n as usize];
            let mut changed = false;
            // SAFETY: this replay's queue and data.
            let deferred = unsafe {
                rt_rendergraph::pn_rg_ub_defer(
                    &mut *self.updates,
                    addr,
                    n,
                    data.as_ptr(),
                    &mut changed,
                )
            };
            assert!(deferred && changed);
        }

        /// What the second draw keeps after `change`.
        fn after(change: impl FnOnce(&mut Self)) -> Kept {
            let mut r = Replay::new(Mode::On);
            assert_eq!(r.draw(), (false, false), "the first draw has nothing");
            change(&mut r);
            r.draw()
        }
    }

    #[test]
    fn a_draw_with_the_inputs_of_the_last_keeps_everything() {
        let mut r = Replay::new(Mode::On);
        assert_eq!(r.draw(), (false, false));
        for _ in 0..3 {
            assert_eq!(r.draw(), (true, true));
        }
        assert_eq!((r.reuse.counts.lookups, r.reuse.counts.writes), (3, 3));
    }

    #[test]
    fn another_input_runs_the_lookup() {
        let none = (false, false);
        assert_eq!(Replay::after(|r| r.shader = 2), none);
        let uniform = |r: &mut Replay| r.state.b.ubo[FRAGMENT][3].size += 16;
        assert_eq!(Replay::after(uniform), none);
        assert_eq!(Replay::after(|r| r.state.s_tex[FRAGMENT] += 1), none);
        assert_eq!(Replay::after(|r| r.state.b.samp_base = 4096), none);
        assert_eq!(Replay::after(|r| r.state.s_ssbo[FRAGMENT] += 1), none);
        let unread = |r: &mut Replay| {
            r.state.b.ubo[FRAGMENT][4].addr = 1;
            r.state.s_tex[0] += 1;
            r.state.s_push += 1;
        };
        assert_eq!(Replay::after(unread), (true, true));
    }

    #[test]
    fn a_waiting_update_over_the_uniform_buffer_needs_a_copy_of_it() {
        // the address is the same and the content is not in guest memory: a kept descriptor would show the old one
        assert_eq!(
            Replay::after(|r| r.update(UNIFORMS + 64, 16)),
            (true, false)
        );
        assert_eq!(
            Replay::after(|r| r.update(UNIFORMS + 256, 16)),
            (true, true)
        );

        // the copy holds for the draws after it, until the next update
        let mut r = Replay::new(Mode::On);
        r.draw();
        for offset in [256, 512] {
            r.update(UNIFORMS, 16);
            assert_eq!([r.draw(), r.draw()], [(true, false), (true, true)]);
            assert_eq!(r.infos[0], [3, offset, 256]);
        }
        // ... or another write of the GPU's
        OTHER_WRITES.set(1);
        assert_eq!([r.draw(), r.draw()], [(true, false), (true, true)]);
        assert_eq!((r.infos[0], r.in_place), ([3, 768, 256], 0));

        // the updates are copied into guest memory: it is bound in place again
        // SAFETY: integers, all of them.
        *r.updates = unsafe { std::mem::zeroed() };
        assert_eq!([r.draw(), r.draw()], [(true, false), (true, true)]);
        assert_eq!((r.infos[0], r.in_place), ([1, UNIFORMS, 256], 1));
        assert_eq!(r.reuse.counts.updated, 4);
    }

    #[test]
    fn a_stage_in_place_takes_the_copy_another_stage_made() {
        let mut r = Replay::new(Mode::On);
        r.draw();
        r.update(UNIFORMS, 16);
        r.uniform();
        let copy = r.infos[0];
        r.infos[0] = [1, UNIFORMS, 256];
        assert_eq!(r.draw(), (true, true));
        assert_eq!((copy, r.infos[0]), ([3, 256, 256], copy));
    }

    #[test]
    fn a_copy_of_another_kind_is_not_kept() {
        // guest memory that cannot be bound: neither in place nor with updates over it
        let mut r = Replay::new(Mode::On);
        r.walk();
        r.reuse.next_set(&r.set.clone());
        r.make();
        let array = (r.array.as_ptr().cast(), 0);
        // SAFETY: this replay's array.
        unsafe { r.reuse.written(&r.state, FRAGMENT, 0, array, &r.res, 0) };
        assert_eq!(r.draw(), (true, false));
    }

    #[test]
    fn values_set_after_the_lookup_are_seen() {
        let mut r = Replay::new(Mode::On);
        r.draw();
        assert!(r.walk());
        r.state.b.samples = 4;
        assert!(!r.bind(), "c0 has the sample count");
        assert_eq!(
            Replay::after(|r| r.state.b.base_instance = 1),
            (true, false)
        );
    }

    #[test]
    fn a_draw_that_was_never_bound_leaves_nothing_to_keep() {
        let mut r = Replay::new(Mode::On);
        r.draw();
        r.state.b.ubo[FRAGMENT][3].addr += 256;
        r.res[0].addr += 256;
        assert!(!r.walk(), "looked up and then skipped");
        assert_eq!(r.draw(), (true, false), "the array has the draw's before");
    }

    #[test]
    fn descriptors_hold_only_at_their_place_in_the_next_set() {
        let made = (true, false);
        let dispatch = |r: &mut Replay| r.reuse.next_set(&r.set.clone());
        assert_eq!(Replay::after(dispatch), made);
        assert_eq!(Replay::after(|r| r.at = 2), made);
        assert_eq!(Replay::after(|r| r.set.segments = 2), made);
        assert_eq!(Replay::after(|r| r.set.pools = 1), made);
        assert_eq!(Replay::after(|r| r.set.open = false), made);
        let submission = |r: &mut Replay| r.submission(Mode::On);
        assert_eq!(Replay::after(submission), (false, false));
    }

    #[test]
    fn a_texture_is_asked_for_at_each_draw() {
        let mut r = Replay::new(Mode::On);
        r.draw();
        TEXTURE.set((true, 71, 81));
        assert_eq!(r.draw(), (true, true));
        assert_eq!((r.infos[1], ASKED.get()), ([81, 71, 1], 1), "its new view");
        TEXTURE.set((false, 0, 0));
        assert_eq!(r.draw(), (true, false));
        assert_eq!(r.reuse.counts.textures, 1);
    }

    #[test]
    fn a_kept_buffer_is_told_to_the_tracker_again() {
        let mut r = Replay::new(Mode::On);
        r.draw();
        r.res[2] = PnVkbRes {
            what: PN_VKB_RES_BUF,
            desc: STORAGE_BUFFER,
            addr: 0x9000,
            ..Default::default()
        };
        r.shader = 2;
        r.draw();
        // SAFETY: integers and booleans.
        *r.tracker = unsafe { std::mem::zeroed() };
        assert_eq!(r.draw(), (true, true));
        let noted: Vec<_> = r.tracker.e[..2].iter().map(|e| (e.lo, e.hi)).collect();
        assert_eq!(
            (r.tracker.n, noted),
            (2, vec![(UNIFORMS, UNIFORMS + 256), (0x9000, 0x9100)])
        );
    }

    #[test]
    fn what_the_inputs_cannot_decide_is_not_kept() {
        for kind in [SBUF_UBO, TEX_UBO, SAMP_UBO, IMG_UBO] {
            let mut r = Replay::new(Mode::On);
            r.binds[1].kind = kind;
            assert_eq!([r.draw(), r.draw()], [(false, false); 2], "{kind}");
        }
        let mut r = Replay::new(Mode::On);
        r.res[2] = PnVkbRes {
            flags: PN_VKB_RES_WRITE,
            ..r.res[2]
        };
        assert_eq!([r.draw(), r.draw()], [(false, false), (true, false)]);

        let mut refused = Replay::new(Mode::On);
        for _ in 0..2 {
            let (state, binds) = (&refused.state, &refused.binds);
            assert!(refused.reuse.walk(state, FRAGMENT, 1, binds).is_none());
            refused.reuse.walked(FRAGMENT, 0, None, 0);
        }
        let (state, binds) = (&refused.state, &refused.binds);
        for stage in [COMPUTE, STAGES] {
            assert!(refused.reuse.walk(state, stage, 1, binds).is_none());
            refused.reuse.walked(stage, 0, Some(&[]), 0);
        }
    }

    #[test]
    fn the_check_takes_the_whole_way_and_finds_what_is_wrong() {
        let mut r = Replay::new(Mode::Check);
        for _ in 0..3 {
            assert_eq!(r.draw(), (false, false));
        }
        let right = Counts {
            stages: 3,
            lookups: 2,
            writes: 2,
            ..Default::default()
        };
        assert_eq!(r.reuse.counts, right);

        // another copy of the replay's own segment holds the same
        r.infos[2][1] = 0x200;
        let array = r.array.as_mut_ptr().cast::<c_void>();
        r.walk();
        r.reuse.next_set(&r.set.clone());
        // SAFETY: this replay's array.
        unsafe { r.reuse.writes(&r.state, FRAGMENT, array, 0, &r.res) };
        r.infos[2][1] = 0x300;
        // SAFETY: as above.
        unsafe {
            r.reuse
                .written(&r.state, FRAGMENT, 0, (array, 0), &r.res, 1);
        }
        assert_eq!((r.reuse.counts.copied, r.reuse.counts.wrong_writes), (1, 0));

        // a uniform buffer that lies elsewhere without a sign of it
        r.walk();
        r.reuse.next_set(&r.set.clone());
        // SAFETY: as above.
        unsafe { r.reuse.writes(&r.state, FRAGMENT, array, 0, &r.res) };
        r.infos[0][1] += 256;
        // SAFETY: as above.
        unsafe {
            r.reuse
                .written(&r.state, FRAGMENT, 0, (array, 0), &r.res, 1);
        }
        assert_eq!(r.reuse.counts.wrong_writes, 1);

        // a lookup that gives another list for the same inputs
        r.res[1].tid = 78;
        r.walk();
        assert_eq!(r.reuse.counts.wrong_lookups, 1);
    }

    #[test]
    fn a_line_is_logged_every_so_many_frames() {
        let _w = World::new();
        let mut r = Replay::new(Mode::On);
        r.draw();
        r.draw();
        for frame in 1..EVERY {
            assert_eq!(r.reuse.begin(Mode::On, frame), None);
        }
        assert_eq!(
            r.reuse.begin(Mode::Check, EVERY).unwrap(),
            "bind reuse (DM_VK_BIND_REUSE=2, over 300 frames): 0 stages a frame; lookup kept 50.0 %, descriptors kept 50.0 %; lookup kept and descriptors made: uniform updates 0.0 %, no view at hand 0.0 %, other 0.0 %; checked: 0 lookups and 0 stages of descriptors WRONG, 0 copies of the same content"
        );
        assert_eq!(r.reuse.counts, Counts::default());
    }
}
