// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The words of every shader module the replay makes ([`chain`]): the library's, read and rewritten for the device, and
//! the variant a pipeline asks for, named by one recipe ([`PnModuleRecipe`]). What depends on the device, the driver and
//! the profile is handed over once ([`host`]) and decided here ([`subgroups`], [`tables`], [`images`]).

mod centroid;
pub mod chain;
pub mod host;
mod images;
pub mod kept;
mod layers;
/// cbindgen:ignore
pub mod library;
mod subgroups;
mod tables;
#[cfg(test)]
mod tests;

pub use chain::*;
pub use host::PnModuleHost;

use crate::replay::{c_words, put_text, to_c};
use crate::shader_library::View;
use chain::Said;
use host::{Decode, Host};
use library::{Entry, Shader};
use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, Once, OnceLock};
use subgroups::Stages;

/// Makes the words of one device's modules.
pub struct Maker {
    pub host: Host,
    decoder: Decode,
    /// How the library's subgroup operations run, and whether shuffles go through workgroup memory once that is decided.
    plan: Mutex<(Stages, Option<bool>)>,
    tables: tables::Plans,
    images: images::Plans,
    one_lane_said: Once,
    base_told: Mutex<Vec<u64>>,
    said: Said,
    layers_said: layers::Said,
}

unsafe extern "C" fn undecoded(_: *mut c_void, _: usize, _: *const c_void, _: usize) -> usize {
    usize::MAX
}

impl Maker {
    pub fn new(host: Host) -> Self {
        Self {
            decoder: host.c.decode.unwrap_or(undecoded),
            host,
            plan: Mutex::default(),
            tables: tables::Plans::default(),
            images: images::Plans::default(),
            one_lane_said: Once::new(),
            base_told: Mutex::default(),
            said: Said::default(),
            layers_said: layers::Said::default(),
        }
    }

    /// The words of a module record of `lib`.
    pub fn decoded(&self, lib: &View, m: &library::Record) -> Result<Vec<u32>, String> {
        library::decode(lib, m, self.decoder)
    }
}

/// One rewrite; a panic in it is a refusal.
fn step<T>(f: impl FnOnce() -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("rt-pso panicked".into()))
}

/// `%#x`
pub(crate) fn hex(v: u64) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// A shader as the replay names it: its library, its entry there (or the one [`pn_module_records`] gave), its key, and
/// the texel atomics its base module was given as storage buffers.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnModuleShader {
    pub lib: *const c_void,
    pub entry: *const c_void,
    pub key: u64,
    pub atomics: u64,
}

impl PnModuleShader {
    /// # Safety
    /// `lib` is a checked `vka_shlib` that stays mapped, `entry` one of its entries or a plan's copy of one.
    pub unsafe fn read<'a>(&self) -> Option<Shader<'a>> {
        // SAFETY: null or readable per contract.
        unsafe {
            Some(Shader {
                lib: self.lib.cast::<View>().as_ref()?,
                entry: self.entry.cast::<Entry>().as_ref()?,
                key: self.key,
                atomics: self.atomics,
            })
        }
    }
}

/// Which module of a shader: the `PN_MODULE_*` kind and what that kind reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PnModuleRecipe {
    pub kind: u32,
    /// `DMSH_VK_MOD_*`
    pub variant: i32,
    /// Locations or bindings retyped as uint and as int.
    pub u: u64,
    pub s: u64,
    /// Integer images made float, and of them the raw RGBA16F and RG16F ones.
    pub f: u64,
    pub h4: u64,
    pub h2: u64,
    pub map: u64,
    pub vin_u: u32,
    pub vin_s: u32,
    pub fout_u: u32,
    pub fout_s: u32,
    /// The GL depth constant, -1: not folded.
    pub gl: i32,
    pub claim: bool,
    /// The vertex and the pixel shader of a linked geometry module.
    pub vs: u64,
    pub fs: u64,
    /// For a careful pipeline: no names, and the specialization constants set, the stage's own (GL depth, or a pixel
    /// shader's alpha test) to `constant`, 0: as it is.
    pub careful: bool,
    pub constant: u32,
}

impl PnModuleRecipe {
    /// The library's base module for the same pipeline: a careful one gives its modules no specialization.
    pub fn plain(&self) -> Self {
        Self {
            careful: self.careful,
            constant: self.constant,
            ..Self::default()
        }
    }
}

/// What [`pn_module_words`] tells beside the words.
#[repr(C)]
pub struct PnModuleMade {
    pub bytes: usize,
    pub atomics: u64,
    pub writes: i32,
    pub moved: u32,
    pub constant: u32,
    /// The colour components a new pixel shader writes, where they were read (`outputs_read`).
    pub outputs: [u8; 8],
    pub outputs_read: bool,
    /// The module was refused; `why` says it, or is empty.
    pub refused: bool,
    pub why: [c_char; 256],
}

static MAKER: OnceLock<Maker> = OnceLock::new();

/// The maker of the device's modules, once it is handed over.
pub fn maker() -> Option<&'static Maker> {
    MAKER.get()
}

/// Hands over the device (once, before any module is made; later calls change nothing).
///
/// # Safety
/// `host` is readable, what it points to is as [`PnModuleHost`] says, and its functions may be called from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_module_open(host: *const PnModuleHost) {
    // SAFETY: readable per contract.
    let _ = catch_unwind(|| MAKER.get_or_init(|| Maker::new(unsafe { Host::new(&*host) })));
}

/// The subgroup size pipelines of a stage (`DMSH_VK_STAGE_*`) pin for a shader with subgroup operations, 0: none.
pub fn pn_module_subgroup_pin(stage: c_int) -> u32 {
    let pin = MAKER.get().map_or([0; 8], |m| m.stages().pin);
    usize::try_from(stage)
        .ok()
        .and_then(|s| pin.get(s).copied())
        .unwrap_or(0)
}

/// The profile's `centroid_input` location of a pixel shader, -1: none.
pub fn pn_module_centroid(key: u64) -> c_int {
    MAKER
        .get()
        .and_then(|m| m.centroid(key))
        .map_or(-1, |loc| loc as c_int)
}

/// The library module (`DMSH_VK_MOD_*`) a compute pipeline of `shader` is made from. `one_lane` (may be null): whether
/// it takes the base module because it runs as one lane.
///
/// # Safety
/// `shader` is readable and as [`PnModuleShader`] says; `one_lane` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_module_compute_variant(
    shader: *const PnModuleShader,
    one_lane: *mut bool,
) -> c_int {
    // SAFETY: per contract.
    let sh = unsafe { shader.as_ref().and_then(|s| s.read()) };
    let Some((m, sh)) = MAKER.get().zip(sh) else {
        return library::BASE;
    };
    catch_unwind(AssertUnwindSafe(|| {
        if !one_lane.is_null() {
            // SAFETY: writable per contract.
            unsafe { *one_lane = m.one_lane_base(&sh) };
        }
        m.compute_variant(&sh)
    }))
    .unwrap_or(library::BASE)
}

/// The entry and binding records a shader of `lib`'s `entry` is drawn with, where they are not the library's: handle
/// tables read through the texture pool, a compute shader's bindless images resolved. They stay for the process.
///
/// # Safety
/// `lib` is a checked `vka_shlib` that stays mapped, `entry` one of its entries; both pointers to pointers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_module_records(
    lib: *const c_void,
    entry: *mut *const c_void,
    records: *mut *const c_void,
) {
    let _ = catch_unwind(|| {
        // SAFETY: per contract.
        let (Some(m), Some(lib), Some(e)) = (unsafe {
            (
                MAKER.get(),
                lib.cast::<View>().as_ref(),
                (*entry).cast::<Entry>().as_ref(),
            )
        }) else {
            return;
        };
        let tables = m.tables_of(lib, e);
        let images = m.images_of(lib, e);
        // SAFETY: writable per contract.
        unsafe {
            if let Some(t) = tables {
                *records = t.records.as_ptr().cast();
            }
            if let Some(p) = images {
                *entry = std::ptr::from_ref(&p.entry).cast();
                *records = p.records.as_ptr().cast();
            }
        }
    });
}

/// The words of a shader's module by `recipe`, in `malloc` memory that is the caller's; null: `out` says why, or there is
/// nothing to make. `vs` and `fs`: the pair of a `PN_MODULE_LINKED` one, else null. `raw`: a new shader's base words as
/// the library has them (`raw_words` of them), else null.
///
/// # Safety
/// The shaders are readable and as [`PnModuleShader`] says, `recipe` readable, `out` writable, `raw` null or `raw_words` words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_module_words(
    shader: *const PnModuleShader,
    recipe: *const PnModuleRecipe,
    vs: *const PnModuleShader,
    fs: *const PnModuleShader,
    raw: *const u32,
    raw_words: usize,
    out: *mut PnModuleMade,
) -> *mut u32 {
    // SAFETY: per contract.
    let made = catch_unwind(|| unsafe {
        let read = |s: *const PnModuleShader| s.as_ref().and_then(|s| s.read());
        let (maker, sh) = MAKER.get().zip(read(shader))?;
        let linked = read(vs).zip(read(fs));
        let raw = (!raw.is_null()).then(|| c_words(raw, raw_words).to_vec());
        Some(maker.words(&sh, &*recipe, linked.as_ref().map(|(v, f)| (v, f)), raw))
    });
    let made = match made {
        Ok(Some(m)) => m,
        Ok(None) => Made::new(Err("the device is not ready".into())),
        Err(_) => Made::new(Err("rt-pso panicked".into())),
    };
    // SAFETY: `out` is writable per contract.
    unsafe {
        out.write(PnModuleMade {
            bytes: 0,
            atomics: made.atomics,
            writes: made.writes,
            moved: made.moved,
            constant: made.constant,
            outputs: made.outputs.unwrap_or_default(),
            outputs_read: made.outputs.is_some(),
            refused: made.words.is_err(),
            why: [0; 256],
        });
        let out = &mut *out;
        match made.words {
            Ok(None) => std::ptr::null_mut(),
            Ok(Some(w)) => {
                let mut n = 0;
                let p = to_c(&w, &mut n);
                out.bytes = n * 4;
                if p.is_null() {
                    out.refused = true;
                    put_text(out.why.as_mut_ptr(), out.why.len(), "out of memory");
                }
                p
            }
            Err(why) => {
                put_text(out.why.as_mut_ptr(), out.why.len(), &why);
                std::ptr::null_mut()
            }
        }
    }
}
