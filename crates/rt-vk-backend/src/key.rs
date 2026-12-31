// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A draw's pipeline key: the state Vulkan cannot set dynamically here, from the NVN state, the pass and the pixel shader.
//!
//! The key's bytes are compared, hashed and stored in the prewarm list (`vka_gkey.h`), so a change of any value here makes
//! other pipelines and leaves a device's list useless.

use crate::diag;
use crate::facts::*;
use crate::pipeline::describe::neighbours;
use crate::state::{Blend, Color, PnVkbState, Polygon};
use crate::vertex::{PnVkbKeyVertex, PnVkbVertex};
pub use rt_pso::prewarm::record::{PnVkbKey, PnVkbKeyBlend};
use rt_rendergraph::draw_texture::pn_rg_topology_class;
use std::cell::Cell;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// The pixel shader's module in [`PnVkbKey::fs_variant`]: the library's base module (`DMSH_VK_MOD_BASE`).
pub const PN_VKB_FS_BASE: u8 = 0;
/// Every colour output as an unsigned integer vector (`DMSH_VK_MOD_UINT`).
pub const PN_VKB_FS_UINT: u8 = 1;
/// The outputs of its `uint_mask` as unsigned integer vectors (`DMSH_VK_MOD_UINT_MIXED`).
pub const PN_VKB_FS_UINT_MIXED: u8 = 2;
/// Output 1 as the second blend source (`DMSH_VK_MOD_DUAL`).
pub const PN_VKB_FS_DUAL: u8 = 3;
/// The base module with float outputs retyped for integer targets (`VKA_FS_RETYPE`).
pub const PN_VKB_FS_RETYPE: u8 = 4;

/// `DMSH_VK_TYPE_*`: how a shader writes an output, and how a target takes it.
const FLOAT: u32 = 0;
const SINT: u32 = 1;
const UINT: u32 = 2;

const NVN_ZERO: u32 = 1;
const NVN_ONE: u32 = 2;
const NVN_SRC_ALPHA: u32 = 5;

/// `NVN_LOGIC_OP_COPY`.
const NVN_LOGIC_COPY: u32 = 3;

const VK_ZERO: u8 = 0;
const VK_ONE: u8 = 1;
const VK_ADD: u8 = 0;

/// An NVN blend function as `VkBlendFactor`. One NVN does not have is ONE.
const fn blend_factor(func: usize) -> u8 {
    match func {
        1 => VK_ZERO,
        3 | 4 => func as u8 - 1,               // source colour
        5 | 6 => func as u8 + 1,               // source alpha
        7 | 8 => func as u8 + 1,               // target alpha
        9 | 10 => func as u8 - 5,              // target colour
        11 => 14,                              // source alpha saturated
        0x10..=0x13 => func as u8 - 0x10 + 15, // second source
        0x61..=0x64 => func as u8 - 0x61 + 10, // constant
        _ => VK_ONE,
    }
}

/// [`blend_factor`] of every value the state's 7 bits hold: a draw looks up four for each target that blends.
static BLEND_FACTORS: [u8; 128] = {
    let mut factors = [0; 128];
    let mut func = 0;
    while func < factors.len() {
        factors[func] = blend_factor(func);
        func += 1;
    }
    factors
};

/// An NVN blend equation as `VkBlendOp`. One NVN does not have is ADD.
fn blend_op(equation: u32) -> u8 {
    match equation {
        1..=5 => equation as u8 - 1,
        _ => VK_ADD,
    }
}

/// The blend function reads the pixel shader's second output.
fn is_second_source(func: u32) -> bool {
    func & !3 == 0x10
}

/// The blend function with a second source that is zero.
fn without_second_source(func: u32) -> u32 {
    match func {
        0x10 | 0x12 => NVN_ZERO,
        0x11 | 0x13 => NVN_ONE,
        _ => func,
    }
}

/// Factors and equations of a target.
struct Mix {
    /// Source and destination colour, source and destination alpha.
    factors: [u32; 4],
    equations: [u32; 2],
}

impl Mix {
    /// A target's blend state, with an advanced blend mode as fixed-function factors where there are some: the Porter-Duff
    /// modes with uncorrelated overlap (`nvn_mtl.m` `adv_blend`).
    fn of(blend: Blend) -> Self {
        const Z: u32 = NVN_ZERO;
        const O: u32 = NVN_ONE;
        const SA: u32 = NVN_SRC_ALPHA;
        const ISA: u32 = 6;
        const DA: u32 = 7;
        const IDA: u32 = 8;
        let asked = Mix {
            factors: blend.factors(),
            equations: blend.equations(),
        };
        let mode = blend.advanced();
        if mode == 0 {
            return asked;
        }
        let mut factors = match mode {
            0x05 => [Z, Z, Z, Z],         // zero
            0x06 => [O, Z, O, Z],         // source
            0x07 => [Z, O, Z, O],         // destination
            0x08 => [O, ISA, O, ISA],     // source over
            0x09 => [IDA, O, IDA, O],     // destination over
            0x0a => [DA, Z, DA, Z],       // source in
            0x0b => [Z, SA, Z, SA],       // destination in
            0x0c => [IDA, Z, IDA, Z],     // source out
            0x0d => [Z, ISA, Z, ISA],     // destination out
            0x0e => [DA, ISA, Z, O],      // source atop
            0x0f => [IDA, SA, O, Z],      // destination atop
            0x10 => [IDA, ISA, IDA, ISA], // xor
            0x11..=0x13 => [O, O, O, O],  // plus, clamped, clamped alpha
            _ => [0; 4],
        };
        let straight = blend.not_premultiplied();
        if factors[0] == 0 || blend.overlap() != 0 || (straight && !matches!(factors[0], O | Z)) {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, move || {
                format!(
                    "advanced blend mode {mode:#x} has no fixed-function equivalent: the state's blend functions are used"
                )
            });
            return asked;
        }
        if straight && factors[0] == O {
            factors[0] = SA;
        }
        Mix {
            factors,
            equations: [1, 1],
        }
    }

    fn reads_second_source(&self) -> bool {
        self.factors.iter().any(|func| is_second_source(*func))
    }

    fn key(&self, mask: u8) -> PnVkbKeyBlend {
        let [src, dst, srca, dsta] = self.factors.map(|func| BLEND_FACTORS[func as usize & 127]);
        let [op, opa] = self.equations.map(blend_op);
        PnVkbKeyBlend {
            en: 1,
            src,
            dst,
            op,
            srca,
            dsta,
            opa,
            mask,
        }
    }
}

/// The colour targets of a pass, a bit each.
#[derive(Default)]
struct Targets {
    all: u32,
    uint: u32,
    sint: u32,
}

/// The pixel shader.
struct Pixel<'a> {
    f: &'a PnVkbFacts,
    shader: &'a PnVkbShader,
    entry: &'a PnVkbEntry,
}

impl Pixel<'_> {
    fn has(&self, variant: u8, uint: u32, sint: u32) -> bool {
        // SAFETY: the replay's callback, for the shader it gave.
        self.f
            .module
            .is_some_and(|f| unsafe { f(self.shader, variant, uint, sint) })
    }

    fn output(&self, target: usize) -> u32 {
        u32::from(self.entry.fout_types) >> (2 * target) & 3
    }

    /// The module it runs as (`peanuts-docs/development/android/SHADERS.md` "Variants"). The alpha test is a specialization
    /// constant of the base in every variant.
    fn variant(&self, targets: &Targets, state: &PnVkbState) -> u8 {
        if self.f.flags & PN_VKB_DRAW_FRAG_MOVED != 0 {
            return PN_VKB_FS_BASE; // its moved inputs are in no other module, and it writes no colour
        }
        let written = u32::from(self.entry.fout_mask);
        let (uint, sint) = (targets.uint & written, targets.sint & written);
        if uint != 0 {
            if uint == targets.all & written && self.has(PN_VKB_FS_UINT, 0, 0) {
                return PN_VKB_FS_UINT;
            }
            if uint == u32::from(self.entry.uint_mask) && self.has(PN_VKB_FS_UINT_MIXED, 0, 0) {
                return PN_VKB_FS_UINT_MIXED;
            }
        }
        if Color(state.color).blends(0)
            && self.f.flags & PN_VKB_DRAW_DUAL_SRC != 0
            && Mix::of(Blend(state.blend[0])).reads_second_source()
            && self.has(PN_VKB_FS_DUAL, 0, 0)
        {
            return PN_VKB_FS_DUAL;
        }
        // The library has an UINT module only for outputs made of integer bits or constants. Another float output into an
        // integer target is the base module with it retyped as the integer vector of its bits, which is what the hardware
        // writes. A module the rewrite refuses is not used: those targets are then not written. The UINT_MIXED and DUAL
        // modules are kept as they are, and a float output there into another integer target stays unwritten (open)
        let floats = bits(uint | sint).filter(|target| self.output(*target) == FLOAT);
        let floats = floats.fold(0, |floats, target| floats | 1 << target);
        if floats != 0 && self.has(PN_VKB_FS_RETYPE, uint & floats, sint & floats) {
            return PN_VKB_FS_RETYPE;
        }
        PN_VKB_FS_BASE
    }

    /// How `variant` writes a target of `class`.
    fn output_of(&self, variant: u8, target: usize, class: u32) -> u32 {
        let mixed = self.entry.uint_mask >> target & 1 != 0;
        match (variant, self.output(target)) {
            (PN_VKB_FS_UINT, _) => UINT,
            (PN_VKB_FS_UINT_MIXED, _) if mixed => UINT,
            (PN_VKB_FS_RETYPE, FLOAT) => class,
            (_, output) => output,
        }
    }

    /// The shader writes the target as the class it has. Vulkan leaves a mismatch undefined, so such a target is not
    /// written: SINT targets have no library variant.
    fn fits(&self, variant: u8, target: usize, class: u32) -> bool {
        let output = self.output_of(variant, target, class);
        if output != class {
            let key = self.shader.key;
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red(&SAID, 4, move || {
                let name = |class| ["float", "sint", "uint"][(class as usize).min(2)];
                format!(
                    "fragment shader {:016x} writes a {} output to a {} target {target}: that target is not written",
                    key,
                    name(output),
                    name(class)
                )
            });
        }
        output == class
    }
}

/// The bits set in `mask`, below 8.
fn bits(mask: u32) -> impl Iterator<Item = usize> {
    let mut left = mask as u8;
    std::iter::from_fn(move || {
        let at = (left != 0).then(|| left.trailing_zeros() as usize & 7);
        left &= left.wrapping_sub(1);
        at
    })
}

/// Blending that means the source: ONE, ZERO with ADD.
fn is_copy(k: &PnVkbKeyBlend) -> bool {
    [k.src, k.dst, k.op, k.srca, k.dsta, k.opa]
        == [VK_ONE, VK_ZERO, VK_ADD, VK_ONE, VK_ZERO, VK_ADD]
}

fn fill(k: &mut PnVkbKey, f: &PnVkbFacts, pass: &PnVkbPass, state: &PnVkbState) {
    let has = |flag| f.flags & flag != 0;
    let (poly, color) = (Polygon(state.poly), Color(state.color));
    k.ncolor = pass.ncolor as u8;
    k.samples = pass.samples as u8;
    k.dfmt = if pass.df != 0 { pass.df } else { pass.scratch };
    k.sfmt = pass.sf;
    k.topo = if has(PN_VKB_DRAW_MESH) {
        0
    } else {
        if (6..=9).contains(&f.topology) {
            // SAFETY: the draw's vertex shader, which outlives it.
            unsafe { neighbours(f.vertex, f.topology) };
        }
        if f.fixed_topology() {
            f.topology as u8
        } else {
            pn_rg_topology_class(f.topology) as u8
        }
    };
    k.patch_cp = if f.topology == VK_PATCH_LIST {
        state.patch as u8
    } else {
        0
    };
    k.poly_mode = match poly.mode() {
        NVN_POLYGON_LINE if has(PN_VKB_DRAW_FILL_LINES) => 1, // VK_POLYGON_MODE_LINE
        NVN_POLYGON_POINT if has(PN_VKB_DRAW_FILL_LINES) => 2, // VK_POLYGON_MODE_POINT
        _ => 0,
    };
    k.depth_clamp = u8::from(state.depth_clamp != 0 && has(PN_VKB_DRAW_DEPTH_CLAMP));
    k.a2c = u8::from(state.ms[2] != 0);
    if color.logic_op() != NVN_LOGIC_COPY && has(PN_VKB_DRAW_LOGIC_OP) {
        k.logic_en = 1;
        k.logic_op = color.logic_op() as u8;
    }
    k.gl_depth = u8::from(!has(PN_VKB_DRAW_DEPTH_ZERO));
    k.gs_fx = u8::from(has(PN_VKB_DRAW_GS_CLAIM));
    let mut targets = Targets::default();
    for i in 0..(pass.ncolor as usize).min(8) {
        let used = u32::from(pass.cf[i] != 0) << i;
        k.cfmt[i] = pass.cf[i];
        targets.all |= used;
        targets.uint |= if pass.ckind[i] == 1 { used } else { 0 };
        targets.sint |= if pass.ckind[i] == 2 { used } else { 0 };
    }
    // with the rasterizer off no pixel shader runs and nothing is written: the masks stay 0
    let Some(shader) = f.pixel().filter(|_| state.rast_discard == 0) else {
        return;
    };
    // SAFETY: a shader's entry, in the library, which stays.
    let entry = unsafe { &*shader.entry };
    let pixel = Pixel { f, shader, entry };
    let variant = pixel.variant(&targets, state);
    k.fs_variant = variant;
    if entry.flags & PN_VKB_ENTRY_ALPHA_TEST != 0 && color.alpha_func() != NVN_ALWAYS {
        k.alpha_func = color.alpha_func() as u8;
    }
    let mut second_source_zero = false;
    // a target the shader does not write stays as it was, as on Maxwell
    for target in bits(targets.all & u32::from(entry.fout_mask)) {
        let class = match pass.ckind[target] {
            1 => UINT,
            2 => SINT,
            _ => FLOAT,
        };
        if !pixel.fits(variant, target, class) {
            continue;
        }
        let mask = (state.chmask >> (4 * target) & 0xf) as u8;
        // and so do the components of an output it does not write
        let plain = PnVkbKeyBlend {
            mask: mask & shader.fcomp[target],
            ..Default::default()
        };
        k.att[target] = plain;
        if color.blends(target as u32) && class == FLOAT {
            let mut mix = Mix::of(Blend(state.blend[target]));
            if variant != PN_VKB_FS_DUAL && mix.reads_second_source() {
                second_source_zero = true;
                mix.factors = mix.factors.map(without_second_source);
            }
            let blended = mix.key(mask);
            // ONE, ZERO with ADD means the source, but on Adreno ZERO times a NaN in the target is NaN, so a NaN once in a
            // target outlives every such copy over it (Ori and the Will of the Wisps' characters on Qualcomm's driver:
            // magenta blocks). Drawn without blending the target takes the source, and the key is an unblended target's,
            // so the pipelines are shared. DM_VK_BLEND_COPY=0 (live): blended as the game asks
            // (peanuts-docs/reference/rendering.md, "A NaN kept in a target by ONE, ZERO blending")
            let copies = f.live().is_none_or(|l| l.blend_copy.load(Relaxed));
            if !(copies && is_copy(&blended)) {
                k.att[target] = blended;
            }
        }
    }
    if second_source_zero {
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red(&SAID, 16, move || {
            format!(
                "fragment shader {:016x}: a SRC1 blend factor with no dual-source module (MOD_DUAL; add its key to the profile's dual_want.tsv) or no dualSrcBlend: the second source reads as zero",
                shader.key
            )
        });
    }
}

thread_local! {
    /// The input [`pn_vkb_key`] described last on this thread as dynamic state, null after another draw: the replay's, which
    /// lives as long as the process.
    static DESCRIBED: Cell<*const PnVkbVertex> = const { Cell::new(std::ptr::null()) };
}

/// The vertex input of the draw whose key this thread made last, as a driver without vertex input dynamic state has it in
/// the key: `None` when it is in there already, or was described for another shader than `vertex`.
pub(crate) fn dynamic_input(vertex: *const PnVkbShader) -> Option<PnVkbKeyVertex> {
    // SAFETY: null, or the replay's input, which only this thread changes.
    unsafe { DESCRIBED.get().as_ref() }?.as_key(vertex)
}

/// Fills a draw's key, zeroed but for `tex_u` and `tex_s`, and describes its vertex input in `v`, unless it is a mesh draw.
///
/// Without [`PN_VKB_DRAW_VERTEX_DYNAMIC`] the vertex input is part of the key: `k` is then the first part of a whole
/// `vka_gkey`, and the [`PnVkbKeyVertex`] behind it is written too.
///
/// # Safety
///
/// `k` points to the key, `v` to the vertex input, which nothing else holds during the call, and `f` to the draw's facts
/// with a valid pass, state and vertex host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_key(k: *mut PnVkbKey, v: *mut PnVkbVertex, f: *const PnVkbFacts) {
    // SAFETY: as documented.
    unsafe {
        let f = &*f;
        fill(&mut *k, f, &*f.pass, &*f.state);
        if f.flags & PN_VKB_DRAW_MESH != 0 {
            DESCRIBED.set(std::ptr::null());
            return;
        }
        let dynamic = f.flags & PN_VKB_DRAW_VERTEX_DYNAMIC != 0;
        DESCRIBED.set(if dynamic { v } else { std::ptr::null_mut() });
        let v = &mut *v;
        [(*k).vin_u, (*k).vin_s] = v.describe(f, &*f.state, &*f.vertex_host);
        if !dynamic {
            *k.add(1).cast::<PnVkbKeyVertex>() = v.key;
        }
    }
}

// What the C made of 300,000 draws is compared in tests/c_state.rs.
#[cfg(test)]
mod tests {
    use super::*;

    fn key(d: &mut Draw) -> PnVkbKey {
        let mut k = PnVkbKey::default();
        d.facts.flags |= PN_VKB_DRAW_VERTEX_DYNAMIC;
        // SAFETY: valid pointers, and no vertex input in the key.
        unsafe { pn_vkb_key(&mut k, &mut PnVkbVertex::default(), &d.facts()) };
        k
    }

    /// The key a driver without vertex input dynamic state makes of a draw is the one a driver with it keeps for the list.
    #[test]
    fn the_input_of_a_dynamic_draw_is_that_of_the_other_drivers_key() {
        use rt_pso::prewarm::record::Key;
        let mut d = Draw::new();
        d.facts.flags |= PN_VKB_DRAW_DIVISOR;
        d.vs_entry.vin_mask = 1 | 1 << 1 | 1 << 7; // the last one is fed by no attribute
        d.state.nattr = 2;
        d.state.attr[..2].copy_from_slice(&[0x2e, 0x2e | 16 << 8 | 3 << 27]);
        d.state.stream[0] = [32, 0];
        d.state.stream[3] = [64, 5];
        let made = |d: &mut Draw, v: &mut PnVkbVertex| {
            let mut k = Key::of(&[]);
            // SAFETY: valid pointers, and a whole key.
            unsafe { pn_vkb_key(std::ptr::from_mut(&mut k).cast(), v, &d.facts()) };
            k
        };
        let mut v = PnVkbVertex::default();
        let fixed = made(&mut d, &mut v);
        assert_eq!(fixed.vertex.vin_static, 1);
        assert!(dynamic_input(&d.vs).is_none(), "it is in the key");
        d.facts.flags |= PN_VKB_DRAW_VERTEX_DYNAMIC;
        let mut v = PnVkbVertex::default();
        let dynamic = made(&mut d, &mut v);
        assert_eq!(dynamic.vertex, PnVkbKeyVertex::default());
        assert_eq!(dynamic.state, fixed.state);
        assert_eq!(dynamic_input(&d.vs), Some(fixed.vertex));
        assert!(dynamic_input(&d.fs).is_none(), "another shader's");
        d.facts.flags |= PN_VKB_DRAW_MESH;
        made(&mut d, &mut v);
        assert!(dynamic_input(&d.vs).is_none(), "a mesh draw has none");
    }

    #[test]
    fn the_topology_itself_where_a_geometry_shader_needs_it_fixed() {
        const STRIP: i32 = 4;
        let mut d = Draw::new();
        d.facts.topology = STRIP;
        assert_eq!(key(&mut d).topo, 3, "the class");
        d.facts.flags |= PN_VKB_DRAW_GEOMETRY;
        assert_eq!(key(&mut d).topo, 3, "a driver that takes both");
        d.facts.flags |= PN_VKB_DRAW_FIXED_TOPOLOGY;
        assert_eq!(key(&mut d).topo, 4);
    }

    #[test]
    fn every_blend_function_has_its_factor() {
        let nvn = [
            1, 2, 3, 4, 9, 10, 5, 6, 7, 8, 0x61, 0x62, 0x63, 0x64, 0xb, 0x10, 0x11, 0x12, 0x13,
        ];
        assert_eq!(
            nvn.map(|func| BLEND_FACTORS[func]).as_slice(),
            (0..19).collect::<Vec<_>>()
        );
        assert_eq!(
            [0, 12, 0x14, 0x60, 0x65, 0x7f].map(|func| BLEND_FACTORS[func]),
            [1; 6]
        );
        assert_eq!([0, 1, 2, 3, 4, 5, 6].map(blend_op), [0, 0, 1, 2, 3, 4, 0]);
    }

    #[test]
    fn a_target_blended_one_zero_is_a_copy_and_drawn_without_blending() {
        let mut d = Draw::new();
        let plain = key(&mut d);
        d.state.color |= 1;
        assert_eq!(key(&mut d), plain, "ONE, ZERO with ADD: the same pipeline");
        d.live.blend_copy.store(false, Relaxed);
        let asked = key(&mut d);
        assert_eq!(
            (asked.att[0].en, asked.att[0].src, asked.att[0].dst),
            (1, 1, 0)
        );
        // SRC_ALPHA, ONE_MINUS_SRC_ALPHA is no copy
        d.live.blend_copy.store(true, Relaxed);
        d.state.blend[0] = 5 << 3 | 6 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34;
        let blended = key(&mut d);
        assert_eq!(
            (blended.att[0].en, blended.att[0].src, blended.att[0].dst),
            (1, 6, 7)
        );
    }

    #[test]
    fn a_float_output_is_retyped_for_an_integer_target_or_not_written() {
        unsafe extern "C" fn none(_: *const PnVkbShader, _: u8, _: u32, _: u32) -> bool {
            false
        }
        let mut d = Draw::new();
        d.pass.ckind[0] = 2;
        let k = key(&mut d);
        assert_eq!((k.fs_variant, k.att[0].mask), (PN_VKB_FS_RETYPE, 0xf));
        d.facts.module = Some(none);
        let k = key(&mut d);
        assert_eq!((k.fs_variant, k.att[0].mask), (PN_VKB_FS_BASE, 0));
    }

    #[test]
    fn with_the_rasterizer_off_nothing_is_written() {
        let mut d = Draw::new();
        d.state.rast_discard = 1;
        d.state.color |= 1;
        let k = key(&mut d);
        assert_eq!(k.att, [PnVkbKeyBlend::default(); 8]);
        assert_eq!((k.cfmt[0], k.dfmt, k.ncolor), (37, 126, 1));
    }

    #[test]
    fn a_scratch_depth_buffer_counts_only_where_the_pass_has_none() {
        let mut d = Draw::new();
        d.pass.scratch = 124;
        assert_eq!(key(&mut d).dfmt, 126);
        d.pass.df = 0;
        assert_eq!(key(&mut d).dfmt, 124);
    }
}
