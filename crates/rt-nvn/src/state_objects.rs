// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN's state objects: blend, colour, channel mask, multisample, polygon and depth-stencil state, vertex attributes and streams
//! (`engine/gfx/nvn/nvn_record.c`).
//!
//! Each is packed into the few bytes the game gives for it, and a bind records those bytes (`record::binds`). The replay reads
//! them with the C bit fields of the same layout (`nvn_obj.h` `blend_st` to `vs_st`), which `tests/old_c/record` holds this to.
//!
//! The getters are there for games that read their state back: Monster Hunter Rise its stream states when it builds a draw (about
//! 24,000 calls in its character creation), Pokémon Legends: Z-A (Trinity, SDK 19) all of them when it builds its pipeline
//! states. The stub returned whatever was left in x0 (the object's address), so a blend enable read back as true.

use crate::record::{PnNvnImpl, implementations, on};
use rt_config::log::log;
use std::ffi::c_int;

/// An object of one word, with fields in its bits.
trait Word: Copy {
    fn bits(self) -> u64;
    fn of(bits: u64) -> Self;
}

impl Word for u32 {
    fn bits(self) -> u64 {
        self.into()
    }

    fn of(bits: u64) -> Self {
        bits as u32
    }
}

impl Word for u64 {
    fn bits(self) -> u64 {
        self
    }

    fn of(bits: u64) -> Self {
        bits
    }
}

/// `LEN` bits from bit `AT` on.
struct Field<const AT: u32, const LEN: u32>;

impl<const AT: u32, const LEN: u32> Field<AT, LEN> {
    const MASK: u64 = (1 << LEN) - 1;

    const fn bits(value: c_int) -> u64 {
        (value as u64 & Self::MASK) << AT
    }

    fn set(word: &mut impl Word, value: c_int) {
        *word = Word::of(word.bits() & !(Self::MASK << AT) | Self::bits(value));
    }

    fn get(word: &impl Word) -> c_int {
        (word.bits() >> AT & Self::MASK) as c_int
    }
}

/// Writes an answer where the game wants one.
pub(crate) fn answer<T>(to: Option<&mut T>, value: T) {
    if let Some(to) = to {
        *to = value;
    }
}

/// `NVNblendState`.
mod blend {
    use super::*;

    type State = u64;
    type Target = Field<0, 3>;
    type SrcRgb = Field<3, 7>;
    type DstRgb = Field<10, 7>;
    type SrcA = Field<17, 7>;
    type DstA = Field<24, 7>;
    type EquationRgb = Field<31, 3>;
    type EquationA = Field<34, 3>;
    /// An advanced mode (`NV_blend_equation_advanced`), 0 for none: the hardware then ignores the blend functions. The replay
    /// blends the Porter-Duff modes with the fixed functions they amount to (`vka_draw.c` `adv_blend`); multiply, screen,
    /// overlay and the rest have none. Luigi's Mansion 3 sets 0 on every blend state; Mario vs. Donkey Kong 1.0.1 sets
    /// `SRC_OVER` (8) on one state in its levels.
    type Advanced = Field<37, 6>;
    /// `SetAdvancedPremultipliedSrc(false)`.
    type NotPremultiplied = Field<43, 1>;
    type Overlap = Field<44, 2>;

    const ZERO: c_int = 1;
    const ONE: c_int = 2;
    const ADD: c_int = 1;
    /// `NVN_BLEND_ADVANCED_MODE_HSL_LUMINOSITY`, the last one.
    const LAST_ADVANCED: c_int = 0x32;

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = SrcRgb::bits(ONE)
            | DstRgb::bits(ZERO)
            | SrcA::bits(ONE)
            | DstA::bits(ZERO)
            | EquationRgb::bits(ADD)
            | EquationA::bits(ADD);
    }

    pub unsafe extern "C" fn set_target(s: &mut State, target: c_int) {
        Target::set(s, target);
    }

    pub unsafe extern "C" fn set_func(
        s: &mut State,
        src_rgb: c_int,
        dst_rgb: c_int,
        src_a: c_int,
        dst_a: c_int,
    ) {
        SrcRgb::set(s, src_rgb);
        DstRgb::set(s, dst_rgb);
        SrcA::set(s, src_a);
        DstA::set(s, dst_a);
    }

    pub unsafe extern "C" fn set_equation(s: &mut State, rgb: c_int, a: c_int) {
        EquationRgb::set(s, rgb);
        EquationA::set(s, a);
    }

    pub unsafe extern "C" fn set_advanced_mode(s: &mut State, mode: c_int) {
        let known = (0..=LAST_ADVANCED).contains(&mode);
        Advanced::set(s, if known { mode } else { 0 });
    }

    pub unsafe extern "C" fn set_advanced_premultiplied_src(s: &mut State, premultiplied: u32) {
        NotPremultiplied::set(s, (!on(premultiplied)).into());
    }

    pub unsafe extern "C" fn set_advanced_overlap(s: &mut State, overlap: c_int) {
        Overlap::set(s, overlap);
    }

    pub unsafe extern "C" fn get_target(s: &State) -> c_int {
        Target::get(s)
    }

    pub unsafe extern "C" fn get_func(
        s: &State,
        src_rgb: Option<&mut c_int>,
        dst_rgb: Option<&mut c_int>,
        src_a: Option<&mut c_int>,
        dst_a: Option<&mut c_int>,
    ) {
        answer(src_rgb, SrcRgb::get(s));
        answer(dst_rgb, DstRgb::get(s));
        answer(src_a, SrcA::get(s));
        answer(dst_a, DstA::get(s));
    }

    pub unsafe extern "C" fn get_equation(
        s: &State,
        rgb: Option<&mut c_int>,
        a: Option<&mut c_int>,
    ) {
        answer(rgb, EquationRgb::get(s));
        answer(a, EquationA::get(s));
    }

    pub unsafe extern "C" fn get_advanced_mode(s: &State) -> c_int {
        Advanced::get(s)
    }

    pub unsafe extern "C" fn get_advanced_premultiplied_src(s: &State) -> u8 {
        (NotPremultiplied::get(s) == 0).into()
    }

    pub unsafe extern "C" fn get_advanced_overlap(s: &State) -> c_int {
        Overlap::get(s)
    }
}

/// `NVNcolorState`.
mod color {
    use super::*;

    type State = u32;
    /// A bit for each target.
    type BlendEnable = Field<0, 8>;
    type LogicOp = Field<8, 4>;
    type AlphaTest = Field<12, 4>;

    const COPY: c_int = 3;
    const ALWAYS: c_int = 8;

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = (LogicOp::bits(COPY) | AlphaTest::bits(ALWAYS)) as u32;
    }

    pub unsafe extern "C" fn set_blend_enable(s: &mut State, target: c_int, enable: u32) {
        if (0..8).contains(&target) {
            let bit = 1 << target;
            let others = BlendEnable::get(s) & !bit;
            BlendEnable::set(s, if on(enable) { others | bit } else { others });
        }
    }

    pub unsafe extern "C" fn set_logic_op(s: &mut State, op: c_int) {
        LogicOp::set(s, op);
    }

    pub unsafe extern "C" fn set_alpha_test(s: &mut State, func: c_int) {
        AlphaTest::set(s, func);
    }

    pub unsafe extern "C" fn get_blend_enable(s: &State, target: c_int) -> u8 {
        ((0..8).contains(&target) && BlendEnable::get(s) >> target & 1 != 0).into()
    }

    pub unsafe extern "C" fn get_logic_op(s: &State) -> c_int {
        LogicOp::get(s)
    }

    pub unsafe extern "C" fn get_alpha_test(s: &State) -> c_int {
        AlphaTest::get(s)
    }
}

/// `NVNchannelMaskState`: 4 bits for each target (r, g, b, a), set: written.
mod channel_mask {
    use super::*;

    pub unsafe extern "C" fn set_defaults(s: &mut u32) {
        *s = u32::MAX;
    }

    pub unsafe extern "C" fn set(s: &mut u32, target: c_int, r: u32, g: u32, b: u32, a: u32) {
        if (0..8).contains(&target) {
            let bits = [a, b, g, r].into_iter();
            let mask = bits.fold(0, |m, c| m << 1 | u32::from(on(c)));
            *s = *s & !(0xf << (4 * target)) | mask << (4 * target);
        }
    }

    pub unsafe extern "C" fn get(
        s: &u32,
        target: c_int,
        r: Option<&mut u8>,
        g: Option<&mut u8>,
        b: Option<&mut u8>,
        a: Option<&mut u8>,
    ) {
        let mask = if (0..8).contains(&target) {
            *s >> (4 * target)
        } else {
            0
        };
        for (i, to) in [r, g, b, a].into_iter().enumerate() {
            answer(to, (mask >> i & 1) as u8);
        }
    }
}

/// `NVNmultisampleState`. The replay uses the samples, the enable and alpha to coverage; the rest is only kept.
mod multisample {
    use super::*;

    #[repr(C)]
    #[derive(Default)]
    pub struct State {
        enable: u8,
        samples: u8,
        alpha_to_coverage: u8,
        alpha_to_coverage_dither: u8,
        raster_samples: u8,
        coverage_modulation: u8,
        coverage_to_color: u8,
        coverage_to_color_output: u8,
        sample_locations: u8,
        sample_locations_grid: u8,
    }

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = State {
            enable: 1,
            ..State::default()
        };
    }

    /// A setter of an `NVNboolean` and its getter.
    macro_rules! boolean {
        ($set:ident, $get:ident, $field:ident) => {
            pub unsafe extern "C" fn $set(s: &mut State, enable: u32) {
                s.$field = on(enable).into();
            }

            pub unsafe extern "C" fn $get(s: &State) -> u8 {
                s.$field
            }
        };
    }

    /// A setter of a number and its getter.
    macro_rules! number {
        ($set:ident, $get:ident, $field:ident) => {
            pub unsafe extern "C" fn $set(s: &mut State, value: c_int) {
                s.$field = value as u8;
            }

            pub unsafe extern "C" fn $get(s: &State) -> c_int {
                s.$field.into()
            }
        };
    }

    boolean!(set_enable, get_enable, enable);
    boolean!(
        set_alpha_to_coverage,
        get_alpha_to_coverage,
        alpha_to_coverage
    );
    boolean!(
        set_alpha_to_coverage_dither,
        get_alpha_to_coverage_dither,
        alpha_to_coverage_dither
    );
    boolean!(
        set_coverage_to_color,
        get_coverage_to_color,
        coverage_to_color
    );
    boolean!(set_sample_locations, get_sample_locations, sample_locations);
    boolean!(
        set_sample_locations_grid,
        get_sample_locations_grid,
        sample_locations_grid
    );
    number!(set_samples, get_samples, samples);
    number!(set_raster_samples, get_raster_samples, raster_samples);
    number!(
        set_coverage_modulation,
        get_coverage_modulation,
        coverage_modulation
    );
    number!(
        set_coverage_to_color_output,
        get_coverage_to_color_output,
        coverage_to_color_output
    );

    /// The locations themselves are not kept.
    pub extern "C" fn set_locations(_: &mut State, _first: c_int, _n: c_int, _v: *const f32) {}
}

/// `NVNpolygonState`.
mod polygon {
    use super::*;

    type State = u32;
    type Cull = Field<0, 2>;
    type Front = Field<2, 1>;
    type Mode = Field<3, 2>;
    type OffsetEnables = Field<5, 3>;

    const COUNTERCLOCKWISE: c_int = 1;
    const FILL: c_int = 2;

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = (Front::bits(COUNTERCLOCKWISE) | Mode::bits(FILL)) as u32;
    }

    pub unsafe extern "C" fn set_cull_face(s: &mut State, face: c_int) {
        Cull::set(s, face);
    }

    pub unsafe extern "C" fn set_front_face(s: &mut State, front: c_int) {
        Front::set(s, front);
    }

    pub unsafe extern "C" fn set_mode(s: &mut State, mode: c_int) {
        Mode::set(s, mode);
    }

    pub unsafe extern "C" fn set_offset_enables(s: &mut State, enables: c_int) {
        OffsetEnables::set(s, enables);
    }

    pub unsafe extern "C" fn get_cull_face(s: &State) -> c_int {
        Cull::get(s)
    }

    pub unsafe extern "C" fn get_front_face(s: &State) -> c_int {
        Front::get(s)
    }

    pub unsafe extern "C" fn get_mode(s: &State) -> c_int {
        Mode::get(s)
    }

    pub unsafe extern "C" fn get_offset_enables(s: &State) -> c_int {
        OffsetEnables::get(s)
    }
}

/// `NVNdepthStencilState`.
mod depth_stencil {
    use super::*;

    type State = u64;
    type DepthTest = Field<0, 1>;
    type DepthWrite = Field<1, 1>;
    type DepthFunc = Field<2, 4>;
    type StencilTest = Field<6, 1>;
    type FuncFront = Field<7, 4>;
    type FuncBack = Field<11, 4>;
    type FailFront = Field<15, 4>;
    type DepthFailFront = Field<19, 4>;
    type PassFront = Field<23, 4>;
    type FailBack = Field<27, 4>;
    type DepthFailBack = Field<31, 4>;
    type PassBack = Field<35, 4>;

    const LESS: c_int = 2;
    const ALWAYS: c_int = 8;
    const KEEP: c_int = 1;
    const FRONT: c_int = 1;
    const BACK: c_int = 2;

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = DepthWrite::bits(1)
            | DepthFunc::bits(LESS)
            | FuncFront::bits(ALWAYS)
            | FuncBack::bits(ALWAYS)
            | FailFront::bits(KEEP)
            | DepthFailFront::bits(KEEP)
            | PassFront::bits(KEEP)
            | FailBack::bits(KEEP)
            | DepthFailBack::bits(KEEP)
            | PassBack::bits(KEEP);
    }

    pub unsafe extern "C" fn set_depth_test(s: &mut State, enable: u32) {
        DepthTest::set(s, on(enable).into());
    }

    pub unsafe extern "C" fn set_depth_write(s: &mut State, enable: u32) {
        DepthWrite::set(s, on(enable).into());
    }

    pub unsafe extern "C" fn set_depth_func(s: &mut State, func: c_int) {
        DepthFunc::set(s, func);
    }

    pub unsafe extern "C" fn set_stencil_test(s: &mut State, enable: u32) {
        StencilTest::set(s, on(enable).into());
    }

    pub unsafe extern "C" fn set_stencil_func(s: &mut State, faces: c_int, func: c_int) {
        if faces & FRONT != 0 {
            FuncFront::set(s, func);
        }
        if faces & BACK != 0 {
            FuncBack::set(s, func);
        }
    }

    pub unsafe extern "C" fn set_stencil_op(
        s: &mut State,
        faces: c_int,
        fail: c_int,
        depth_fail: c_int,
        pass: c_int,
    ) {
        if faces & FRONT != 0 {
            FailFront::set(s, fail);
            DepthFailFront::set(s, depth_fail);
            PassFront::set(s, pass);
        }
        if faces & BACK != 0 {
            FailBack::set(s, fail);
            DepthFailBack::set(s, depth_fail);
            PassBack::set(s, pass);
        }
    }

    pub unsafe extern "C" fn get_depth_test(s: &State) -> u8 {
        DepthTest::get(s) as u8
    }

    pub unsafe extern "C" fn get_depth_write(s: &State) -> u8 {
        DepthWrite::get(s) as u8
    }

    pub unsafe extern "C" fn get_depth_func(s: &State) -> c_int {
        DepthFunc::get(s)
    }

    pub unsafe extern "C" fn get_stencil_test(s: &State) -> u8 {
        StencilTest::get(s) as u8
    }

    pub unsafe extern "C" fn get_stencil_func(s: &State, face: c_int) -> c_int {
        if face == BACK {
            FuncBack::get(s)
        } else {
            FuncFront::get(s)
        }
    }

    pub unsafe extern "C" fn get_stencil_op(
        s: &State,
        face: c_int,
        fail: Option<&mut c_int>,
        depth_fail: Option<&mut c_int>,
        pass: Option<&mut c_int>,
    ) {
        let ops = if face == BACK {
            [FailBack::get(s), DepthFailBack::get(s), PassBack::get(s)]
        } else {
            [FailFront::get(s), DepthFailFront::get(s), PassFront::get(s)]
        };
        for (to, op) in [fail, depth_fail, pass].into_iter().zip(ops) {
            answer(to, op);
        }
    }
}

/// `NVNvertexAttribState`.
mod attribute {
    use super::*;

    type State = u32;
    type Format = Field<0, 8>;
    type Offset = Field<8, 19>;
    type Stream = Field<27, 5>;

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        *s = 0;
    }

    pub unsafe extern "C" fn set_format(s: &mut State, format: c_int, offset: i64) {
        if !(0..1 << 19).contains(&offset) {
            log(format_args!(
                "[RED] vertex attribute offset {offset} exceeds the packed range"
            ));
        }
        Format::set(s, format);
        Offset::set(s, offset as c_int);
    }

    pub unsafe extern "C" fn set_stream(s: &mut State, stream: c_int) {
        Stream::set(s, stream);
    }

    pub unsafe extern "C" fn get_format(
        s: &State,
        format: Option<&mut c_int>,
        offset: Option<&mut i64>,
    ) {
        answer(format, Format::get(s));
        answer(offset, Offset::get(s).into());
    }

    pub unsafe extern "C" fn get_stream(s: &State) -> c_int {
        Stream::get(s)
    }
}

/// `NVNvertexStreamState`.
mod stream {
    use super::*;

    #[repr(C)]
    pub struct State {
        stride: u32,
        divisor: u32,
    }

    pub unsafe extern "C" fn set_defaults(s: &mut State) {
        (s.stride, s.divisor) = (0, 0);
    }

    pub unsafe extern "C" fn set_stride(s: &mut State, stride: i64) {
        s.stride = stride as u32;
    }

    pub unsafe extern "C" fn set_divisor(s: &mut State, divisor: c_int) {
        s.divisor = divisor as u32;
    }

    pub unsafe extern "C" fn get_stride(s: &State) -> i64 {
        s.stride.into()
    }

    pub unsafe extern "C" fn get_divisor(s: &State) -> c_int {
        s.divisor as c_int
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnBlendStateSetDefaults" => blend::set_defaults,
    c"nvnBlendStateSetBlendTarget" => blend::set_target,
    c"nvnBlendStateSetBlendFunc" => blend::set_func,
    c"nvnBlendStateSetBlendEquation" => blend::set_equation,
    c"nvnBlendStateSetAdvancedMode" => blend::set_advanced_mode,
    c"nvnBlendStateSetAdvancedPremultipliedSrc" => blend::set_advanced_premultiplied_src,
    c"nvnBlendStateSetAdvancedOverlap" => blend::set_advanced_overlap,
    c"nvnBlendStateGetBlendTarget" => blend::get_target,
    c"nvnBlendStateGetBlendFunc" => blend::get_func,
    c"nvnBlendStateGetBlendEquation" => blend::get_equation,
    c"nvnBlendStateGetAdvancedMode" => blend::get_advanced_mode,
    c"nvnBlendStateGetAdvancedPremultipliedSrc" => blend::get_advanced_premultiplied_src,
    c"nvnBlendStateGetAdvancedOverlap" => blend::get_advanced_overlap,
    c"nvnColorStateSetDefaults" => color::set_defaults,
    c"nvnColorStateSetBlendEnable" => color::set_blend_enable,
    c"nvnColorStateSetLogicOp" => color::set_logic_op,
    c"nvnColorStateSetAlphaTest" => color::set_alpha_test,
    c"nvnColorStateGetBlendEnable" => color::get_blend_enable,
    c"nvnColorStateGetLogicOp" => color::get_logic_op,
    c"nvnColorStateGetAlphaTest" => color::get_alpha_test,
    c"nvnChannelMaskStateSetDefaults" => channel_mask::set_defaults,
    c"nvnChannelMaskStateSetChannelMask" => channel_mask::set,
    c"nvnChannelMaskStateGetChannelMask" => channel_mask::get,
    c"nvnMultisampleStateSetDefaults" => multisample::set_defaults,
    c"nvnMultisampleStateSetMultisampleEnable" => multisample::set_enable,
    c"nvnMultisampleStateSetSamples" => multisample::set_samples,
    c"nvnMultisampleStateSetAlphaToCoverageEnable" => multisample::set_alpha_to_coverage,
    c"nvnMultisampleStateSetAlphaToCoverageDither" => multisample::set_alpha_to_coverage_dither,
    c"nvnMultisampleStateSetRasterSamples" => multisample::set_raster_samples,
    c"nvnMultisampleStateSetCoverageModulationMode" => multisample::set_coverage_modulation,
    c"nvnMultisampleStateSetCoverageToColorEnable" => multisample::set_coverage_to_color,
    c"nvnMultisampleStateSetCoverageToColorOutput" => multisample::set_coverage_to_color_output,
    c"nvnMultisampleStateSetSampleLocationsEnable" => multisample::set_sample_locations,
    c"nvnMultisampleStateSetSampleLocationsGridEnable" => multisample::set_sample_locations_grid,
    c"nvnMultisampleStateSetSampleLocations" => multisample::set_locations,
    c"nvnMultisampleStateGetMultisampleEnable" => multisample::get_enable,
    c"nvnMultisampleStateGetSamples" => multisample::get_samples,
    c"nvnMultisampleStateGetAlphaToCoverageEnable" => multisample::get_alpha_to_coverage,
    c"nvnMultisampleStateGetAlphaToCoverageDither" => multisample::get_alpha_to_coverage_dither,
    c"nvnMultisampleStateGetRasterSamples" => multisample::get_raster_samples,
    c"nvnMultisampleStateGetCoverageModulationMode" => multisample::get_coverage_modulation,
    c"nvnMultisampleStateGetCoverageToColorEnable" => multisample::get_coverage_to_color,
    c"nvnMultisampleStateGetCoverageToColorOutput" => multisample::get_coverage_to_color_output,
    c"nvnMultisampleStateGetSampleLocationsEnable" => multisample::get_sample_locations,
    c"nvnMultisampleStateGetSampleLocationsGridEnable" => multisample::get_sample_locations_grid,
    c"nvnPolygonStateSetDefaults" => polygon::set_defaults,
    c"nvnPolygonStateSetCullFace" => polygon::set_cull_face,
    c"nvnPolygonStateSetFrontFace" => polygon::set_front_face,
    c"nvnPolygonStateSetPolygonMode" => polygon::set_mode,
    c"nvnPolygonStateSetPolygonOffsetEnables" => polygon::set_offset_enables,
    c"nvnPolygonStateGetCullFace" => polygon::get_cull_face,
    c"nvnPolygonStateGetFrontFace" => polygon::get_front_face,
    c"nvnPolygonStateGetPolygonMode" => polygon::get_mode,
    c"nvnPolygonStateGetPolygonOffsetEnables" => polygon::get_offset_enables,
    c"nvnDepthStencilStateSetDefaults" => depth_stencil::set_defaults,
    c"nvnDepthStencilStateSetDepthTestEnable" => depth_stencil::set_depth_test,
    c"nvnDepthStencilStateSetDepthWriteEnable" => depth_stencil::set_depth_write,
    c"nvnDepthStencilStateSetDepthFunc" => depth_stencil::set_depth_func,
    c"nvnDepthStencilStateSetStencilTestEnable" => depth_stencil::set_stencil_test,
    c"nvnDepthStencilStateSetStencilFunc" => depth_stencil::set_stencil_func,
    c"nvnDepthStencilStateSetStencilOp" => depth_stencil::set_stencil_op,
    c"nvnDepthStencilStateGetDepthTestEnable" => depth_stencil::get_depth_test,
    c"nvnDepthStencilStateGetDepthWriteEnable" => depth_stencil::get_depth_write,
    c"nvnDepthStencilStateGetDepthFunc" => depth_stencil::get_depth_func,
    c"nvnDepthStencilStateGetStencilTestEnable" => depth_stencil::get_stencil_test,
    c"nvnDepthStencilStateGetStencilFunc" => depth_stencil::get_stencil_func,
    c"nvnDepthStencilStateGetStencilOp" => depth_stencil::get_stencil_op,
    c"nvnVertexAttribStateSetDefaults" => attribute::set_defaults,
    c"nvnVertexAttribStateSetFormat" => attribute::set_format,
    c"nvnVertexAttribStateSetStreamIndex" => attribute::set_stream,
    c"nvnVertexAttribStateGetFormat" => attribute::get_format,
    c"nvnVertexAttribStateGetStreamIndex" => attribute::get_stream,
    c"nvnVertexStreamStateSetDefaults" => stream::set_defaults,
    c"nvnVertexStreamStateSetStride" => stream::set_stride,
    c"nvnVertexStreamStateSetDivisor" => stream::set_divisor,
    c"nvnVertexStreamStateGetStride" => stream::get_stride,
    c"nvnVertexStreamStateGetDivisor" => stream::get_divisor,
};
