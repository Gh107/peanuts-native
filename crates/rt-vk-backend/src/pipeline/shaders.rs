// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shaders the replay draws with: an entry of the libraries played with its base module, made at the first program,
//! pipeline or warm-up that names it, and kept for the life of the process. One that this device cannot run is kept too,
//! as refused: that is decided and said once, and its draws are skipped. And the shaders each program resolved to.

use super::describe::PnVkbPipelineShader;
use super::driver::{create, log, red};
use super::modules::{drop_all, pn_vkb_modules_free, pn_vkb_modules_new, x};
use crate::facts::PnVkbShader;
use rt_pso::module::host::{Few, doubled, s};
use rt_pso::module::library::{
    BASE, CS, DRVCB, Entry, FS, GS, MS, STAGES, STORAGE_IMAGE, Shader, TS,
};
use rt_pso::module::{Maker, PN_MODULE_CLAIMED, PN_MODULE_REMAPPED, PnModuleRecipe, maker};
use rt_pso::played::{pn_played_game, refusal};
use rt_pso::res_scale::{self, PN_PSO_RS_HELPER, PN_PSO_RS_PIXEL, PnPsoRsFetch};
use rt_pso::stamp::PnStampEntry;
use rt_pso::{PnPsoImgDecl, View, has_cap};
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::catch_unwind;
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

/// `DMSH_VK_SET_DRAW`, `DMSH_VK_KIND_SUPPORT`: the support buffer's binding.
const SET_DRAW: u8 = 0;
const SUPPORT: u8 = 4;
const MULTI_VIEWPORT: u32 = 57;
/// `DMSH_VK_STAGE_GS`'s last binding (`VKA_GS_CLAIM_BINDING`).
const CLAIM_BINDING: u32 = 255;

/// What making a shader takes of the replay, once the device and the switches are known.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbShaderHost {
    /// `multiViewport`; mesh draws go through compute (`diag/host/memu.rs`), whose shaders get no module of their own.
    pub multi_viewport: bool,
    pub mesh_compute: bool,
    /// A shader's images are viewed in the formats it declares (`DM_VK_IMG_DECL`). Not on Qualcomm's driver (512.676, Adreno
    /// 740): an R32_UINT / R32G32_UINT view puts that format in the image's format list, the driver then makes the image
    /// without UBWC, and Kirby Star Allies' G-buffer, drawn uncompressed, came out in five vertical strips (`DM_VK_UBWC=0`
    /// gives the same strips with no such view; peanuts-docs/reference/rendering.md).
    pub declared_views: bool,
    /// A geometry shader's memory writes are made once per primitive (`DM_VK_GS_CLAIM`).
    pub claims: bool,
    /// Whether `DM_RES_SCALE` is on.
    pub scaled: Option<unsafe extern "C" fn() -> bool>,
    /// The shaders made while it is: all, with the translator's fetch helper, with a pixel fetch or size query and no
    /// helper. Three counters only ever changed atomically.
    pub scale_counts: *const u32,
    /// Puts a shader's constants into a uniform buffer that lives as long as the process; false: no memory.
    pub constants:
        Option<unsafe extern "C" fn(bytes: *const u8, len: u64, out: *mut PnVkbConstants) -> bool>,
}

// SAFETY: functions and counters for any thread, for the process.
unsafe impl Send for PnVkbShaderHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbShaderHost {}

/// `vka_span`: a `VkBuffer`, its mapped bytes and the offset of a range in it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbConstants {
    pub buffer: *mut c_void,
    pub bytes: *mut u8,
    pub at: u64,
}

/// `vka_shader` (`vka.h`): the shader as the replay reads it. What a derived shader (a mesh draw's form, a capture variant, a remapped
/// one) differs in, its maker sets in a copy.
#[repr(C)]
pub struct PnVkbReplayShader {
    pub drawn: PnVkbPipelineShader,
    /// The c1 bytes, when there are any.
    pub c1: PnVkbConstants,
    pub c1_size: u64,
    /// Refused: it has no module.
    pub refused: i32,
    /// `Emulation` (`diag/host/memu.rs`)
    pub mesh: *mut c_void,
    pub mesh_form: u8,
    /// Its library entry's hash, for the pipeline cache's stamp; 0: it is not in the library.
    pub hash: u64,
    /// The 2D textures it fetches from or sizes by pixel, which are brought to one scale.
    pub fetches: PnPsoRsFetch,
    /// Its set 0 images that declare a format, and whether they are viewed in it.
    pub formats: PnPsoImgDecl,
    pub declared_views: u8,
    /// It reads the support buffer's scales.
    pub scales: u8,
    /// The stage its moved texel atomics are numbered by when it is a derived one, 0: its own.
    pub atomics_stage: u8,
}

/// The shaders a program resolved to, by NVN stage, and those that cannot be drawn with (`vka_progsh`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbProgramShaders {
    pub shaders: [*mut PnVkbReplayShader; 8],
    pub bad: u32,
}

/// A shader for the life of the process.
#[derive(Clone, Copy)]
struct Kept(*mut PnVkbReplayShader);

// SAFETY: a shader is written before it is kept; what changes after that is atomic or its makers' own (`mesh`).
unsafe impl Send for Kept {}

/// (its library key, its library)
type Name = (u64, usize);

static HOST: OnceLock<PnVkbShaderHost> = OnceLock::new();
static SHADERS: LazyLock<Mutex<HashMap<Name, Kept>>> = LazyLock::new(Mutex::default);
static PROGRAMS: LazyLock<Mutex<HashMap<u64, Resolved>>> = LazyLock::new(Mutex::default);
/// Shaders that declare an image's format.
static DECLARING: AtomicU64 = AtomicU64::new(0);

struct Resolved(PnVkbProgramShaders);

// SAFETY: shaders for the life of the process.
unsafe impl Send for Resolved {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stage_name(stage: u8) -> &'static str {
    STAGES.get(usize::from(stage)).copied().unwrap_or("?")
}

/// What the scale (`DM_RES_SCALE`) finds in a module's words.
fn note_scale(host: &PnVkbShaderHost, sh: &mut PnVkbReplayShader, stage: u8, uses: u32) {
    let helps = uses & PN_PSO_RS_HELPER != 0;
    sh.scales = helps.into();
    let count = |i: usize| {
        // SAFETY: three counters, only ever changed atomically.
        unsafe { AtomicU32::from_ptr(host.scale_counts.add(i).cast_mut()) }.fetch_add(1, SeqCst)
    };
    count(0);
    if helps {
        count(1);
    } else if uses & PN_PSO_RS_PIXEL != 0 && count(2) < 16 {
        log(&format!(
            "res scale: {} shader {:016x} fetches from or sizes an image by pixel with no scale helper (a texture array, a pool read or a shape the translator does not scale): a scaled image it reads that way is read at the texture's coordinates",
            stage_name(stage),
            sh.drawn.shader.key
        ));
    }
}

impl PnVkbReplayShader {
    /// A copy a derived shader is made from. Another thread may set its atomics meanwhile.
    #[cfg(any(target_os = "android", feature = "c-host"))]
    pub(crate) fn copied(&self) -> Self {
        Self {
            drawn: PnVkbPipelineShader {
                atomics: self.drawn.atomics.load(Acquire).into(),
                ..self.drawn
            },
            ..*self
        }
    }

    fn new(key: u64, lib: &View) -> Self {
        // SAFETY: numbers, and null pointers, which stand for none.
        let mut sh: Self = unsafe { std::mem::zeroed() };
        sh.drawn.shader = PnVkbShader {
            key,
            entry: null(),
            binds: null(),
            lib: from_ref(lib).cast(),
            fcomp: [0; 8],
        };
        sh
    }

    /// Fills it in and makes its base module; the reason when this device cannot run it.
    fn fill(
        &mut self,
        host: &PnVkbShaderHost,
        maker: &Maker,
        lib: &'static View,
        module: &mut u64,
    ) -> Result<(), String> {
        let key = self.drawn.shader.key;
        let e = lib.find(key).ok_or("not in the shader library")?;
        self.drawn.shader.entry = from_ref(e).cast();
        self.drawn.shader.binds = Shader::records(lib, e).as_ptr().cast();
        self.hash = lib.hash(e);
        if let Some(why) = refusal(maker, lib, e) {
            return Err(why);
        }
        // its arrays over tables of handles as their samplers, a compute shader's bindless images as one each
        let (own, binds) = maker.records(lib, e);
        self.drawn.shader.entry = from_ref(own).cast();
        self.drawn.shader.binds = binds.as_ptr().cast();
        let record = Shader::module(lib, e, BASE).ok_or("no base module")?;
        self.declared_views = host.declared_views.into();
        let deferred = host.mesh_compute && (e.stage == TS || e.stage == MS);
        // (a compute shader's formats tell a raw access from a formatted one too: pn_pso_img_float_rule)
        let images =
            (host.declared_views || e.stage == CS) && binds.iter().any(|b| b.desc == STORAGE_IMAGE);
        // Inspect the decoded words before the chain rewrites them
        let words = (!deferred || images).then(|| maker.decoded(lib, record));
        let mut uses = None;
        let mut declared = 0usize;
        if let Some(Ok(w)) = &words {
            // (the packer adds the capability for a ViewportIndex output; Mali's own driver has no multiViewport)
            if e.stage == GS && !host.multi_viewport && has_cap(w, MULTI_VIEWPORT) {
                return Err(
                    "a geometry shader that writes ViewportIndex on a device without multiViewport"
                        .into(),
                );
            }
            // SAFETY: the host's function.
            if !deferred && host.scaled.is_some_and(|f| unsafe { f() }) {
                let support = binds
                    .iter()
                    .rfind(|b| b.kind == SUPPORT && b.set == SET_DRAW);
                let support = support.map_or(u32::MAX, |b| b.binding.into());
                uses = Some(res_scale::scan(w, support, Some(&mut self.fetches)));
            }
            if images {
                self.formats.scan(w);
                declared = self.formats.n.into();
            }
            if !deferred && e.stage != CS {
                let c0_bindings: Vec<u32> = binds
                    .iter()
                    .filter(|b| b.kind == DRVCB && b.reg == 0 && b.set == SET_DRAW)
                    .map(|b| u32::from(b.binding))
                    .collect();
                crate::exec::instance::note_shader_spv(key, w, &c0_bindings);
            }
        }
        self.drawn.shader.fcomp = [0xf; 8];
        if let Some(raw) = words.filter(|_| !deferred) {
            let sh = Shader {
                lib,
                entry: e,
                key,
                atomics: 0,
            };
            let base = PnModuleRecipe::default();
            let made = maker.words(&sh, &base, None, Some(raw?));
            self.drawn.atomics.store(made.atomics, Release);
            if let Some(outputs) = made.outputs {
                self.drawn.shader.fcomp = outputs; // (the colour write mask)
            }
            let words = made.words?.unwrap_or_default();
            *module = create(&words)
                .map_err(|r| format!("vkCreateShaderModule {r} (variant 0 of {key:016x})"))?;
        }
        if let Some(uses) = uses {
            note_scale(host, self, own.stage, uses);
        }
        if declared != 0 && host.declared_views {
            let k = DECLARING.fetch_add(1, Relaxed) + 1;
            if doubled(k) {
                log(&format!(
                    "shader images in their declared format: {k} shaders declare one (this one {key:016x}, {declared} image{}; DM_VK_IMG_DECL=0 off)",
                    s(declared)
                ));
            }
        }
        if e.stage == GS && host.claims {
            self.claim(maker, lib, own);
        }
        let constants = lib.constants(e);
        if !constants.is_empty() {
            let n = constants.len() as u64;
            // SAFETY: the host's function, that many bytes, a writable span.
            let place = host.constants;
            if !place.is_some_and(|f| unsafe { f(constants.as_ptr(), n, &mut self.c1) }) {
                return Err("no static memory for its c1 bytes".into());
            }
            self.c1_size = n;
        }
        Ok(())
    }

    /// A geometry shader's memory writes: whether its module can make them once per primitive.
    fn claim(&mut self, maker: &Maker, lib: &View, entry: &Entry) {
        let key = self.drawn.shader.key;
        let sh = Shader {
            lib,
            entry,
            key,
            atomics: self.drawn.atomics.load(Relaxed),
        };
        let recipe = PnModuleRecipe {
            kind: PN_MODULE_CLAIMED,
            ..Default::default()
        };
        let made = maker.words(&sh, &recipe, None, None);
        self.drawn.claims = made.writes;
        if made.writes < 0 {
            let why = made.words.err().unwrap_or_default();
            red(&format!(
                "geometry shader {key:016x}: memory writes not put under a claim ({why}): drawn as it is, its writes repeated by the device's runs of each primitive"
            ));
        } else if made.writes != 0 {
            log(&format!(
                "geometry shader {key:016x}: {} memory writes, made by one run per primitive (a claim word per primitive at set 0 binding {CLAIM_BINDING})",
                made.writes
            ));
        }
    }
}

/// The shader of `key` in `lib`, made if it is not yet; None: refused.
fn make(key: u64, lib: &'static View) -> Option<*mut PnVkbReplayShader> {
    static REFUSED: Few = Few::new();
    let name = (key, from_ref(lib) as usize);
    // SAFETY: a kept shader lives as long as the process.
    let runs = |k: Kept| (unsafe { (*k.0).refused } == 0).then_some(k.0);
    if let Some(known) = lock(&SHADERS).get(&name) {
        return runs(*known);
    }
    let mut sh = Box::new(PnVkbReplayShader::new(key, lib));
    let mut base = 0;
    let filled = match (HOST.get(), maker()) {
        (Some(host), Some(maker)) => {
            let fill = || sh.fill(host, maker, lib, &mut base);
            catch_unwind(std::panic::AssertUnwindSafe(fill))
                .unwrap_or_else(|_| Err("rt-vk-backend panicked".into()))
        }
        _ => Err("the device is not ready".into()),
    };
    if let Err(why) = filled {
        sh.refused = 1;
        if REFUSED.within(64) {
            let stage = lib.find(key).map_or("?", |e| stage_name(e.stage));
            red(&format!(
                "shader {key:016x} ({stage}): {why}; its draws are skipped"
            ));
        }
    }
    sh.drawn.modules = pn_vkb_modules_new(base);
    let mut all = lock(&SHADERS);
    if let Some(other) = all.get(&name).copied() {
        drop(all); // another thread made it meanwhile
        // SAFETY: of `pn_vkb_modules_new`, nothing uses it yet.
        unsafe { pn_vkb_modules_free(sh.drawn.modules.cast_mut()) };
        return runs(other);
    }
    let kept = Kept(Box::into_raw(sh));
    all.insert(name, kept);
    drop(all);
    runs(kept)
}

/// The game library's shaders this run made, with their entries' hashes; refused and derived ones are left out.
pub fn made() -> Vec<PnStampEntry> {
    let game = pn_played_game() as usize;
    let all = lock(&SHADERS);
    let own = all.iter().filter(|((_, lib), _)| *lib == game);
    own.filter_map(|((key, _), k)| {
        // SAFETY: a kept shader.
        let sh = unsafe { &*k.0 };
        let listed = sh.refused == 0 && sh.hash != 0 && !sh.drawn.is_variant();
        listed.then_some(PnStampEntry {
            key: *key,
            hash: sh.hash,
        })
    })
    .collect()
}

/// Destroys the modules of all shaders the preparing step's threads are not at; how many. Only while no other thread makes
/// pipelines.
pub fn drop_modules() -> usize {
    let all: Vec<*const c_void> = {
        let all = lock(&SHADERS);
        // SAFETY: kept shaders.
        all.values()
            .map(|k| unsafe { (*k.0).drawn.modules })
            .collect()
    };
    drop_all(&all)
}

/// A pixel shader drawn behind another mesh module than its own: its base module with the inputs moved or made constant by
/// `map`, as a shader of its own (another key, so neither the pipeline table nor the prewarm list takes it for the
/// library's). None: the rewrite refuses it.
fn remapped(of: &PnVkbReplayShader, map: u64) -> Option<PnVkbReplayShader> {
    let key = of.drawn.shader.key;
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_REMAPPED,
        map,
        ..Default::default()
    };
    let refused = |why: &str| {
        red(&format!(
            "pixel shader {key:016x}: its inputs not moved for another mesh module (map {map:016x}): {why}"
        ));
    };
    let made = maker()?.words(&of.drawn.words()?, &recipe, None, None);
    let words = match made.words {
        Ok(Some(w)) => w,
        Ok(None) => {
            refused("nothing to move");
            return None;
        }
        Err(why) => {
            refused(&why);
            return None;
        }
    };
    let module = match create(&words) {
        Ok(m) => m,
        Err(r) => {
            refused(&format!("vkCreateShaderModule {r}"));
            return None;
        }
    };
    log(&format!(
        "pixel shader {key:016x} for another mesh module: inputs at locations {} moved, at {} made (0, 0, 0, 1) (map {map:016x})",
        x(made.moved.into()),
        x(made.constant.into())
    ));
    // SAFETY: plain values and pointers to what lives as long as the process; the modules are its own.
    let mut sh: PnVkbReplayShader = unsafe { std::ptr::read(of) };
    sh.drawn.modules = pn_vkb_modules_new(module);
    // ("REMAP_PS")
    sh.drawn.shader.key = key ^ 0x5245_4d41_505f_5053 ^ map.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    Some(sh)
}

/// What making a shader takes, once, before any is made.
///
/// # Safety
/// `host` is readable and as [`PnVkbShaderHost`] says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_shaders_open(host: *const PnVkbShaderHost) {
    // SAFETY: per contract.
    HOST.get_or_init(|| unsafe { *host });
}

/// The shader of `key` in `lib`, made at the first call; null: this device cannot run it, or it is not there (said once).
///
/// # Safety
/// `lib` is null or a library played, for the life of the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_shader_make(
    lib: *const c_void,
    key: u64,
) -> *mut PnVkbReplayShader {
    // SAFETY: per contract.
    let lib = unsafe { lib.cast::<View>().as_ref::<'static>() };
    catch_unwind(|| lib.and_then(|lib| make(key, lib)))
        .ok()
        .flatten()
        .unwrap_or(null_mut())
}

/// See [`remapped`]; made once per shader and `map`.
///
/// # Safety
/// `shader` is null or of [`pn_vkb_shader_make`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_shader_remap(
    shader: *const PnVkbReplayShader,
    map: u64,
) -> *mut PnVkbReplayShader {
    const MOST: usize = 32;
    static MADE: Mutex<Vec<(usize, u64, usize)>> = Mutex::new(Vec::new());
    static FULL: Few = Few::new();
    // SAFETY: per contract.
    let Some(of) = (unsafe { shader.as_ref() }).filter(|s| s.drawn.entry().stage == FS) else {
        return null_mut();
    };
    let mut made = lock(&MADE);
    let name = (shader as usize, map);
    if let Some((.., sh)) = made.iter().find(|m| (m.0, m.1) == name) {
        return *sh as *mut PnVkbReplayShader;
    }
    if made.len() == MOST {
        if FULL.within(8) {
            red(&format!(
                "pixel shader {:016x}: its inputs not moved for another mesh module (map {map:016x}): too many such shaders",
                of.drawn.key()
            ));
        }
        return null_mut();
    }
    let new = catch_unwind(std::panic::AssertUnwindSafe(|| remapped(of, map)));
    let sh = new
        .ok()
        .flatten()
        .map_or(null_mut(), |s| Box::into_raw(Box::new(s)));
    made.push((name.0, map, sh as usize));
    sh
}

/// How many shaders declare an image's format.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_shaders_declaring() -> u32 {
    DECLARING.load(Relaxed) as u32
}

/// The shaders the program of `serial` resolved to; false: it was not resolved yet. Takes one lock for the copy and logs
/// nothing: the render graph's comparison reads a submission's programs before the replay draws them.
///
/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_program_find(serial: u64, out: *mut PnVkbProgramShaders) -> bool {
    let known = lock(&PROGRAMS).get(&serial).map(|p| p.0);
    if let Some(p) = known {
        // SAFETY: per contract.
        unsafe { *out = p };
    }
    known.is_some()
}

/// # Safety
/// `shaders` is readable, its shaders for the life of the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_program_put(serial: u64, shaders: *const PnVkbProgramShaders) {
    // SAFETY: per contract.
    lock(&PROGRAMS).insert(serial, Resolved(unsafe { *shaders }));
}

/// The game is done with the program of `serial`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_program_release(serial: u64) {
    lock(&PROGRAMS).remove(&serial);
}
