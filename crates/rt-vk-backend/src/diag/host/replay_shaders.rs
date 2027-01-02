// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's shaders: the entries of the libraries played (rt-pso `played.rs`) as shaders with their modules
//! (`pipeline/shaders.rs`, `pipeline/modules.rs`), and NVN programs resolved to one shader per stage. Modules are made at
//! a program's first draw (the submit thread), not at `nvnProgramSetShaders`.

use super::replay::*;
use super::vk::*;
use super::{lock, put, red, say, text};
use crate::diag::PnVkbShaderFacts;
use crate::exec::copies::PnVkbScratch;
use crate::exec::instance::VKA_BAD_MISSING;
use crate::exec::meshes::{PN_VKB_MEMU_KEY_CS, PN_VKB_MEMU_KEY_GL, PN_VKB_MEMU_KEY_VS};
use crate::pipeline::describe::PnVkbPipelineShader;
use crate::pipeline::driver::{PnVkbModuleDevice, pn_vkb_modules_install};
use crate::pipeline::layouts::PnVkbLayout;
use crate::pipeline::modules::{pn_vkb_module, pn_vkb_modules_floated};
use crate::pipeline::shaders::{
    PnVkbConstants, PnVkbProgramShaders, PnVkbReplayShader, PnVkbShaderHost, pn_vkb_program_find,
    pn_vkb_program_put, pn_vkb_program_release, pn_vkb_shader_make, pn_vkb_shader_remap,
    pn_vkb_shaders_declaring, pn_vkb_shaders_open,
};
use rt_config::PnConfigStrId;
use rt_gpu_hal::PnBackendDefaults;
use rt_gpu_hal::hal::PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP;
use rt_ir::objects::PnNvnProgram;
use rt_pso::module::host::{Few, PnModuleHost};
use rt_pso::module::library::{
    BASE, CS, DUAL, Entry, FS, MS, SHUFFLE_LDS, STAGES, Shader, TCS, TS, VS,
};
use rt_pso::module::{
    PN_MODULE_COMPUTE_FORM, PN_MODULE_LIBRARY, PN_MODULE_OUTPUTS, PN_MODULE_TEXTURES, PnModuleMade,
    PnModuleRecipe, PnModuleShader, maker, pn_module_compute_variant, pn_module_open,
    pn_module_words,
};
use rt_pso::played::{
    PnPlayedSource, played, pn_played_game, pn_played_handles, pn_played_id, pn_played_open,
    pn_played_path,
};
use rt_pso::relay_cache::{PN_PSO_INIT_CLIP_DIST, PN_PSO_INIT_DEMOTE_KILL};
use rt_pso::{View, pn_shlib_stage_keys};
use rt_texture::res_scale::PN_TEX_RS_ONE;
use std::ffi::{c_char, c_int, c_void};
use std::mem::{MaybeUninit, offset_of, size_of};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    // vka_dev.c (or c_shader/stubs.c)
    fn vka_fn_slot(name: *const c_char) -> *mut *mut c_void;
    fn vka_shader_facts(out: *mut PnVkbShaderFacts);
    // texture/pool.rs (overridden by c_shader/stubs.c and c_pipeline/stubs.c)
    safe fn pn_vkb_pool_ready();
    safe fn pn_vkb_pool_set() -> u64;
    safe fn pn_vkb_pool_slots(binding: u32) -> u32;
    safe fn pn_vkb_pool_reads_flags() -> u32;
    // vka_hal.c / rt-pso / tf.rs
    fn vka_hal_defaults() -> *const PnBackendDefaults;
    safe fn vka_hal_quirks() -> u32;
    fn pn_pso_vka_tabpool_record(record: *mut c_void);
    fn pn_pso_memu_fs_flat(
        words: *const u32,
        count: usize,
        out_count: *mut usize,
        why: *mut c_char,
        why_len: usize,
    ) -> *mut u32;
    fn vka_tf_words(key: u64, words: *const u32, count: usize, out_count: *mut usize) -> *mut u32;
    // vka_resscale.inc (or c_shader/stubs.c)
    static vka_rs_q: u32;
    static vka_rs_sh: [u32; 3];
    // memu.rs
    safe fn vka_memu_by_key(key: u64) -> *mut PnVkbReplayShader;
    // replay_pipelines.rs
    fn vka_layout_of(
        shaders: *const [*mut PnVkbReplayShader; 8],
        compute: c_int,
        out: *mut PnVkbLayout,
    ) -> c_int;
    fn vka_cs_pipeline(s: *mut PnVkbReplayShader, layout: *const PnVkbLayout) -> u64;
    fn vka_pso_prefetch(keys: *const [u8; 8], n: u32);
    // rt-nvn
    fn pn_nvn_prog_key_ready(p: *const PnNvnProgram, stage: u32) -> bool;
    fn pn_nvn_prog_is_program(p: *const PnNvnProgram) -> bool;
    fn pn_nvn_ctl_lens(control: *const c_void, control_len: *mut u32, code_len: *mut u32);
    // the host's plat
    fn plat_mem_read(at: u64, out: *mut c_void, n: usize) -> c_int;
}

/// `vka_shader_facts` bit flags (`vka_dev.c`).
const SHADER_FACT_GEOM: u32 = 1 << 0;
const SHADER_FACT_TESS: u32 = 1 << 1;
const SHADER_FACT_TASK: u32 = 1 << 2;
const SHADER_FACT_MESH: u32 = 1 << 3;
const SHADER_FACT_MEMU: u32 = 1 << 4;
const SHADER_FACT_CLIP_DIST: u32 = 1 << 5;
const SHADER_FACT_DEMOTE: u32 = 1 << 6;
const SHADER_FACT_MULTI_VP: u32 = 1 << 7;

/// `VKA_POOL_FB_SET`, `VKA_POOL_FB_BINDING` (`vka.h`).
const VKA_POOL_FB_SET: u32 = 2;
const VKA_POOL_FB_BINDING: u32 = 0;

// ABI checks formerly asserted in `vka_shader.c`.
const _: () = {
    assert!(size_of::<PnVkbReplayShader>() == 288);
    assert!(offset_of!(PnVkbReplayShader, c1) == 64);
    assert!(offset_of!(PnVkbReplayShader, c1_size) == 88);
    assert!(offset_of!(PnVkbReplayShader, refused) == 96);
    assert!(offset_of!(PnVkbReplayShader, mesh) == 104);
    assert!(offset_of!(PnVkbReplayShader, mesh_form) == 112);
    assert!(offset_of!(PnVkbReplayShader, hash) == 120);
    assert!(offset_of!(PnVkbReplayShader, fetches) == 128);
    assert!(offset_of!(PnVkbReplayShader, formats) == 180);
    assert!(offset_of!(PnVkbReplayShader, declared_views) == 280);
    assert!(offset_of!(PnVkbReplayShader, scales) == 281);
    assert!(offset_of!(PnVkbReplayShader, atomics_stage) == 282);
    assert!(size_of::<PnVkbConstants>() == 24);
    assert!(offset_of!(PnVkbConstants, bytes) == 8);
    assert!(size_of::<PnVkbProgramShaders>() == 72);
    assert!(offset_of!(PnVkbProgramShaders, bad) == 64);
    assert!(PN_PSO_INIT_CLIP_DIST == 8);
    assert!(PN_PSO_INIT_DEMOTE_KILL == 16);
    assert!(PN_TEX_RS_ONE == 4);
    assert!(VKA_POOL_FB_SET == 2);
    assert!(VKA_POOL_FB_BINDING == 0);
};

fn shader_facts() -> PnVkbShaderFacts {
    let mut f = MaybeUninit::<PnVkbShaderFacts>::zeroed();
    // SAFETY: `vka_shader_facts` fills every field of `f`.
    unsafe {
        vka_shader_facts(f.as_mut_ptr());
        f.assume_init()
    }
}

unsafe extern "C" fn module_log(line: *const c_char) {
    // SAFETY: NUL-terminated log line from `rt-pso`.
    let line = unsafe { text(line) };
    say!("{line}");
}

unsafe extern "C" fn module_red(line: *const c_char) {
    // SAFETY: NUL-terminated log line from `rt-pso`.
    let line = unsafe { text(line) };
    red!("{line}");
}

unsafe extern "C" fn module_pool(reads: *mut bool) -> u32 {
    pn_vkb_pool_ready();
    if !reads.is_null() {
        // SAFETY: `reads` is writable per contract.
        unsafe { reads.write(pn_vkb_pool_reads_flags() != 0) };
    }
    if pn_vkb_pool_set() != 0 {
        pn_vkb_pool_slots(0)
    } else {
        0
    }
}

unsafe extern "C" fn shader_scaled() -> bool {
    // SAFETY: `vka_rs_q` is an atomic/global scale denominator (4 = 1x).
    unsafe { vka_rs_q != PN_TEX_RS_ONE }
}

static SHADER_UB_ALIGN: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn shader_constants(bytes: *const u8, n: u64, out: *mut PnVkbConstants) -> bool {
    let align = SHADER_UB_ALIGN.load(Acquire);
    // SAFETY: `PnVkbConstants` has the same layout as `PnVkbScratch`, and `bytes`/`out` are valid.
    unsafe {
        if bytes.is_null() || out.is_null() || vka_static(n, align, out.cast()) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes, (*out).bytes, n as usize);
        true
    }
}

fn module_open(f: &PnVkbShaderFacts) {
    // SAFETY: pointers in `f` and host callbacks live for the process.
    unsafe {
        let host = PnModuleHost {
            subgroup_size: f.subgroup_size,
            subgroup_min: f.subgroup_min,
            subgroup_max: f.subgroup_max,
            subgroup_stages: f.subgroup_stages,
            subgroup_req_stages: f.subgroup_req_stages,
            subgroup_ops: f.subgroup_ops,
            shared_memory: f.shared_memory,
            geometry: (f.flags & SHADER_FACT_GEOM) != 0,
            tessellation: (f.flags & SHADER_FACT_TESS) != 0,
            task: (f.flags & SHADER_FACT_TASK) != 0,
            mesh: (f.flags & SHADER_FACT_MESH) != 0,
            mesh_compute: (f.flags & SHADER_FACT_MEMU) != 0,
            compute_invocations: f.compute_invocations,
            task_invocations: f.task_invocations,
            mesh_invocations: f.mesh_invocations,
            texel_atomics: (vka_hal_quirks() & PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP) != 0,
            cfg: vka_rt_cfg(),
            defaults: vka_hal_defaults(),
            one_lane: f.one_lane,
            one_lane_count: f.one_lane_count,
            centroid: f.centroid,
            centroid_count: f.centroid_count,
            decode: f.decode,
            pool: Some(module_pool),
            table_record: Some(pn_pso_vka_tabpool_record),
            flat_inputs: Some(pn_pso_memu_fs_flat),
            capture: Some(vka_tf_words),
            log: Some(module_log),
            red: Some(module_red),
        };
        pn_module_open(&host);
    }
}

fn vka_shader_lib_open() -> c_int {
    let f = shader_facts();
    let dev = vka_replay_device();
    // SAFETY: config strings, chain strings, and `f.compat` remain valid for the call.
    unsafe {
        let from = PnPlayedSource {
            folder: dm_module_dir(),
            file: vka_rt_str(PnConfigStrId::Shlib as u32),
            mods: vka_rt_str(PnConfigStrId::ShlibMods as u32),
            chain: f.chain,
            vk_chain: f.vk_chain,
            abi: f.abi,
            game: dev.game,
            compat: f.compat,
            buffer_align: dev.storage_align,
        };
        c_int::from(pn_played_open(&from))
    }
}

/// Initializes module rewriting and shader host callbacks once the device and its limits are known
/// (`vka_dev.c` / `c_shader/inputs.c`).
#[unsafe(no_mangle)]
extern "C" fn vka_shader_open(has_int64: c_int) {
    let f = shader_facts();
    SHADER_UB_ALIGN.store(f.ub_align, Release);
    module_open(&f);
    // SAFETY: config pointer is null or valid for the process.
    let cfg = unsafe { vka_rt_cfg().as_ref() };
    let mut fold = cfg.map_or(1, |c| c.shader.fold);
    if (f.flags & SHADER_FACT_CLIP_DIST) == 0 {
        fold |= PN_PSO_INIT_CLIP_DIST;
    }
    let demote = (f.flags & SHADER_FACT_DEMOTE) != 0;
    if demote {
        fold |= PN_PSO_INIT_DEMOTE_KILL;
    }
    let relay = cfg.map_or(0, |c| c.shader.pool_relay);
    let lower64 = cfg.map_or(-1, |c| c.shader.i64_addr_lower);
    let views = cfg.map_or(-1, |c| c.shader.img_decl);
    let claims = cfg.is_none_or(|c| c.shader.gs_claim);
    // SAFETY: `vka_hal_defaults`, `vka_fn_slot`, and replay device stay valid.
    unsafe {
        let d = PnVkbModuleDevice {
            device: vka_replay_device().device,
            report_set: VKA_POOL_FB_SET,
            report_binding: VKA_POOL_FB_BINDING,
            report: pn_vkb_pool_reads_flags(),
            max_vertex_out_components: f.max_vertex_out_components,
            max_fragment_in_components: f.max_fragment_in_components,
            relay,
            fold,
            demote,
            int64: has_int64 != 0,
            lower64,
        };
        pn_vkb_modules_install(
            &d,
            vka_fn_slot(c"vkCreateShaderModule".as_ptr()).cast(),
            vka_fn_slot(c"vkDestroyShaderModule".as_ptr()).cast(),
        );
        let default_img_decl = vka_hal_defaults().as_ref().is_some_and(|d| d.img_decl);
        let declared_views = if views >= 0 {
            views != 0
        } else {
            default_img_decl
        };
        let sh = PnVkbShaderHost {
            multi_viewport: (f.flags & SHADER_FACT_MULTI_VP) != 0,
            mesh_compute: (f.flags & SHADER_FACT_MEMU) != 0,
            declared_views,
            claims,
            scaled: Some(shader_scaled),
            scale_counts: (&raw const vka_rs_sh).cast(),
            constants: Some(shader_constants),
        };
        pn_vkb_shaders_open(&sh);
    }
}

/// `vka_texmod_key`: the library variant, the vertex inputs and colour outputs retyped as uint and as int, the folded GL
/// depth (-1: not folded), and the textures of the stage's binding range to retype.
#[repr(C)]
struct TextureKey {
    variant: i32,
    vin_u: u32,
    vin_s: u32,
    fout_u: u32,
    fout_s: u32,
    gl: i32,
    tex_u: u64,
    tex_s: u64,
}

/// The NVN stage (`VKA_NSTAGE` of them) of a library entry's.
fn nvn_stage(stage: u8) -> Option<usize> {
    const STAGE: [usize; 8] = [0, 3, 4, 2, 1, 5, 6, 7];
    STAGE.get(usize::from(stage)).copied()
}

// What the replay asks of a `vka_shader` is asked of its first part: `memu.rs` may be writing another (`mesh`) meanwhile.
const _: () = assert!(std::mem::offset_of!(PnVkbReplayShader, drawn) == 0);

fn words_of(s: &PnVkbPipelineShader) -> PnModuleShader {
    PnModuleShader {
        lib: s.shader.lib,
        entry: s.shader.entry.cast(),
        key: s.key(),
        atomics: s.atomics.load(Acquire),
    }
}

/// A shader's module by a recipe, made at its first use; 0: the module without it is the one, or it cannot be made (said
/// in the log).
fn kept_module(s: &PnVkbPipelineShader, recipe: PnModuleRecipe) -> u64 {
    // SAFETY: a shader of `pn_vkb_shader_make` or a copy of one, whose library and modules live as long as the process.
    unsafe { pn_vkb_module(&words_of(s), s.modules, &recipe) }
}

fn library_module(s: &PnVkbPipelineShader, variant: i32) -> u64 {
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_LIBRARY,
        variant,
        ..Default::default()
    };
    kept_module(s, recipe)
}

// ---------- The libraries ----------

/// The game's library, opened with the mods' at the first call that needs one; `None`: nothing to play, for the whole run.
fn library() -> Option<&'static View> {
    static CHECKED: AtomicBool = AtomicBool::new(false);
    if vka_shader_lib_open() == 0 {
        return None;
    }
    // SAFETY: a library played stays for the process; the configuration is null or the replay's.
    unsafe {
        let game = pn_played_game().cast::<View>().as_ref()?;
        if vka_rt_cfg().as_ref().is_some_and(|c| c.shader.shlib_check)
            && !CHECKED.swap(true, AcqRel)
        {
            vka_shlib_check_all(game);
        }
        Some(game)
    }
}

/// The entry of a key in the game's library or a mod's, and that library.
fn find(key: u64) -> Option<(&'static View, &'static Entry)> {
    played()?.find(key)
}

/// The file played ("" before or without one).
#[unsafe(no_mangle)]
extern "C" fn vka_shader_lib_path() -> *const c_char {
    pn_played_path()
}

/// What the game's library does otherwise than this host's ABI (`vka_abi_compat.h`).
#[unsafe(no_mangle)]
extern "C" fn vka_shader_lib_differs() -> u32 {
    // SAFETY: null or a library played.
    unsafe { pn_played_game().cast::<View>().as_ref() }.map_or(0, View::differs)
}

#[unsafe(no_mangle)]
extern "C" fn vka_shader_lib_id() -> u64 {
    library().map_or(0, |_| pn_played_id())
}

/// The keys of the game's entries of one stage in key order, at most `max` of them in `out`: how many it has, -1 without a
/// library. For the compute warm-up (`compute_warm.rs`).
///
/// # Safety
///
/// `out` is null or has room for `max`.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shader_lib_stage_keys(stage: c_int, out: *mut u64, max: c_int) -> c_int {
    library().map_or(-1, |game| {
        let all = game.all();
        // SAFETY: the library's entries; the caller's.
        unsafe { pn_shlib_stage_keys(all.as_ptr().cast(), all.len() as u32, stage, out, max) }
    })
}

#[unsafe(no_mangle)]
extern "C" fn vka_shader_lib_has(key: u64) -> c_int {
    (library().is_some() && find(key).is_some()).into()
}

/// Whether a key is no library entry but a task or mesh shader's compute form or vertex shader.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_memu_key(key: u64) -> c_int {
    const TAGS: [u64; 3] = [
        PN_VKB_MEMU_KEY_CS,
        PN_VKB_MEMU_KEY_CS ^ PN_VKB_MEMU_KEY_GL,
        PN_VKB_MEMU_KEY_VS,
    ];
    let form_of = |game: &View| {
        let meshes = |e: &Entry| e.stage == TS || e.stage == MS;
        game.find(key).is_none() && TAGS.iter().any(|t| game.find(key ^ t).is_some_and(meshes))
    };
    library().is_some_and(form_of).into()
}

// ---------- Static memory: buffers that live as long as the process ----------

struct Block {
    buffer: u64,
    bytes: *mut u8,
    size: u64,
    used: u64,
}

// SAFETY: mapped for the process; whoever took a span of it writes that span only.
unsafe impl Send for Block {}

static BLOCK: Mutex<Block> = Mutex::new(Block {
    buffer: 0,
    bytes: null_mut(),
    size: 0,
    used: 0,
});

/// A mapped buffer of `size` for everything a shader reads or writes, `None`: refused.
fn mapped_buffer(size: u64) -> Option<(u64, *mut u8)> {
    /// Transfer source and destination, uniform, storage, index, vertex.
    const USAGE: u32 = 1 | 2 | 0x10 | 0x20 | 0x40 | 0x80;
    let d = vka_replay_device().device;
    let info = BufferInfo {
        size,
        usage: USAGE,
        ..Default::default()
    };
    let (mut buffer, mut memory, mut at) = (0, 0, null_mut());
    let mut needs = MemoryRequirements::default();
    // SAFETY: the descriptions live through their calls.
    unsafe {
        if vkCreateBuffer(d, &info, null(), &mut buffer) != 0 {
            return None;
        }
        vkGetBufferMemoryRequirements(d, buffer, &mut needs);
        let info = AllocateInfo {
            size: needs.size,
            memory_type: vka_mem_type(needs.types, HOST_MEMORY, 0),
            ..Default::default()
        };
        let made = info.memory_type != u32::MAX
            && vkAllocateMemory(d, &info, null(), &mut memory) == 0
            && vkBindBufferMemory(d, buffer, memory, 0) == 0
            && vkMapMemory(d, memory, 0, !0, 0, &mut at) == 0
            && !at.is_null();
        made.then_some((buffer, at.cast()))
    }
}

/// Host-visible memory for the process's life (c1 bytes, the support and zero buffers); 0: there is none.
///
/// # Safety
///
/// `out` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_static(n: u64, align: u64, out: *mut PnVkbScratch) -> c_int {
    const LEAST: u64 = 4 << 20;
    let align = if align == 0 { 16 } else { align };
    let mut block = lock(&BLOCK);
    let mut at = block.used.div_ceil(align) * align;
    if block.buffer == 0 || at + n > block.size {
        let size = if n > LEAST {
            n.next_multiple_of(0x1_0000)
        } else {
            LEAST
        };
        let Some((buffer, bytes)) = mapped_buffer(size) else {
            drop(block);
            red!("static block of {size} bytes not allocated");
            return 0;
        };
        // the old block stays (its buffers are still bound by shaders)
        *block = Block {
            buffer,
            bytes,
            size,
            used: 0,
        };
        at = 0;
    }
    block.used = at + n;
    // SAFETY: inside the block; the caller's span.
    unsafe {
        out.write(PnVkbScratch {
            buffer: block.buffer,
            bytes: block.bytes.add(at as usize),
            offset: at,
        });
    }
    1
}

// ---------- Shaders by key ----------

/// Shaders with dynamic texture handle arrays made so far: proven to read them from c2's tables, or not.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_dyn_count(proven: c_int) -> u32 {
    pn_played_handles(proven != 0)
}

/// Shaders made so far that declare an image's format.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_imgdecl_count() -> u32 {
    pn_vkb_shaders_declaring()
}

/// Compute modules whose integer storage images were made float images, and refusals.
///
/// # Safety
///
/// Both are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shader_imgfloat_counts(made: *mut u32, refused: *mut u32) {
    // SAFETY: the caller's.
    unsafe { pn_vkb_modules_floated(made, refused) }
}

/// # Safety
///
/// `library` is null or a library that stays for the process.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shader_make(library: *const View, key: u64) -> *mut PnVkbReplayShader {
    // SAFETY: the caller's.
    unsafe { pn_vkb_shader_make(library.cast(), key) }
}

/// The library's shader of a key, or a task or mesh shader's compute or vertex form (the prewarm list's); null: not there
/// or refused.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_by_key(key: u64) -> *mut PnVkbReplayShader {
    let Some(game) = library() else {
        return null_mut();
    };
    if maker().is_some_and(|m| m.host.c.mesh_compute) && game.find(key).is_none() {
        let form = vka_memu_by_key(key);
        if !form.is_null() {
            return form;
        }
    }
    // SAFETY: a library played.
    find(key).map_or(null_mut(), |(l, _)| unsafe { vka_shader_make(l, key) })
}

/// A pixel shader drawn behind another mesh module than its own (`vka_draw.c` `mesh_cut`'s depth draw): its inputs moved or
/// made constant by `map`, a shader of its own. Null: refused (said in the log).
///
/// # Safety
///
/// `s` is null or a shader.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shader_remap(
    s: *mut PnVkbReplayShader,
    map: u64,
) -> *mut PnVkbReplayShader {
    // SAFETY: the caller's.
    unsafe { pn_vkb_shader_remap(s, map) }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shader_module(s: &PnVkbPipelineShader, variant: c_int) -> u64 {
    library_module(s, variant)
}

#[unsafe(no_mangle)]
extern "C" fn vka_shader_has_dual(s: Option<&PnVkbPipelineShader>) -> c_int {
    let dual = |s: &PnVkbPipelineShader| {
        s.entry().stage == FS
            && (s.words().is_some_and(|w| w.has(DUAL)) || library_module(s, DUAL) != 0)
    };
    s.is_some_and(dual).into()
}

/// The base pixel module with the float outputs of `uint` and `sint` retyped for integer attachments; the base module itself
/// where that is refused.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_fout_module(s: &PnVkbPipelineShader, uint: u32, sint: u32) -> u64 {
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_OUTPUTS,
        u: uint.into(),
        s: sint.into(),
        ..Default::default()
    };
    kept_module(s, recipe)
}

/// Whether that module is a rewritten one, not the base module it falls back to.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_fout_retyped(s: &PnVkbPipelineShader, uint: u32, sint: u32) -> c_int {
    let module = vka_shader_fout_module(s, uint, sint);
    (module != 0 && module != library_module(s, BASE)).into()
}

/// The stage whose binding range a shader has: a task shader the tess control one, mesh and compute shaders the vertex one.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_tex_range(s: &PnVkbPipelineShader) -> c_int {
    match s.entry().stage {
        TS => TCS,
        MS | CS => VS,
        stage => stage,
    }
    .into()
}

/// A graphics stage's module with its float textures and images at the bindings of `tex_u` and `tex_s` (of its binding
/// range) retyped as uint and int, for integer texture views bound there (an `R16G16_UINT`, `R32_UINT` or `RGBA8_UINT` view:
/// the hardware hands the shader their integer bits, and a float view of the same size would convert them). Made on top of
/// what the pipeline would use: the library variant, the vertex input or pixel output retype, the folded specialization
/// constants. 0: it cannot be made (said once per shader), and the caller keeps the module without it.
#[unsafe(no_mangle)]
extern "C" fn vka_shader_tex_module(s: &PnVkbPipelineShader, k: &TextureKey) -> u64 {
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_TEXTURES,
        variant: k.variant,
        vin_u: k.vin_u,
        vin_s: k.vin_s,
        fout_u: k.fout_u,
        fout_s: k.fout_s,
        gl: k.gl,
        u: k.tex_u,
        s: k.tex_s,
        ..Default::default()
    };
    kept_module(s, recipe)
}

/// A task or mesh shader's base words for its compute form (`memu.rs`), a vertex shader's for its capture variant (`tf.rs`),
/// in `malloc` memory that is the caller's; null: `why` says it.
///
/// # Safety
///
/// `bytes` is writable, `why` has `n` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shader_memu_words(
    s: &PnVkbPipelineShader,
    bytes: *mut usize,
    why: *mut c_char,
    n: usize,
) -> *mut u32 {
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_COMPUTE_FORM,
        ..Default::default()
    };
    let mut made = MaybeUninit::<PnModuleMade>::zeroed();
    // SAFETY: a shader of the replay; numbers and bytes, which may be zero; the caller's.
    unsafe {
        let words = pn_module_words(
            &words_of(s),
            &recipe,
            null(),
            null(),
            null(),
            0,
            made.as_mut_ptr(),
        );
        let made = made.assume_init();
        if words.is_null() {
            put(why, n, &text(made.why.as_ptr()));
            return null_mut();
        }
        s.atomics.store(made.atomics, Release);
        bytes.write(made.bytes);
        words
    }
}

/// Every shader of a library through the device's compiler: each module made, each stage's set 0 layout made, each compute
/// shader's pipeline built (graphics pipelines need a pair and state, so vertex and pixel shaders stop at the module and
/// layout). `DM_VK_SHLIB_CHECK=1` runs it when the game's library loads; the selftest runs it on `DM_VK_SHLIB`. The number of
/// failures; one line per failure kind and a summary.
#[unsafe(no_mangle)]
extern "C" fn vka_shlib_check_all(library: &'static View) -> c_int {
    let entries = library.all();
    let (n, t0) = (entries.len(), now_ns());
    let seconds = || (now_ns() - t0) as f64 / 1e9;
    let (mut made, mut refused, mut no_layout, mut compute, mut failed) = (0, 0, 0, 0u32, 0);
    for (i, e) in entries.iter().enumerate() {
        // SAFETY: a library that stays.
        let shader = unsafe { vka_shader_make(library, e.key) };
        // SAFETY: null or a shader, which lives as long as the process.
        let Some(s) = (unsafe { shader.cast::<PnVkbPipelineShader>().as_ref() }) else {
            refused += 1;
            continue;
        };
        made += 1;
        let mut one_lane = false;
        // SAFETY: a shader of the replay.
        unsafe { pn_module_compute_variant(&words_of(s), &mut one_lane) };
        // the variants through the compiler too (counted as failures); not the shuffle module of a one-lane shader
        for v in 1..=SHUFFLE_LDS {
            let unused = v == SHUFFLE_LDS && e.stage == CS && one_lane;
            if Shader::module(library, e, v).is_some() && !unused && library_module(s, v) == 0 {
                no_layout += 1;
            }
        }
        let Some(stage) = nvn_stage(e.stage) else {
            no_layout += 1;
            continue;
        };
        let mut shaders = [null_mut(); 8];
        shaders[stage] = shader;
        let mut layout = PnVkbLayout::default();
        // SAFETY: a stage's shader, and room for the layout.
        if unsafe { vka_layout_of(&shaders, (e.stage == CS).into(), &mut layout) } == 0 {
            no_layout += 1;
            continue;
        }
        if e.stage == CS {
            let t = now_ns();
            compute += 1;
            // SAFETY: a compute shader and its layout.
            failed += u32::from(unsafe { vka_cs_pipeline(shader, &layout) } == 0);
            if compute <= 3 || compute % 25 == 0 {
                say!(
                    "shader library check: compute pipeline {compute} ({:016x}) {:.0} ms; {} / {n} shaders",
                    e.key,
                    (now_ns() - t) as f64 / 1e6,
                    i + 1
                );
            }
        }
        if (i + 1) % 2000 == 0 {
            say!(
                "shader library check: {} / {n} shaders, {:.1} s",
                i + 1,
                seconds()
            );
        }
    }
    say!(
        "shader library check: {n} shaders, {made} modules made, {refused} refused, {no_layout} without a layout, {compute} compute pipelines ({failed} failed), {:.1} s",
        seconds()
    );
    vka_pso_save(1);
    (no_layout + failed) as c_int
}

// ---------- Programs ----------
// By serial (a new one at every nvnProgramSetShaders; gpb_prog_release drops it): the program's stage keys resolved to
// shaders, each at the NVN stage its entry names

/// # Safety
///
/// `shaders` is valid.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_prog_put(serial: u64, shaders: *const PnVkbProgramShaders) {
    // SAFETY: the caller's.
    unsafe { pn_vkb_program_put(serial, shaders) }
}

#[unsafe(no_mangle)]
extern "C" fn gpb_prog_release(p: Option<&PnNvnProgram>) {
    if let Some(p) = p.filter(|p| p.serial != 0) {
        pn_vkb_program_release(p.serial);
    }
}

/// The stages a program has (at most 6: rt-nvn `host/programs.rs` `nvnProgramSetShaders`).
fn stages(p: &PnNvnProgram) -> std::ops::Range<u32> {
    0..p.nstage.min(6)
}

/// A stage's key as `nvnProgramSetShaders` made it, `None`: it has no shader data.
fn stage_key(p: &PnNvnProgram, stage: u32) -> Option<[u8; 8]> {
    let mut key = [0; 8];
    // SAFETY: a program, one of its stages, and room for the key.
    (unsafe { prog_key(p, stage, key.as_mut_ptr()) } != 0).then_some(key)
}

/// The program's shader parts are made in the background from now (`pipeline/programs.rs`), not at its first draw. On the
/// game's thread only the stage keys are copied; the shaders are resolved on the prefetch thread ([`vka_shaders_by_keys`]).
#[unsafe(no_mangle)]
extern "C" fn gpb_prog_prefetch(p: Option<&PnNvnProgram>) {
    let Some(p) = p.filter(|p| p.serial != 0 && p.nstage != 0) else {
        return;
    };
    // Only a program whose stage keys were all made at nvnProgramSetShaders: prog_key would hash a missing one from the
    // stage's code here, before the game has placed or written it (and keep that key for the program's draws). Such a
    // program is learned from its first draw's miss instead
    // SAFETY: a program and its stages.
    if !stages(p).all(|i| unsafe { pn_nvn_prog_key_ready(p, i) }) {
        return;
    }
    let (mut keys, mut n) = ([[0; 8]; 6], 0);
    for key in stages(p).filter_map(|i| stage_key(p, i)) {
        keys[n] = key;
        n += 1;
    }
    // SAFETY: as many keys.
    unsafe { vka_pso_prefetch(keys.as_ptr(), n as u32) };
}

/// The shaders of stage keys, each at its NVN stage; 0: no library, a key the library lacks or a refused shader (nothing said:
/// the program's first draw does).
///
/// # Safety
///
/// `keys` has `n`.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shaders_by_keys(
    keys: *const [u8; 8],
    n: u32,
    shaders: &mut [*mut PnVkbReplayShader; 8],
) -> c_int {
    if library().is_none() {
        return 0;
    }
    for i in 0..n.min(6) as usize {
        // SAFETY: the caller's.
        let key = u64::from_be_bytes(unsafe { *keys.add(i) });
        let Some((l, e)) = find(key) else {
            return 0;
        };
        let Some(stage) = nvn_stage(e.stage).filter(|&s| shaders[s].is_null()) else {
            return 0;
        };
        // SAFETY: a library played.
        shaders[stage] = unsafe { vka_shader_make(l, key) };
        if shaders[stage].is_null() {
            return 0;
        }
    }
    1
}

const NO_SHADERS: PnVkbProgramShaders = PnVkbProgramShaders {
    shaders: [null_mut(); 8],
    bad: 0,
};

/// A program's shaders only when they were resolved before, loading, making and saying nothing (the render graph's comparison
/// reads a submission's programs before the replay draws them). 0: not resolved yet (memory that holds no program is never).
#[unsafe(no_mangle)]
extern "C" fn vka_prog_shaders_peek(
    p: Option<&PnNvnProgram>,
    out: &mut PnVkbProgramShaders,
) -> c_int {
    *out = NO_SHADERS;
    // SAFETY: writable.
    p.is_some_and(|p| p.serial != 0 && unsafe { pn_vkb_program_find(p.serial, out) })
        .into()
}

/// 1: resolved (the stages the program lacks are null); 0: no library or no program.
#[unsafe(no_mangle)]
extern "C" fn vka_prog_shaders(p: Option<&PnNvnProgram>, out: &mut PnVkbProgramShaders) -> c_int {
    static NO_PROGRAM: Few = Few::new();
    *out = NO_SHADERS;
    let Some(p) = p.filter(|p| p.serial != 0) else {
        return 0;
    };
    // SAFETY: writable.
    if unsafe { pn_vkb_program_find(p.serial, out) } {
        return 1;
    }
    // memory that is no program (finalized, freed or reused by the game; BindProgram records hold copies, rt-nvn
    // programs.rs): its stages are not read, its draws are skipped
    // SAFETY: readable.
    if !unsafe { pn_nvn_prog_is_program(p) } {
        out.bad |= VKA_BAD_MISSING;
        if NO_PROGRAM.within(4) {
            red!(
                "a draw names program memory that holds no program (magic {:08x}, serial {}): its draws are skipped",
                p.magic,
                p.serial
            );
        }
        return 1;
    }
    if library().is_none() {
        return 0;
    }
    for i in stages(p) {
        resolve(p, i, out);
    }
    // SAFETY: readable.
    unsafe { vka_prog_put(p.serial, out) };
    1
}

/// A stage of a program to its shader, or why there is none to the log.
fn resolve(p: &PnNvnProgram, i: u32, out: &mut PnVkbProgramShaders) {
    static NO_DATA: Few = Few::new();
    static NOT_THERE: Few = Few::new();
    static TWO: Few = Few::new();
    let Some(key) = stage_key(p, i) else {
        // a stage without shader data (no control section): the program cannot draw
        out.bad |= VKA_BAD_MISSING;
        if NO_DATA.within(8) {
            red!(
                "program serial {} stage {i} has no shader data (no control section): its draws are skipped",
                p.serial
            );
        }
        return;
    };
    let key = u64::from_be_bytes(key);
    let Some((l, e)) = find(key) else {
        out.bad |= VKA_BAD_MISSING;
        if NOT_THERE.within(32) {
            red!("shader {key:016x} (program stage {i}) is not in the shader library");
        }
        save_missing(p, i, key);
        return;
    };
    let Some(stage) = nvn_stage(e.stage) else {
        out.bad |= VKA_BAD_MISSING;
        return;
    };
    // SAFETY: null or a shader, which lives as long as the process.
    if let Some(first) = unsafe { out.shaders[stage].cast::<PnVkbPipelineShader>().as_ref() }
        && TWO.within(8)
    {
        red!(
            "program serial {} has two {} shaders ({:016x}, {key:016x}): the second is used",
            p.serial,
            STAGES[usize::from(e.stage)],
            first.key()
        );
    }
    // SAFETY: a library played.
    out.shaders[stage] = unsafe { vka_shader_make(l, key) };
    if out.shaders[stage].is_null() {
        out.bad |= 1 << stage;
    }
}

/// `DM_NVN_SHDUMP`: the control section and the code of a program's stage the library lacks, as `<key>.ctl` and `<key>.code`.
fn save_missing(p: &PnNvnProgram, i: u32, key: u64) {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    let folder = FOLDER.get_or_init(|| {
        // SAFETY: null or a string of the configuration.
        let folder = unsafe { text(vka_rt_str(PnConfigStrId::NvnShdump as u32)) };
        let folder = (!folder.is_empty()).then(|| PathBuf::from(folder))?;
        let _ = std::fs::create_dir(&folder);
        Some(folder)
    });
    let stage = &p.sd[i as usize];
    if let Some(folder) = folder
        && !stage.control.is_null()
    {
        save(folder, key, stage.control.cast(), stage.data);
    }
}

fn save(folder: &Path, key: u64, control: *const u8, code: u64) {
    let (mut control_len, mut code_len) = (0, 0);
    // SAFETY: a stage's control section, as long as its header says.
    let control = unsafe {
        pn_nvn_ctl_lens(control.cast(), &mut control_len, &mut code_len);
        let whole = if control_len == 0x48 {
            0xd8
        } else {
            control_len
        };
        std::slice::from_raw_parts(control, whole as usize)
    };
    let _ = std::fs::write(folder.join(format!("{key:016x}.ctl")), control);
    if code == 0 || !(1..1 << 24).contains(&code_len) {
        return;
    }
    let mut bytes = vec![0u8; code_len as usize];
    let (from, n) = (code as *const u8, bytes.len());
    // SAFETY: memory the GPU has mapped is read in place, any other by the host's guarded read.
    let read = unsafe {
        if placed(from.cast_mut(), n) {
            bytes.as_mut_ptr().copy_from_nonoverlapping(from, n);
            true
        } else {
            plat_mem_read(code, bytes.as_mut_ptr().cast(), n) == 0
        }
    };
    if read {
        let _ = std::fs::write(folder.join(format!("{key:016x}.code")), bytes);
    }
}
