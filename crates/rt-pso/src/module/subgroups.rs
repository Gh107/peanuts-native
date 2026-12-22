// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How each stage runs the subgroup operations of a library built for `lanes` lanes.
//!
//! A module built for 64 lanes splits ballots and shuffles into 32-lane halves, so it is right on 32 or 64 lanes; one
//! built for n lanes, on n. Per stage, in this order: no subgroup operations in the stage on this device = rewritten as
//! one-invocation subgroups; a size the library is right for that the device may vary and lets a pipeline pin = pinned to
//! it (VkPipelineShaderStageRequiredSubgroupSizeCreateInfo); the device's fixed size right for the library = as built;
//! otherwise (a wrong or varying size that cannot be pinned) = one-invocation subgroups too. Mesa Turnip on the Adreno
//! 840 reports 128 lanes (64-128) with fragment and compute pinnable: before this, every stage ran the 64-lane modules at
//! up to 128 lanes (black cave walls in DKB); now fragment and compute are pinned to 64 and the vertex, tessellation and
//! geometry stages run one-lane subgroups, as on Qualcomm's driver (which has none in those stages).
//!
//! `DM_VK_SUBGROUP_PIN` (restart): 0 = no pinning, 1 = every stage the device lets pin, any other value = a
//! `VkShaderStageFlags` mask of the stages that may pin (0x30: fragment and compute). `DM_VK_SUBGROUP_GS`: 0 = the
//! geometry stage runs one-lane subgroups, 1 = as the device reports. `DM_VK_SHUFFLE_LDS`: 1 = compute shuffles through
//! workgroup memory where the library has the module. Their defaults are the driver's (rt-gpu-hal `defaults.rs`, which has
//! the reasons).

use super::host::Host;

/// `VkShaderStageFlagBits` by DMSH_VK_STAGE_*.
pub(crate) const STAGE_BIT: [u32; 8] = [0x1, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40, 0x80];
const GEOMETRY: u32 = 0x8;
const NAMES: [&str; 8] = [
    "vertex",
    "tess control",
    "tess evaluation",
    "geometry",
    "fragment",
    "compute",
    "task",
    "mesh",
];
/// Shared memory the library's shuffle modules may take (DMSH_VK_SHARED_MAX).
const SHARED_MAX: u32 = 32768;

/// By DMSH_VK_STAGE_*: the size pipelines pin, 0 for none, and the stages rewritten as one-invocation subgroups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stages {
    pub pin: [u32; 8],
    pub one: [bool; 8],
}

impl Stages {
    /// The plan for a library of `lanes`, said in the log.
    pub fn of(h: &Host, lanes: u32) -> Self {
        let c = &h.c;
        let right = |n: u32| {
            if lanes == 64 {
                n == 32 || n == 64
            } else {
                n == lanes
            }
        };
        let switch = if h.cfg.subgroup_pin >= 0 {
            h.cfg.subgroup_pin
        } else {
            i32::from(h.defaults.subgroup_pin)
        };
        let pinnable = if switch == 1 {
            c.subgroup_req_stages
        } else {
            c.subgroup_req_stages & switch as u32
        };
        let varies = c.subgroup_min != c.subgroup_max;
        let size = if varies && pinnable != 0 {
            std::iter::successors(Some(lanes), |n| Some(n / 2))
                .take_while(|n| *n >= 32)
                .find(|&n| right(n) && (c.subgroup_min..=c.subgroup_max).contains(&n))
        } else {
            None
        };
        // Turnip's geometry stage computes subgroup operations wrong at a pinned 64 (T30, Mesa 26.3: DKB's terrain
        // culling GS 5d537f7630ec3671 left the cave walls black; one-lane subgroups there drew them right, with every
        // other stage pinned). Eden leaves geometry out of Turnip's subgroup stages too
        let geometry = if h.cfg.subgroup_gs >= 0 {
            h.cfg.subgroup_gs != 0
        } else {
            h.defaults.subgroup_gs
        };
        let stages = c.subgroup_stages & if geometry { !0 } else { !GEOMETRY };
        let mut plan = Self::default();
        let (mut line, mut wrong) = (String::new(), false);
        for (i, (bit, name)) in STAGE_BIT.iter().zip(NAMES).enumerate() {
            if i >= 6 && !c.mesh {
                continue;
            }
            if stages & bit == 0 {
                plan.one[i] = true;
            } else if let Some(n) = size.filter(|_| pinnable & bit != 0) {
                plan.pin[i] = n;
            } else if !right(c.subgroup_size) || varies {
                plan.one[i] = true;
                wrong = true;
            }
            let how = match (plan.one[i], plan.pin[i]) {
                (true, _) => "one lane",
                (_, 0) => "as built",
                (_, 64) => "pinned 64",
                _ => "pinned 32",
            };
            line += &format!("{}{name} {how}", if i > 0 { ", " } else { "" });
        }
        h.log(&format!(
            "subgroup shaders (built for {lanes} lanes; the device's {}, {}-{}, pinnable in {}, pinned in {}): {line}",
            c.subgroup_size,
            c.subgroup_min,
            c.subgroup_max,
            super::hex(c.subgroup_req_stages.into()),
            super::hex(size.map_or(0, |_| pinnable & stages).into()),
        ));
        if wrong {
            h.log(
                "subgroup shaders: stages whose subgroup size is wrong for the library or varies unpinned run them as one-invocation subgroups",
            );
        }
        plan
    }
}

/// Whether compute shuffles go through workgroup memory (the library's DMSH_VK_MOD_SHUFFLE_LDS modules). Turnip has no
/// arbitrary-index shuffle instruction: ir3 makes each OpGroupNonUniformShuffle a loop of rotates, one pass per distinct
/// (index - lane) in the subgroup, and the translator's LDSM / MOVM gathers take up to 24 (agl's upscaler network in DKB,
/// 14a8aaf3e0a9edbd: 10.7 ms a dispatch on the Adreno 840, 2.0 ms with the module through workgroup memory). Qualcomm's
/// driver shuffles natively and runs the base module faster (1.7 ms against 1.9).
pub fn shuffles(h: &Host) -> bool {
    let wanted = if h.cfg.shuffle_lds >= 0 {
        h.cfg.shuffle_lds != 0
    } else {
        h.defaults.shuffle_lds
    };
    let on = wanted && h.c.shared_memory >= SHARED_MAX;
    h.log(&format!(
        "compute subgroup shuffles: {}",
        if on {
            "through workgroup memory where the library has the module (DM_VK_SHUFFLE_LDS=0: the instruction)"
        } else if wanted {
            "the instruction (the device's shared memory is under DMSH_VK_SHARED_MAX)"
        } else {
            "the instruction (DM_VK_SHUFFLE_LDS=1: through workgroup memory)"
        }
    ));
    on
}
