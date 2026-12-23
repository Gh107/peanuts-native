// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What set 0 of a pipeline layout holds: the binding records of its shaders (engine/gfx/nvn/dmsh_abi_vk.h), and the
//! buffers the replay adds for a task or mesh shader drawn through compute (vka_memu_abi.h) and for a geometry shader
//! that writes memory ([`crate::gs_claim`]). Sets 1 and 2 are the texture pool's.

use crate::module::library::{Bind, GS, SET_DRAW, STAGE_BINDINGS};
use crate::tbuf_atomic::pn_pso_tbuf_atomic_desc;
use std::ffi::c_void;

/// Bindings set 0 has at most: six stages' ranges (task and mesh shaders take the tess control and vertex ones).
/// cbindgen:ignore
pub const MOST: usize = 6 * STAGE_BINDINGS as usize;
/// `VKA_MEMU_ARENA_BINDING`, `VKA_MEMU_REC_BINDING`, `VKA_GS_CLAIM_BINDING`
const ARENA: u16 = 382;
const RECORDS: u16 = 383;
const CLAIM: u16 = (GS as u32 * STAGE_BINDINGS + STAGE_BINDINGS - 1) as u16;
/// `DMSH_VK_KIND_TEX_POOL`, `DMSH_VK_KIND_SAMP_POOL`: in set 1.
const TEX_POOL: u8 = 18;
const SAMP_POOL: u8 = 19;
/// `VK_DESCRIPTOR_TYPE_STORAGE_BUFFER`
const STORAGE_BUFFER: u8 = 7;

/// A shader as its pipeline layout sees it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnLayoutShader {
    /// Its `dmsh_vk_bind` records.
    pub binds: *const c_void,
    pub bind_count: u32,
    /// `VkShaderStageFlagBits`
    pub stage_bit: u32,
    /// The texel buffer bindings its module reads as storage buffers, counted in the range of this `DMSH_VK_STAGE_*`.
    pub atomics: u64,
    pub atomics_stage: u8,
    /// A task or mesh shader drawn through compute: 1 its compute form, 2 its vertex shader, 0 neither.
    pub mesh_form: u8,
    /// A geometry shader whose memory writes are made under a claim.
    pub claims: bool,
}

/// One binding of set 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub binding: u16,
    /// `VkDescriptorType`, descriptors, `VkShaderStageFlags`
    pub desc: u8,
    pub count: u16,
    pub stages: u16,
}

/// Set 0 and the push constant's stages: layouts that are equal here are one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Places {
    /// By binding, so the order of the stages does not matter.
    pub list: Vec<Place>,
    pub push_stages: u32,
}

impl Places {
    pub fn descriptors(&self) -> u32 {
        self.list.iter().map(|p| u32::from(p.count)).sum()
    }
}

/// Set 0 for `shaders`; `None`: more than [`MOST`] bindings.
///
/// # Safety
/// Each shader's records are readable.
pub unsafe fn places(shaders: &[PnLayoutShader]) -> Option<Places> {
    let mut p = Places::default();
    for s in shaders {
        let stages = s.stage_bit as u16;
        // SAFETY: per contract; no records may come with a null table.
        let binds = match s.bind_count {
            0 => &[][..],
            n => unsafe { std::slice::from_raw_parts(s.binds.cast::<Bind>(), n as usize) },
        };
        let ours = binds
            .iter()
            .filter(|b| b.set == SET_DRAW && b.kind != TEX_POOL && b.kind != SAMP_POOL);
        for b in ours {
            if p.list.len() == MOST {
                return None;
            }
            p.list.push(Place {
                binding: b.binding,
                desc: pn_pso_tbuf_atomic_desc(b.desc, b.binding, s.atomics_stage, s.atomics),
                count: b.count.max(1),
                stages,
            });
        }
        let buffer = |binding| Place {
            binding,
            desc: STORAGE_BUFFER,
            count: 1,
            stages,
        };
        if s.mesh_form != 0 && p.list.len() + 2 <= MOST {
            p.list.push(buffer(ARENA));
            if s.mesh_form == 1 {
                p.list.push(buffer(RECORDS));
                p.push_stages |= s.stage_bit;
            }
        }
        if s.claims && p.list.len() < MOST {
            p.list.push(buffer(CLAIM));
        }
    }
    p.list.sort_by_key(|b| b.binding);
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader(binds: &[Bind], stage_bit: u32) -> PnLayoutShader {
        PnLayoutShader {
            binds: binds.as_ptr().cast(),
            bind_count: binds.len() as u32,
            stage_bit,
            atomics: 0,
            atomics_stage: 0,
            mesh_form: 0,
            claims: false,
        }
    }

    fn bind(kind: u8, desc: u8, binding: u16) -> Bind {
        Bind {
            kind,
            desc,
            binding,
            ..Bind::default()
        }
    }

    #[test]
    fn stages_in_any_order_are_one_layout() {
        let (vs, fs) = (
            [bind(1, 6, 0), bind(5, 7, 2)],
            [bind(8, 1, 256), bind(18, 1, 0)],
        );
        let (v, f) = (shader(&vs, 1), shader(&fs, 16));
        let p = unsafe { places(&[v, f]) }.unwrap();
        assert_eq!(p, unsafe { places(&[f, v]) }.unwrap());
        assert_eq!(
            p.list.iter().map(|b| b.binding).collect::<Vec<_>>(),
            [0, 2, 256]
        );
        assert_eq!((p.descriptors(), p.push_stages), (3, 0));
    }

    #[test]
    fn the_replays_own_buffers() {
        let mut s = shader(&[], 32);
        s.mesh_form = 1;
        s.claims = true;
        let p = unsafe { places(&[s]) }.unwrap();
        assert_eq!(
            p.list.iter().map(|b| b.binding).collect::<Vec<_>>(),
            [255, 382, 383]
        );
        assert_eq!(p.push_stages, 32);
    }

    #[test]
    fn a_full_set_is_refused() {
        let binds: Vec<Bind> = (0..=MOST as u16).map(|b| bind(1, 6, b)).collect();
        assert!(unsafe { places(&[shader(&binds[..MOST], 1)]) }.is_some());
        assert!(unsafe { places(&[shader(&binds, 1)]) }.is_none());
    }
}
