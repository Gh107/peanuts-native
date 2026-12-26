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

/// The shape and numeric class (`DMSH_VK_DIM_*`) of the zero placeholder a texture pool slot takes while its texture has no
/// image (evicted, or not made yet): `target` and `format` (NVN) are the registration's, `layers` its view's (0: the
/// texture's own, `depth`). 0: none for a storage image (`storage`: shaders may write it, and the placeholders are shared)
/// or a multisampled one. When its slot named an image that is gone, it takes zeros of its own (`rt-vk-backend`
/// `texture/rest.rs`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_pool_placeholder_dim(
    storage: bool,
    target: i32,
    format: i32,
    layers: u32,
    depth: u32,
) -> u8 {
    const ARRAY: u8 = 8;
    const SINT: u8 = 64;
    const UINT: u8 = 128;
    // NVN_TEXTURE_TARGET_2D_MULTISAMPLE and its array
    if storage || matches!(target, 5 | 6) {
        return 0;
    }
    let layers = if layers != 0 { layers } else { depth };
    let shape = match pn_tex_target_view(target, layers) {
        2 => 2,
        3 => 3,
        5 => 1 | ARRAY,
        6 => 3 | ARRAY,
        _ => 1,
    };
    shape
        | match crate::format::nvn_vk(format).1 {
            1 => UINT,
            2 => SINT,
            _ => 0,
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

/// An NVN sampler's LOD range in Vulkan's terms. Maxwell clamps with `max(min, min(max, lod))`: the minimum wins over a
/// maximum below it and a NaN minimum counts as 0. Vulkan takes only an ordered range.
pub fn lod_range(min: f32, max: f32) -> (f32, f32) {
    let min = if min.is_nan() { 0.0 } else { min };
    (min, if max < min || max.is_nan() { min } else { max })
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_sampler_pin(mip: bool, min: f32, max: f32, draw: bool) -> i32 {
    if mip {
        let (min, max) = lod_range(min, max);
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

/// The format a shader binding of another numeric class views a texture in. `raw32` is `pn_tex_raw32_class`'s answer and `twin`
/// `pn_tex_class_twin`'s: a raw storage load reads the whole texel even when a per-channel twin exists. UNDEFINED rejects the
/// binding: a depth or stencil image (`kind` over 2), or no twin.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_reinterpret_format(kind: u8, raw32: i32, twin: i32) -> i32 {
    match (kind, raw32) {
        (3.., _) => UNDEFINED,
        (_, 1) => R32_UINT,
        (_, 2) => R32_SINT,
        _ => twin,
    }
}

#[test]
fn storage_raw32_precedes_the_channel_twin() {
    let resolve = |vk, want, raw_views, storage: bool, color: bool, on: bool, kind| {
        let raw32 = pn_tex_raw32_class(on.into(), storage.into(), want, 4, 1, 1, color.into());
        pn_tex_reinterpret_format(kind, raw32, pn_tex_class_twin(vk, want, raw_views))
    };
    let rgba = R8G8B8A8_UNORM;
    assert_eq!(resolve(rgba, 1, false, true, true, true, 0), R32_UINT);
    assert_eq!(resolve(rgba, 2, false, true, true, true, 0), R32_SINT);
    assert_eq!(resolve(rgba, 1, false, false, true, true, 0), R8G8B8A8_UINT);
    assert_eq!(resolve(rgba, 1, false, true, false, true, 0), R8G8B8A8_UINT);
    assert_eq!(resolve(rgba, 1, false, true, true, false, 0), R8G8B8A8_UINT);
    let bgra = B8G8R8A8_SRGB;
    assert_eq!(resolve(bgra, 2, false, false, true, false, 0), UNDEFINED);
    assert_eq!(resolve(bgra, 2, true, false, true, false, 0), R32_SINT);
    assert_eq!(resolve(bgra, 2, true, true, true, true, 3), UNDEFINED);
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
fn a_slot_without_an_image_takes_a_placeholder_of_its_shape() {
    // NVN_FORMAT_RGBA8, _RGBA8UI, _RGBA8I and a depth format
    let (rgba8, rgba8ui, rgba8i, d16) = (0x25, 0x27, 0x28, 0x32);
    let dim =
        |target, format, layers| pn_tex_pool_placeholder_dim(false, target, format, layers, 1);
    for (target, layers, view) in [(1, 1, 1), (2, 8, 2), (4, 4, 5), (8, 6, 3), (9, 12, 6)] {
        assert_eq!(pn_tex_dimension_view(dim(target, rgba8, layers)), view);
        assert_eq!(pn_tex_target_view(target, layers), view);
    }
    assert_eq!(dim(1, rgba8ui, 1), 1 | 128);
    assert_eq!(dim(1, rgba8i, 1), 1 | 64);
    assert_eq!(dim(4, d16, 4), 1 | 8);
    assert_eq!(dim(5, rgba8, 1), 0);
    assert_eq!(dim(6, rgba8, 4), 0);
    assert_eq!(pn_tex_pool_placeholder_dim(true, 1, rgba8, 1, 1), 0);
    // no layers in the view: the texture's own
    assert_eq!(pn_tex_pool_placeholder_dim(false, 9, rgba8, 0, 12), 3 | 8);
    assert_eq!(pn_tex_pool_placeholder_dim(false, 9, rgba8, 6, 12), 1 | 8);
}

#[test]
fn feedback_mips() {
    for lod in [0., 3., 15.] {
        assert_eq!(pn_tex_sampler_pin(true, lod, lod, false), lod as i32);
        assert_eq!(pn_tex_sampler_pin(false, lod, lod, false), -1);
    }
    for lod in [-1., 2.5, 16.] {
        assert_eq!(pn_tex_sampler_pin(true, lod, lod, false), -1);
    }
    assert_eq!(pn_tex_sampler_pin(true, 2., 3., false), -1);
    // The minimum wins over a maximum below it, so the range is one level.
    assert_eq!(pn_tex_sampler_pin(true, 3., 1., false), 3);
    assert_eq!(pn_tex_sampler_pin(true, f32::NAN, 0., false), 0);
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

/// Whether the dispatch probe and alias copy can use this image as a transfer source.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_storage_copy_source(
    samples: u32,
    aspect: u32,
    video: i32,
    target: i32,
    usage: u32,
) -> bool {
    use crate::layout::target;
    const COLOR: u32 = 1; // VK_IMAGE_ASPECT_COLOR_BIT
    samples <= 1
        && aspect == COLOR
        && video == 0
        && !matches!(target, target::D3 | target::BUFFER)
        && usage & crate::USAGE_TRANSFER_SRC != 0
}

#[test]
fn storage_copy_requires_a_transferable_color_image() {
    use crate::layout::target;
    let eligible = pn_tex_storage_copy_source;
    let src = crate::USAGE_TRANSFER_SRC;
    assert!(eligible(1, 1, 0, target::D2, src | crate::USAGE_STORAGE));
    assert!(!eligible(2, 1, 0, target::D2, src));
    assert!(!eligible(1, 3, 0, target::D2, src));
    assert!(!eligible(1, 1, 1, target::D2, src));
    assert!(!eligible(1, 1, 0, target::D3, src));
    assert!(!eligible(1, 1, 0, target::BUFFER, src));
    assert!(!eligible(1, 1, 0, target::D2, crate::USAGE_STORAGE));
}

/// Layer count for a storage alias copy after cube expansion. Zero rejects the view.
/// Both the dispatch probe and the copy must cover the same subresource.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_storage_view_layers(
    view: i32,
    layers: u32,
    first: u32,
    requested: u32,
    square: bool,
) -> u32 {
    // Bound the count before forming an end index, even for a full-width NVN count.
    let count = requested.min(layers.saturating_sub(first));
    match view {
        1 => count.min(1), // VK_IMAGE_VIEW_TYPE_2D
        5 => count,        // VK_IMAGE_VIEW_TYPE_2D_ARRAY
        3 | 6 if square && layers % 6 == 0 && count >= 6 => {
            // A cube takes exactly six faces. An array takes only complete cubes.
            if view == 3 { 6 } else { count - count % 6 }
        }
        _ => 0,
    }
}

#[test]
fn storage_layer_bounds() {
    let layers = pn_tex_storage_view_layers;
    assert_eq!(layers(1, 8, 2, 5, false), 1);
    assert_eq!(layers(5, 8, 2, 5, false), 5);
    assert_eq!(layers(5, 8, 2, u32::MAX, false), 6);
    assert_eq!(layers(1, 8, 8, 1, true), 0);
    assert_eq!(layers(5, 8, 9, 1, true), 0);
    for view in [-1, 0, 2, 4] {
        assert_eq!(layers(view, 12, 0, 12, true), 0);
    }
}

#[test]
fn storage_cubes_need_complete_faces() {
    let layers = pn_tex_storage_view_layers;
    assert_eq!(layers(3, 12, 0, 12, true), 6);
    assert_eq!(layers(6, 18, 6, 13, true), 12);
    assert_eq!(layers(6, 18, 6, 11, true), 6);
    for view in [3, 6] {
        assert_eq!(layers(view, 12, 7, 6, true), 0);
        assert_eq!(layers(view, 12, 6, 6, false), 0);
        assert_eq!(layers(view, 11, 0, 6, true), 0);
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
