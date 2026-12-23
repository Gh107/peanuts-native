// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A shader's modules: each made at the first pipeline that asks for its recipe, and kept with the shader.
//!
//! Two threads (the frame path and a prewarm or optimizer thread) may make one at once: the first kept is the one every
//! pipeline takes, the other's is destroyed, and no pipeline was made from it.

use super::driver::{create, destroy, log, red};
use rt_pso::module::host::{Few, doubled};
use rt_pso::module::kept::{Held, Kept};
use rt_pso::module::library::{BASE, CENTROID_INPUT, DUAL, FS, STAGES, Shader, UINT_MIXED};
use rt_pso::module::*;
use std::ffi::{c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// How often each line was said.
#[derive(Default)]
struct Said {
    refused: Few,
    dual: Few,
    undual: Few,
    unclaimed: Few,
    folded: Few,
    unfolded: Few,
    linked: Few,
    unlinked: Few,
    inputs: Few,
    outputs: Few,
    outputs_kept: Few,
    images: Few,
    textures: Few,
}

static SAID: LazyLock<Said> = LazyLock::new(Said::default);
static HELD: LazyLock<Held> = LazyLock::new(Held::default);
/// Compute modules with integer images made float images, and those the rewrite refused.
static FLOATED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// `%#x`
fn x(v: u64) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// A shader with its modules.
#[derive(Clone, Copy)]
pub struct Owner<'a> {
    pub shader: Shader<'a>,
    pub kept: &'a Kept,
}

/// What came of a recipe: its module, or why there is none.
struct Outcome {
    module: u64,
    why: String,
    made: Made,
    /// The driver, not a rewrite, refused it.
    driver: bool,
    /// Its texel atomics are not where the layout has them, so no module of it can be used.
    elsewhere: bool,
}

fn attempt(
    maker: &Maker,
    o: &Owner,
    r: &PnModuleRecipe,
    linked: Option<(&Shader, &Shader)>,
) -> Outcome {
    let mut made = maker.words(&o.shader, r, linked, None);
    let checked = matches!(
        r.kind,
        PN_MODULE_LIBRARY | PN_MODULE_IMAGES | PN_MODULE_TEXTURES
    );
    let elsewhere = checked && made.words == Ok(None) && made.atomics != o.shader.atomics;
    let (module, why, driver) = match std::mem::replace(&mut made.words, Ok(None)) {
        Ok(None) => (0, String::new(), false),
        Err(why) => (0, why, false),
        Ok(Some(w)) => match create(&w) {
            Ok(m) => (m, String::new(), false),
            Err(e) => (0, format!("vkCreateShaderModule {e}"), true),
        },
    };
    Outcome {
        module,
        why,
        made,
        driver,
        elsewhere,
    }
}

/// The module of `o` by `r`, made if it has none yet; 0: the pipeline takes the module without it, or cannot be made
/// (said in the log). `linked`: the vertex and pixel shader of a `PN_MODULE_LINKED` one.
pub fn module(o: &Owner, r: PnModuleRecipe, linked: Option<(&Shader, &Shader)>) -> u64 {
    let (kept, sh) = (o.kept, &o.shader);
    if let Some(m) = kept.find(&r) {
        return m;
    }
    let Some(maker) = maker() else {
        return 0;
    };
    if r.kind == PN_MODULE_LIBRARY {
        let stored = if r.variant == CENTROID_INPUT {
            UINT_MIXED
        } else {
            r.variant
        };
        if !sh.has(stored) {
            if r.variant != DUAL {
                return 0;
            }
            // a library without a dual-source module: made from the base one where the shader has the two outputs
            let dual = PnModuleRecipe {
                kind: PN_MODULE_DUAL_SOURCE,
                ..Default::default()
            };
            return if sh.entry.stage == FS && sh.entry.fout_mask & 3 == 3 {
                module(o, dual, None)
            } else {
                kept.keep(dual, 0)
            };
        }
    }
    let got = attempt(maker, o, &r, linked);
    if got.elsewhere {
        return 0;
    }
    tell(maker, sh, &r, &got);
    let retyped = r.kind == PN_MODULE_INPUTS || r.kind == PN_MODULE_OUTPUTS;
    if got.module == 0 && retyped {
        // the base module in its place: the shader's own, never destroyed here
        return kept.keep(r, module(o, PnModuleRecipe::default(), None));
    }
    let first = kept.keep(r, got.module);
    if got.module != 0 && first != got.module {
        destroy(got.module);
    }
    first
}

fn tell(maker: &Maker, sh: &Shader, r: &PnModuleRecipe, got: &Outcome) {
    let (key, m, why, said) = (sh.key, got.module, &got.why, &*SAID);
    let stage = STAGES.get(usize::from(sh.entry.stage)).unwrap_or(&"?");
    let (u, s) = (x(r.u), x(r.s));
    match r.kind {
        PN_MODULE_LIBRARY if m == 0 => {
            if said.refused.within(8) {
                let stored = if r.variant == CENTROID_INPUT {
                    UINT_MIXED
                } else {
                    r.variant
                };
                let which = if got.driver {
                    format!(" (variant {stored} of {key:016x})")
                } else {
                    String::new()
                };
                red(&format!(
                    "shader {key:016x} variant {}: {why}{which}",
                    r.variant
                ));
            }
        }
        PN_MODULE_LIBRARY if r.variant == CENTROID_INPUT => log(&format!(
            "pixel shader {key:016x}: input at location {} interpolated at the centroid (profile centroid_input)",
            maker.centroid(key).map_or(-1, i64::from)
        )),
        PN_MODULE_DUAL_SOURCE if m == 0 => {
            if said.undual.within(8) {
                log(&format!(
                    "pixel shader {key:016x}: runtime dual-source variant skipped ({why})"
                ));
            }
        }
        PN_MODULE_DUAL_SOURCE => {
            if said.dual.within(16) {
                log(&format!(
                    "pixel shader {key:016x}: runtime dual-source variant made (Location 1 -> Location 0 Index 1)"
                ));
            }
        }
        PN_MODULE_CLAIMED if m == 0 && said.unclaimed.within(8) => red(&format!(
            "geometry shader {key:016x}: module with the claim not made: {why}"
        )),
        PN_MODULE_FOLDED if m != 0 => {
            if said.folded.within(4) {
                log(&format!(
                    "{stage} shader {key:016x}: specialization constants folded into the module (GL depth {}), so its subgroup lanes read right",
                    r.gl
                ));
            }
        }
        PN_MODULE_FOLDED if got.driver && said.unfolded.within(8) => red(&format!(
            "{stage} shader {key:016x}: module with its specialization constants folded not made ({why}): its subgroup lanes read 0 on Qualcomm's driver"
        )),
        PN_MODULE_LINKED if m != 0 => {
            if said.linked.within(16) {
                log(&format!(
                    "geometry shader {key:016x}: outputs added for pixel shader {:016x}'s inputs it does not write: locations {} copied from vertex shader {:016x}, {} null (vka_spv_gs_link)",
                    r.fs,
                    x(got.made.moved.into()),
                    r.vs,
                    x(got.made.constant.into())
                ));
            }
        }
        PN_MODULE_LINKED if !why.is_empty() && said.unlinked.within(8) => red(&format!(
            "geometry shader {key:016x} with pixel shader {:016x}: inputs it does not write not added ({why}); a driver may refuse the pipeline",
            r.fs
        )),
        PN_MODULE_INPUTS if m == 0 && said.inputs.within(8) => red(&format!(
            "vertex shader {key:016x}: inputs {u} (uint) / {s} (int) not retyped: {why}; the base module reads them as floats"
        )),
        PN_MODULE_OUTPUTS if m == 0 => {
            if said.outputs_kept.within(8) {
                red(&format!(
                    "pixel shader {key:016x}: outputs {u} (uint) / {s} (int) not retyped for their integer targets: {why}; the base module, whose float outputs those targets do not take"
                ));
            }
        }
        PN_MODULE_OUTPUTS if said.outputs.within(8) => log(&format!(
            "pixel shader {key:016x}: float outputs {u} (uint) / {s} (int) retyped for their integer targets (their bits written as they are)"
        )),
        PN_MODULE_IMAGES => images(key, r, got),
        PN_MODULE_TEXTURES if said.textures.within(32) => {
            if m != 0 {
                log(&format!(
                    "{stage} shader {key:016x}: textures at bindings {u} (uint) / {s} (int) of its range retyped for the integer texture views bound there (variant {}; their bits read as they are)",
                    r.variant
                ));
            } else {
                red(&format!(
                    "{stage} shader {key:016x}: textures at bindings {u} (uint) / {s} (int) not retyped for their integer texture views: {why}; read through float views of the same size, which convert them"
                ));
            }
        }
        _ => {}
    }
}

fn images(key: u64, r: &PnModuleRecipe, got: &Outcome) {
    let (m, why) = (got.module, &got.why);
    let (u, s, f, h4, h2) = (x(r.u), x(r.s), x(r.f), x(r.h4), x(r.h2));
    if r.f != 0 {
        // integer images read as float images: a run shows which games it reaches
        let k = FLOATED[usize::from(m == 0)].fetch_add(1, Relaxed) + 1;
        if doubled(k) {
            log(&format!(
                "integer storage images read as float images: {k} compute module{} {} (this one {key:016x}, bindings {f}, raw RGBA16F {h4}, raw RG16F {h2}{}{}; DM_VK_IMG_FLOAT=0 off)",
                if k == 1 { "" } else { "s" },
                if m != 0 {
                    "made"
                } else {
                    "refused, the integer images kept"
                },
                if m != 0 { "" } else { ": " },
                if m != 0 { "" } else { why }
            ));
        }
    }
    if SAID.images.within(16) {
        if m != 0 {
            log(&format!(
                "compute shader {key:016x}: images and textures at bindings {u} (uint) / {s} (int) retyped for the integer textures bound there, {f} (float; raw RGBA16F {h4}, RG16F {h2}) for the float ones (their bits read and written as on the Switch)"
            ));
        } else {
            red(&format!(
                "compute shader {key:016x}: images and textures at bindings {u} (uint) / {s} (int) / {f} (float) not retyped for the textures bound there: {why}; the base module, which reads them through views of the declared class"
            ));
        }
    }
}

/// The module a compute pipeline of `o` is made from: the one that shuffles through workgroup memory where the device
/// takes it, else the base.
pub fn compute(o: &Owner) -> u64 {
    let variant = maker().map_or(BASE, |m| m.compute_variant(&o.shader));
    let of = |variant| {
        let r = PnModuleRecipe {
            variant,
            ..Default::default()
        };
        module(o, r, None)
    };
    match of(variant) {
        0 if variant != BASE => of(BASE), // (that one not made: said by `module`)
        0 => 0,
        m => {
            o.kept.keep_compute(variant);
            m
        }
    }
}

/// `f` with the shader and its modules; 0 without them or after a panic, which stops here.
///
/// # Safety
/// `s` is null or readable and as [`PnModuleShader`] says, `kept` null or of [`pn_vkb_modules_new`].
unsafe fn with(
    s: *const PnModuleShader,
    kept: *const c_void,
    f: impl FnOnce(&Owner) -> u64,
) -> u64 {
    // SAFETY: per contract.
    let owner = unsafe {
        s.as_ref()
            .and_then(|s| s.read())
            .zip(kept.cast::<Kept>().as_ref())
    };
    owner.map_or(0, |(shader, kept)| {
        catch_unwind(AssertUnwindSafe(|| f(&Owner { shader, kept }))).unwrap_or(0)
    })
}

/// A shader's modules, its base module `base` (0: made when it is asked for) among them. They live as long as the shader.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_modules_new(base: u64) -> *mut c_void {
    Box::into_raw(Box::new(Kept::of(base))).cast()
}

/// Destroys a shader's modules and what holds them: for a shader another thread made meanwhile.
///
/// # Safety
/// `kept` is null or of [`pn_vkb_modules_new`], not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_modules_free(kept: *mut c_void) {
    if !kept.is_null() {
        // SAFETY: per contract.
        let kept = unsafe { Box::from_raw(kept.cast::<Kept>()) };
        kept.take().into_iter().for_each(destroy);
    }
}

/// The `VkShaderModule` of a shader by `recipe`, made at the first call; 0: the pipeline takes the module without it,
/// or it cannot be made (said in the log). `vs` and `fs`: the pair of a `PN_MODULE_LINKED` one, else null.
///
/// # Safety
/// The shaders are null or readable and as [`PnModuleShader`] says, `kept` as in [`pn_vkb_modules_free`], `recipe`
/// readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_module(
    shader: *const PnModuleShader,
    kept: *const c_void,
    recipe: *const PnModuleRecipe,
    vs: *const PnModuleShader,
    fs: *const PnModuleShader,
) -> u64 {
    // SAFETY: per contract.
    unsafe {
        // made before, as for nearly every draw that asks: no more than this look
        if let Some(m) = kept.cast::<Kept>().as_ref().and_then(|k| k.find(&*recipe)) {
            return m;
        }
        let read = |s: *const PnModuleShader| s.as_ref().and_then(|s| s.read());
        let (vs, fs) = (read(vs), read(fs));
        with(shader, kept, |o| {
            module(o, *recipe, vs.as_ref().zip(fs.as_ref()))
        })
    }
}

/// The `VkShaderModule` a compute pipeline of `shader` is made from.
///
/// # Safety
/// As [`pn_vkb_module`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_module_compute(
    shader: *const PnModuleShader,
    kept: *const c_void,
) -> u64 {
    // SAFETY: per contract.
    unsafe {
        let known = kept.cast::<Kept>().as_ref().and_then(Kept::compute);
        known.unwrap_or_else(|| with(shader, kept, compute))
    }
}

/// Makes a module of `n` words outside any shader's; 0 and the driver's `VkResult` in `result` when it refused them.
///
/// # Safety
/// `w` is `n` readable words, `result` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_module_make(w: *const u32, n: usize, result: *mut c_int) -> u64 {
    // SAFETY: per contract.
    let made =
        catch_unwind(|| unsafe { create(std::slice::from_raw_parts(w, n)) }).unwrap_or(Err(-1));
    if !result.is_null() {
        // SAFETY: writable per contract.
        unsafe { *result = made.err().unwrap_or(0) };
    }
    made.unwrap_or(0)
}

/// Compute modules whose integer storage images were made float images, and those the rewrite refused.
///
/// # Safety
/// Both are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_modules_floated(made: *mut u32, refused: *mut u32) {
    // SAFETY: per contract.
    unsafe {
        *made = FLOATED[0].load(Relaxed) as u32;
        *refused = FLOATED[1].load(Relaxed) as u32;
    }
}

/// A thread of the preparing step is at the shader whose modules `kept` are: they stay while others are dropped.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_modules_hold(kept: *const c_void) {
    if !kept.is_null() {
        HELD.hold(kept as usize);
    }
}

/// That thread is done with it. The last one destroys the modules while [`pn_vkb_modules_allow_drop`] is on.
///
/// # Safety
/// `kept` is null or of [`pn_vkb_modules_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_modules_release(kept: *const c_void) {
    // SAFETY: per contract.
    if let Some(k) = unsafe { kept.cast::<Kept>().as_ref() }
        && let Some(modules) = HELD.release(kept as usize, || k.take())
    {
        modules.into_iter().for_each(destroy);
    }
}

/// Whether the preparing step's threads destroy the modules of a program they are done with: only while no other thread
/// makes pipelines and no kept pipeline library is keyed by a module.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_modules_allow_drop(on: bool) {
    HELD.allow_drop(on);
}

/// Destroys the modules of `n` shaders but those held; each is made again at its next use. For the end of the preparing
/// step, which makes the modules of every program of the game to compile them into the driver's cache: tens of thousands,
/// 1.2 GiB in Super Mario Odyssey, of which a session draws with a few hundred. Returns the modules destroyed.
///
/// # Safety
/// `kept` is `n` entries, each null or of [`pn_vkb_modules_new`]; as for [`pn_vkb_modules_allow_drop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_modules_drop(kept: *const *const c_void, n: usize) -> usize {
    if kept.is_null() {
        return 0;
    }
    // SAFETY: per contract.
    let all = unsafe { std::slice::from_raw_parts(kept, n) };
    let modules: Vec<u64> = HELD.others(|free| {
        all.iter()
            .filter(|k| free(**k as usize))
            // SAFETY: per contract.
            .filter_map(|k| unsafe { k.cast::<Kept>().as_ref() })
            .flat_map(Kept::take)
            .collect()
    });
    let count = modules.len();
    modules.into_iter().for_each(destroy);
    count
}
