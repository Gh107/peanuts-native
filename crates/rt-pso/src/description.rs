// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a graphics pipeline is made from, as far as it is a decision: which outputs of the pixel shader are retyped, which
//! targets a pipeline that writes no colour still has written, which state is dynamic, and by what the parts a pipeline is
//! linked from are told apart. rt-vk-backend's `pipeline/describe.rs` puts it into Vulkan's structures.
//!
//! Numbers are Vulkan's enumerators; modules, layouts and render passes are the driver's handles.

use crate::module::library::Entry;
use crate::prewarm::record::{Key, PnVkbKey, PnVkbKeyVertex};
use crate::{
    pn_pso_vk_int_class, pn_pso_zonly_fixed, pn_pso_zonly_float_outs, pn_pso_zonly_targets,
};

/// `DMSH_VK_TYPE_FLOAT`
const FLOAT: u16 = 0;
/// `DMSH_VK_MOD_UINT`, `DMSH_VK_MOD_UINT_MIXED`
const UINT: u8 = 1;
const UINT_MIXED: u8 = 2;

/// The pixel shader's float outputs that it writes into integer targets: those retyped as uint and as int.
pub fn retyped_outputs(pixel: &Entry, key: &PnVkbKey) -> (u32, u32) {
    let (mut u, mut s) = (0, 0);
    for (i, format) in key.cfmt.iter().enumerate().take(key.ncolor.into()) {
        let float = pixel.fout_types >> (2 * i) & 3 == FLOAT;
        if pixel.fout_mask >> i & 1 != 0 && float {
            match pn_pso_vk_int_class(*format) {
                0 => {}
                1 => u |= 1 << i,
                _ => s |= 1 << i,
            }
        }
    }
    (u, s)
}

/// The targets of a pipeline that writes no colour channel which are written through blend ZERO, ONE instead
/// (`DM_VK_DEPTH_ONLY_BLEND`): Qualcomm's own driver before 512.800 gives such a draw wrong pixel shader inputs. The
/// fixed-point ones the shader has a float output for. `None`: the pipeline writes colour. `blends`: whether a format can
/// blend, asked only for targets the rule could take.
pub fn unwritten_targets(
    pixel: &Entry,
    key: &PnVkbKey,
    blends: impl Fn(u32) -> bool,
) -> Option<u32> {
    let n = usize::from(key.ncolor).min(8);
    let masks = key.att.map(|a| a.mask);
    if n == 0 || masks[..n].iter().any(|m| *m != 0) {
        return None;
    }
    let mixed = if key.fs_variant == UINT_MIXED {
        pixel.uint_mask
    } else {
        0
    };
    let float = pn_pso_zonly_float_outs(
        pixel.fout_types.into(),
        mixed.into(),
        key.fs_variant == UINT,
    );
    let outputs = u32::from(pixel.fout_mask) & float;
    let mut blendable = 0;
    for (i, format) in key.cfmt.iter().enumerate().take(n) {
        let could = *format != 0 && outputs >> i & 1 != 0 && pn_pso_zonly_fixed(*format);
        if could && blends(*format) {
            blendable |= 1 << i;
        }
    }
    let n = usize::from(key.ncolor);
    Some(pn_pso_zonly_targets(
        &key.cfmt[..n],
        &masks[..n],
        outputs,
        blendable,
    ))
}

/// [`Part::Vertex`], [`Part::Pixel`]
pub const PN_PSO_PART_VERTEX: u8 = 1;
pub const PN_PSO_PART_PIXEL: u8 = 2;

/// The parts of a pipeline (`VK_EXT_graphics_pipeline_library`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Input = 0,
    Vertex = PN_PSO_PART_VERTEX,
    Pixel = PN_PSO_PART_PIXEL,
    Output = 3,
    /// Pre-rasterization and the pixel shader in one, for a driver that refuses the first alone.
    Shaders = 4,
}

impl Part {
    /// cbindgen:ignore
    pub const ALL: [Self; 5] = [
        Self::Input,
        Self::Vertex,
        Self::Pixel,
        Self::Output,
        Self::Shaders,
    ];

    pub fn name(self) -> &'static str {
        [
            "vertex input",
            "pre-rasterization",
            "fragment shader",
            "fragment output",
            "pre-rasterization + fragment shader",
        ][self as usize]
    }

    /// Whether it holds a compiled shader.
    pub fn compiled(self) -> bool {
        matches!(self, Self::Vertex | Self::Pixel | Self::Shaders)
    }

    /// Whether it names dynamic state `s`: each part only its own (the Adreno 840's driver refused a pre-rasterization
    /// part given the whole list); the link takes them from the parts.
    pub fn names(self, s: u32) -> bool {
        let of = part_of(s);
        self == of || self == Self::Shaders && matches!(of, Self::Vertex | Self::Pixel)
    }
}

const VIEWPORT: u32 = 0;
const SCISSOR: u32 = 1;
const LINE_WIDTH: u32 = 2;
const DEPTH_BIAS: u32 = 3;
const BLEND_CONSTANTS: u32 = 4;
const STENCIL_COMPARE_MASK: u32 = 6;
const STENCIL_WRITE_MASK: u32 = 7;
const STENCIL_REFERENCE: u32 = 8;
const CULL_MODE: u32 = 1_000_267_000;
const FRONT_FACE: u32 = 1_000_267_001;
const PRIMITIVE_TOPOLOGY: u32 = 1_000_267_002;
const DEPTH_TEST_ENABLE: u32 = 1_000_267_006;
const DEPTH_WRITE_ENABLE: u32 = 1_000_267_007;
const DEPTH_COMPARE_OP: u32 = 1_000_267_008;
const DEPTH_BOUNDS_TEST_ENABLE: u32 = 1_000_267_009;
const STENCIL_TEST_ENABLE: u32 = 1_000_267_010;
const STENCIL_OP: u32 = 1_000_267_011;
const VERTEX_INPUT: u32 = 1_000_352_000;
const RASTERIZER_DISCARD_ENABLE: u32 = 1_000_377_001;
const DEPTH_BIAS_ENABLE: u32 = 1_000_377_002;
const PRIMITIVE_RESTART_ENABLE: u32 = 1_000_377_004;
const ATTACHMENT_FEEDBACK_LOOP_ENABLE: u32 = 1_000_524_000;

fn part_of(state: u32) -> Part {
    match state {
        VERTEX_INPUT | PRIMITIVE_TOPOLOGY | PRIMITIVE_RESTART_ENABLE => Part::Input,
        VIEWPORT
        | SCISSOR
        | LINE_WIDTH
        | DEPTH_BIAS
        | DEPTH_BIAS_ENABLE
        | CULL_MODE
        | FRONT_FACE
        | RASTERIZER_DISCARD_ENABLE => Part::Vertex,
        BLEND_CONSTANTS | ATTACHMENT_FEEDBACK_LOOP_ENABLE => Part::Output,
        _ => Part::Pixel, // depth and stencil tests, depth bounds
    }
}

/// Whether a dynamic state is the primitive topology.
pub fn is_topology(state: u32) -> bool {
    state == PRIMITIVE_TOPOLOGY
}

/// Whether a dynamic state turns the rasterizer off.
pub fn is_discard(state: u32) -> bool {
    state == RASTERIZER_DISCARD_ENABLE
}

/// The states every draw sets itself. A mesh pipeline has no input assembly and may not name its states.
pub fn dynamic_states(mesh: bool, dynamic_input: bool, feedback_loop: bool) -> Vec<u32> {
    let mut all = vec![
        VIEWPORT,
        SCISSOR,
        CULL_MODE,
        FRONT_FACE,
        PRIMITIVE_TOPOLOGY,
        DEPTH_TEST_ENABLE,
        DEPTH_WRITE_ENABLE,
        DEPTH_COMPARE_OP,
        DEPTH_BOUNDS_TEST_ENABLE,
        STENCIL_TEST_ENABLE,
        STENCIL_OP,
        STENCIL_COMPARE_MASK,
        STENCIL_WRITE_MASK,
        STENCIL_REFERENCE,
        DEPTH_BIAS,
        DEPTH_BIAS_ENABLE,
        RASTERIZER_DISCARD_ENABLE,
        PRIMITIVE_RESTART_ENABLE,
        BLEND_CONSTANTS,
        LINE_WIDTH,
    ];
    if mesh {
        all.retain(|s| !matches!(*s, PRIMITIVE_TOPOLOGY | PRIMITIVE_RESTART_ENABLE));
    } else if dynamic_input {
        all.push(VERTEX_INPUT);
    }
    if feedback_loop {
        all.push(ATTACHMENT_FEEDBACK_LOOP_ENABLE);
    }
    all
}

/// By what a part is found again: all it is made from. The compiled ones hold the render pass, which must be the same for
/// every part of one link (null with dynamic rendering).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PartKey {
    /// The vertex input, the topology, and whether that is fixed.
    Input(Box<PnVkbKeyVertex>, u8, bool),
    Vertex(VertexPart),
    Pixel(PixelPart),
    Output(OutputPart),
    Shaders(VertexPart, PixelPart),
}

/// A shader stage of a part: its module, `VkShaderStageFlagBits`, the subgroup size it is pinned to, and whether it takes
/// specialization constants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StageKey {
    pub module: u64,
    pub stage: u32,
    pub pin: u32,
    pub constants: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VertexPart {
    pub stages: [StageKey; 4],
    pub layout: u64,
    pub pass: u64,
    pub depth_clamp: bool,
    pub polygon: u8,
    pub tessellated: bool,
    pub static_input: bool,
    /// The patch size, which is no dynamic state here; 0 without tessellation.
    pub patch: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelPart {
    pub module: u64,
    pub pin: u32,
    pub alpha_func: u32,
    pub layout: u64,
    pub pass: u64,
    pub samples: u8,
    pub alpha_to_coverage: bool,
    pub static_input: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct OutputPart {
    pub colors: [u32; 8],
    pub depth: u32,
    pub stencil: u32,
    pub ncolor: u8,
    pub samples: u8,
    pub alpha_to_coverage: bool,
    /// `logicOpEnable`, `logicOp`
    pub logic: (u8, u8),
    pub static_input: bool,
    /// The blend state as the pipeline has it, not the draw's key: [`unwritten_targets`] changes it by the pixel shader.
    pub blend: [[u32; 8]; 8],
}

impl PartKey {
    pub fn input(key: &Key, fixed: bool) -> Self {
        let mut vertex = Box::<PnVkbKeyVertex>::default();
        if key.vertex.vin_static != 0 {
            *vertex = key.vertex;
        }
        Self::Input(vertex, key.state.topo, fixed)
    }

    pub fn part(&self) -> Part {
        match self {
            Self::Input(..) => Part::Input,
            Self::Vertex(_) => Part::Vertex,
            Self::Pixel(_) => Part::Pixel,
            Self::Output(_) => Part::Output,
            Self::Shaders(..) => Part::Shaders,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_is_named_by_one_part() {
        for (mesh, input, feedback) in [
            (false, true, true),
            (false, false, false),
            (true, true, true),
        ] {
            let all = dynamic_states(mesh, input, feedback);
            let parts = [Part::Input, Part::Vertex, Part::Pixel, Part::Output];
            for s in &all {
                assert_eq!(parts.iter().filter(|p| p.names(*s)).count(), 1, "{s}");
            }
            let input_states = all.iter().filter(|s| Part::Input.names(**s)).count();
            assert_eq!(
                input_states,
                [0, 2 + usize::from(input)][usize::from(!mesh)]
            );
            let both = all.iter().filter(|s| Part::Shaders.names(**s)).count();
            let each = |p: Part| all.iter().filter(|s| p.names(**s)).count();
            assert_eq!(both, each(Part::Vertex) + each(Part::Pixel));
        }
    }

    #[test]
    fn outputs_for_integer_targets_and_targets_without_a_write() {
        let mut key = PnVkbKey {
            ncolor: 3,
            ..PnVkbKey::default()
        };
        key.cfmt[..3].copy_from_slice(&[98, 99, 37]); // R32_UINT, R32_SINT, R8G8B8A8_UNORM
        let mut pixel = Entry {
            fout_mask: 0b111,
            ..Entry::default()
        };
        assert_eq!(retyped_outputs(&pixel, &key), (1, 2));
        pixel.fout_types = 2; // the first is one already
        assert_eq!(retyped_outputs(&pixel, &key), (0, 2));
        assert_eq!(unwritten_targets(&pixel, &key, |_| true), Some(0b100));
        assert_eq!(unwritten_targets(&pixel, &key, |_| false), Some(0));
        key.att[1].mask = 1;
        assert_eq!(unwritten_targets(&pixel, &key, |_| true), None);
        key.ncolor = 0;
        assert_eq!(unwritten_targets(&pixel, &key, |_| true), None);
    }
}
