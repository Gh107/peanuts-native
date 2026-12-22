// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The image formats a translated module declares for its shader images (OpTypeImage's Image Format operand).
//!
//! A shader image declared in a format (not Unknown) is read and written in that format: Vulkan requires the view's
//! format to be the one the declaration names ("Compatibility Between SPIR-V Image Formats and Vulkan Formats"), and the
//! translator declares one for the Maxwell raw loads (SULD.B), which read the texel's bits as 32-bit words (r32ui,
//! rg32ui, rgba32ui by the load's size) whatever the texture's format. The binding record carries only the sampled class
//! (`DMSH_VK_DIM_UINT`), so the replay viewed such an image in the texture's channels of that class (RGBA8 as
//! RGBA8_UINT: one word read as four bytes, three of them 0 in .x) or not at all (no uint twin of B10G11R11): Kirby Star
//! Allies' ground decals blended into G-buffer texels read that way and stored black
//! (games/01007E3006DDA000/README.md).

use crate::{operands::instructions, words::table};

/// The most images one shader's [`PnPsoImgDecl`] holds.
pub const PN_PSO_IMG_DECL_MAX: usize = 16;

const SPIRV_MAGIC: u32 = 0x0723_0203;
const MAX_BOUND: u32 = 1 << 22;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_POINTER: u32 = 32;
const OP_VARIABLE: u32 = 59;
const OP_DECORATE: u32 = 71;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
/// OpTypeImage's Sampled operand of a storage image.
const SAMPLED_STORAGE: u32 = 2;

/// Set 0 binding to the VkFormat its declaration names. All zero is the empty table.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPsoImgDecl {
    pub binding: [u16; PN_PSO_IMG_DECL_MAX],
    pub format: [u32; PN_PSO_IMG_DECL_MAX],
    /// Entries used.
    pub n: u8,
}

/// SPIR-V ImageFormat (1..39) to VkFormat, the specification's table; 0 for Unknown and anything else.
fn vk_format(spv: u32) -> u32 {
    const T: [u8; 40] = [
        0, 109, 97, 100, 37, 38, 103, 83, 122, 76, 91, 64, 77, 16, 70, 9, 93, 78, 17, 71, 10, 108,
        96, 42, 99, 102, 82, 21, 75, 14, 107, 95, 41, 98, 68, 101, 81, 20, 74, 13,
    ];
    T.get(spv as usize).map_or(0, |&f| u32::from(f))
}

/// What the scan knows of an ID.
#[derive(Clone, Copy, Default)]
struct Id {
    /// A type's declared VkFormat (storage images, pointers to them).
    format: u32,
    /// A variable's decorations.
    binding: Option<u32>,
    other_set: bool,
}

impl PnPsoImgDecl {
    /// Collects the storage images of descriptor set 0 that declare a format. Empty for words that are no module. Images
    /// past [`PN_PSO_IMG_DECL_MAX`] are left out (viewed as if they declared none).
    fn scan(&mut self, w: &[u32]) {
        self.n = 0;
        if w.len() < 5 || w[0] != SPIRV_MAGIC || w[3] == 0 || w[3] > MAX_BOUND {
            return;
        }
        let bound = w[3];
        let Some(mut ids) = table::<Id>(bound as usize) else {
            return;
        };
        for ins in instructions(&w[5..]) {
            // Every instruction read here names an ID in its first operand.
            if ins.len() < 4 || ins[1] >= bound {
                continue;
            }
            let id = ins[1] as usize;
            match ins[0] & 0xffff {
                OP_DECORATE if ins[2] == DEC_BINDING => ids[id].binding = Some(ins[3]),
                OP_DECORATE if ins[2] == DEC_DESCRIPTOR_SET => ids[id].other_set = ins[3] != 0,
                OP_TYPE_IMAGE if ins.len() >= 9 && ins[7] == SAMPLED_STORAGE => {
                    ids[id].format = vk_format(ins[8]);
                }
                OP_TYPE_POINTER if ins[3] < bound => ids[id].format = ids[ins[3] as usize].format,
                OP_VARIABLE if ins[2] < bound => {
                    let (format, var) = (ids[id].format, ids[ins[2] as usize]);
                    let n = usize::from(self.n);
                    if let Some(binding) = var.binding
                        && format != 0
                        && !var.other_set
                        && n < PN_PSO_IMG_DECL_MAX
                    {
                        self.binding[n] = binding as u16;
                        self.format[n] = format;
                        self.n += 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn find(&self, binding: u32) -> u32 {
        let used = self.binding.iter().zip(&self.format);
        used.take(usize::from(self.n))
            .find(|&(&b, _)| u32::from(b) == binding)
            .map_or(0, |(_, &f)| f)
    }
}

/// Fills `out` with the storage images of descriptor set 0 that declare a format; returns how many (0 for words that are
/// no module).
///
/// # Safety
/// `w` must point to `nw` readable words (or be null), `out` to an initialized table apart from them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_img_decl_scan(
    w: *const u32,
    nw: usize,
    out: *mut PnPsoImgDecl,
) -> i32 {
    let words = if w.is_null() {
        &[]
    } else {
        // SAFETY: non-null, and `nw` readable words per contract.
        unsafe { std::slice::from_raw_parts(w, nw) }
    };
    // SAFETY: an initialized table of the caller's per contract.
    let out = unsafe { &mut *out };
    out.scan(words);
    i32::from(out.n)
}

/// The VkFormat the shader image at set 0 `binding` declares; 0: none.
///
/// # Safety
/// `t` must point to a readable table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_img_decl_find(t: *const PnPsoImgDecl, binding: u32) -> u32 {
    // SAFETY: readable per contract.
    unsafe { &*t }.find(binding)
}

// VkFormat values.
const R16G16_SFLOAT: u32 = 83;
const R16G16B16A16_SFLOAT: u32 = 97;
const R32_UINT: u32 = 98;
const R32_SINT: u32 = 99;
const R32_SFLOAT: u32 = 100;
const R32G32_UINT: u32 = 101;
const R32G32_SINT: u32 = 102;
const R32G32_SFLOAT: u32 = 103;
const R32G32B32A32_UINT: u32 = 107;
const R32G32B32A32_SINT: u32 = 108;

/// The integer image is kept: its declared-format view, or the class twin.
pub const PN_PSO_IMG_FLOAT_NONE: i32 = 0;
/// The floats bit-cast: exact for a formatted read, and for a raw read of 32-bit float channels.
pub const PN_PSO_IMG_FLOAT_CAST: i32 = 1;
/// A raw read of an RGBA16F texel, its halves packed into the words.
pub const PN_PSO_IMG_FLOAT_H4: i32 = 2;
/// A raw read of an RG16F texel, its halves packed into the word.
pub const PN_PSO_IMG_FLOAT_H2: i32 = 3;

/// Bytes of a 32-bit integer VkFormat the translator declares; 0 for any other.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_img_int_bytes(decl: u32) -> i32 {
    match decl {
        R32_UINT | R32_SINT => 4,
        R32G32_UINT | R32G32_SINT => 8,
        R32G32B32A32_UINT | R32G32B32A32_SINT => 16,
        _ => 0,
    }
}

/// How an integer storage image bound to a float texture is read (`PN_PSO_IMG_FLOAT_*`; `vka_draw.c` `img_retype`,
/// [`crate::img_floatize`]; igawa6/peanuts-native#489).
///
/// Without a format in the shader facts the translator declares a surface access an integer image: a raw one (SULD.B /
/// SUST.B) R32 / R32G32 / R32G32B32A32 by its size, a formatted one (SULD.D) R32G32B32A32. On the Switch a raw access
/// moves the texel's bits and a formatted one hands the shader the texel converted to 32-bit floats. This tells which
/// binding is read as a float image in the texture's own format, by the declared format `decl` (VkFormat, 0 = none
/// known), the texture's format `tex`, its texel size `tex_bytes` (0 = not a plain colour texel) and whether the declared
/// format's views are on (`decl_views`, `DM_VK_IMG_DECL`).
///
/// A raw read of any other texel (RGBA8, R11G11B10, RGB10A2, a 16-bit UNORM...) needs its bits, which only a view in the
/// declared format gives (Kirby Star Allies, Ocarina of Time, FIFA 18's image_raw32): never floatized. For a raw read the
/// size of the texel with declared-format views on, that view already gives the bits, and no shader variant is made.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_img_float_rule(
    decl: u32,
    tex: u32,
    tex_bytes: i32,
    decl_views: i32,
) -> i32 {
    let bytes = pn_pso_img_int_bytes(decl);
    if bytes == 0 || tex_bytes <= 0 || (decl_views != 0 && bytes == tex_bytes) {
        return PN_PSO_IMG_FLOAT_NONE;
    }
    match (bytes, tex) {
        // a formatted read (or a raw one of an RGBA32F texel)
        (16, _) | (8, R32G32_SFLOAT) | (4, R32_SFLOAT) => PN_PSO_IMG_FLOAT_CAST,
        (8, R16G16B16A16_SFLOAT) => PN_PSO_IMG_FLOAT_H4,
        (4, R16G16_SFLOAT) => PN_PSO_IMG_FLOAT_H2,
        _ => PN_PSO_IMG_FLOAT_NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: [u32; 5] = [SPIRV_MAGIC, 0x0001_0000, 0, 11, 0];

    fn op(op: u32, operands: &[u32]) -> Vec<u32> {
        let mut w = vec![(operands.len() as u32 + 1) << 16 | op];
        w.extend_from_slice(operands);
        w
    }

    fn module(ops: &[Vec<u32>]) -> Vec<u32> {
        [&HEAD[..], &ops.concat()].concat()
    }

    /// Three storage images, with their pointer types and variables: %8 r32ui at set 0 binding 1, %9 rgba8 at set 0
    /// binding 3, %10 r32ui at set 1 binding 2.
    fn three_images() -> Vec<Vec<u32>> {
        vec![
            op(71, &[8, 33, 1]),
            op(71, &[8, 34, 0]),
            op(71, &[9, 33, 3]),
            op(71, &[9, 34, 0]),
            op(71, &[10, 33, 2]),
            op(71, &[10, 34, 1]),
            op(22, &[1, 32]),
            op(25, &[2, 1, 1, 0, 0, 0, 2, 33]),
            op(25, &[3, 1, 1, 0, 0, 0, 2, 4]),
            op(25, &[4, 1, 1, 0, 0, 0, 2, 33]),
            op(32, &[5, 0, 2]),
            op(32, &[6, 0, 3]),
            op(32, &[7, 0, 4]),
            op(59, &[5, 8, 0]),
            op(59, &[6, 9, 0]),
            op(59, &[7, 10, 0]),
        ]
    }

    fn scan(w: &[u32]) -> PnPsoImgDecl {
        let mut t = PnPsoImgDecl {
            n: 7,
            ..Default::default()
        };
        // SAFETY: a live slice and a live table.
        let n = unsafe { pn_pso_img_decl_scan(w.as_ptr(), w.len(), &mut t) };
        assert_eq!(n, i32::from(t.n));
        t
    }

    #[test]
    fn set_0_storage_images_with_their_formats() {
        let t = scan(&module(&three_images()));
        assert_eq!(t.n, 2);
        assert_eq!(t.find(1), 98, "r32ui is VK_FORMAT_R32_UINT");
        assert_eq!(t.find(3), 37, "rgba8 is VK_FORMAT_R8G8B8A8_UNORM");
        assert_eq!(t.find(2), 0, "set 1 is left out");
        assert_eq!(t.find(1 | 1 << 16), 0, "the whole binding is compared");
    }

    #[test]
    fn sampled_unknown_and_unbound_images_are_left_out() {
        let mut ops = three_images();
        ops[7] = op(25, &[2, 1, 1, 0, 0, 0, 1, 33]);
        ops[8] = op(25, &[3, 1, 1, 0, 0, 0, 2, 0]);
        assert_eq!(scan(&module(&ops)).n, 0);
        let mut ops = three_images();
        ops.remove(0);
        assert_eq!(scan(&module(&ops)).n, 1, "a variable without a binding");
        let mut ops = three_images();
        ops.remove(1);
        assert_eq!(scan(&module(&ops)).find(1), 98, "no set declared: set 0");
    }

    #[test]
    fn images_past_the_table_are_left_out() {
        let mut ops = three_images();
        for b in 0..20 {
            ops.push(op(71, &[8, 33, 100 + b]));
            ops.push(op(59, &[5, 8, 0]));
        }
        let t = scan(&module(&ops));
        assert_eq!(usize::from(t.n), PN_PSO_IMG_DECL_MAX);
        assert_eq!((t.find(113), t.find(114)), (98, 0));
    }

    #[test]
    fn malformed_words() {
        let good = module(&three_images());
        for (at, v) in [(0, SPIRV_MAGIC + 1), (3, 0), (3, MAX_BOUND + 1)] {
            let mut w = good.clone();
            w[at] = v;
            assert_eq!(scan(&w).n, 0, "word {at} = {v:#x}");
        }
        for cut in 0..good.len() {
            let n = scan(&good[..cut]).n;
            // the first image's variable ends 8 words before the end, the second's 4
            assert_eq!(
                n,
                u8::from(cut + 8 >= good.len()) + u8::from(cut + 4 >= good.len())
            );
        }
        let mut w = good.clone();
        w[5] = 71;
        assert_eq!(scan(&w).n, 0, "a zero-length instruction ends the scan");
        let mut w = good.clone();
        w[3] = 9;
        assert_eq!(scan(&w).n, 1, "IDs past the bound are skipped");
        let mut t = PnPsoImgDecl::default();
        // SAFETY: null words are allowed.
        assert_eq!(
            unsafe { pn_pso_img_decl_scan(std::ptr::null(), 0, &mut t) },
            0
        );
    }

    #[test]
    fn spirv_formats() {
        assert_eq!((vk_format(0), vk_format(33), vk_format(4)), (0, 98, 37));
        assert_eq!(
            (vk_format(39), vk_format(40), vk_format(u32::MAX)),
            (13, 0, 0)
        );
    }

    #[test]
    fn float_rule_whatever_the_views() {
        for views in [0, 1] {
            for (decl, tex, bytes, want, what) in [
                (
                    107,
                    97,
                    8,
                    PN_PSO_IMG_FLOAT_CAST,
                    "formatted read of RGBA16F",
                ),
                (
                    108,
                    37,
                    4,
                    PN_PSO_IMG_FLOAT_CAST,
                    "formatted read (sint) of RGBA8",
                ),
                (
                    107,
                    122,
                    4,
                    PN_PSO_IMG_FLOAT_CAST,
                    "formatted read of B10G11R11",
                ),
                (107, 76, 2, PN_PSO_IMG_FLOAT_CAST, "formatted read of R16F"),
                (
                    98,
                    37,
                    4,
                    PN_PSO_IMG_FLOAT_NONE,
                    "raw R32 of RGBA8 keeps its bits",
                ),
                (
                    98,
                    122,
                    4,
                    PN_PSO_IMG_FLOAT_NONE,
                    "raw R32 of B10G11R11 keeps its bits",
                ),
                (
                    101,
                    91,
                    8,
                    PN_PSO_IMG_FLOAT_NONE,
                    "raw R32G32 of RGBA16 UNORM keeps its bits",
                ),
                (
                    98,
                    97,
                    8,
                    PN_PSO_IMG_FLOAT_NONE,
                    "raw R32 of an 8-byte RGBA16F texel",
                ),
                (
                    101,
                    83,
                    4,
                    PN_PSO_IMG_FLOAT_NONE,
                    "raw R32G32 of a 4-byte RG16F texel",
                ),
                (0, 97, 8, PN_PSO_IMG_FLOAT_NONE, "no declared format"),
                (
                    100,
                    100,
                    4,
                    PN_PSO_IMG_FLOAT_NONE,
                    "a float declared format",
                ),
                (107, 97, 0, PN_PSO_IMG_FLOAT_NONE, "no texel size"),
            ] {
                let k = pn_pso_img_float_rule(decl, tex, bytes, views);
                assert_eq!(k, want, "{what} (views {views})");
            }
        }
    }

    #[test]
    fn float_rule_gives_way_to_the_declared_formats_view() {
        for (decl, tex, bytes, want, what) in [
            (
                101,
                97,
                8,
                PN_PSO_IMG_FLOAT_H4,
                "raw R32G32 of RGBA16F: halves packed",
            ),
            (
                98,
                83,
                4,
                PN_PSO_IMG_FLOAT_H2,
                "raw R32 of RG16F: halves packed",
            ),
            (
                98,
                100,
                4,
                PN_PSO_IMG_FLOAT_CAST,
                "raw R32 of R32F: bit-cast",
            ),
            (
                101,
                103,
                8,
                PN_PSO_IMG_FLOAT_CAST,
                "raw R32G32 of RG32F: bit-cast",
            ),
            (
                107,
                109,
                16,
                PN_PSO_IMG_FLOAT_CAST,
                "R32G32B32A32 of RGBA32F: bit-cast",
            ),
            (99, 100, 4, PN_PSO_IMG_FLOAT_CAST, "R32_SINT of R32F"),
            (102, 97, 8, PN_PSO_IMG_FLOAT_H4, "R32G32_SINT of RGBA16F"),
        ] {
            assert_eq!(pn_pso_img_float_rule(decl, tex, bytes, 0), want, "{what}");
            let views = pn_pso_img_float_rule(decl, tex, bytes, 1);
            assert_eq!(views, PN_PSO_IMG_FLOAT_NONE, "{what}: the declared view");
        }
    }
}
