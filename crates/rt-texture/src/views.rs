// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN texture targets, shader dimensions and sampled view reinterpretation.
use crate::format::vk::*;

/// Vulkan format feature required by the final view and NVN sampler.
/// Min/max reduction falls back to weighted averaging without device support.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_filter_feature(
    min: u8,
    mag: u8,
    aniso: f32,
    reduction: u8,
    compare: u8,
    device_minmax: i32,
) -> u32 {
    let filtered = !matches!(min, 0 | 2) || mag == 1 || aniso > 1.0;
    if !filtered {
        return 0;
    }
    if device_minmax != 0 && matches!(reduction, 1 | 2) {
        return 0x10000;
    }
    if compare == 1 { 0 } else { 0x1000 }
}

/// Keep mip access when falling back to nearest sampling.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_nearest_min(min: u8) -> u8 {
    if min >= 2 { 2 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_target_view(target: i32, layers: u32) -> i32 {
    // VkImageViewType. One-dimensional NVN images are stored as one-row 2D images.
    match target {
        2 => 2,
        8 if layers >= 6 => 3,
        9 if layers >= 12 => 6,
        3 | 4 | 6 | 8 | 9 => 5,
        _ => 1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_dimension_view(dim: u8) -> i32 {
    // dmsh_abi_vk.h uses the low three bits for Dim and bit 3 for arrays.
    match dim & 15 {
        0 => 0,
        1 => 1,
        2 | 10 => 2,
        3 => 3,
        8 => 4,
        9 => 5,
        11 => 6,
        _ => -1,
    }
}

/// The image a buffer texture is read as through an image binding: 1 with `is2d` = 1 for rows of a 2D image, 0 for a 1D
/// one. 0: the binding is no shape a buffer can be copied into (an array, multisampled, a depth compare, 3D, a cube).
///
/// # Safety
///
/// `is2d` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_buffer_image_shape(dim: u8, is2d: *mut i32) -> i32 {
    // the shader library's dimension bits: 0 1D, 1 2D; 8 array, 16 multisampled, 32 depth compare
    let two = match dim & (7 | 8 | 16 | 32) {
        0 => 0,
        1 => 1,
        _ => return 0,
    };
    // SAFETY: as documented.
    if let Some(out) = unsafe { is2d.as_mut() } {
        *out = two;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_sampler_pin(mip: bool, min: f32, max: f32, draw: bool) -> i32 {
    if mip {
        return if min == max && (0.0..=15.0).contains(&min) && min.fract() == 0.0 {
            min as i32
        } else {
            -1
        };
    }
    // Non-mip DrawTexture samplers use nearest with a lower LOD clamp.
    // At an exact tie both levels must remain visible.
    if !draw || min.is_nan() || (0.5..31.0).contains(&min) && min.fract() == 0.5 {
        return -1;
    }
    min.clamp(0., 31.).round() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_class_twin(format: i32, class: i32, raw: bool) -> i32 {
    const TWINS: [[i32; 3]; 9] = [
        [R8_UNORM, R8_UINT, R8_SINT],
        [R8G8_UNORM, R8G8_UINT, R8G8_SINT],
        [R8G8B8A8_UNORM, R8G8B8A8_UINT, R8G8B8A8_SINT],
        [R16_SFLOAT, R16_UINT, R16_SINT],
        [R16G16_SFLOAT, R16G16_UINT, R16G16_SINT],
        [R16G16B16A16_SFLOAT, R16G16B16A16_UINT, R16G16B16A16_SINT],
        [R32_SFLOAT, R32_UINT, R32_SINT],
        [R32G32_SFLOAT, R32G32_UINT, R32G32_SINT],
        [R32G32B32A32_SFLOAT, R32G32B32A32_UINT, R32G32B32A32_SINT],
    ];
    let class = class as usize;
    for row in TWINS {
        if row.contains(&format) {
            return row.get(class).copied().unwrap_or(UNDEFINED);
        }
    }
    let pair = match format {
        R16_UNORM | R16_SNORM => [R16_UINT, R16_SINT],
        R16G16_UNORM | R16G16_SNORM => [R16G16_UINT, R16G16_SINT],
        B10G11R11_UFLOAT_PACK32
        | E5B9G9R9_UFLOAT_PACK32
        | A2B10G10R10_UNORM_PACK32
        | A2R10G10B10_UNORM_PACK32
        | B8G8R8A8_UNORM
        | B8G8R8A8_SRGB
        | R8G8B8A8_SRGB
            if raw =>
        {
            [R32_UINT, R32_SINT]
        }
        _ => return UNDEFINED,
    };
    match class {
        1 => pair[0],
        2 => pair[1],
        _ => UNDEFINED,
    }
}

#[test]
fn view_rules() {
    assert_eq!(pn_tex_target_view(8, 5), 5);
    assert_eq!(pn_tex_target_view(9, 12), 6);
    assert_eq!(pn_tex_dimension_view(0x89), 5);
    assert_eq!(pn_tex_sampler_pin(false, 1.5, 2., true), -1);
    assert_eq!(pn_tex_sampler_pin(true, 2., 2., false), 2);
    assert_eq!(pn_tex_class_twin(R16_SFLOAT, 1, false), R16_UINT);
    assert_eq!(pn_tex_class_twin(B8G8R8A8_SRGB, 2, true), R32_SINT);
    assert_eq!(pn_tex_class_twin(B8G8R8A8_SRGB, 2, false), UNDEFINED);
}

/// Channels present in a clear attachment, in RGBA order.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_channel_mask(format: i32) -> u32 {
    match format {
        R8_UNORM | R8_SNORM | R8_UINT | R8_SINT | R8_SRGB | R16_UNORM | R16_SNORM | R16_UINT
        | R16_SINT | R16_SFLOAT | R32_UINT | R32_SINT | R32_SFLOAT => 0x1,
        R8G8_UNORM | R8G8_SNORM | R8G8_UINT | R8G8_SINT | R8G8_SRGB | R16G16_UNORM
        | R16G16_SNORM | R16G16_UINT | R16G16_SINT | R16G16_SFLOAT | R32G32_UINT | R32G32_SINT
        | R32G32_SFLOAT => 0x3,
        B10G11R11_UFLOAT_PACK32 | R5G6B5_UNORM_PACK16 | B5G6R5_UNORM_PACK16 => 0x7,
        _ => 0xf,
    }
}

#[test]
fn clear_masks_cover_present_channels() {
    assert_eq!(pn_tex_channel_mask(R8_SRGB), 1);
    assert_eq!(pn_tex_channel_mask(R16G16_SFLOAT), 3);
    assert_eq!(pn_tex_channel_mask(B10G11R11_UFLOAT_PACK32), 7);
    assert_eq!(pn_tex_channel_mask(R8G8B8A8_UNORM), 15);
}

/// Avoid sampling the attached level. Return 1 for the pinned mip only,
/// 2 for the levels below the attachment, or 0 for an unchanged view.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_feedback_levels(
    base: &mut u32,
    count: &mut u32,
    attachment: u32,
    pin: i32,
) -> i32 {
    if *count < 2 || attachment < *base || attachment - *base >= *count {
        return 0;
    }
    if let Ok(offset) = u32::try_from(pin) {
        let level = base.saturating_add(offset.min(*count - 1));
        if level != attachment {
            *base = level;
            *count = 1;
            return 1;
        }
    }
    if attachment > *base {
        *count = attachment - *base;
        return 2;
    }
    0
}

#[test]
fn feedback_mips() {
    for lod in [0., 3., 15.] {
        assert_eq!(pn_tex_sampler_pin(true, lod, lod, false), lod as i32);
        assert_eq!(pn_tex_sampler_pin(false, lod, lod, false), -1);
    }
    for lod in [-1., 2.5, 16., f32::NAN] {
        assert_eq!(pn_tex_sampler_pin(true, lod, lod, false), -1);
    }
    assert_eq!(pn_tex_sampler_pin(true, 2., 3., false), -1);
    for base in 0..4u32 {
        for n in 1..7u32 {
            for att in 0..10 {
                for pin in -1..9i32 {
                    let (mut start, mut count) = (base, n);
                    let how = pn_tex_feedback_levels(&mut start, &mut count, att, pin);
                    let pinned = base + (pin as u32).min(n - 1);
                    let expected = if !(base..base + n).contains(&att) || n == 1 {
                        (0, base, n)
                    } else if pin >= 0 && pinned != att {
                        (1, pinned, 1)
                    } else if att > base {
                        (2, base, att - base)
                    } else {
                        (0, base, n)
                    };
                    assert_eq!((how, start, count), expected);
                }
            }
        }
    }
}

/// A render target can be finalized before the replay records its first draw.
/// Keep recent GPU content eligible for reuse at the same storage and shape.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_linger_keep(
    on: i32,
    memory: i32,
    owned: i32,
    refs: i32,
    lingering: i32,
    fresh: i32,
    gpu_content: i32,
    frame: u64,
    last: u64,
) -> i32 {
    let recent = fresh != 0 && gpu_content != 0 && last != 0 && frame <= last.wrapping_add(1);
    (on != 0 && memory != 0 && refs == 1 && lingering == 0 && (owned != 0 || recent)).into()
}

/// A whole 32-bit storage texel, rather than one integer channel.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_raw32_class(
    on: i32,
    storage: i32,
    want: i32,
    bytes: u32,
    width: u32,
    height: u32,
    color: i32,
) -> i32 {
    if on != 0
        && storage != 0
        && matches!(want, 1 | 2)
        && (bytes, width, height) == (4, 1, 1)
        && color != 0
    {
        want
    } else {
        0
    }
}

/// Convert NVN cubes to Vulkan faces (1), or expand a shader cube (2).
/// Already complete face ranges and invalid requests leave both outputs untouched.
/// # Safety
/// Non-null outputs must each point to a writable layer value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_cube_range(
    set: i32,
    first: u32,
    count: u32,
    cube: i32,
    shader: i32,
    compatible: i32,
    faces: u32,
    base: *mut u32,
    layers: *mut u32,
) -> i32 {
    if set == 0 || count % 6 == 0 || compatible == 0 || base.is_null() || layers.is_null() {
        return 0;
    }
    let (mode, start, len) = if cube != 0 {
        if (u64::from(first) + u64::from(count)) * 6 > u64::from(faces) {
            return 0;
        }
        (1, first * 6, count * 6)
    } else if shader != 0 && count < 6 && u64::from(first) + 6 <= u64::from(faces) {
        (2, first, 6)
    } else {
        return 0;
    };
    // SAFETY: both outputs are writable under the caller contract.
    unsafe {
        base.write(start);
        layers.write(len);
    }
    mode
}

#[test]
fn storage_views() {
    assert_eq!(pn_tex_raw32_class(1, 1, 2, 4, 1, 1, 1), 2);
    assert_eq!(pn_tex_raw32_class(1, 1, 2, 4, 4, 4, 1), 0);
    assert_eq!(pn_tex_linger_keep(1, 1, 0, 1, 0, 1, 1, 5, 4), 1);
    assert_eq!(pn_tex_linger_keep(1, 1, 0, 1, 0, 1, 1, 6, 4), 0);
    let (mut a, mut n) = (0, 0);
    // SAFETY: both output variables are writable.
    unsafe {
        assert_eq!(pn_tex_cube_range(1, 1, 2, 1, 0, 1, 18, &mut a, &mut n), 1);
        assert_eq!(
            pn_tex_cube_range(1, u32::MAX, 2, 1, 0, 1, 18, &mut a, &mut n),
            0
        );
    }
    assert_eq!((a, n), (6, 12));
}

#[test]
fn sampler_features() {
    for min in 0..=5 {
        let nearest = pn_tex_nearest_min(min);
        assert_eq!(nearest, if min < 2 { 0 } else { 2 });
        assert_eq!(pn_tex_filter_feature(nearest, 0, 1.0, 0, 0, 1), 0);
    }
    assert_eq!(pn_tex_filter_feature(0, 0, 2.0, 1, 0, 1), 0x10000);
    assert_eq!(pn_tex_filter_feature(0, 0, 2.0, 1, 0, 0), 0x1000);
    assert_eq!(pn_tex_filter_feature(0, 0, f32::NAN, 0, 0, 0), 0);
}

#[test]
fn a_buffer_texture_is_read_as_a_1d_or_2d_image() {
    let shape = |dim| {
        let mut two = -1;
        // SAFETY: a local.
        let ok = unsafe { pn_tex_buffer_image_shape(dim, &mut two) };
        (ok, two)
    };
    // the numeric class (64 signed, 128 unsigned) does not matter
    for class in [0, 64, 128] {
        assert_eq!((shape(class), shape(class | 1)), ((1, 0), (1, 1)));
        for other in [2, 3, 5, 7, 8, 9, 16, 17, 32, 33] {
            assert_eq!(shape(class | other), (0, -1), "{other}: left as it is");
        }
    }
    // SAFETY: null is allowed.
    let ok = unsafe { pn_tex_buffer_image_shape(1, std::ptr::null_mut()) };
    assert_eq!(ok, 1);
}
