// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN transform feedback on the Vulkan replay (Pokemon Legends: Arceus skins its people and Pokemon this way: a vertex
//! shader writes the skinned vertices into buffers under rasterizer discard, and the character draws read those buffers as
//! vertex streams).
//!
//! `OP_TF_BIND` has the four buffers, `OP_TF_STATE` Begin, End, Pause and Resume with the game's 32-byte control buffer, and
//! a draw while feedback is on captures. What is captured is not in the commands: the vertex shader's control section
//! declares it, and that section is only valid inside `nvnProgramSetShaders`, so its layout is noted there by shader key.
//!
//! The capture is `VK_EXT_transform_feedback`'s. The library's modules carry none, so a capturing draw draws with a variant of
//! its vertex shader, a shader of another key, whose modules get the Xfb decorations when they are made ([`vka_tf_words`]
//! through rt-pso's module chain). No library is built again and no pipeline key changes.
//!
//! The draw captures into staging memory, and when the pass ends the bytes are copied into the game's buffers: its memory
//! pools need no transform feedback usage. The bytes written are counted (`crate::tf`), so only direct draws of point, line
//! or triangle lists from the vertex stage are captured. At End and Pause the counts go into the control buffer, which
//! `nvnCommandBufferDrawTransformFeedback`'s indirect draw reads. Whatever cannot be captured is said once, and its draw is
//! skipped under rasterizer discard, else made without a capture.
use super::readiness::answers::{Answer, PROPERTIES, TRANSFORM_FEEDBACK};
use super::replay::*;
use super::vk::*;
use super::{lock, red, say, text};
use crate::diag::{PnVkbRes, red_once};
use crate::exec::copies::PnVkbScratch;
use crate::pipeline::modules::{pn_vkb_modules_free, pn_vkb_modules_new};
use crate::pipeline::shaders::PnVkbReplayShader;
use crate::state::PnVkbState;
use crate::tf::*;
use rt_ir::{PDraw, PDrawIdx, PTfState};
use rt_pso::module::host::Few;
use rt_pso::module::library::F_SUBGROUP;
use rt_pso::replay::pn_pso_xfb_alloc;
use rt_pso::{PN_PSO_VKA_POOL_READS, PnTfLayout, pn_pso_tf_layout_read};
use rt_rendergraph::*;

use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::take;
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};

type Shader = PnVkbReplayShader;
/// Of the four buffers, 0 = none is captured.
type Strides = [u16; 4];

unsafe extern "C" {
    // replay_shaders.rs
    fn vka_shader_memu_words(
        s: *mut Shader,
        bytes: *mut usize,
        why: *mut c_char,
        n: usize,
    ) -> *mut u32;
    // vka_dev.c
    safe fn vka_mem_grew(bytes: u64);
    fn vka_scratch(n: u64, align: u64, out: *mut PnVkbScratch) -> c_int;
    // vka_exec.c, vka_draw.c, vka_enc.c
    safe fn vka_rp_cb() -> Handle;
    safe fn vka_xfb() -> c_int;
    safe fn vka_rp_end_why(why: u32);
    safe fn vka_rp_bytes() -> u64;
    fn vka_enc_call(
        run: unsafe extern "C" fn(*const c_void),
        arg: *const c_void,
        n: usize,
    ) -> c_int;
    // vka_tex.c, vka_mem.c
    fn vka_barrier_stages_at(
        cmd: Handle,
        from: u32,
        written: u32,
        to: u32,
        read: u32,
        file: *const c_char,
        line: c_int,
    );
    fn vka_gpu_addr_run(at: u64, len: u64, buffer: *mut u64, offset: *mut u64) -> u64;
    // memory/shadow/host.rs, rt-nvn
    safe fn vka_shadow_note_write(at: u64, len: u64);
    safe fn nvn_sparse_has() -> c_int;
}

/// A capture variant's key is its library shader's XOR this.
const KEY: u64 = 0x5846_425f_4341_5054;
/// The bytes of a control section that can be read.
const SECTION: usize = 0x760;
const LAYOUTS: usize = 16384;
const VARIANTS: usize = 256;

// ---------- The variants ----------

struct Variant {
    shader: *mut Shader,
    /// Null: refused, which was said.
    made: *mut Shader,
    layout: PnTfLayout,
    /// Made ahead with the layout an earlier run noted; a draw's first use of it checks this run's.
    unchecked: bool,
    /// Its layout was not this run's: never used again.
    dead: bool,
}

/// The replay thread, the game's threads and the prewarm's use it; nothing is called or logged with it held.
struct Notes {
    /// By library key, as noted at `nvnProgramSetShaders`; None: of a form that is not known.
    layouts: BTreeMap<u64, Option<PnTfLayout>>,
    /// At most one of a shader is not dead.
    variants: Vec<Variant>,
}

// SAFETY: shaders for the life of the process.
unsafe impl Send for Notes {}

static NOTES: Mutex<Notes> = Mutex::new(Notes {
    layouts: BTreeMap::new(),
    variants: Vec::new(),
});

impl Notes {
    fn live(&self, s: *const Shader) -> Option<&Variant> {
        let mut of = self.variants.iter();
        of.find(|v| !v.dead && std::ptr::eq(v.shader, s))
    }

    /// The variant there is, null when it was refused or has another layout.
    fn made_with(&self, s: *const Shader, layout: &PnTfLayout) -> Option<*mut Shader> {
        let same = |v: &Variant| v.layout == *layout;
        self.live(s)
            .map(|v| if same(v) { v.made } else { null_mut() })
    }
}

/// What the device takes.
struct Limits {
    buffers: u32,
    stride: u32,
    /// Into one buffer, by one capture.
    bytes: u64,
    /// The vertex shader's output locations.
    locations: u32,
    storage_range: u32,
}

fn limits() -> &'static Limits {
    static LIMITS: OnceLock<Limits> = OnceLock::new();
    LIMITS.get_or_init(|| {
        let mut own = Answer::new(TRANSFORM_FEEDBACK);
        let mut all = Answer::new(PROPERTIES);
        all.next(own.structure());
        // SAFETY: the replay's physical device, and room for both answers.
        unsafe { vkGetPhysicalDeviceProperties2(vka_replay_device().physical, all.structure()) };
        let l = Limits {
            buffers: own.word("maxTransformFeedbackBuffers"),
            stride: own.word("maxTransformFeedbackBufferDataStride"),
            bytes: own.wide("maxTransformFeedbackBufferSize"),
            locations: (all.word("maxVertexOutputComponents") / 4).clamp(1, 32),
            storage_range: all.word("maxStorageBufferRange"),
        };
        say!(
            "transform feedback: VK_EXT_transform_feedback, {} buffers of at most {} bytes, stride at most {}, {} vertex output locations",
            l.buffers, l.bytes, l.stride, l.locations
        );
        l
    })
}

/// A module's words made to capture: malloc'd, and how many.
///
/// # Safety
/// `words` has `n`.
unsafe fn capturing(
    words: *const u32,
    n: usize,
    layout: &PnTfLayout,
) -> Result<(*mut u32, usize), String> {
    let (mut made, mut why) = (0, [0; 256]);
    // SAFETY: the caller's, and room for what is written.
    unsafe {
        let most = limits().locations;
        let (to, n_why) = (why.as_mut_ptr(), why.len());
        let out = pn_pso_xfb_alloc(words, n, layout, most, &mut made, to, n_why);
        if out.is_null() {
            return Err(text(to));
        }
        Ok((out, made))
    }
}

/// The capture variant of a library vertex shader. The rewrite is tried here, so a draw only takes one that will capture.
fn make(s: *mut Shader, layout: &PnTfLayout) -> Result<*mut Shader, String> {
    let most = limits();
    // SAFETY: a shader, which lives as long as the process.
    let shader = unsafe { &*s };
    if shader.drawn.is_variant() || shader.drawn.entry().flags & F_SUBGROUP != 0 {
        return Err("it is a variant already, or has subgroup operations".into());
    }
    for (b, stride) in (0..).zip(layout.stride.map(u32::from)) {
        if stride != 0 && (b >= most.buffers || stride > most.stride) {
            return Err(format!(
                "buffer {b} of stride {stride} is past the device's {} buffers of stride {}",
                most.buffers, most.stride
            ));
        }
    }
    let (mut bytes, mut why) = (0, [0; 256]);
    // SAFETY: the shader, and room for what is written; the words are ours to free, as are those made of them.
    unsafe {
        let words = vka_shader_memu_words(s, &mut bytes, why.as_mut_ptr(), why.len());
        if words.is_null() {
            return Err(text(why.as_ptr()));
        }
        let tried = capturing(words, bytes / 4, layout);
        libc::free(words.cast());
        libc::free(tried?.0.cast());
    }
    let mut v = Box::new(shader.copied());
    v.drawn.modules = pn_vkb_modules_new(0);
    v.drawn.shader.key ^= KEY;
    v.mesh = null_mut();
    Ok(Box::into_raw(v))
}

/// # Safety
/// Of [`make`], or null; nothing uses it.
unsafe fn discard(made: *mut Shader) {
    if !made.is_null() {
        // SAFETY: the caller's.
        unsafe { pn_vkb_modules_free(Box::from_raw(made).drawn.modules.cast_mut()) };
    }
}

fn too_many() {
    static SAID: AtomicI32 = AtomicI32::new(0);
    red_once(&SAID, || {
        format!(
            "transform feedback: more than {VARIANTS} capturing vertex shaders: the rest are not captured"
        )
    });
}

/// The capture variant of a draw's vertex shader and its strides; None: it cannot capture (said when first asked).
fn variant(s: *mut Shader) -> Option<(*mut Shader, Strides)> {
    // SAFETY: a shader, which lives as long as the process.
    let key = unsafe { &*s }.drawn.key();
    let (noted, full, known) = {
        let mut notes = lock(&NOTES);
        let noted = notes.layouts.get(&key).copied();
        let full = notes.variants.len() == VARIANTS;
        let mut of = notes.variants.iter_mut();
        let known = of.find(|v| !v.dead && v.shader == s).map(|v| {
            let first = take(&mut v.unchecked);
            v.dead = first && noted != Some(Some(v.layout));
            let made = (!v.made.is_null()).then_some((v.made, v.layout.stride));
            (made, first, v.dead)
        });
        (noted, full, known)
    };
    match known {
        Some((made, false, _)) => return made,
        Some((made, true, false)) => {
            say!(
                "transform feedback: vertex shader {key:016x} draws with the capture variant Smoother next start made ahead"
            );
            return made;
        }
        Some(_) => red!(
            "transform feedback: vertex shader {key:016x}'s capture variant made ahead has another layout than this run's program notes (or none): made again"
        ),
        None => {}
    }
    if full {
        too_many();
        return None;
    }
    limits();
    let made = match &noted {
        None => Err(
            "no capture layout was noted for it (its control section declares none, or its program came from a capture file)"
                .into(),
        ),
        Some(None) => Err("its control section's capture layout has a form not known".into()),
        Some(Some(layout)) => make(s, layout),
    };
    let layout = noted.flatten().unwrap_or_default();
    match &made {
        Ok(_) => {
            let ([a, b, c, d], [e, f, g, h]) = (layout.n, layout.stride);
            say!(
                "transform feedback: vertex shader {key:016x} captures {a} + {b} + {c} + {d} outputs into buffers of stride {e} / {f} / {g} / {h}"
            );
        }
        Err(why) => red!("transform feedback: vertex shader {key:016x} is not captured: {why}"),
    }
    let made = made.unwrap_or(null_mut());
    let kept = {
        let mut notes = lock(&NOTES);
        // (one the prewarm thread added meanwhile: this run's layout is the one)
        let others = notes.variants.iter_mut().filter(|v| v.shader == s);
        others.for_each(|v| v.dead = true);
        let room = notes.variants.len() < VARIANTS;
        if room {
            notes.variants.push(Variant {
                shader: s,
                made,
                layout,
                unchecked: false,
                dead: false,
            });
        }
        room
    };
    if !kept {
        // SAFETY: made above, and in no list.
        unsafe { discard(made) };
        too_many();
        return None;
    }
    (!made.is_null()).then_some((made, layout.stride))
}

/// rt-nvn, for each stage of a program whose key was made: notes what its control section captures.
///
/// # Safety
/// `key` has 8 bytes, `control` is null or has [`SECTION`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_tf_ctl_note(key: *const u8, control: *const c_void) {
    let mut layout = PnTfLayout::default();
    // SAFETY: the caller's.
    let form = unsafe { pn_pso_tf_layout_read(control.cast(), SECTION, &mut layout) };
    if form == 0 {
        return;
    }
    // SAFETY: the caller's.
    let key = u64::from_be_bytes(unsafe { key.cast::<[u8; 8]>().read() });
    let mut notes = lock(&NOTES);
    if notes.layouts.len() < LAYOUTS {
        let own = (form > 0).then_some(layout);
        notes.layouts.entry(key).or_insert(own);
    }
}

/// Whether a library vertex shader captures when feedback is on; makes nothing. The render graph's comparison reads a
/// submission's programs before the replay draws them, so a variant that is not made yet counts as capturing. What
/// [`vka_tf_capture`] checks per draw is not here.
#[unsafe(no_mangle)]
pub(super) extern "C" fn vka_tf_noted(s: *const Shader) -> c_int {
    // SAFETY: null or a shader, which lives as long as the process.
    let Some(shader) = (unsafe { s.as_ref() }) else {
        return 0;
    };
    if vka_xfb() == 0 {
        return 0;
    }
    let notes = lock(&NOTES);
    let known = notes.layouts.get(&shader.drawn.key());
    let refused = || notes.live(s).is_some_and(|v| v.made.is_null());
    (known.is_some_and(Option::is_some) && !refused()).into()
}

/// The module chain: a capture variant's words made to capture (malloc'd); null for every other key.
///
/// # Safety
/// `words` has `n`, `made` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_words(
    key: u64,
    words: *const u32,
    n: usize,
    made: *mut usize,
) -> *mut u32 {
    let layout = {
        let notes = lock(&NOTES);
        let mut live = notes.variants.iter().filter(|v| !v.dead);
        // SAFETY: null or a shader, which lives as long as the process.
        let of = |v: &&Variant| unsafe { v.made.as_ref() }.is_some_and(|v| v.drawn.key() == key);
        live.find(of).map(|v| v.layout)
    };
    let Some(layout) = layout else {
        return null_mut();
    };
    // SAFETY: the caller's.
    unsafe {
        match capturing(words, n, &layout) {
            Ok((out, count)) => {
                made.write(count);
                out
            }
            Err(why) => {
                red!(
                    "transform feedback: module of vertex shader {:016x} not made to capture: {why}",
                    key ^ KEY
                );
                null_mut()
            }
        }
    }
}

// Smoother next start (pipeline/prewarm.rs, learning on)

#[unsafe(no_mangle)]
extern "C" fn vka_tf_is_variant(s: *const Shader) -> c_int {
    // SAFETY: null or a shader, which lives as long as the process.
    let shader = unsafe { s.as_ref() }.filter(|s| !s.drawn.shader.entry.is_null());
    shader
        .is_some_and(|s| s.drawn.key() == s.drawn.entry().key ^ KEY)
        .into()
}

/// The layout a capture variant was made with; 0: none.
///
/// # Safety
/// `layout` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_layout_of(s: *const Shader, layout: *mut PnTfLayout) -> c_int {
    let notes = lock(&NOTES);
    let mut of = notes.variants.iter();
    let Some(v) = of.find(|v| std::ptr::eq(v.made, s)) else {
        return 0;
    };
    // SAFETY: the caller's.
    unsafe { layout.write(v.layout) };
    1
}

/// The capture variant of a library vertex shader made ahead on a prewarm thread, with the layout an earlier run noted and
/// the checks of a draw's; null: refused (the first few are said).
///
/// # Safety
/// `s` is null or a shader, `layout` is valid.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_learned(s: *mut Shader, layout: *const PnTfLayout) -> *mut Shader {
    static REFUSED: Few = Few::new();
    // SAFETY: the caller's; a shader lives as long as the process.
    let shader = unsafe { s.as_ref() }.filter(|s| !s.drawn.shader.entry.is_null());
    let Some(shader) = shader else {
        return null_mut();
    };
    if vka_xfb() == 0 {
        return null_mut();
    }
    // SAFETY: the caller's.
    let layout = unsafe { &*layout };
    let known = lock(&NOTES).made_with(s, layout);
    if let Some(known) = known {
        return known;
    }
    let made = match make(s, layout) {
        Ok(made) => made,
        Err(why) => {
            if REFUSED.within(8) {
                say!(
                    "Smoother next start: the capture variant of vertex shader {:016x} is not made ahead: {why}",
                    shader.drawn.key()
                );
            }
            return null_mut();
        }
    };
    let known = {
        let mut notes = lock(&NOTES);
        let known = notes.made_with(s, layout);
        if known.is_none() && notes.variants.len() < VARIANTS {
            notes.variants.push(Variant {
                shader: s,
                made,
                layout: *layout,
                unchecked: true,
                dead: false,
            });
            return made;
        }
        known
    };
    // SAFETY: made above, and in no list.
    unsafe { discard(made) };
    known.unwrap_or(null_mut())
}

// ---------- The captures (the replay thread) ----------

/// The copies to make at the pass's end, and whether the pass goes on past an End (`rt_rendergraph::tf_carry`).
#[repr(transparent)]
struct Queue(UnsafeCell<PnRgTfQueue>);

// SAFETY: the replay thread's alone.
unsafe impl Sync for Queue {}

// SAFETY: numbers, and all zero is the empty queue.
#[unsafe(no_mangle)]
static vka_tf_q: Queue = Queue(UnsafeCell::new(unsafe { std::mem::zeroed() }));

/// Staging memory, for good: what a pass's draws capture, until the pass ends.
struct Chunk {
    buffer: u64,
    size: u64,
    used: u64,
}

const CHUNKS: usize = 16;
const CHUNK_BYTES: u64 = 4 << 20;
/// `VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_BUFFER_BIT_EXT`
const USAGE_CAPTURE: u32 = 0x800;
const DEVICE_LOCAL: u32 = 1;

/// The capture of the draw being made.
struct Capture {
    chunk: usize,
    at: [u64; 4],
    end: u64,
    shader: u64,
    begun: bool,
}

#[derive(Default)]
struct Replay {
    tf: PnVkbTf,
    chunks: Vec<Chunk>,
    capture: Option<Capture>,
    captures: u64,
}

/// Never held over a pass end, which comes back to [`vka_tf_flush`].
static REPLAY: LazyLock<Mutex<Replay>> = LazyLock::new(Mutex::default);
/// Ranges copied into the game's buffers.
static COPIED: AtomicU64 = AtomicU64::new(0);
/// The barrier behind a flush's copies waits for the control buffer's copy, and one was left out.
static DEFERS: AtomicBool = AtomicBool::new(false);
static OWED: AtomicBool = AtomicBool::new(false);

impl Replay {
    fn room(&self, n: u64) -> Option<usize> {
        self.chunks.iter().position(|c| c.size - c.used >= n)
    }

    /// The chunk with `n` bytes free, made when none has them.
    fn stage(&mut self, n: u64) -> Option<usize> {
        let there = self.room(n);
        if there.is_some() || self.chunks.len() == CHUNKS {
            return there;
        }
        let size = n.next_multiple_of(0x1_0000).max(CHUNK_BYTES);
        let buffer = staging(size)?;
        self.chunks.push(Chunk {
            buffer,
            size,
            used: 0,
        });
        say!(
            "transform feedback: {} KiB of staging memory (chunk {})",
            size >> 10,
            self.chunks.len()
        );
        Some(self.chunks.len() - 1)
    }
}

fn staging(size: u64) -> Option<u64> {
    let d = vka_replay_device().device;
    let info = BufferInfo {
        size,
        usage: USAGE_CAPTURE | BUFFER_TRANSFER_SRC,
        ..Default::default()
    };
    let (mut buffer, mut memory) = (0, 0);
    let mut needs = MemoryRequirements::default();
    // SAFETY: the descriptions live through their calls; what was made is destroyed when a later step fails.
    unsafe {
        if vkCreateBuffer(d, &info, null(), &mut buffer) != 0 {
            return None;
        }
        vkGetBufferMemoryRequirements(d, buffer, &mut needs);
        let mut kinds = [DEVICE_LOCAL, 0]
            .into_iter()
            .map(|k| vka_mem_type(needs.types, k, 0));
        let made = kinds.find(|&t| t != u32::MAX).is_some_and(|memory_type| {
            let info = AllocateInfo {
                size: needs.size,
                memory_type,
                ..Default::default()
            };
            vkAllocateMemory(d, &info, null(), &mut memory) == 0
                && vkBindBufferMemory(d, buffer, memory, 0) == 0
        });
        if !made {
            if memory != 0 {
                vkFreeMemory(d, memory, null());
            }
            vkDestroyBuffer(d, buffer, null());
            return None;
        }
    }
    vka_mem_grew(needs.size);
    Some(buffer)
}

/// The capture variant of the draw's vertex shader when this draw can be captured (feedback is on): to draw with in place of
/// it, [`vka_tf_begin`] and [`vka_tf_end`] around the draw. Null: not captured.
///
/// # Safety
/// `shaders` are by NVN stage, null or valid; `state` is valid, as is one of `draw` and `indexed`; the other is null.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_capture(
    shaders: *const [*mut Shader; 8],
    state: *const PnVkbState,
    draw: *const PDraw,
    indexed: *const PDrawIdx,
) -> *mut Shader {
    // SAFETY: the caller's.
    unsafe { capture(&*shaders, state, draw, indexed) }.unwrap_or(null_mut())
}

/// # Safety
/// As [`vka_tf_capture`].
unsafe fn capture(
    &[vertex, _, geometry, control, evaluation, ..]: &[*mut Shader; 8],
    state: *const PnVkbState,
    draw: *const PDraw,
    indexed: *const PDrawIdx,
) -> Option<*mut Shader> {
    static NO_EXTENSION: AtomicI32 = AtomicI32::new(0);
    static STAGE: AtomicI32 = AtomicI32::new(0);
    static KIND: AtomicI32 = AtomicI32::new(0);
    static NO_MEMORY: AtomicI32 = AtomicI32::new(0);
    lock(&REPLAY).capture = None;
    if vka_xfb() == 0 {
        red_once(&NO_EXTENSION, || {
            "transform feedback: VK_EXT_transform_feedback is not on (the device lacks it, or DM_VK_XFB=0): not captured".into()
        });
        return None;
    }
    if vertex.is_null() || [geometry, control, evaluation].iter().any(|s| !s.is_null()) {
        red_once(&STAGE, || {
            "transform feedback from a geometry or tessellation stage: not captured".into()
        });
        return None;
    }
    // SAFETY: the caller's.
    let (prim, count, instances, indirect) = match unsafe { draw.as_ref() } {
        Some(d) => (d.prim, d.count, d.instances, d.ind | d.mdi_cnt),
        None => {
            // SAFETY: the caller's.
            let d = unsafe { &*indexed };
            (d.prim, d.count, d.instances, d.ind | d.mdi_cnt)
        }
    };
    // NVN_DRAW_PRIMITIVE_POINTS, _LINES, _TRIANGLES
    let per = match prim {
        0 => 1,
        1 => 2,
        4 => 3,
        _ => 0,
    };
    if per == 0 || indirect != 0 {
        red_once(&KIND, || {
            format!(
                "transform feedback with an indirect draw, or of a primitive type other than point, line or triangle lists (type {prim}): not captured"
            )
        });
        return None;
    }
    if count < per {
        return None;
    }
    let (made, strides) = variant(vertex)?;
    // SAFETY: a shader, which lives as long as the process.
    let shader = unsafe { &*vertex }.drawn.key();
    let total = {
        let t = &mut lock(&REPLAY).tf;
        let (strides, most) = (strides.as_ptr(), limits().bytes);
        // SAFETY: the caller's state.
        if !unsafe { pn_vkb_tf_plan(t, strides, state, count, instances, per, most, shader) } {
            return None;
        }
        t.total
    };
    let q = vka_tf_q.0.get();
    // Staging memory is free again once the pass that captured into it has ended: it ends when this capture does not fit
    // behind the earlier ones.
    // SAFETY: the queue is this thread's.
    unsafe {
        if (*q).n != 0 && (lock(&REPLAY).room(total).is_none() || !pn_rg_tf_room(q)) {
            vka_rp_end_why(PN_RG_END_TF);
            if vka_rp_cb().is_null() {
                return None;
            }
        }
    }
    let mut replay = lock(&REPLAY);
    // SAFETY: as above.
    if unsafe { (*q).n } == 0 {
        replay.chunks.iter_mut().for_each(|c| c.used = 0);
    }
    let Some(chunk) = replay.stage(total) else {
        red_once(&NO_MEMORY, || {
            format!(
                "transform feedback: no staging memory for a capture of {total} bytes: not captured"
            )
        });
        return None;
    };
    let used = replay.chunks[chunk].used;
    replay.capture = Some(Capture {
        chunk,
        at: replay.tf.at.map(|at| used + at),
        end: used + total,
        shader,
        begun: false,
    });
    Some(made)
}

type Bind = unsafe extern "C" fn(Handle, u32, u32, *const u64, *const u64, *const u64);
type Bracket = unsafe extern "C" fn(Handle, u32, u32, *const u64, *const u64);
type Copy = unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy);

/// The table's function as it is now. ([`super::vk`] looks each up at its call, which is not for a draw.)
///
/// # Safety
/// `T` is the type of the function Vulkan has by this name.
unsafe fn function<T>(name: &CStr) -> T {
    const { assert!(size_of::<T>() == size_of::<*mut c_void>()) };
    // SAFETY: a name.
    let f = unsafe { vka_fn(name.as_ptr()) };
    assert!(!f.is_null(), "{name:?}");
    // SAFETY: the caller's.
    unsafe { std::mem::transmute_copy(&f) }
}

/// The capture's commands: nothing is put around them, so they stay the driver's.
fn commands() -> &'static (Bind, Bracket, Bracket) {
    static COMMANDS: OnceLock<(Bind, Bracket, Bracket)> = OnceLock::new();
    // SAFETY: their types.
    COMMANDS.get_or_init(|| unsafe {
        (
            function(c"vkCmdBindTransformFeedbackBuffersEXT"),
            function(c"vkCmdBeginTransformFeedbackEXT"),
            function(c"vkCmdEndTransformFeedbackEXT"),
        )
    })
}

#[repr(C)]
struct Begin {
    cmd: Handle,
    buffer: u64,
    at: [u64; 4],
    len: [u64; 4],
}

/// # Safety
/// `arg` has a [`Begin`] with a command buffer being recorded.
unsafe extern "C" fn begin(arg: *const c_void) {
    let (bind, begin, _) = commands();
    // SAFETY: the caller's.
    unsafe {
        let b = arg.cast::<Begin>().read_unaligned();
        for i in (0..4).filter(|&i| b.len[i] != 0) {
            bind(b.cmd, i as u32, 1, &b.buffer, &b.at[i], &b.len[i]);
        }
        begin(b.cmd, 0, 0, null(), null());
    }
}

/// # Safety
/// `arg` has a command buffer being recorded.
unsafe extern "C" fn end(arg: *const c_void) {
    // SAFETY: the caller's.
    unsafe { (commands().2)(arg.cast::<Handle>().read_unaligned(), 0, 0, null(), null()) }
}

/// Runs it in order with the calls before: on the encoder thread when it is on.
///
/// # Safety
/// `run` takes a `T`, which is copied.
unsafe fn in_order<T>(run: unsafe extern "C" fn(*const c_void), arg: &T) {
    let at = from_ref(arg).cast();
    // SAFETY: the caller's.
    unsafe {
        if vka_enc_call(run, at, size_of::<T>()) == 0 {
            run(at);
        }
    }
}

/// Inside the pass, the capture pipeline bound.
#[unsafe(no_mangle)]
extern "C" fn vka_tf_begin(cmd: Handle) {
    let mut replay = lock(&REPLAY);
    let len = replay.tf.len;
    let Some(c) = &mut replay.capture else {
        return;
    };
    c.begun = true;
    let (chunk, at) = (c.chunk, c.at);
    let buffer = replay.chunks[chunk].buffer;
    let arg = Begin {
        cmd,
        buffer,
        at,
        len,
    };
    // SAFETY: the replay is recording cmd.
    unsafe { in_order(begin, &arg) };
}

/// After the draw call.
#[unsafe(no_mangle)]
extern "C" fn vka_tf_end(cmd: Handle) {
    let mut replay = lock(&REPLAY);
    let Some(c) = replay.capture.take_if(|c| c.begun) else {
        return;
    };
    // SAFETY: the replay is recording cmd.
    unsafe { in_order(end, &cmd) };
    let Replay {
        tf,
        chunks,
        captures,
        ..
    } = &mut *replay;
    let chunk = &mut chunks[c.chunk];
    chunk.used = chunk.used.max(c.end);
    let q = vka_tf_q.0.get();
    // SAFETY: the queue is this thread's.
    unsafe {
        for b in (0..4).filter(|&b| tf.len[b] != 0) {
            pn_rg_tf_push(q, chunk.buffer, c.at[b], tf.dst[b], tf.len[b]);
        }
        pn_vkb_tf_captured(tf);
        pn_rg_tf_captured(q, vka_rp_bytes());
    }
    *captures += 1;
    if *captures <= 4 || *captures % 16384 == 0 {
        say!(
            "transform feedback: capture {captures}: {} vertices of vertex shader {:016x} ({} ranges copied into the game's buffers so far)",
            tf.count,
            c.shader,
            COPIED.load(Relaxed)
        );
    }
}

/// `VK_PIPELINE_STAGE_TRANSFORM_FEEDBACK_BIT_EXT`, `VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT`
const STAGE_CAPTURE: u32 = 0x100_0000;
const ACCESS_CAPTURE_WRITE: u32 = 0x200_0000;
const ACCESS_TRANSFER_READ: u32 = 0x800;
/// All graphics stages, compute and transfer.
const STAGE_READERS: u32 = 0x8000 | 0x800 | STAGE_TRANSFER;
/// Indirect commands, indices, vertices, uniforms and shader reads.
const ACCESS_READS: u32 = 1 | 2 | 4 | 8 | 0x20;

/// # Safety
/// `cmd` is being recorded.
unsafe fn scoped(cmd: Handle, [from, written, to, read]: [u32; 4], line: u32) {
    // SAFETY: the caller's.
    unsafe {
        vka_barrier_stages_at(
            cmd,
            from,
            written,
            to,
            read,
            c"tf.rs".as_ptr(),
            line as c_int,
        )
    }
}

/// Before every later reader of the copied buffers, and the next capture into the staging memory.
///
/// # Safety
/// `cmd` is being recorded.
unsafe fn copied(cmd: Handle) {
    let transfer = ACCESS_TRANSFER_WRITE | ACCESS_TRANSFER_READ;
    let later = ACCESS_READS | transfer | ACCESS_CAPTURE_WRITE;
    // SAFETY: the caller's.
    unsafe {
        scoped(
            cmd,
            [STAGE_TRANSFER, transfer, STAGE_READERS, later],
            line!(),
        )
    }
}

/// The buffer and offset of guest memory from `at` on, and how much of `len` lies there in one piece, 0 = none.
fn run_at(at: u64, len: u64) -> (u64, u64, u64) {
    let (mut buffer, mut offset) = (0, 0);
    // SAFETY: room for both.
    let n = unsafe { vka_gpu_addr_run(at, len, &mut buffer, &mut offset) };
    (buffer, offset, n)
}

/// The pass's end, outside the pass: what its draws captured is copied into the game's buffers.
#[unsafe(no_mangle)]
extern "C" fn vka_tf_flush(cmd: Handle) {
    static OUTSIDE: AtomicI32 = AtomicI32::new(0);
    let q = vka_tf_q.0.get();
    // SAFETY: the queue is this thread's, and nothing called here changes it.
    let copies = unsafe { &(&(*q).copies)[..(*q).n as usize] };
    if copies.is_empty() {
        return;
    }
    let read = [STAGE_TRANSFER, ACCESS_TRANSFER_READ];
    // SAFETY: the replay is recording cmd, and the function's type.
    let copy: Copy = unsafe {
        scoped(
            cmd,
            [STAGE_CAPTURE, ACCESS_CAPTURE_WRITE, read[0], read[1]],
            line!(),
        );
        function(c"vkCmdCopyBuffer")
    };
    for c in copies {
        let mut done = 0;
        while done < c.len {
            let at = c.dst.wrapping_add(done);
            let (buffer, to, size) = run_at(at, c.len - done);
            if size == 0 {
                red_once(&OUTSIDE, || {
                    format!(
                        "transform feedback: buffer at {at:#x} is not in placed guest RAM: its capture is dropped"
                    )
                });
                break;
            }
            let from = c.off + done;
            // SAFETY: as above.
            unsafe { copy(cmd, c.src, buffer, 1, &BufferCopy { from, to, size }) };
            done += size;
        }
        COPIED.fetch_add(1, Relaxed);
        // the capture lands in guest memory: the shadow pool copies it back after the fence
        vka_shadow_note_write(c.dst, c.len);
    }
    // SAFETY: as above.
    unsafe {
        if DEFERS.load(Relaxed) {
            OWED.store(true, Relaxed);
        } else {
            copied(cmd);
        }
        pn_rg_tf_reset(q);
    }
}

/// The control buffer's place, and its 32 bytes in scratch memory; None: there is none.
fn control(at: u64) -> Option<(u64, u64, PnVkbScratch)> {
    let (buffer, offset, n) = if at == 0 { return None } else { run_at(at, 32) };
    let mut span = PnVkbScratch {
        buffer: 0,
        bytes: null_mut(),
        offset: 0,
    };
    // SAFETY: room for it.
    if n < 32 || unsafe { vka_scratch(32, 16, &mut span) } == 0 {
        return None;
    }
    // SAFETY: 32 bytes of scratch memory.
    unsafe { pn_vkb_tf_control(&lock(&REPLAY).tf, span.bytes) };
    Some((buffer, offset, span))
}

/// `DM_VK_TF_PASS`: the copies wait and the pass goes on past this End or Pause.
fn keeps_pass(at: u64) -> bool {
    let q = vka_tf_q.0.get();
    // SAFETY: the queue is this thread's.
    unsafe {
        if (*q).mode == 0 {
            return false;
        }
        pn_vkb_tf_line(q, vka_frame());
        // (with a virtual pool one range of memory has two addresses)
        if nvn_sparse_has() != 0 {
            return false;
        }
        let copy = control(at).map(|(_, _, span)| PnRgTfCopy {
            src: span.buffer,
            off: span.offset,
            dst: at,
            len: 32,
        });
        pn_rg_tf_end(q, copy.as_ref().map_or(null(), from_ref))
    }
}

/// `DM_VK_TF_PASS`: whether the pass has to end before this capture ([`pn_vkb_tf_blocked`]).
///
/// # Safety
/// `state` is valid, `res` has `n` bindings, `indexed` is null or valid.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_blocked(
    state: *const PnVkbState,
    res: *const PnVkbRes,
    n: c_int,
    pool: c_int,
    indexed: *const PDrawIdx,
    written: c_int,
) -> c_int {
    // SAFETY: the caller's.
    let (index, bytes) = unsafe { indexed.as_ref() }
        .map_or((0, 0), |d| (d.ibuf, u64::from(d.count as u32) << d.itype));
    // SAFETY: the caller's, and the queue is this thread's.
    unsafe {
        pn_vkb_tf_blocked(
            vka_tf_q.0.get(),
            &lock(&REPLAY).tf,
            state,
            res,
            n,
            pool & PN_PSO_VKA_POOL_READS != 0,
            limits().storage_range.into(),
            index,
            bytes,
            written != 0,
        )
        .into()
    }
}

/// `OP_TF_STATE`: Begin, Pause, Resume or End.
///
/// # Safety
/// `state` is valid, `cmd` is null or being recorded.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_tf_state(state: *const PTfState, cmd: Handle) {
    // SAFETY: the caller's.
    let &PTfState { what, ctl, .. } = unsafe { &*state };
    // SAFETY: ours.
    let ended = unsafe { pn_vkb_tf_state(&mut lock(&REPLAY).tf, what, ctl) };
    if !ended || cmd.is_null() || keeps_pass(ctl) {
        return;
    }
    // SAFETY: the queue is this thread's.
    DEFERS.store(unsafe { (*vka_tf_q.0.get()).ended } == 0, Relaxed);
    OWED.store(false, Relaxed);
    // what was captured is read next, as vertex streams: the pass ends and its captures are copied
    vka_rp_end_why(PN_RG_END_TF);
    DEFERS.store(false, Relaxed);
    if vka_rp_cb().is_null() {
        return;
    }
    let written = control(ctl);
    // SAFETY: the replay is recording cmd, and the function's type.
    unsafe {
        if let Some((buffer, to, span)) = &written {
            let copy: Copy = function(c"vkCmdCopyBuffer");
            let (from, to, size) = (span.offset, *to, 32);
            copy(cmd, span.buffer, *buffer, 1, &BufferCopy { from, to, size });
            vka_shadow_note_write(ctl, 32);
        }
        if OWED.swap(false, Relaxed) || written.is_some() {
            copied(cmd);
        }
    }
}
