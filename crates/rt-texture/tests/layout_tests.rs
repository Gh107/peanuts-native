// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Texture storage against shapes the original NVN driver gives (digitalhivehub ran Tears of the Kingdom's driver under
//! emulation, nxnative PR #11; MacNativeGames 3c482a7) and against the pre-swizzled level data games ship.

use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use rt_texture::deswizzle::PnTiledLevel;
use rt_texture::layout::{
    layout, level_offset, pn_tex_layout, pn_tex_level_gobs, pn_tex_level_of, pn_tex_parent_offset,
    pn_tex_sparse_tiles, reported, tiled_level,
};
use rt_texture::linear::{LinearWrite, Region, Strides, pn_tex_linear_stride, write_linear};
use std::cell::RefCell;
use std::ffi::c_void;

const RGBA8: i32 = 0x25;
const LINEAR: i32 = 0x10;

const fn desc(
    target: i32,
    format: i32,
    flags: i32,
    size: [u32; 3],
    levels: u32,
    stride: u32,
    pkg_block_h: i32,
) -> PnNvnTexDesc {
    PnNvnTexDesc {
        target,
        format,
        flags,
        samples: 0,
        width: size[0],
        height: size[1],
        depth: size[2],
        levels,
        stride,
        pkg_block_h,
    }
}

/// Bytes, bytes of a layer, where level 1 starts, alignment; log2 of the block height and depth.
type Storage = ([u64; 4], (u32, u32));

/// Cube arrays count layer-faces; `pkg_block_h` is a packaged layout's byte 0 + 1; linear storage counts pixel rows, also for
/// BC. The minimal shapes (flag 0x200) are the driver's from PR #11, the array and packaged ones from TotK 1.2.1's driver
/// (sdk b9046c31, GitHub issue #183): automatic blocks only when they add no padding to the layer, else 1 GOB. The sparse ones
/// (0x20) are the sizes of the games' data: Yoshi's Crafted World's, and Village in the Shade's packed and tiled ones.
#[rustfmt::skip]
const DRIVER: [(&str, PnNvnTexDesc, Storage); 24] = [
    ("cube array RGBA8 4x4 depth 6", desc(9, 0x25, 0, [4, 4, 6], 1, 0, 0), ([3072, 512, 0, 512], (0, 0))),
    ("cube array RGBA8 64x64 depth 12, 7 levels", desc(9, 0x25, 0, [64, 64, 12], 7, 0, 0), ([294912, 24576, 16384, 512], (3, 0))),
    ("packaged 3D BC4 64^3, 7 levels, byte 0x40", desc(2, 0x49, 0, [64, 64, 64], 7, 0, 0x41), ([163328, 163328, 131072, 512], (0, 4))),
    ("packaged 3D RGBA8 32^3, byte 0x00", desc(2, 0x25, 0, [32, 32, 32], 1, 0, 0x01), ([131072, 131072, 0, 512], (0, 0))),
    ("packaged 3D RGBA8 32^3, byte 0x12", desc(2, 0x25, 0, [32, 32, 32], 1, 0, 0x13), ([131072, 131072, 0, 512], (2, 1))),
    ("packaged 2D RGBA8 64x64, byte 0x13", desc(1, 0x25, 0, [64, 64, 1], 1, 0, 0x14), ([16384, 16384, 0, 512], (3, 0))),
    ("linear RT RGBA8 260x260 stride 1152", desc(1, 0x25, 0x40, [260, 260, 1], 1, 1152, 0), ([299520, 299520, 0, 128], (0, 0))),
    ("linear RT RGBA8 1x1 stride 128", desc(1, 0x25, 0x40, [1, 1, 1], 1, 128, 0), ([128, 128, 0, 128], (0, 0))),
    ("linear BC1 64x64 stride 128", desc(1, 0x42, 0x10, [64, 64, 1], 1, 128, 0), ([8192, 8192, 0, 32], (0, 0))),
    ("minimal RG8 260x260, 9 levels", desc(1, 0x0d, 0x200, [260, 260, 1], 9, 0, 0), ([214528, 214528, 152064, 512], (0, 0))),
    ("minimal RGB565 320x320 (Depths)", desc(1, 0x3c, 0x200, [320, 320, 1], 1, 0, 0), ([204800, 204800, 0, 512], (0, 0))),
    ("minimal RGB5A1 320x320 (Depths)", desc(1, 0x3b, 0x200, [320, 320, 1], 1, 0, 0), ([204800, 204800, 0, 512], (0, 0))),
    ("minimal RGBA8 64x128, no padding: automatic", desc(1, 0x25, 0x200, [64, 128, 1], 1, 0, 0), ([32768, 32768, 0, 512], (4, 0))),
    ("minimal R8 8x1920, 11 levels", desc(1, 0x01, 0x200, [8, 1920, 1], 11, 0, 0), ([246784, 246784, 122880, 512], (0, 0))),
    ("minimal 3D RGBA8 64x64x8: automatic", desc(2, 0x25, 0x200, [64, 64, 8], 1, 0, 0), ([131072, 131072, 0, 512], (0, 3))),
    ("minimal 3D RGBA8 64x64x9", desc(2, 0x25, 0x200, [64, 64, 9], 1, 0, 0), ([147456, 147456, 0, 512], (0, 0))),
    ("minimal 2D array RGBA8 64x64x3, 7 levels", desc(4, 0x25, 0x200, [64, 64, 3], 7, 0, 0), ([70656, 23552, 16384, 512], (0, 0))),
    ("minimal RGB565 320x320, packaged byte 0x04", desc(1, 0x3c, 0x200, [320, 320, 1], 1, 0, 5), ([245760, 245760, 0, 512], (4, 0))),
    ("sparse DXT5 192x160, under a tile", desc(1, 0x48, 0x20, [192, 160, 1], 1, 0, 0), ([0x10000, 0x10000, 0, 0x10000], (2, 0))),
    ("sparse DXT1 384x384, narrower than a tile", desc(1, 0x45, 0x20, [384, 384, 1], 1, 0, 0), ([0x20000, 0x20000, 0, 0x10000], (4, 0))),
    ("sparse DXT5 384x384, a tile wide", desc(1, 0x48, 0x20, [384, 384, 1], 1, 0, 0), ([0x40000, 0x40000, 0, 0x10000], (3, 0))),
    ("sparse BGRA8 1350x270", desc(1, 0x9c, 0x20, [1350, 270, 1], 1, 0, 0), ([0x210000, 0x210000, 0, 0x10000], (4, 0))),
    ("sparse ASTC 6x5 256x1024, packaged 04 00", desc(1, 0x7c, 0x20, [256, 1024, 1], 1, 0, 5), ([0x30000, 0x30000, 0, 0x10000], (4, 0))),
    ("sparse ASTC 6x5 2048x2048, packaged 03 04", desc(1, 0x7c, 0x20, [2048, 2048, 1], 1, 0, 0x40004), ([0x2a0000, 0x2a0000, 0, 0x10000], (3, 0))),
];

fn storage(d: &PnNvnTexDesc) -> Storage {
    let l = layout(d, false);
    let second = if d.levels > 1 { level_offset(d, 1) } else { 0 };
    (
        [l.size, l.layer_size, second, l.align.into()],
        (l.tileH, l.tileD),
    )
}

#[test]
fn storage_is_the_drivers() {
    for (name, d, expected) in &DRIVER {
        assert_eq!(storage(d), *expected, "{name}");
    }
}

/// Name, target, format, flags, size, stride; the bytes and alignment the game is told, and the bytes of all its layers.
#[test]
fn a_compressible_texture_takes_whole_pages_and_its_layers_stay_packed() {
    const C: i32 = 0x8;
    #[rustfmt::skip]
    let cases = [
        ("RGBA8 960x540 (STEINS;GATE ELITE)", 1, 0x25, C | 4, [960, 540, 1], 0, (0x260000, 0x10000), 0x258000),
        ("the same, not compressible", 1, 0x25, 4, [960, 540, 1], 0, (0x258000, 512), 0x258000),
        ("RGBA8 16x16", 1, 0x25, C, [16, 16, 1], 0, (0x10000, 0x10000), 1024),
        ("RGBA16F 64x64", 1, 0x29, C, [64, 64, 1], 0, (0x10000, 0x10000), 0x8000),
        ("RGBA32F 64x64, a whole page already", 1, 0x2e, C, [64, 64, 1], 0, (0x10000, 0x10000), 0x10000),
        ("STENCIL8 64x64", 1, 0x31, C, [64, 64, 1], 0, (0x10000, 0x10000), 0x1000),
        ("DEPTH16 64x64", 1, 0x32, C, [64, 64, 1], 0, (0x10000, 0x10000), 0x2000),
        ("DEPTH32F 960x540", 1, 0x34, C, [960, 540, 1], 0, (0x260000, 0x10000), 0x258000),
        ("RGBA8 array 64x64x3", 4, 0x25, C, [64, 64, 3], 0, (0x10000, 0x10000), 0xc000),
        ("R8 64x64", 1, 0x01, C, [64, 64, 1], 0, (0x1000, 512), 0x1000),
        ("RG8 64x64", 1, 0x0d, C, [64, 64, 1], 0, (0x2000, 512), 0x2000),
        ("RGB565 320x320", 1, 0x3c, C, [320, 320, 1], 0, (245760, 512), 245760),
        ("BC7 64x64", 1, 0x4d, C, [64, 64, 1], 0, (0x1000, 512), 0x1000),
        ("linear RGBA8 64x64", 1, 0x25, C | LINEAR, [64, 64, 1], 256, (0x4000, 32), 0x4000),
        ("a linear target RGBA8 64x64", 1, 0x25, C | 0x40, [64, 64, 1], 256, (0x4000, 128), 0x4000),
        ("a buffer of RGBA8", 10, 0x25, C, [64, 1, 1], 0, (256, 4), 256),
        ("sparse RGBA8 1024x1024", 1, 0x25, C | 0x20, [1024, 1024, 1], 0, (0x400000, 0x10000), 0x400000),
        ("an unknown format", 1, 0, C, [64, 64, 1], 0, (0, 512), 0),
    ];
    for (name, target, format, flags, size, stride, told, texels) in cases {
        let d = desc(target, format, flags, size, 1, stride, 0);
        let l = layout(&d, false);
        assert_eq!(reported(&d, &l), told, "{name}");
        assert_eq!(l.size, texels, "{name}");
        assert_eq!(l.layer_size * u64::from(l.layers), texels, "{name}");
    }
}

/// Yoshi's Crafted World's streamed DXT and BGRA8 textures, one level each.
#[test]
fn a_sparse_texture_is_as_large_as_the_games_data() {
    let sizes = [
        (384, 384, 0x48, 0x40000),
        (384, 384, 0x45, 0x20000),
        (960, 384, 0x48, 0x80000),
        (480, 480, 0x48, 0x40000),
        (900, 420, 0x48, 0x80000),
        (1920, 912, 0x48, 0x200000),
        (1920, 864, 0x48, 0x200000),
        (1440, 480, 0x48, 0xc0000),
        (840, 448, 0x48, 0x80000),
        (840, 840, 0x48, 0x100000),
        (1350, 270, 0x9c, 0x210000),
        (240, 270, 0x9c, 0x60000),
        (720, 270, 0x9c, 0x120000),
        (1080, 174, 0x9c, 0x120000),
        (2010, 390, 0x9c, 0x400000),
    ];
    for (w, h, format, bytes) in sizes {
        assert_eq!(
            layout(&desc(1, format, 0x20, [w, h, 1], 1, 0, 0), false).size,
            bytes,
            "{w}x{h} {format:#x}"
        );
    }
    assert_eq!(
        layout(&desc(1, 0x48, 0, [384, 384, 1], 1, 0, 0), false).size,
        0x30000,
        "not sparse: the automatic block height"
    );
    // Monster Hunter Rise's 1024x1024 ASTC 6x6.
    let hunter = desc(1, 0x7d, 0x20, [1024, 1024, 1], 11, 0, 0);
    // SAFETY: a description of this test's.
    assert_eq!(
        (
            unsafe { pn_tex_level_gobs(&hunter, 0) },
            level_offset(&hunter, 1)
        ),
        (48, 0x90000)
    );
    // A texture under one tile is all mip tail.
    let icon = desc(1, 0x48, 0x20, [192, 160, 1], 1, 0, 0);
    let (mut w, mut h, mut d) = (0, 0, 0);
    // SAFETY: as above.
    assert_eq!(
        (
            unsafe { pn_tex_sparse_tiles(&icon, &mut w, &mut h, &mut d) },
            w,
            h
        ),
        (0, 256, 256)
    );
}

/// Mario Tennis Fever makes a 3584x3584 depth texture whose storage is level 1 of its 7168x7168 four-level shadow map. On the
/// Switch both are one storage; as an image of its own, what the game drew through it never reached the map's level 1 (a tree's
/// shadow half drawn).
#[test]
fn a_texture_over_a_level_of_another_is_found() {
    let tex = |format, w, h, levels| PnNvnTexDesc {
        samples: 1,
        ..desc(1, format, 0xc, [w, h, 1], levels, 0, 0)
    };
    let of = |p: &PnNvnTexDesc, c: &PnNvnTexDesc, offset| {
        let mut at = 0;
        // SAFETY: descriptions of this test's.
        unsafe { pn_tex_level_of(p, c, offset, &mut at) }.then_some(at)
    };
    // SAFETY: as above.
    let parent = |c: &PnNvnTexDesc, at| unsafe { pn_tex_parent_offset(c, at) };
    let (map, first) = (tex(0x33, 7168, 7168, 4), tex(0x33, 3584, 3584, 1));
    const AT: u64 = 0xC40_0000;
    assert_eq!((of(&map, &first, AT), parent(&first, 1)), (Some(1), AT));
    assert_eq!(
        of(&map, &tex(0x33, 3584, 3584, 2), AT),
        Some(1),
        "two levels"
    );
    let second = tex(0x33, 1792, 1792, 1);
    assert_eq!(
        (of(&map, &second, level_offset(&map, 2)), parent(&second, 2)),
        (Some(2), level_offset(&map, 2))
    );

    assert_eq!(of(&map, &first, AT + 0x1000), None, "inside the level");
    assert_eq!(of(&map, &first, 0), None, "the map's own start");
    assert_eq!(
        of(&map, &tex(RGBA8, 3584, 3584, 1), AT),
        None,
        "another format"
    );
    assert_eq!(
        of(&map, &tex(0x33, 3584, 1792, 1), AT),
        None,
        "another size"
    );
    assert_eq!(
        of(&map, &tex(0x33, 3584, 3584, 4), AT),
        None,
        "more levels than are left"
    );
    let linear = PnNvnTexDesc {
        flags: 0xc | LINEAR,
        ..first
    };
    assert_eq!(of(&map, &linear, AT), None, "a linear texture");
    let layered = |d: PnNvnTexDesc| PnNvnTexDesc {
        target: 4,
        depth: 2,
        ..d
    };
    let array = layered(map);
    assert_eq!(
        of(&array, &layered(first), level_offset(&array, 1)),
        None,
        "its layers are not one run of storage"
    );
}

thread_local! {
    static PREPARED: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

extern "C" fn prepare(at: *mut c_void, n: usize) {
    PREPARED.with_borrow_mut(|p| p.push((at.addr(), n)));
}

/// Writes a region into storage full of 0xA5: the result, both strides, what was prepared (from the storage's start), and
/// the bytes of the storage that changed with what they are now.
struct Wrote {
    done: LinearWrite,
    strides: (usize, usize),
    prepared: Vec<(usize, usize)>,
    changed: Vec<(usize, u8)>,
}

fn write(
    d: &PnNvnTexDesc,
    l: &PnNvnTexLayout,
    at: [i32; 4],
    more: (u32, u32, i32),
    source: usize,
) -> Wrote {
    let mut storage = vec![0xA5u8; layout(d, false).size as usize + 64];
    let from: Vec<u8> = (0..source.max(4 * at[2] as usize) * at[3] as usize)
        .map(|i| i as u8 & 0x7f)
        .collect();
    let [x, y, width, height] = at;
    let (level, layer, z) = more;
    let region = Region {
        level,
        layer,
        x,
        y,
        z,
        width,
        height,
        depth: 1,
    };
    let mut strides = Strides { storage: 0, source };
    // SAFETY: the storage holds the texture and `from` the region's rows.
    let done = unsafe {
        write_linear(
            d,
            l,
            region,
            storage.as_mut_ptr(),
            from.as_ptr(),
            &mut strides,
            prepare,
        )
    };
    let start = storage.as_ptr().addr();
    let prepared = PREPARED
        .take()
        .into_iter()
        .map(|(at, n)| (at - start, n))
        .collect();
    let changed = storage
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, b)| b != 0xA5)
        .collect();
    Wrote {
        done,
        strides: (strides.storage, strides.source),
        prepared,
        changed,
    }
}

#[test]
fn a_linear_write_touches_only_its_texels() {
    let small = |flags, stride| desc(1, RGBA8, flags, [5, 4, 1], 1, stride, 0);
    let rows =
        |start: usize, stride: usize, n: usize, row: usize, source: usize| -> Vec<(usize, u8)> {
            (0..n)
                .flat_map(|y| {
                    (0..row).map(move |i| (start + y * stride + i, (y * source + i) as u8 & 0x7f))
                })
                .collect()
        };
    // The whole of a 1920x1080 video frame (LINEAR | VIDEO_DECODE).
    let frame = desc(1, RGBA8, 0x12, [1920, 1080, 1], 1, 0, 0);
    let w = write(
        &frame,
        &layout(&frame, false),
        [0, 0, 1920, 1080],
        (0, 0, 0),
        0,
    );
    assert_eq!(
        (w.done, w.strides, w.prepared),
        (LinearWrite::Written, (7680, 7680), vec![(0, 7680 * 1080)])
    );
    assert_eq!(w.changed, rows(0, 7680, 1080, 7680, 7680));
    // The layout's own 32-byte rows with a padded source, a render target's 128-byte ones, and the game's stride before both.
    for (d, at, source, stride) in [
        (small(LINEAR, 0), [1, 1, 2, 2], 16, 32),
        (small(0x40, 0), [2, 2, 2, 1], 0, 128),
        (small(LINEAR, 256), [3, 1, 2, 2], 0, 256),
    ] {
        let w = write(&d, &layout(&d, false), at, (0, 0, 0), source);
        let start = at[1] as usize * stride + at[0] as usize * 4;
        let (n, from) = (at[3] as usize, source.max(8));
        assert_eq!((w.done, w.strides), (LinearWrite::Written, (stride, from)));
        assert_eq!(w.prepared, [(start, (n - 1) * stride + 8)]);
        assert_eq!(w.changed, rows(start, stride, n, 8, from));
    }
}

#[test]
fn a_linear_write_that_does_not_fit_writes_nothing() {
    let d = desc(1, RGBA8, LINEAR, [5, 4, 1], 1, 0, 0);
    let l = layout(&d, false);
    let short = desc(1, RGBA8, LINEAR, [5, 4, 1], 1, 16, 0);
    let volume = desc(2, RGBA8, LINEAR, [4, 4, 2], 1, 0, 0);
    let bc1 = desc(1, 0x42, LINEAR, [64, 64, 1], 1, 128, 0);
    let cut = PnNvnTexLayout { size: 16, ..l };
    // SAFETY: a description and its layout.
    assert_eq!(
        unsafe { pn_tex_linear_stride(&short, &layout(&short, false), 20) },
        16
    );
    use LinearWrite::{BadRegion, BadStride, Empty};
    for (what, d, l, at, more, source, done) in [
        (
            "the storage's rows are short",
            &short,
            &layout(&short, false),
            [0, 0, 5, 4],
            (0, 0, 0),
            0,
            BadStride,
        ),
        (
            "the source's rows are short",
            &d,
            &l,
            [0, 0, 2, 2],
            (0, 0, 0),
            4,
            BadStride,
        ),
        (
            "the storage ends",
            &d,
            &cut,
            [0, 0, 2, 2],
            (0, 0, 0),
            0,
            BadStride,
        ),
        ("no width", &d, &l, [0, 0, 0, 2], (0, 0, 0), 0, Empty),
        ("no height", &d, &l, [0, 0, 2, 0], (0, 0, 0), 0, Empty),
        (
            "past the edge",
            &d,
            &l,
            [4, 0, 2, 1],
            (0, 0, 0),
            0,
            BadRegion,
        ),
        ("a level", &d, &l, [0, 0, 1, 1], (1, 0, 0), 0, BadRegion),
        ("a layer", &d, &l, [0, 0, 1, 1], (0, 1, 0), 0, BadRegion),
        ("a slice", &d, &l, [0, 0, 1, 1], (0, 0, 1), 0, BadRegion),
        (
            "a 3D texture",
            &volume,
            &layout(&volume, false),
            [0, 0, 1, 1],
            (0, 0, 0),
            0,
            BadRegion,
        ),
        (
            "a compressed one",
            &bc1,
            &layout(&bc1, false),
            [0, 0, 4, 4],
            (0, 0, 0),
            0,
            BadRegion,
        ),
    ] {
        let w = write(d, l, at, more, source);
        assert_eq!(
            (w.done, w.prepared.len(), w.changed.len()),
            (done, 0, 0),
            "{what}"
        );
    }
}

/// The front end lays a texture out twice when its storage turns out to be a video frame's, and an image's texture is laid
/// out again for each upload: the order inside a GOB must not get lost between.
#[test]
fn a_layout_made_again_keeps_the_order_inside_a_gob() {
    let mut d = desc(1, RGBA8, 0, [64, 64, 1], 1, 0, 0);
    // SAFETY: plain numbers.
    let mut l: PnNvnTexLayout =
        unsafe { std::mem::transmute([0xA5u8; size_of::<PnNvnTexLayout>()]) };
    for (flags, is_switch2) in [(0, true), (LINEAR, true), (0, false), (0, true)] {
        d.flags = flags;
        // SAFETY: a description and room for its layout.
        unsafe { pn_tex_layout(&d, is_switch2, &mut l) };
        assert_eq!(l, layout(&d, is_switch2), "every field is written");
        assert_eq!(l.is_switch2, u32::from(is_switch2));
        let again = l;
        // SAFETY: as above.
        unsafe { pn_tex_layout(&d, again.is_switch2 != 0, &mut l) };
        assert_eq!(l, again);
        let copied = if flags == LINEAR { 0 } else { l.is_switch2 };
        assert_eq!(tiled_level(&d, &l, 0, 0).is_switch2, copied);
    }
}

#[test]
fn a_level_as_the_copies_take_it() {
    let volume = desc(2, 0x4D, 0, [34, 18, 6], 2, 0, 0);
    let l = layout(&volume, true);
    let t = tiled_level(&volume, &l, 1, 0);
    assert_eq!((t.bpb, t.row_bytes, t.rows, t.slices), (16, 80, 3, 3));
    assert_eq!((t.gobs, t.is_switch2), (2, 1));
    assert_eq!(t.base, level_offset(&volume, 1));
    let array = desc(4, RGBA8, 0, [64, 64, 3], 2, 0, 0);
    let l = layout(&array, false);
    let t = tiled_level(&array, &l, 1, 2);
    assert_eq!(t.base, 2 * l.layer_size + level_offset(&array, 1));
    let none = |d: &PnNvnTexDesc, at, layer| {
        tiled_level(d, &layout(d, true), at, layer).bpb == PnTiledLevel::default().bpb
    };
    assert!(
        none(&array, 2, 0) && none(&array, 0, 3),
        "no such level or layer"
    );
    assert!(none(&desc(1, RGBA8, LINEAR, [64, 64, 1], 1, 0, 0), 0, 0));
    assert!(
        none(&desc(10, RGBA8, 0, [64, 1, 1], 1, 0, 0), 0, 0),
        "a buffer"
    );
    assert!(
        none(&desc(5, RGBA8, 0, [64, 64, 1], 1, 0, 0), 0, 0),
        "samples"
    );
    assert!(
        none(&desc(1, 0, 0, [64, 64, 1], 1, 0, 0), 0, 0),
        "no format"
    );
}
