// SPDX-License-Identifier: GPL-3.0-or-later
//! NVN2 task and mesh draws through compute (peanuts-docs/reference/rendering.md "Mesh draws through compute"), the Vulkan
//! side that is not a draw: each task or mesh shader's compute form and vertex shader, the arena they write into and the
//! helper passes (`memu/memu_setup.comp`, `memu/memu_dist.comp`). The draws are `memu_batch.rs`'s.
//!
//! After the compute mesh emulation of Hokkaido (pavelgajdo/Hokkaido #569, its arena, and #642, its descriptor budget),
//! which Banana Native brought to this host. GPL-3.0-or-later: `engine/gfx/vk_android/vka_memu_abi.h` has the notices in full.
use super::readiness::answers::{Answer, PROPERTIES};
use super::replay::*;
use super::vk::*;
use super::{lock, red, say};
use crate::diag::{PN_VKB_DESC_STORAGE_BUFFER, red_once};
use crate::exec::meshes::{PN_VKB_MEMU_KEY_CS, PN_VKB_MEMU_KEY_GL, PN_VKB_MEMU_KEY_VS};
use crate::pipeline::modules::{pn_vkb_modules_free, pn_vkb_modules_new};
use crate::pipeline::shaders::PnVkbReplayShader;
use crate::pipeline::temp_device::pn_vkb_memu_arena_want;
use rt_pso::memu::replay::{compute_form, vka_memu_stats_fmt};
use rt_pso::module::host::Few;
use rt_pso::module::library::{CS, Entry, FS, MS, TS, VS};
use rt_pso::{PnMemuLayout, memu_fs_input_locs, memu_vs, pn_pso_tbuf_atomic_desc, spec_freeze};

use std::ffi::{CStr, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    // replay_shaders.rs
    fn vka_shader_memu_words(
        s: *mut PnVkbReplayShader,
        bytes: *mut usize,
        why: *mut c_char,
        n: usize,
    ) -> *mut u32;
    safe fn vka_shader_lib_has(key: u64) -> c_int;
    safe fn vka_shader_by_key(key: u64) -> *mut PnVkbReplayShader;
    // vka_dev.c
    fn vka_done() -> u64;
    safe fn vka_mem_grew(bytes: u64);
    // memu_batch.rs (kept extern so compare_memu_host.c can define its own counters)
    static vka_memu_n_cross: u64;
    static vka_memu_n_dropped: u64;
    static vka_memu_n_nbar: u64;
}

/// `DMSH_VK_F_GL_DEPTH`, `DMSH_VK_SPEC_GL_DEPTH`
const F_GL_DEPTH: u16 = 1024;
const SPEC_GL_DEPTH: u32 = 0;
/// `vka_shader::memu`: a task or mesh shader as compute, the vertex shader of a mesh shader's output.
const FORM_COMPUTE: u8 = 1;
const FORM_VERTEX: u8 = 2;

// What the replay counts for the statistics line, with the three above
#[unsafe(no_mangle)]
static vka_memu_n_batches: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
static vka_memu_n_draws: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
static vka_memu_n_splits: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
static vka_memu_n_skip: AtomicU64 = AtomicU64::new(0);

pub(super) fn note_batch(draws: u64) {
    vka_memu_n_batches.fetch_add(1, Relaxed);
    vka_memu_n_draws.fetch_add(draws, Relaxed);
}

pub(super) fn note_skip() {
    vka_memu_n_skip.fetch_add(1, Relaxed);
}

// ---------- The shaders' forms ----------

/// A task or mesh shader's emulation (`vka_shader::memu_d`), made at its first draw.
struct Emulation {
    /// None: it cannot be drawn through compute.
    layout: Option<PnMemuLayout>,
    /// By GL depth.
    compute: [*mut PnVkbReplayShader; 2],
    vertex: *mut PnVkbReplayShader,
}

/// Held for what an [`Emulation`] has and for a shader's pointer to its own.
static EMULATIONS: Mutex<()> = Mutex::new(());

struct Limits {
    storage_buffers: u32,
    storage_range: u32,
    invocations: u32,
    /// 0 without `shaderClipDistance`.
    clip_distances: u32,
}

fn limits() -> &'static Limits {
    static LIMITS: OnceLock<Limits> = OnceLock::new();
    LIMITS.get_or_init(|| {
        let mut p = Answer::new(PROPERTIES);
        // SAFETY: the replay's physical device, and room for its answer.
        unsafe { vkGetPhysicalDeviceProperties2(vka_replay_device().physical, p.structure()) };
        Limits {
            storage_buffers: p.word("maxPerStageDescriptorStorageBuffers"),
            storage_range: p.word("maxStorageBufferRange"),
            invocations: p.word("maxComputeWorkGroupInvocations"),
            clip_distances: match features()[SHADER_CLIP_DISTANCE] {
                0 => 0,
                _ => p.word("maxClipDistances"),
            },
        }
    })
}

fn stage_name(stage: u8) -> &'static str {
    if stage == TS { "task" } else { "mesh" }
}

/// A shader's library words.
fn library_words(s: *mut PnVkbReplayShader) -> Result<Vec<u32>, String> {
    let (mut bytes, mut why) = (0, [0; 256]);
    // SAFETY: a shader lives as long as the process; the words are ours to free.
    unsafe {
        let w = vka_shader_memu_words(s, &mut bytes, why.as_mut_ptr(), why.len());
        if w.is_null() {
            return Err(CStr::from_ptr(why.as_ptr()).to_string_lossy().into_owned());
        }
        let words = std::slice::from_raw_parts(w, bytes / 4).to_vec();
        libc::free(w.cast());
        Ok(words)
    }
}

/// What the conversion makes of a module's words, which may be of a form it does not know.
fn converted<T>(convert: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(convert))
        .unwrap_or_else(|_| Err("not a module of its form".into()))
}

fn make_module(words: &[u32]) -> Option<u64> {
    let info = ShaderInfo {
        size: size_of_val(words),
        code: words.as_ptr(),
        ..Default::default()
    };
    let mut module = 0;
    // SAFETY: the words live through the call.
    let rc =
        unsafe { vkCreateShaderModule(vka_replay_device().device, &info, null(), &mut module) };
    (rc == 0 && module != 0).then_some(module)
}

/// The layout of a shader whose emulation this device can run.
fn usable(s: *mut PnVkbReplayShader) -> Result<PnMemuLayout, String> {
    let words = library_words(s)?;
    let l = converted(|| PnMemuLayout::of(&words))?;
    // SAFETY: a shader lives as long as the process.
    let drawn = unsafe { &(*s).drawn };
    let stage = drawn.entry().stage;
    // Its stage's storage buffers and the emulation's two (the arena, the records), in one compute stage
    let moved = drawn.atomics.load(Acquire);
    let storage = drawn.binds().iter().filter(|b| {
        pn_pso_tbuf_atomic_desc(b.desc, b.binding, stage, moved) == PN_VKB_DESC_STORAGE_BUFFER
    });
    let buffers = 2 + storage.map(|b| u32::from(b.count.max(1))).sum::<u32>();
    let most = limits();
    if l.threads > most.invocations {
        return Err(format!("a workgroup of {} invocations", l.threads));
    }
    if l.clip_count > most.clip_distances {
        return Err(format!(
            "{} clip distances the device cannot take",
            l.clip_count
        ));
    }
    if buffers > most.storage_buffers {
        return Err(format!(
            "{buffers} storage buffers with the arena and the records, the device's compute stage takes {}",
            most.storage_buffers
        ));
    }
    Ok(l)
}

/// The emulation of a task or mesh shader; None: it cannot be drawn through compute (said once).
fn emulation(s: *mut PnVkbReplayShader) -> Option<(*mut Emulation, &'static PnMemuLayout)> {
    static REFUSED: Few = Few::new();
    static MADE: Few = Few::new();
    // SAFETY: null or a shader, which lives as long as the process.
    let drawn = unsafe { &s.as_ref()?.drawn };
    if drawn.shader.entry.is_null() || !matches!(drawn.entry().stage, TS | MS) {
        return None;
    }
    let _held = lock(&EMULATIONS);
    // SAFETY: the lock is held, and an emulation lives as long as its shader.
    let known = unsafe { &mut (*s).mesh };
    if known.is_null() {
        let layout = usable(s);
        let (stage, key) = (stage_name(drawn.entry().stage), drawn.key());
        match &layout {
            Ok(l) => {
                if MADE.within(4) {
                    let [x, y, z] = l.local;
                    let draws = match l {
                        l if l.task != 0 => "",
                        l if l.indexed != 0 => ", indexed triangles",
                        l if l.points != 0 => ", points",
                        _ => ", triangles with per-primitive values",
                    };
                    say!(
                        "{stage} shader {key:016x} through compute: {x} x {y} x {z} invocations{draws}"
                    );
                }
            }
            Err(why) => {
                if REFUSED.within(16) {
                    red!(
                        "{stage} shader {key:016x} is not drawn through compute: {why}; its draws are skipped"
                    );
                }
            }
        }
        let new = Emulation {
            layout: layout.ok(),
            compute: [null_mut(); 2],
            vertex: null_mut(),
        };
        *known = Box::into_raw(Box::new(new)).cast();
    }
    let e = known.cast::<Emulation>();
    // SAFETY: as above; its layout is not written again.
    let layout = unsafe { (&raw const (*e).layout).as_ref()? };
    Some((e, layout.as_ref()?))
}

/// A shader made from `s`, with an entry, key and module of its own.
fn derive(
    s: *mut PnVkbReplayShader,
    entry: Entry,
    module: u64,
    form: u8,
) -> *mut PnVkbReplayShader {
    // SAFETY: a shader, which lives as long as the process, as does what it names.
    let mut v = Box::new(unsafe { &*s }.copied());
    v.atomics_stage = v.drawn.entry().stage;
    v.drawn.modules = pn_vkb_modules_new(module);
    v.drawn.shader.key = entry.key;
    v.drawn.shader.entry = Box::into_raw(Box::new(entry)).cast();
    (v.mesh, v.mesh_form, v.hash) = (null_mut(), form, 0);
    if form == FORM_VERTEX {
        v.drawn.shader.binds = null();
        v.drawn.shader.fcomp = [0xf; 8];
        v.c1_size = 0;
    }
    Box::into_raw(v)
}

/// Keeps a form just made in its place, unless another thread's is there by now.
///
/// # Safety
/// `place` is in an [`Emulation`], `v` of [`derive`] and not used yet.
unsafe fn keep(
    place: *mut *mut PnVkbReplayShader,
    v: *mut PnVkbReplayShader,
) -> *mut PnVkbReplayShader {
    let _held = lock(&EMULATIONS);
    // SAFETY: the caller's, and the lock is held.
    unsafe {
        if (*place).is_null() {
            *place = v;
        } else {
            let v = Box::from_raw(v);
            pn_vkb_modules_free(v.drawn.modules.cast_mut());
            drop(Box::from_raw(
                v.drawn.shader.entry.cast::<Entry>().cast_mut(),
            ));
        }
        *place
    }
}

/// # Safety
/// `place` is in an [`Emulation`].
unsafe fn kept(place: *mut *mut PnVkbReplayShader) -> Option<*mut PnVkbReplayShader> {
    let _held = lock(&EMULATIONS);
    // SAFETY: the caller's, and the lock is held.
    let v = unsafe { *place };
    (!v.is_null()).then_some(v)
}

fn module_of(words: Result<Vec<u32>, String>) -> Result<u64, String> {
    make_module(&words?).ok_or_else(|| "vkCreateShaderModule failed".into())
}

/// The layout of a task or mesh shader; null: it cannot be drawn through compute (said in the log).
#[unsafe(no_mangle)]
pub(super) extern "C" fn vka_memu_of(s: *mut PnVkbReplayShader) -> *const PnMemuLayout {
    emulation(s).map_or(null(), |(_, l)| from_ref(l))
}

/// Its compute form, by GL depth; null: not made (said in the log).
#[unsafe(no_mangle)]
pub(super) extern "C" fn vka_memu_cs_of(
    s: *mut PnVkbReplayShader,
    gl: c_int,
) -> *mut PnVkbReplayShader {
    static REFUSED: Few = Few::new();
    let Some((e, layout)) = emulation(s) else {
        return null_mut();
    };
    // SAFETY: a shader that has an emulation, and its place for this form.
    let (drawn, place) = unsafe { (&(*s).drawn, &raw mut (*e).compute) };
    let gl = gl != 0 && drawn.entry().flags & F_GL_DEPTH != 0;
    let place = place.cast::<*mut PnVkbReplayShader>();
    // SAFETY: one of the two.
    let place = unsafe { place.add(gl.into()) };
    // SAFETY: as above.
    if let Some(v) = unsafe { kept(place) } {
        return v;
    }
    // SAFETY: the published configuration, or null.
    let direct = layout.task == 0
        && unsafe { vka_rt_cfg().as_ref() }.is_some_and(|c| c.dev.mesh_payload_direct);
    let words = library_words(s).and_then(|w| {
        converted(|| {
            // Folded: Qualcomm's lanes read 0 in a compute module with a specialization constant
            let folded = spec_freeze(&w, SPEC_GL_DEPTH, gl.into());
            compute_form(folded.as_deref().unwrap_or(&w), direct)
        })
    });
    let module = match module_of(words) {
        Ok(module) => module,
        Err(why) => {
            if REFUSED.within(16) {
                red!(
                    "{} shader {:016x}: its compute form not made ({why}); its draws are skipped",
                    stage_name(drawn.entry().stage),
                    drawn.key()
                );
            }
            return null_mut();
        }
    };
    let entry = Entry {
        key: drawn.key() ^ PN_VKB_MEMU_KEY_CS ^ if gl { PN_VKB_MEMU_KEY_GL } else { 0 },
        stage: CS,
        flags: drawn.entry().flags & !F_GL_DEPTH, // the depth convention is in the module
        ..*drawn.entry()
    };
    // SAFETY: as above.
    unsafe { keep(place, derive(s, entry, module, FORM_COMPUTE)) }
}

/// The vertex shader of a mesh shader's output; null: not made (said in the log).
#[unsafe(no_mangle)]
pub(super) extern "C" fn vka_memu_vs_of(s: *mut PnVkbReplayShader) -> *mut PnVkbReplayShader {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some((e, layout)) = emulation(s).filter(|(_, l)| l.task == 0) else {
        return null_mut();
    };
    // SAFETY: a shader that has an emulation, and its place for this form.
    let (key, place) = unsafe { ((*s).drawn.key(), &raw mut (*e).vertex) };
    // SAFETY: as above.
    if let Some(v) = unsafe { kept(place) } {
        return v;
    }
    let module = match module_of(converted(|| memu_vs(layout))) {
        Ok(module) => module,
        Err(why) => {
            red_once(&SAID, || {
                format!(
                    "mesh shader {key:016x}: the vertex shader of its output not made ({why}); its draws are skipped"
                )
            });
            return null_mut();
        }
    };
    let entry = Entry {
        key: key ^ PN_VKB_MEMU_KEY_VS,
        stage: VS,
        ..Default::default()
    };
    // SAFETY: as above.
    unsafe { keep(place, derive(s, entry, module, FORM_VERTEX)) }
}

/// A compute form or vertex shader by its key (the prewarm list's); null: none.
#[unsafe(no_mangle)]
extern "C" fn vka_memu_by_key(key: u64) -> *mut PnVkbReplayShader {
    for tag in [
        PN_VKB_MEMU_KEY_CS,
        PN_VKB_MEMU_KEY_CS ^ PN_VKB_MEMU_KEY_GL,
        PN_VKB_MEMU_KEY_VS,
    ] {
        if vka_shader_lib_has(key ^ tag) == 0 {
            continue;
        }
        let s = vka_shader_by_key(key ^ tag);
        // SAFETY: null or a shader, which lives as long as the process.
        let entry = unsafe { s.as_ref() }.map_or(null(), |s| s.drawn.shader.entry);
        // SAFETY: null or its entry, as above.
        if !unsafe { entry.cast::<Entry>().as_ref() }.is_some_and(|e| e.stage >= TS) {
            continue;
        }
        return if tag == PN_VKB_MEMU_KEY_VS {
            vka_memu_vs_of(s)
        } else {
            vka_memu_cs_of(s, (tag != PN_VKB_MEMU_KEY_CS).into())
        };
    }
    null_mut()
}

/// Whether the vertex shader of a mesh shader's output writes every input of a pixel shader, or it cannot tell.
fn feeds(vs: *const PnVkbReplayShader, fs: *mut PnVkbReplayShader) -> Option<bool> {
    // SAFETY: null or shaders, which live as long as the process.
    let (vs, pixel) = unsafe { (vs.as_ref()?, fs.as_ref()?) };
    if vs.mesh_form != FORM_VERTEX
        || pixel.drawn.shader.entry.is_null()
        || pixel.drawn.entry().stage != FS
    {
        return None;
    }
    let (_, layout) = emulation(vka_shader_by_key(vs.drawn.key() ^ PN_VKB_MEMU_KEY_VS))?;
    // (the pixel shader's base words; their inputs are every module's)
    let words = library_words(fs).ok()?;
    let read = catch_unwind(|| memu_fs_input_locs(&words)).ok()??;
    Some(read & !layout.locations() == 0)
}

/// See `vka_memu.h`.
#[unsafe(no_mangle)]
extern "C" fn vka_memu_vs_feeds(vs: *mut PnVkbReplayShader, fs: *mut PnVkbReplayShader) -> c_int {
    feeds(vs, fs).unwrap_or(true).into()
}

// ---------- The arena ----------

/// `VKA_MEMU_CTL_COUNTER`, `VKA_MEMU_CTL_ASKED`: the control buffer's words, and its size.
const COUNTER: usize = 0;
const ASKED: usize = 1;
const CONTROL_BYTES: u64 = 64;
const USAGE_TRANSFER_DST: u32 = 2;
const USAGE_STORAGE: u32 = 0x20;
const USAGE_INDEX: u32 = 0x40;
const DEVICE_LOCAL: u32 = 1;
/// The indirect arguments, the vertex input and the vertex shaders.
const STAGE_DRAWS: u32 = 2 | 4 | 8;
const STAGE_COMPUTE: u32 = 0x800;
const ACCESS_SHADER_WRITE: u32 = 0x40;
/// Every read and every write.
const ACCESS_MEMORY: u32 = 0x1_8000;

struct Buffer {
    buffer: u64,
    memory: u64,
    /// The device's size for it.
    size: u64,
    /// Its words, when the host sees them.
    words: *mut u32,
}

impl Buffer {
    fn new(size: u64, usage: u32, host: bool) -> Option<Buffer> {
        let d = vka_replay_device().device;
        let info = BufferInfo {
            size,
            usage,
            ..Default::default()
        };
        let (mut buffer, mut memory, mut at) = (0, 0, null_mut());
        let mut needs = MemoryRequirements::default();
        // SAFETY: the descriptions live through their calls; what was made is destroyed when a later step fails.
        unsafe {
            if vkCreateBuffer(d, &info, null(), &mut buffer) != 0 {
                return None;
            }
            vkGetBufferMemoryRequirements(d, buffer, &mut needs);
            let kinds: &[u32] = if host {
                &[HOST_MEMORY]
            } else {
                &[DEVICE_LOCAL, 0]
            };
            let mut kinds = kinds.iter().map(|&k| vka_mem_type(needs.types, k, 0));
            let made = kinds.find(|&t| t != u32::MAX).is_some_and(|memory_type| {
                let info = AllocateInfo {
                    size: needs.size,
                    memory_type,
                    ..Default::default()
                };
                vkAllocateMemory(d, &info, null(), &mut memory) == 0
                    && vkBindBufferMemory(d, buffer, memory, 0) == 0
                    && (!host || vkMapMemory(d, memory, 0, !0, 0, &mut at) == 0)
            });
            if !made {
                if memory != 0 {
                    vkFreeMemory(d, memory, null());
                }
                vkDestroyBuffer(d, buffer, null());
                return None;
            }
        }
        Some(Buffer {
            buffer,
            memory,
            size: needs.size,
            words: at.cast(),
        })
    }

    /// Once no submission uses it.
    fn free(self) {
        let d = vka_replay_device().device;
        // SAFETY: ours, and nothing reads it any more.
        unsafe {
            vkDestroyBuffer(d, self.buffer, null());
            vkFreeMemory(d, self.memory, null());
        }
    }
}

/// A submission's control buffer, and the fence of the last one that used it.
struct Control {
    buffer: Buffer,
    fence: u64,
}

/// The arena every submission writes into, with room for so many words, and those a larger one took the place of.
struct Arenas {
    arena: Option<(Buffer, u32)>,
    /// With the fence it is done with.
    old: [Option<(Buffer, u64)>; 4],
    controls: [Option<Control>; 16],
    /// The control buffer of the submission being recorded.
    current: Option<usize>,
    last_fence: u64,
}

// SAFETY: the buffers' mapped words are only read and written under the lock.
unsafe impl Send for Arenas {}

static ARENAS: Mutex<Arenas> = Mutex::new(Arenas {
    arena: None,
    old: [const { None }; 4],
    controls: [const { None }; 16],
    current: None,
    last_fence: 0,
});

impl Arenas {
    fn words(&self) -> u32 {
        self.arena.as_ref().map_or(0, |a| a.1)
    }

    fn grow(&mut self, words: u32) {
        let usage = USAGE_STORAGE | USAGE_INDEX | USAGE_TRANSFER_DST;
        let Some(new) = Buffer::new(u64::from(words) * 4, usage, false) else {
            return;
        };
        if self.arena.is_some() {
            let Some(place) = self.old.iter_mut().find(|o| o.is_none()) else {
                return new.free();
            };
            *place = self.arena.take().map(|(had, _)| (had, self.last_fence));
        }
        vka_mem_grew(new.size);
        self.arena = Some((new, words));
    }

    /// The control buffer of a submission that starts to draw meshes, cleared in `cmd`.
    fn begin(&mut self, cmd: Handle) -> Option<usize> {
        static BUSY: AtomicI32 = AtomicI32::new(0);
        static NO_ARENA: AtomicI32 = AtomicI32::new(0);
        static NO_CONTROL: AtomicI32 = AtomicI32::new(0);
        // SAFETY: a plain query.
        let done = unsafe { vka_done() };
        for old in &mut self.old {
            if let Some((buffer, _)) = old.take_if(|(_, fence)| *fence <= done) {
                buffer.free();
            }
        }
        let free = |c: &Option<Control>| c.as_ref().is_some_and(|c| c.fence <= done);
        let of = self.controls.iter();
        let place = of.clone().position(free);
        let Some(k) = place.or_else(|| of.clone().position(Option::is_none)) else {
            red_once(&BUSY, || {
                format!(
                    "mesh draws through compute: more than {} submissions in flight with them; the draws of this one are skipped",
                    self.controls.len()
                )
            });
            return None;
        };
        let asked = self.controls[k].as_ref().map_or(0, |c| {
            // SAFETY: mapped for as long as the buffer lives, and the device is done with it.
            unsafe { c.buffer.words.add(ASKED).read_volatile() }
        });
        // SAFETY: the published controls, or null.
        let live = unsafe { vka_rt_live().as_ref() };
        let megabytes = live.map_or(128, |l| l.mesh_emu_mb.load(Relaxed));
        let most = limits().storage_range / 4;
        let want = pn_vkb_memu_arena_want(asked, self.words(), megabytes, most);
        if self.words() < want {
            self.grow(want);
            if self.arena.is_none() {
                red_once(&NO_ARENA, || {
                    format!(
                        "mesh draws through compute: no arena of {:.0} MiB; the mesh draws are skipped",
                        f64::from(want) / 262_144.0
                    )
                });
                return None;
            }
        }
        if self.controls[k].is_none() {
            let usage = USAGE_STORAGE | USAGE_TRANSFER_DST;
            let Some(buffer) = Buffer::new(CONTROL_BYTES, usage, true) else {
                red_once(&NO_CONTROL, || {
                    "mesh draws through compute: no control buffer; the mesh draws are skipped"
                        .into()
                });
                return None;
            };
            // SAFETY: mapped just now, no submission has it.
            unsafe {
                buffer.words.add(COUNTER).write_volatile(0);
                buffer.words.add(ASKED).write_volatile(0);
            }
            self.controls[k] = Some(Control { buffer, fence: 0 });
        }
        let control = self.controls[k].as_ref()?.buffer.buffer;
        let before = MemoryBarrier {
            src_access: ACCESS_MEMORY,
            dst_access: ACCESS_TRANSFER_WRITE | ACCESS_SHADER_WRITE,
            ..Default::default()
        };
        let to = STAGE_TRANSFER | STAGE_COMPUTE;
        let from = STAGE_DRAWS | to;
        // SAFETY: the replay is recording cmd.
        unsafe {
            vkCmdPipelineBarrier(cmd, from, to, 0, 1, &before, 0, null(), 0, null());
            vkCmdFillBuffer(cmd, control, 0, CONTROL_BYTES, 0);
        }
        Some(k)
    }
}

/// The arena of the submission being recorded and its control buffer, whose words are cleared in `cmd` at its first
/// emulated draw. 0: none (said in the log).
///
/// # Safety
/// `cmd` is being recorded, and the outputs are writable.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn vka_memu_arena(
    cmd: Handle,
    buffer: *mut u64,
    control: *mut u64,
    room: *mut u32,
) -> c_int {
    let mut a = lock(&ARENAS);
    if a.current.is_none() {
        a.current = a.begin(cmd);
    }
    let own = a.current.and_then(|k| a.controls[k].as_ref());
    let (Some(own), Some((arena, words))) = (own, &a.arena) else {
        return 0;
    };
    // SAFETY: the caller's outputs.
    unsafe {
        buffer.write(arena.buffer);
        control.write(own.buffer.buffer);
        room.write(*words);
    }
    1
}

/// The arena used since the last call belongs to the submission of `fence`.
#[unsafe(no_mangle)]
extern "C" fn vka_memu_retire(fence: u64) {
    let mut a = lock(&ARENAS);
    if let Some(k) = a.current.take()
        && let Some(control) = &mut a.controls[k]
    {
        control.fence = fence;
    }
    a.last_fence = a.last_fence.max(fence);
}

// ---------- The helper passes ----------

struct Helpers {
    /// The setup and the distribution pass.
    pipes: [u64; 2],
    layout: u64,
    /// Push or allocated descriptors: records, control, arena.
    set_layout: u64,
}

impl Helpers {
    /// A failure is final, so what was made by then stays.
    fn new() -> Option<Helpers> {
        let device = vka_replay_device();
        let d = device.device;
        let bindings: [SetLayoutBinding; 3] = std::array::from_fn(|i| SetLayoutBinding {
            binding: i as u32,
            kind: PN_VKB_DESC_STORAGE_BUFFER.into(),
            count: 1,
            stages: STAGE_COMPUTE_SHADER,
            samplers: null(),
        });
        let set = SetLayoutInfo {
            flags: (device.push_descriptors != 0).into(),
            count: bindings.len() as u32,
            bindings: bindings.as_ptr(),
            ..Default::default()
        };
        let push = PushRange {
            stages: STAGE_COMPUTE_SHADER,
            offset: 0,
            size: 16,
        };
        let mut h = Helpers {
            pipes: [0; 2],
            layout: 0,
            set_layout: 0,
        };
        // SAFETY: the descriptions and what they name live through their calls.
        unsafe {
            if vkCreateDescriptorSetLayout(d, &set, null(), &mut h.set_layout) != 0 {
                red!(
                    "mesh draws through compute: descriptor layout for the helper passes; the mesh draws are skipped"
                );
                return None;
            }
            let layout = PipelineLayoutInfo {
                sets: 1,
                set_layouts: &h.set_layout,
                ranges: 1,
                push: &push,
                ..Default::default()
            };
            if vkCreatePipelineLayout(d, &layout, null(), &mut h.layout) != 0 {
                return None;
            }
            let code: [&[u32]; 2] = [
                include!(concat!(env!("OUT_DIR"), "/memu_setup.rs")),
                include!(concat!(env!("OUT_DIR"), "/memu_dist.rs")),
            ];
            for (i, (code, pipe)) in code.into_iter().zip(&mut h.pipes).enumerate() {
                let module = make_module(code)?;
                let info = ComputePipelineInfo {
                    stage: ShaderStage {
                        stage: STAGE_COMPUTE_SHADER,
                        module,
                        name: c"main".as_ptr(),
                        ..Default::default()
                    },
                    layout: h.layout,
                    ..Default::default()
                };
                let rc = vkCreateComputePipelines(d, 0, 1, &info, null(), pipe);
                vkDestroyShaderModule(d, module, null());
                if rc != 0 {
                    red!("mesh draws through compute: helper pipeline {i}: {rc}");
                    return None;
                }
            }
        }
        Some(h)
    }
}

/// The setup and distribution pipelines and their layout; 0: none.
///
/// # Safety
/// The outputs are writable, `set_layout` may be null.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn vka_memu_helpers(
    setup: *mut u64,
    dist: *mut u64,
    layout: *mut u64,
    set_layout: *mut u64,
) -> c_int {
    static HELPERS: OnceLock<Option<Helpers>> = OnceLock::new();
    let Some(h) = HELPERS.get_or_init(Helpers::new) else {
        return 0;
    };
    // SAFETY: the caller's outputs.
    unsafe {
        setup.write(h.pipes[0]);
        dist.write(h.pipes[1]);
        layout.write(h.layout);
        if let Some(set_layout) = set_layout.as_mut() {
            *set_layout = h.set_layout;
        }
    }
    1
}

/// This part of the replay's statistics line, of the draws since the last one; empty: none.
///
/// # Safety
/// `to` has `n` writable bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_stats(to: *mut c_char, n: usize) {
    static LAST: Mutex<[u64; 7]> = Mutex::new([0; 7]);
    // SAFETY: counts the recording thread writes.
    let now = unsafe {
        [
            vka_memu_n_draws.load(Relaxed),
            vka_memu_n_batches.load(Relaxed),
            vka_memu_n_splits.load(Relaxed),
            vka_memu_n_skip.load(Relaxed),
            (&raw const vka_memu_n_cross).read_volatile(),
            (&raw const vka_memu_n_dropped).read_volatile(),
            (&raw const vka_memu_n_nbar).read_volatile(),
        ]
    };
    let was = std::mem::replace(&mut *lock(&LAST), now);
    let [draws, batches, splits, skipped, crossed, dropped, barriers] =
        std::array::from_fn(|i| now[i].wrapping_sub(was[i]));
    // SAFETY: the caller's.
    unsafe {
        vka_memu_stats_fmt(
            to, n, draws, batches, splits, skipped, crossed, dropped, barriers,
        )
    }
}
