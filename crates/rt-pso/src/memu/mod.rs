// SPDX-License-Identifier: GPL-3.0-or-later
//! NVN2 task and mesh programs drawn through compute (peanuts-docs/reference/rendering.md "Mesh draws through compute").
//!
//! Ported from `engine/gfx/vk_android/vka_memu_spv.c`: after the compute mesh emulation of Hokkaido (pavelgajdo/Hokkaido #569,
//! `emit_spirv_mesh.cpp` `EmitMeshEmulationVertex`), which Banana Native brought to this host. GPL-3.0-or-later, as every file of
//! this folder: `engine/gfx/vk_android/vka_memu_abi.h` has the notices in full.
//!
//! Hokkaido (a yuzu / Eden derived Switch 2 emulator) emits a mesh program as a compute shader from its IR when the device
//! has no `VK_EXT_mesh_shader`: the program's output goes to a storage buffer, one block per workgroup, and a generated vertex
//! shader pulls it as a triangle list; a task program runs as compute and writes its payload, and each mesh workgroup finds its
//! task by a binary search of the tasks' first workgroups. This host has no IR at run time: it rewrites the library's own
//! TaskEXT / MeshEXT modules (the translator's `SpirvMeshEntry.cs` form) into GLCompute modules at pipeline time, so every
//! existing library plays as it is. The differences:
//! - the outputs are not copied from a stage buffer at the end: every store into an output (the translator's copy-out, or its
//!   direct plane stores) becomes stores of its words into the arena at the vertex's or primitive's place, so the converted
//!   module uses no more workgroup memory than the mesh module did (Ocarina of Time's mesh programs output up to 160 vertices
//!   of 15 vec4s, 38 KB: more than a compute workgroup has);
//! - triangles without per-primitive values are drawn indexed (the indices the arena's vertex numbers), so a vertex is shaded
//!   once rather than once per corner; per-primitive values (flat inputs of the pixel shader) and points are drawn expanded,
//!   each corner its own vertex with its primitive's values;
//! - points (OutputPoints, CullPrimitiveEXT) and per-primitive outputs are taken; unwritten primitives are the translator's
//!   degenerate (0, 0, 0) triangles or culled points;
//! - a mesh workgroup's own index is its index among its task's (WorkgroupId), and without a task the draw's first workgroup is
//!   applied (it was not with `VK_EXT_mesh_shader`).

mod abi;
mod build;
mod compute;
mod layout;
mod module;
pub mod replay;

pub use crate::PnMemuLayout;
pub use compute::compute;

use crate::replay::{c_words, put_text, to_c};
use core::ffi::{c_char, c_int};

/// `made`'s module as C's to free, or null with the reason in `err`.
///
/// # Safety
/// As [`pn_pso_memu_cs`] for `out_nw`, `err` and `errn`.
unsafe fn give(
    made: impl FnOnce() -> Result<Vec<u32>, String> + std::panic::UnwindSafe,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let made =
        std::panic::catch_unwind(made).unwrap_or_else(|_| Err("not a module of its form".into()));
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        match made {
            Ok(words) => {
                let p = to_c(&words, out_nw);
                if p.is_null() && !words.is_empty() {
                    put_text(err, errn, "out of memory");
                }
                p
            }
            Err(why) => {
                put_text(err, errn, &why);
                core::ptr::null_mut()
            }
        }
    }
}

/// The layout of a task or mesh module. 1: known; 0 with the reason in `err` (a form the emulation does not take: lines,
/// other built-in outputs, 16-bit outputs).
///
/// # Safety
/// `w` must point to `nw` readable words, `layout` to a writable layout, `err` to `errn` writable bytes (or be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_layout_of(
    w: *const u32,
    nw: usize,
    layout: *mut PnMemuLayout,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        let read = std::panic::catch_unwind(|| PnMemuLayout::of(c_words(w, nw)))
            .unwrap_or_else(|_| Err("not a module of its form".into()));
        match read {
            Ok(l) => {
                layout.write(l);
                1
            }
            Err(why) => {
                put_text(err, errn, &why);
                0
            }
        }
    }
}
/// Convert a task or mesh module. For a requested mesh payload read, mode reports
/// 1 for direct access, 2 for the workgroup fallback, or 0 when inapplicable.
///
/// # Safety
/// `w` covers `nw` words, `mode` and `out_nw` are writable and `err` covers `errn` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_cs(
    w: *const u32,
    nw: usize,
    flags: u32,
    mode: *mut u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: caller supplies the input slice and output buffers.
    unsafe {
        let words = c_words(w, nw);
        give(
            || {
                let (module, selected) = compute::convert(words, flags & 1 != 0)?;
                if !mode.is_null() {
                    mode.write(selected);
                }
                Ok(module)
            },
            out_nw,
            err,
            errn,
        )
    }
}
