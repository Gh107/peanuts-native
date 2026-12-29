// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN's sampler builders and samplers (`engine/gfx/nvn/nvn_texture.c`, which has `nvnSamplerInitialize`). Both hold the
//! parameters after 8 bytes of their own, and every getter reads them there: a sampler's are where agl hashes them to keep one
//! entry of a sampler pool per state.
//!
//! What they are in Vulkan's terms: `rt_texture::sampler`.

use crate::record::{PnNvnImpl, implementations};
use crate::state_objects::answer;
use rt_texture::sampler::PnTexSampler;
use std::ffi::{c_int, c_void};

/// `NVNsamplerBuilder` (its first 8 bytes are the device) and `NVNsampler` (a magic).
#[repr(C)]
struct Sampler {
    head: *mut c_void,
    p: PnTexSampler,
}

/// SDKs through 10 (NVN 53) reserve 0x60 bytes. agl hashes the entire
/// 0x08..0x60 span, including the tail after the parameters (#521).
/// Newer SDKs, unknown SDKs and NVN2 have only 0x30 bytes to write.
///
/// # Safety
/// `out` must provide the SDK's writable sampler storage and `builder` a
/// readable sampler builder, with initialized parameters and no overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sampler_init(
    out: *mut c_void,
    builder: *const c_void,
    sdk: c_int,
    ounce: c_int,
) {
    const { assert!(size_of::<Sampler>() == 0x30 && std::mem::offset_of!(Sampler, p) == 8) };
    let bytes = if (1..=10).contains(&sdk) && ounce == 0 {
        0x60
    } else {
        0x30
    };
    // SAFETY: byte copies also preserve integer border colours and any NaN
    // payloads. Only the parameters, never the builder's device, are copied.
    unsafe {
        let dst = out.cast::<u8>();
        dst.write_bytes(0, bytes);
        dst.copy_from_nonoverlapping(b"SMP\0".as_ptr(), 4);
        dst.add(8)
            .copy_from_nonoverlapping(builder.cast::<u8>().add(8), size_of::<PnTexSampler>());
    }
}

const NEAREST_MIPMAP_LINEAR: u8 = 4;
const LINEAR: u8 = 1;
const REPEAT: u8 = 1;
const LESS: u8 = 2;

unsafe extern "C" fn set_defaults(b: &mut Sampler) {
    // As GL's.
    b.p = PnTexSampler {
        min: NEAREST_MIPMAP_LINEAR,
        mag: LINEAR,
        wrap: [REPEAT; 3],
        compare_func: LESS,
        lod_min: -1000.0,
        lod_max: 1000.0,
        aniso: 1.0,
        ..PnTexSampler::default()
    };
}

unsafe extern "C" fn set_device(b: &mut Sampler, device: *mut c_void) {
    b.head = device;
}

unsafe extern "C" fn set_filter(b: &mut Sampler, min: c_int, mag: c_int) {
    (b.p.min, b.p.mag) = (min as u8, mag as u8);
}

unsafe extern "C" fn set_wrap(b: &mut Sampler, s: c_int, t: c_int, r: c_int) {
    b.p.wrap = [s, t, r].map(|w| w as u8);
}

unsafe extern "C" fn set_lod_clamp(b: &mut Sampler, min: f32, max: f32) {
    (b.p.lod_min, b.p.lod_max) = (min, max);
}

unsafe extern "C" fn set_lod_bias(b: &mut Sampler, bias: f32) {
    b.p.lod_bias = bias;
}

unsafe extern "C" fn set_compare(b: &mut Sampler, mode: c_int, func: c_int) {
    (b.p.compare_mode, b.p.compare_func) = (mode as u8, func as u8);
}

unsafe extern "C" fn set_border(b: &mut Sampler, color: *const [f32; 4]) {
    // SAFETY: the game gives four.
    b.p.border = unsafe { color.read_unaligned() };
}

/// The fixed border colours are chosen by number, for integer textures too: the bits of an integer 1 taken for a float would choose
/// transparent black instead of opaque black or white.
unsafe extern "C" fn set_border_int(b: &mut Sampler, color: *const [i32; 4]) {
    // SAFETY: the game gives four.
    b.p.border = unsafe { color.read_unaligned() }.map(|c| c as f32);
}

/// As [`set_border_int`].
unsafe extern "C" fn set_border_uint(b: &mut Sampler, color: *const [u32; 4]) {
    // SAFETY: the game gives four.
    b.p.border = unsafe { color.read_unaligned() }.map(|c| c as f32);
}

unsafe extern "C" fn set_anisotropy(b: &mut Sampler, most: f32) {
    b.p.aniso = most;
}

/// The least or the largest of the texels a filtered sample covers: Vulkan's sampler reduction mode.
unsafe extern "C" fn set_reduction(b: &mut Sampler, reduction: c_int) {
    b.p.reduction = reduction as u8;
}

/// Vulkan has nothing like it.
extern "C" fn set_lod_snap(_: &mut Sampler, _snap: f32) {}

/// As [`set_lod_snap`]: the default.
extern "C" fn lod_snap(_: &Sampler) -> f32 {
    0.0
}

unsafe extern "C" fn filter(s: &Sampler, min: Option<&mut c_int>, mag: Option<&mut c_int>) {
    answer(min, s.p.min.into());
    answer(mag, s.p.mag.into());
}

unsafe extern "C" fn wrap(
    s: &Sampler,
    u: Option<&mut c_int>,
    v: Option<&mut c_int>,
    w: Option<&mut c_int>,
) {
    for (to, mode) in [u, v, w].into_iter().zip(s.p.wrap) {
        answer(to, mode.into());
    }
}

/// Bayonetta 3 reads it back while it builds its samplers.
unsafe extern "C" fn lod_clamp(s: &Sampler, min: Option<&mut f32>, max: Option<&mut f32>) {
    answer(min, s.p.lod_min);
    answer(max, s.p.lod_max);
}

unsafe extern "C" fn lod_bias(s: &Sampler) -> f32 {
    s.p.lod_bias
}

/// Digimon Story Time Stranger reads the whole builder back (about 6,100 calls before its first scene), and used what an answer
/// left out: it stopped at main+0xbc13f0 on address 0.
unsafe extern "C" fn compare_state(
    s: &Sampler,
    mode: Option<&mut c_int>,
    func: Option<&mut c_int>,
) {
    answer(mode, s.p.compare_mode.into());
    answer(func, s.p.compare_func.into());
}

unsafe extern "C" fn border(s: &Sampler, to: *mut [f32; 4]) {
    // SAFETY: the game has room for four.
    unsafe { to.write_unaligned(s.p.border) };
}

/// As numbers, as they were set.
unsafe extern "C" fn border_int(s: &Sampler, to: *mut [i32; 4]) {
    // SAFETY: the game has room for four.
    unsafe { to.write_unaligned(s.p.border.map(|c| c as i32)) };
}

/// As [`border_int`].
unsafe extern "C" fn border_uint(s: &Sampler, to: *mut [u32; 4]) {
    // SAFETY: the game has room for four.
    unsafe { to.write_unaligned(s.p.border.map(|c| c as u32)) };
}

unsafe extern "C" fn anisotropy(s: &Sampler) -> f32 {
    s.p.aniso
}

unsafe extern "C" fn reduction(s: &Sampler) -> c_int {
    s.p.reduction.into()
}

unsafe extern "C" fn finalize(s: &mut Sampler) {
    // SAFETY: the magic is its first 4 bytes.
    unsafe { (&raw mut s.head).cast::<u32>().write(0) };
}

/// Whether two have the same state: games ask to keep one entry of a sampler pool for each.
unsafe extern "C" fn same(a: &Sampler, b: &Sampler) -> u8 {
    let modes = |p: &PnTexSampler| {
        let [u, v, w] = p.wrap;
        let compare = [p.compare_mode, p.compare_func];
        ([p.min, p.mag, u, v, w, p.reduction], compare)
    };
    let numbers = |p: &PnTexSampler| [p.lod_min, p.lod_max, p.lod_bias, p.aniso];
    let border = |p: &PnTexSampler| p.border.map(f32::to_bits);
    let (a, b) = (&a.p, &b.p);
    (modes(a) == modes(b) && numbers(a) == numbers(b) && border(a) == border(b)).into()
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnSamplerBuilderSetDefaults" => set_defaults,
    c"nvnSamplerBuilderSetDevice" => set_device,
    c"nvnSamplerBuilderSetMinMagFilter" => set_filter,
    c"nvnSamplerBuilderSetWrapMode" => set_wrap,
    c"nvnSamplerBuilderSetLodClamp" => set_lod_clamp,
    c"nvnSamplerBuilderSetLodBias" => set_lod_bias,
    c"nvnSamplerBuilderSetCompare" => set_compare,
    c"nvnSamplerBuilderSetBorderColor" => set_border,
    c"nvnSamplerBuilderSetBorderColori" => set_border_int,
    c"nvnSamplerBuilderSetBorderColorui" => set_border_uint,
    c"nvnSamplerBuilderSetMaxAnisotropy" => set_anisotropy,
    c"nvnSamplerBuilderSetReductionFilter" => set_reduction,
    c"nvnSamplerBuilderSetLodSnap" => set_lod_snap,
    c"nvnSamplerBuilderGetMinMagFilter" => filter,
    c"nvnSamplerBuilderGetWrapMode" => wrap,
    c"nvnSamplerBuilderGetLodClamp" => lod_clamp,
    c"nvnSamplerBuilderGetLodBias" => lod_bias,
    c"nvnSamplerBuilderGetCompare" => compare_state,
    c"nvnSamplerBuilderGetBorderColor" => border,
    c"nvnSamplerBuilderGetBorderColori" => border_int,
    c"nvnSamplerBuilderGetBorderColorui" => border_uint,
    c"nvnSamplerBuilderGetMaxAnisotropy" => anisotropy,
    c"nvnSamplerBuilderGetReductionFilter" => reduction,
    c"nvnSamplerBuilderGetLodSnap" => lod_snap,
    c"nvnSamplerFinalize" => finalize,
    c"nvnSamplerGetMinMagFilter" => filter,
    c"nvnSamplerGetWrapMode" => wrap,
    c"nvnSamplerGetLodClamp" => lod_clamp,
    c"nvnSamplerGetLodBias" => lod_bias,
    c"nvnSamplerGetCompare" => compare_state,
    c"nvnSamplerGetBorderColor" => border,
    c"nvnSamplerGetMaxAnisotropy" => anisotropy,
    c"nvnSamplerGetReductionFilter" => reduction,
    c"nvnSamplerCompare" => same,
};

#[test]
fn sampler_clears_exactly_the_sdk_hash_span() {
    let builder = std::array::from_fn::<_, 48, _>(|i| i as u8 + 1);
    for (sdk, ounce, end) in [
        (0, 0, 48),
        (1, 0, 96),
        (10, 0, 96),
        (11, 0, 48),
        (10, 1, 48),
    ] {
        let mut out = [0xaa_u8; 104];
        // SAFETY: independent arrays, with space for either SDK and a canary.
        unsafe {
            pn_nvn_sampler_init(out.as_mut_ptr().cast(), builder.as_ptr().cast(), sdk, ounce)
        };
        assert_eq!(&out[..8], b"SMP\0\0\0\0\0");
        assert_eq!(&out[8..48], &builder[8..]);
        assert!(out[48..end].iter().all(|&b| b == 0));
        assert!(out[end..].iter().all(|&b| b == 0xaa));
    }
}
