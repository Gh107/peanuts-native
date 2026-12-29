// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN's texture builders and views, and what a game asks a texture (`engine/gfx/nvn/nvn_texture.c`, which has the calls that
//! reach the replay: Initialize, Finalize, the texture's address, and the texels).
//!
//! Fire Emblem Engage (Unity) asks a texture for its pool at start and maps that: with a stub's 0 it read a null pool and stopped.

use crate::record::{PnNvnImpl, implementations, log_first};
use crate::state_objects::answer;
use rt_config::log::{Hex, log};
use rt_ir::objects::{
    PnNvnMemoryPool, PnNvnTexDesc, PnNvnTexLayout, PnNvnTexture, PnNvnTextureBuilder,
    PnNvnTextureView,
};
use rt_texture::layout::{layout, level_offset, reported, tiled_levels};
use std::ffi::{c_int, c_void};

type Builder = PnNvnTextureBuilder;
type Texture = PnNvnTexture;
type View = PnNvnTextureView;

const D2: i32 = 1;
/// `NVN_TEXTURE_SWIZZLE_R` to `A`, 3 bits each.
const IDENTITY: u16 = 2 | 3 << 3 | 4 << 6 | 5 << 9;
/// `NVN_TEXTURE_DEPTH_STENCIL_MODE_STENCIL`.
const STENCIL: c_int = 1;

/// `NVNtextureSparseTileLayout`.
#[repr(C)]
struct SparseTiles {
    levels: c_int,
    width: c_int,
    height: c_int,
    depth: c_int,
    reserved: [u8; 16],
}

/// The tiled levels of a sparse texture and one tile. OCTOPATH TRAVELER (Unreal Engine 4 on SDK 3.5.1) sizes a sparse texture's
/// mip tail as storage(all levels) - storage(the tiled ones) and takes it from its heap at boot (main+0x1f1a688); with no answer
/// the count was stack garbage, and it asked for the whole 1.75 GB texture twice.
fn sparse(d: &PnNvnTexDesc) -> SparseTiles {
    let ([width, height, depth], levels) = tiled_levels(d);
    SparseTiles {
        levels: levels as c_int,
        width: width as c_int,
        height: height as c_int,
        depth: depth as c_int,
        reserved: [0; 16],
    }
}

/// The size of a texture's ZCull save area. The host does no ZCull and never touches the area, but games allocate it from their own
/// pools, and NVN does not report 0. Cuphead (Unity 2017.4) allocates one per depth target (main+0x1948060) from its pool
/// allocator, which gives a request for nothing the offset of a live block; its map of allocations then loses that block (the
/// empty one's size overwrites it, and freeing the empty one deletes it), and the block's own free later pushes a range of a
/// garbage size onto the free list (main+0x1945b10). Buffers allocated after that overlap live ones: sprites broke into
/// slivers, went missing, or flickered every fourth frame (the upload ring's period).
///
/// The hardware's formula is not known; this one grows with the texture: 8 bytes per 32x32 tile and layer, at least 256.
fn zcull_size(d: &PnNvnTexDesc) -> usize {
    let tiles = |n: u32| u64::from(n.div_ceil(32));
    let all = tiles(d.width) * tiles(d.height) * u64::from(d.depth.max(1));
    (all * 8).next_multiple_of(256).max(256) as usize
}

fn channels(
    swizzle: u16,
    r: Option<&mut c_int>,
    g: Option<&mut c_int>,
    b: Option<&mut c_int>,
    a: Option<&mut c_int>,
) {
    for (i, to) in [r, g, b, a].into_iter().enumerate() {
        answer(to, (swizzle >> (3 * i) & 7).into());
    }
}

fn is_identity(channels: [c_int; 4]) -> bool {
    channels == [2, 3, 4, 5]
}

mod builder {
    use super::*;

    pub unsafe extern "C" fn set_defaults(b: &mut Builder) {
        // The game sets the device first.
        let device = b.dev;
        // SAFETY: null pointers and zeros. All of it, the padding too: it is the game's stack.
        unsafe { (&raw mut *b).write_bytes(0, 1) };
        b.dev = device;
        b.d.target = D2;
        (b.d.width, b.d.height, b.d.depth, b.d.levels) = (1, 1, 1, 1);
    }

    pub unsafe extern "C" fn set_device(b: &mut Builder, device: *mut c_void) {
        b.dev = device;
    }

    pub unsafe extern "C" fn set_flags(b: &mut Builder, flags: c_int) {
        b.d.flags = flags;
    }

    pub unsafe extern "C" fn set_target(b: &mut Builder, target: c_int) {
        b.d.target = target;
    }

    pub unsafe extern "C" fn set_width(b: &mut Builder, width: c_int) {
        b.d.width = width as u32;
    }

    pub unsafe extern "C" fn set_height(b: &mut Builder, height: c_int) {
        b.d.height = height as u32;
    }

    pub unsafe extern "C" fn set_depth(b: &mut Builder, depth: c_int) {
        b.d.depth = depth as u32;
    }

    pub unsafe extern "C" fn set_size_1d(b: &mut Builder, w: c_int) {
        (b.d.width, b.d.height, b.d.depth) = (w as u32, 1, 1);
    }

    pub unsafe extern "C" fn set_size_2d(b: &mut Builder, w: c_int, h: c_int) {
        (b.d.width, b.d.height, b.d.depth) = (w as u32, h as u32, 1);
    }

    pub unsafe extern "C" fn set_size_3d(b: &mut Builder, w: c_int, h: c_int, d: c_int) {
        (b.d.width, b.d.height, b.d.depth) = (w as u32, h as u32, d as u32);
    }

    pub unsafe extern "C" fn set_levels(b: &mut Builder, levels: c_int) {
        b.d.levels = levels as u32;
    }

    pub unsafe extern "C" fn set_format(b: &mut Builder, format: c_int) {
        b.d.format = format;
    }

    pub unsafe extern "C" fn set_samples(b: &mut Builder, samples: c_int) {
        b.d.samples = samples;
    }

    pub unsafe extern "C" fn set_stride(b: &mut Builder, stride: i64) {
        b.d.stride = stride as u32;
    }

    pub unsafe extern "C" fn set_storage(b: &mut Builder, pool: *mut PnNvnMemoryPool, offset: i64) {
        (b.pool, b.off) = (pool, offset);
    }

    pub unsafe extern "C" fn set_swizzle(b: &mut Builder, r: c_int, g: c_int, bl: c_int, a: c_int) {
        let channels = [r, g, bl, a];
        b.modes |= Texture::SWIZZLED;
        b.swz = channels
            .iter()
            .rev()
            .fold(0, |w, c| w << 3 | (c & 7) as u16);
        if !is_identity(channels) {
            log_first!(
                1,
                "[nvn] TextureBuilderSetSwizzle not identity ({r} {g} {bl} {a}): remapped with a Metal view when sampling"
            );
        }
    }

    /// `STENCIL`: the texture reads the stencil of its depth-stencil storage, as a view in stencil mode does. Unreal Engine 4.27 makes
    /// its stencil shader resources this way, a second texture on the depth buffer's storage (DRAGON QUEST VII Reimagined's
    /// character occlusion mask, edbfc7a088be545e, tests stencil bits 0x1 and 0x84 of two of them; read as depth, the bits
    /// followed the depth values and the hero was a dithered silhouette inside a dithered square).
    pub unsafe extern "C" fn set_depth_stencil_mode(b: &mut Builder, mode: c_int) {
        b.modes &= !Texture::STENCIL;
        if mode == STENCIL {
            b.modes |= Texture::STENCIL;
        }
    }

    pub unsafe extern "C" fn set_packaged_layout(b: &mut Builder, layout: Option<&[u8; 8]>) {
        b.has_layout = layout.is_some().into();
        b.d.pkg_block_h = 0;
        if let Some(layout) = layout {
            b.layout = *layout;
            b.d.pkg_block_h = (i32::from(layout[0]) + 1) | i32::from(layout[1]) << 16;
        }
    }

    /// Texture data in the CPU's memory, which the game does not write into the pool: NVN copies it into the storage at Initialize
    /// (the CPU cannot write a compressible pool). 13 Sentinels makes all its textures this way.
    pub unsafe extern "C" fn set_packaged_data(b: &mut Builder, data: *const c_void) {
        b.pkg_data = data;
    }

    fn layout_of(b: &Builder) -> PnNvnTexLayout {
        layout(&b.d, false)
    }

    pub unsafe extern "C" fn storage_size(b: &Builder) -> usize {
        let l = layout_of(b);
        let (size, _) = reported(&b.d, &l);
        if l.bpb == 0 {
            log(format_args!(
                "[RED] TextureBuilderGetStorageSize unknown format {}",
                Hex(u64::from(b.d.format as u32))
            ));
        }
        if b.has_layout != 0 {
            log_first!(
                16,
                "[nvn] packaged texture {}x{}x{} levels {} format {} target {} layout bytes {:016x} → block height log2={} (from layout byte 0) size {}",
                b.d.width,
                b.d.height,
                b.d.depth,
                b.d.levels,
                Hex(u64::from(b.d.format as u32)),
                b.d.target,
                u64::from_be_bytes(b.layout),
                l.tileH,
                Hex(size)
            );
        }
        size as usize
    }

    pub unsafe extern "C" fn storage_alignment(b: &Builder) -> usize {
        reported(&b.d, &layout_of(b)).1 as usize
    }

    pub unsafe extern "C" fn sparse_layout(b: &Builder, to: &mut SparseTiles) {
        *to = sparse(&b.d);
    }

    pub unsafe extern "C" fn zcull(b: &Builder) -> usize {
        zcull_size(&b.d)
    }

    pub unsafe extern "C" fn flags(b: &Builder) -> c_int {
        b.d.flags
    }

    pub unsafe extern "C" fn target(b: &Builder) -> c_int {
        b.d.target
    }

    pub unsafe extern "C" fn width(b: &Builder) -> c_int {
        b.d.width as c_int
    }

    pub unsafe extern "C" fn height(b: &Builder) -> c_int {
        b.d.height as c_int
    }

    pub unsafe extern "C" fn depth(b: &Builder) -> c_int {
        b.d.depth as c_int
    }

    pub unsafe extern "C" fn levels(b: &Builder) -> c_int {
        b.d.levels as c_int
    }

    pub unsafe extern "C" fn format(b: &Builder) -> c_int {
        b.d.format
    }

    pub unsafe extern "C" fn samples(b: &Builder) -> c_int {
        b.d.samples
    }

    pub unsafe extern "C" fn stride(b: &Builder) -> i64 {
        b.d.stride.into()
    }

    pub unsafe extern "C" fn swizzle(
        b: &Builder,
        r: Option<&mut c_int>,
        g: Option<&mut c_int>,
        bl: Option<&mut c_int>,
        a: Option<&mut c_int>,
    ) {
        channels(mapping(b.modes, b.swz), r, g, bl, a);
    }

    /// From tapionallanaire's PR #164.
    pub unsafe extern "C" fn depth_stencil_mode(b: &Builder) -> c_int {
        (b.modes & Texture::STENCIL != 0).into()
    }

    pub unsafe extern "C" fn memory_pool(b: &Builder) -> *mut PnNvnMemoryPool {
        b.pool
    }

    pub unsafe extern "C" fn memory_offset(b: &Builder) -> i64 {
        b.off
    }

    pub unsafe extern "C" fn gl_name(b: &Builder) -> u32 {
        b.gl_name
    }

    /// The host has no storage classes.
    pub extern "C" fn storage_class(_: &Builder) -> c_int {
        0
    }

    /// The class names the kind of page a virtual pool maps (`NVNmappingRequest.storageClass`), which the host's do not tell apart.
    /// EA SPORTS FC 27's Frostbite renderer asks the builder; the texture says the same.
    pub extern "C" fn raw_storage_class(_: &Builder) -> c_int {
        1
    }
}

/// The channels a texture maps to: the identity if the game did not say.
fn mapping(modes: u8, swizzle: u16) -> u16 {
    if modes & Texture::SWIZZLED != 0 {
        swizzle
    } else {
        IDENTITY
    }
}

mod texture {
    use super::*;

    pub unsafe extern "C" fn flags(t: &Texture) -> c_int {
        t.d.flags
    }

    pub unsafe extern "C" fn target(t: &Texture) -> c_int {
        t.d.target
    }

    pub unsafe extern "C" fn width(t: &Texture) -> c_int {
        t.d.width as c_int
    }

    pub unsafe extern "C" fn height(t: &Texture) -> c_int {
        t.d.height as c_int
    }

    pub unsafe extern "C" fn depth(t: &Texture) -> c_int {
        t.d.depth as c_int
    }

    pub unsafe extern "C" fn levels(t: &Texture) -> c_int {
        t.d.levels as c_int
    }

    pub unsafe extern "C" fn format(t: &Texture) -> c_int {
        t.d.format
    }

    pub unsafe extern "C" fn samples(t: &Texture) -> c_int {
        t.d.samples
    }

    /// Of a linear texture, as built; 0 for the others.
    pub unsafe extern "C" fn stride(t: &Texture) -> i64 {
        t.d.stride.into()
    }

    pub unsafe extern "C" fn storage_size(t: &Texture) -> c_int {
        reported(&t.d, &t.L).0 as c_int
    }

    pub unsafe extern "C" fn sparse_layout(t: &Texture, to: &mut SparseTiles) {
        *to = sparse(&t.d);
    }

    pub unsafe extern "C" fn zcull(t: &Texture) -> usize {
        zcull_size(&t.d)
    }

    pub unsafe extern "C" fn memory_pool(t: &Texture) -> *mut PnNvnMemoryPool {
        t.pool
    }

    pub unsafe extern "C" fn memory_offset(t: &Texture) -> i64 {
        t.off
    }

    pub unsafe extern "C" fn swizzle(
        t: &Texture,
        r: Option<&mut c_int>,
        g: Option<&mut c_int>,
        b: Option<&mut c_int>,
        a: Option<&mut c_int>,
    ) {
        channels(mapping(t.modes, t.swz), r, g, b, a);
    }

    pub unsafe extern "C" fn depth_stencil_mode(t: &Texture) -> c_int {
        (t.modes & Texture::STENCIL != 0).into()
    }

    /// The channels count: Breath of the Wild and Odyssey make layout captures again on the same storage with other channels, and
    /// replace the registered descriptor only if the two compare different (Breath of the Wild main+0xec33f0).
    pub unsafe extern "C" fn compare(a: &Texture, b: &Texture) -> u8 {
        let same = a.d == b.d && a.mem == b.mem;
        (same && mapping(a.modes, a.swz) == mapping(b.modes, b.swz)).into()
    }

    /// Where a view starts in the storage.
    pub unsafe extern "C" fn view_offset(t: &Texture, view: Option<&View>) -> i64 {
        let Some(v) = view else { return 0 };
        let mut offset = 0;
        if v.set & View::LEVELS != 0 {
            offset += level_offset(&t.d, v.base_level.into());
        }
        if v.set & View::LAYERS != 0 {
            offset += u64::from(v.min_layer) * t.L.layer_size;
        }
        offset as i64
    }

    /// The host has no storage classes (Bowser's Fury asks).
    pub extern "C" fn storage_class(_: &Texture) -> c_int {
        0
    }

    /// Its meaning is not known. Calls such as main 0x174899c compare it with 1 and set a status bit 0x100 if it is not.
    pub extern "C" fn raw_storage_class(_: &Texture) -> c_int {
        1
    }
}

mod view {
    use super::*;

    pub unsafe extern "C" fn set_defaults(v: &mut View) {
        *v = View::default();
    }

    pub unsafe extern "C" fn set_levels(v: &mut View, base: c_int, n: c_int) {
        v.set |= View::LEVELS;
        (v.base_level, v.levels) = (base as u8, n as u8);
    }

    pub unsafe extern "C" fn set_layers(v: &mut View, min: c_int, n: c_int) {
        v.set |= View::LAYERS;
        (v.min_layer, v.layers) = (min as u16, n as u16);
    }

    pub unsafe extern "C" fn set_format(v: &mut View, format: c_int) {
        v.set |= View::FORMAT;
        v.format = format as u16;
    }

    pub unsafe extern "C" fn set_target(v: &mut View, target: c_int) {
        v.set |= View::TARGET;
        v.target = target as u8;
    }

    /// `STENCIL`: the replay binds a view of the stencil alone.
    pub unsafe extern "C" fn set_depth_stencil_mode(v: &mut View, mode: c_int) {
        let others = v.set & ((1 << View::MODE_SHIFT) - 1);
        v.set = others | View::DEPTH_STENCIL | (mode as u8) << View::MODE_SHIFT;
    }

    pub unsafe extern "C" fn set_swizzle(v: &mut View, r: c_int, g: c_int, b: c_int, a: c_int) {
        v.set |= View::SWIZZLE;
        v.swizzle = [r, g, b, a].map(|c| c as u8);
        if !is_identity([r, g, b, a]) {
            log_first!(
                1,
                "[nvn] TextureViewSetSwizzle not identity ({r} {g} {b} {a}): remapped with a Metal view when sampling"
            );
        }
    }

    /// Whether two views set the same, each to the same value; what a view does not set does not count. By its name: no caller
    /// seen shows what it expects.
    pub unsafe extern "C" fn compare(a: &View, b: &View) -> u8 {
        let same = |what, equal| a.set & what == 0 || equal;
        (a.set == b.set
            && same(
                View::LEVELS,
                (a.base_level, a.levels) == (b.base_level, b.levels),
            )
            && same(
                View::LAYERS,
                (a.min_layer, a.layers) == (b.min_layer, b.layers),
            )
            && same(View::FORMAT, a.format == b.format)
            && same(View::TARGET, a.target == b.target)
            && same(View::SWIZZLE, a.swizzle == b.swizzle))
        .into()
    }

    fn has(v: &View, what: u8) -> u8 {
        (v.set & what != 0).into()
    }

    pub unsafe extern "C" fn levels(
        v: &View,
        base: Option<&mut c_int>,
        n: Option<&mut c_int>,
    ) -> u8 {
        answer(base, v.base_level.into());
        answer(n, v.levels.into());
        has(v, View::LEVELS)
    }

    pub unsafe extern "C" fn layers(
        v: &View,
        min: Option<&mut c_int>,
        n: Option<&mut c_int>,
    ) -> u8 {
        answer(min, v.min_layer.into());
        answer(n, v.layers.into());
        has(v, View::LAYERS)
    }

    pub unsafe extern "C" fn format(v: &View, to: Option<&mut c_int>) -> u8 {
        answer(to, v.format.into());
        has(v, View::FORMAT)
    }

    pub unsafe extern "C" fn target(v: &View, to: Option<&mut c_int>) -> u8 {
        answer(to, v.target.into());
        has(v, View::TARGET)
    }

    pub unsafe extern "C" fn depth_stencil_mode(v: &View, to: Option<&mut c_int>) -> u8 {
        answer(to, (v.set >> View::MODE_SHIFT).into());
        has(v, View::DEPTH_STENCIL)
    }

    pub unsafe extern "C" fn swizzle(
        v: &View,
        r: Option<&mut c_int>,
        g: Option<&mut c_int>,
        b: Option<&mut c_int>,
        a: Option<&mut c_int>,
    ) -> u8 {
        let set = has(v, View::SWIZZLE);
        let channels = if set != 0 { v.swizzle } else { [2, 3, 4, 5] };
        for (to, channel) in [r, g, b, a].into_iter().zip(channels) {
            answer(to, channel.into());
        }
        set
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnTextureBuilderSetDefaults" => builder::set_defaults,
    c"nvnTextureBuilderSetDevice" => builder::set_device,
    c"nvnTextureBuilderSetFlags" => builder::set_flags,
    c"nvnTextureBuilderSetTarget" => builder::set_target,
    c"nvnTextureBuilderSetWidth" => builder::set_width,
    c"nvnTextureBuilderSetHeight" => builder::set_height,
    c"nvnTextureBuilderSetDepth" => builder::set_depth,
    c"nvnTextureBuilderSetSize1D" => builder::set_size_1d,
    c"nvnTextureBuilderSetSize2D" => builder::set_size_2d,
    c"nvnTextureBuilderSetSize3D" => builder::set_size_3d,
    c"nvnTextureBuilderSetLevels" => builder::set_levels,
    c"nvnTextureBuilderSetFormat" => builder::set_format,
    c"nvnTextureBuilderSetSamples" => builder::set_samples,
    c"nvnTextureBuilderSetStride" => builder::set_stride,
    c"nvnTextureBuilderSetStorage" => builder::set_storage,
    c"nvnTextureBuilderSetSwizzle" => builder::set_swizzle,
    c"nvnTextureBuilderSetDepthStencilMode" => builder::set_depth_stencil_mode,
    c"nvnTextureBuilderSetPackagedTextureLayout" => builder::set_packaged_layout,
    c"nvnTextureBuilderSetPackagedTextureData" => builder::set_packaged_data,
    c"nvnTextureBuilderGetStorageSize" => builder::storage_size,
    c"nvnTextureBuilderGetStorageAlignment" => builder::storage_alignment,
    c"nvnTextureBuilderGetSparseTileLayout" => builder::sparse_layout,
    c"nvnTextureBuilderGetZCullStorageSize" => builder::zcull,
    c"nvnTextureBuilderGetFlags" => builder::flags,
    c"nvnTextureBuilderGetTarget" => builder::target,
    c"nvnTextureBuilderGetWidth" => builder::width,
    c"nvnTextureBuilderGetHeight" => builder::height,
    c"nvnTextureBuilderGetDepth" => builder::depth,
    c"nvnTextureBuilderGetLevels" => builder::levels,
    c"nvnTextureBuilderGetFormat" => builder::format,
    c"nvnTextureBuilderGetSamples" => builder::samples,
    c"nvnTextureBuilderGetStride" => builder::stride,
    c"nvnTextureBuilderGetSwizzle" => builder::swizzle,
    c"nvnTextureBuilderGetDepthStencilMode" => builder::depth_stencil_mode,
    c"nvnTextureBuilderGetMemoryPool" => builder::memory_pool,
    c"nvnTextureBuilderGetMemoryOffset" => builder::memory_offset,
    c"nvnTextureBuilderGetGLTextureName" => builder::gl_name,
    c"nvnTextureBuilderGetStorageClass" => builder::storage_class,
    c"nvnTextureBuilderGetRawStorageClass" => builder::raw_storage_class,
    c"nvnTextureGetFlags" => texture::flags,
    c"nvnTextureGetTarget" => texture::target,
    c"nvnTextureGetWidth" => texture::width,
    c"nvnTextureGetHeight" => texture::height,
    c"nvnTextureGetDepth" => texture::depth,
    c"nvnTextureGetLevels" => texture::levels,
    c"nvnTextureGetFormat" => texture::format,
    c"nvnTextureGetSamples" => texture::samples,
    c"nvnTextureGetStride" => texture::stride,
    c"nvnTextureGetStorageSize" => texture::storage_size,
    c"nvnTextureGetSparseTileLayout" => texture::sparse_layout,
    c"nvnTextureGetZCullStorageSize" => texture::zcull,
    c"nvnTextureGetMemoryPool" => texture::memory_pool,
    c"nvnTextureGetMemoryOffset" => texture::memory_offset,
    c"nvnTextureGetSwizzle" => texture::swizzle,
    c"nvnTextureGetDepthStencilMode" => texture::depth_stencil_mode,
    c"nvnTextureCompare" => texture::compare,
    c"nvnTextureGetViewOffset" => texture::view_offset,
    c"nvnTextureGetStorageClass" => texture::storage_class,
    c"nvnTextureGetRawStorageClass" => texture::raw_storage_class,
    c"nvnTextureViewSetDefaults" => view::set_defaults,
    c"nvnTextureViewSetLevels" => view::set_levels,
    c"nvnTextureViewSetLayers" => view::set_layers,
    c"nvnTextureViewSetFormat" => view::set_format,
    c"nvnTextureViewSetTarget" => view::set_target,
    c"nvnTextureViewSetDepthStencilMode" => view::set_depth_stencil_mode,
    c"nvnTextureViewSetSwizzle" => view::set_swizzle,
    c"nvnTextureViewGetLevels" => view::levels,
    c"nvnTextureViewGetLayers" => view::layers,
    c"nvnTextureViewGetFormat" => view::format,
    c"nvnTextureViewGetTarget" => view::target,
    c"nvnTextureViewGetDepthStencilMode" => view::depth_stencil_mode,
    c"nvnTextureViewGetSwizzle" => view::swizzle,
    c"nvnTextureViewCompare" => view::compare,
};

/// View origin and destination strides for ReadTexels and ReadTexelsStrided.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnNvnTexelRead {
    pub level: u32,
    pub layer: u32,
    pub row: usize,
    pub image: usize,
}

/// A zero stride requests tightly packed storage. A supplied row stride also sets the
/// default image stride, counting whole block rows even for a partial edge.
///
/// # Safety
/// A non-null view must have readable flags and any fields selected by them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_texel_read(
    format: c_int,
    view: *const PnNvnTextureView,
    width: i32,
    height: i32,
    row: usize,
    image: usize,
) -> PnNvnTexelRead {
    let (bytes, bw, bh) = rt_texture::format::nvn_block(format);
    let row = if row == 0 {
        let bw = i32::from(bw.max(1));
        let blocks = (width.wrapping_add(bw - 1) / bw) as u32;
        blocks.wrapping_mul(u32::from(bytes)) as usize
    } else {
        row
    };
    let image = if image == 0 {
        let bh = u32::from(bh.max(1));
        let rows = (height as u32).wrapping_add(bh - 1) / bh;
        row.wrapping_mul(rows as usize)
    } else {
        image
    };
    let mut read = PnNvnTexelRead {
        level: 0,
        layer: 0,
        row,
        image,
    };
    if !view.is_null() {
        // SAFETY: only the fields requested by the view are read.
        unsafe {
            if (*view).set & View::LEVELS != 0 {
                read.level = u32::from((*view).base_level);
            }
            if (*view).set & View::LAYERS != 0 {
                read.layer = u32::from((*view).min_layer);
            }
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texel_reads_use_block_rows_and_only_the_requested_view_fields() {
        let mut view = View {
            base_level: 5,
            min_layer: 300,
            set: View::LEVELS,
            ..View::default()
        };
        // SAFETY: all calls name this local view or no view.
        unsafe {
            assert_eq!(
                pn_nvn_texel_read(0x25, std::ptr::null(), 7, 3, 0, 0),
                PnNvnTexelRead {
                    level: 0,
                    layer: 0,
                    row: 28,
                    image: 84
                }
            );
            // ASTC 5x4: 11x5 covers three blocks in each of two rows.
            assert_eq!(
                pn_nvn_texel_read(0x7a, &view, 11, 5, 0, 0),
                PnNvnTexelRead {
                    level: 5,
                    layer: 0,
                    row: 48,
                    image: 96
                }
            );
            view.set = View::LAYERS;
            assert_eq!(
                pn_nvn_texel_read(0x7a, &view, 11, 5, 64, 0),
                PnNvnTexelRead {
                    level: 0,
                    layer: 300,
                    row: 64,
                    image: 128
                }
            );
            view.set |= View::LEVELS;
            assert_eq!(
                pn_nvn_texel_read(0x7a, &view, 11, 5, 0, 512),
                PnNvnTexelRead {
                    level: 5,
                    layer: 300,
                    row: 48,
                    image: 512
                }
            );
        }
    }

    #[test]
    fn a_compressible_targets_padding_is_the_games_alone() {
        // SAFETY: zeros are a valid value of both, and they are our own.
        unsafe {
            let (mut b, mut t): (Builder, Texture) = (std::mem::zeroed(), std::mem::zeroed());
            builder::set_defaults(&mut b);
            builder::set_format(&mut b, 0x25);
            builder::set_size_2d(&mut b, 960, 540);
            let asked = |b: &Builder| (builder::storage_size(b), builder::storage_alignment(b));
            assert_eq!(asked(&b), (0x258000, 512));
            builder::set_flags(&mut b, 0xc);
            assert_eq!(asked(&b), (0x260000, 0x10000));
            (t.d, t.L) = (b.d, layout(&b.d, false));
            assert_eq!(texture::storage_size(&t), 0x260000);
            assert_eq!(t.L.size, 0x258000);
        }
    }

    #[test]
    fn views_compare_by_what_they_set() {
        // SAFETY: views of our own.
        unsafe {
            let same = |a: &View, b: &View| view::compare(a, b) == 1 && view::compare(b, a) == 1;
            let (none, mut a) = (View::default(), View::default());
            assert!(same(&none, &a));
            a.format = 0x25; // not set: does not count
            assert!(same(&none, &a));
            let set: [fn(&mut View, c_int); 6] = [
                |v, n| view::set_levels(v, n, 1),
                |v, n| view::set_layers(v, 0, n),
                |v, n| view::set_format(v, n),
                |v, n| view::set_target(v, n),
                |v, n| view::set_depth_stencil_mode(v, n),
                |v, n| view::set_swizzle(v, n, 3, 4, 5),
            ];
            for set in set {
                let [mut a, mut b, mut other] = [View::default(); 3];
                set(&mut a, 1);
                set(&mut b, 1);
                set(&mut other, 0);
                assert!(same(&a, &b) && !same(&a, &other) && !same(&a, &none));
            }
        }
    }
}
