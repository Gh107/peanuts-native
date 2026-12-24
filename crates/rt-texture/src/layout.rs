// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How an NVN texture lies in the game's memory: its size, its alignment, and where each level starts (block-linear storage
//! of the Tegra X1). The front end answers the game from it, and the replay reads and writes the storage by it.
//!
//! The algorithm is ported from deko3d `source/dk_image.cpp` (zlib license, Copyright (C) 2018-2020 fincs): one GOB is
//! 64 bytes × 8 rows = 512 bytes; the block height, in GOBs, is picked by height × 1.5; the levels follow each other with
//! block alignment. The pixel rows of linear storage and the block depth of a packaged layout were found by digitalhivehub
//! against the original NVN driver (nxnative PR #11) and taken from MacNativeGames 3c482a7, with the shapes of
//! `tests/layout_tests.rs`.
//!
//! **Packaged textures** (`SetPackagedTextureLayout`) carry 8 bytes of layout. Byte 0's low nibble is log2 of the block
//! height (derived from 16 cases of the real game, 4 of which differ from the automatic algorithm), its high nibble log2 of
//! the block depth (3D); they take precedence. Byte 1 is log2 of the width of a 64 KB tile in GOBs, for a texture packaged in
//! tiles without the SPARSE flag: 4 for Bayonetta 3's 1024×1024 ASTC 6×6 character textures (block height 8 GOBs), 0 for a
//! texture packed as usual. The game's files hold them laid out as a sparse texture's tiled levels (level 0 48 GOBs wide
//! instead of 43, level 1 at 0x90000 instead of 0x81000) and the game creates them with flags IMAGE only; read unpadded,
//! every row of GOB blocks after the first was shifted by the padding and level 0 read 2,183 all-zero blocks, which the
//! Adreno 740 decodes as NaN (black faces and legs). Every XT1 header in five of its archives (8,123 2D textures) matches.
//! Only the levels' layout follows byte 1; the storage alignment and the sparse tile queries stay the SPARSE flag's. A SPARSE
//! texture with a packaged layout follows byte 1 too: Village in the Shade flags all its packaged ASTC 6×5 textures SPARSE,
//! and those with byte 1 = 0 are packed (a 256×1024 light shaft, 16-GOB blocks: read 16 GOBs wide instead of 11, its second
//! row of GOB blocks came out shifted by 20 block columns, hard-edged boxes on screen); its byte 1 = 4 ones are tiled.
//!
//! **Sparse textures** are mapped in 64 KB tiles: one row of blocks, 128 GOBs / (block height × block depth) wide. A level at
//! least one tile wide, high and deep is laid out with its width padded to whole tiles; the levels from the first smaller one
//! on form the mip tail, packed as usual from there, and the storage is whole tiles, 64 KB aligned. Monster Hunter Rise's
//! streamed textures come pre-swizzled that way in its files and are placed at the level offsets the host reports: laid out
//! unpadded, its 1024×1024 ASTC 6×6 textures read 2,183 all-zero blocks in level 0 and 3,043 in level 1, which ASTC decodes
//! as its error colour (magenta clothes). Unreal Engine sizes its upload buffer from the host's layout, and Yoshi's Crafted
//! World's larger level data overran it into the heap.

use crate::deswizzle::PnTiledLevel;
use crate::format::nvn_block;
use rt_config::env_store::sparse_3d_standard;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use std::ffi::c_int;

/// `NVNtextureTarget`.
/// cbindgen:ignore
pub mod target {
    pub const D1: i32 = 0;
    pub const D2: i32 = 1;
    pub const D3: i32 = 2;
    pub const D1_ARRAY: i32 = 3;
    pub const D2_ARRAY: i32 = 4;
    pub const D2_MS: i32 = 5;
    pub const D2_MS_ARRAY: i32 = 6;
    pub const CUBE: i32 = 8;
    pub const CUBE_ARRAY: i32 = 9;
    pub const BUFFER: i32 = 10;
}

/// `NVNtextureFlags`.
/// cbindgen:ignore
pub mod flag {
    pub const DISPLAY: i32 = 0x1;
    /// A shader writes it.
    pub const IMAGE: i32 = 0x4;
    /// A render target, compressed on the Switch.
    pub const COMPRESSIBLE: i32 = 0x8;
    pub const LINEAR: i32 = 0x10;
    pub const SPARSE: i32 = 0x20;
    /// Linear by itself. Persona 5 Royal creates a 16×16 RGBA8 target with flags 0x44 and stride 128; block-linear sizing
    /// gave 1024 bytes instead of 2048 and tripped its surface-memory assertion.
    pub const LINEAR_RENDER_TARGET: i32 = 0x40;
}
pub(crate) use flag::{COMPRESSIBLE, LINEAR, LINEAR_RENDER_TARGET, SPARSE};
const MINIMAL_LAYOUT: i32 = 0x200;

const GOB_BYTES: u64 = 64;
const GOB_ROWS: u64 = 8;
/// log2 of a GOB's bytes.
const GOB: u32 = 9;
const SPARSE_TILE: u64 = 0x10000;
/// The GPU's big page, which memory of a compressible kind is made of.
const BIG_PAGE: u64 = 0x10000;
/// The GOBs of a 64 KB tile.
const TILE_GOBS: u64 = 128;
/// A copy goes GOB by GOB in levels of at least this many bytes, else row by row.
const BAND_MIN_BYTES: u32 = 512 * 1024;

pub(crate) fn mip(size: u64, level: u32) -> u64 {
    size.checked_shr(level).unwrap_or(0).max(1)
}

/// `n` in units of `1 << shift`, rounded up.
fn units(n: u64, shift: u32) -> u64 {
    (n + (1 << shift) - 1) >> shift
}

/// `shift`, or the largest smaller one at which a block of `unit << shift` still is no more than twice `size`: a level's block
/// shrinks with it.
fn fit(mut shift: u32, unit: u64, size: u64) -> u32 {
    while shift > 0 && unit << (shift - 1) >= size {
        shift -= 1;
    }
    shift
}

/// log2 of an automatic block of at most 16 GOBs.
fn automatic(gobs: u64) -> u32 {
    gobs.max(1).ilog2().min(4)
}

/// log2 of the block height of a sparse 2D texture's 64 KB tile, by bytes per block; `None` for another block size.
///
/// The tile's shape in blocks is the standard one, 256×256 / 256×128 / 128×128 / 128×64 / 64×64 for 1 / 2 / 4 / 8 / 16 bytes.
/// OCTOPATH TRAVELER's world map (4096×2048 BC1, 512 block rows) is laid out in 8 GOBs where the automatic rule gives 16: read
/// with 16, its tiles came out shuffled into a patchwork; its 512×512 RGBA8 sprite sheets read right with 16, and Monster
/// Hunter Rise's packaged ASTC 6×6 carry 8. Yoshi's Crafted World ships its streamed textures in the same shapes: a 384×384
/// DXT5 level is 32 GOBs × two 8-GOB block rows, a 1350×270 BGRA8 one 88 GOBs × three 16-GOB block rows.
fn tile_height(bytes: u64) -> Option<u32> {
    match bytes {
        1 => Some(5),
        2 | 4 => Some(4),
        8 | 16 => Some(3),
        _ => None,
    }
}

/// log2 of the block height and depth of a sparse 3D texture's tile, the standard 3D block shape (Vulkan's
/// `residencyStandard3DBlockShape`, which NVIDIA's GPUs take natively): 64×32×32 / 32×32×32 / 32×32×16 / 32×16×16 / 16×16×16
/// blocks for 1 / 2 / 4 / 8 / 16 bytes per block.
///
/// Laid out with the automatic 1-GOB block height instead, Metroid Prime Remastered's 512×256×368 BC6H / DXT1 light volumes,
/// whose tiles the game maps from pages it filled in the standard shape, were deswizzled scattered over the volume: the
/// volumetric fog and the arm came out unlit. Sizes are unchanged for whole tiles.
fn tile_3d(bytes: u64) -> Option<(u32, u32)> {
    match bytes {
        1 | 2 => Some((2, 5)),
        4 => Some((2, 4)),
        8 | 16 => Some((1, 4)),
        _ => None,
    }
}

/// What the rules go by.
struct Shape {
    /// Bytes per block, and a block's texels.
    bytes: u64,
    bw: u64,
    bh: u64,
    dims: u32,
    layered: bool,
    width: u64,
    height: u64,
    /// The depth, or the number of layers.
    depth: u64,
    /// Samples across and down.
    sx: u64,
    sy: u64,
    levels: u32,
    sparse: bool,
    linear: bool,
    buffer: bool,
    /// The packaged layout's block height and depth.
    packaged: Option<(u32, u32)>,
    /// GOB columns of a 64 KB tile of a texture packaged in tiles.
    packaged_tile: Option<u64>,
}

/// A 64 KB tile: its GOB columns, and log2 of its rows and slices in GOBs.
#[derive(Clone, Copy)]
struct Tile {
    gobs: u64,
    height: u32,
    depth: u32,
}

/// A level in blocks: bytes of a row, rows, slices.
#[derive(Clone, Copy)]
struct Size {
    bytes: u64,
    rows: u64,
    slices: u64,
}

impl Size {
    /// At least one tile wide, high and deep.
    fn holds(self, tile: Tile) -> bool {
        self.bytes >= tile.gobs * GOB_BYTES
            && self.rows >= GOB_ROWS << tile.height
            && self.slices >= 1 << tile.depth
    }
}

/// Where a level lies in its layer.
struct Level {
    offset: u64,
    /// GOB columns, padded to whole tiles in a tiled level.
    gobs: u64,
    /// Its own block, as log2.
    block: (u32, u32),
}

impl Shape {
    fn new(d: &PnNvnTexDesc) -> Self {
        let (bytes, bw, bh) = nvn_block(d.format);
        let (dims, layered) = match d.target {
            target::D1 => (1, false),
            target::D1_ARRAY => (1, true),
            target::D3 => (3, false),
            target::D2_ARRAY | target::D2_MS_ARRAY | target::CUBE | target::CUBE_ARRAY => (2, true),
            _ => (2, false),
        };
        let depth = match d.target {
            // The layers of a 1D array are in the height.
            target::D1_ARRAY => d.height,
            target::CUBE => 6,
            // A cube array's depth counts layer-faces, as in OpenGL (DRAGON QUEST XI S: 510 for 85 cubes).
            target::D3 | target::D2_ARRAY | target::D2_MS_ARRAY | target::CUBE_ARRAY => d.depth,
            _ => 1,
        };
        let (sx, sy) = match d.samples {
            2 => (2, 1),
            4 => (2, 2),
            8 => (4, 2),
            _ => (1, 1),
        };
        let linear = d.flags & (LINEAR | LINEAR_RENDER_TARGET) != 0;
        let buffer = d.target == target::BUFFER;
        let of_tiles = d.pkg_block_h as u32 >> 16 & 0xff;
        let block = (d.pkg_block_h as u32).wrapping_sub(1) & 0xff;
        Self {
            bytes: bytes.into(),
            bw: bw.max(1).into(),
            bh: bh.max(1).into(),
            dims,
            layered,
            width: d.width.into(),
            height: if dims == 1 { 1 } else { d.height.into() },
            depth: depth.max(1).into(),
            sx,
            sy,
            levels: d.levels.max(1),
            sparse: d.flags & SPARSE != 0 && !linear && !buffer,
            linear,
            buffer,
            packaged: (d.pkg_block_h != 0).then_some(match dims {
                1 => (0, 0),
                2 => (block & 0xf, 0),
                _ => (block & 0xf, block >> 4),
            }),
            packaged_tile: ((1..=7).contains(&of_tiles) && !linear && !buffer)
                .then(|| 1 << of_tiles),
        }
    }

    /// Whether it has GOBs at all.
    fn tiled(&self) -> bool {
        self.bytes != 0 && !self.linear && !self.buffer
    }

    fn level(&self, level: u32) -> Size {
        self.level_with(level, (self.sx, self.sy))
    }

    fn level_with(&self, level: u32, (sx, sy): (u64, u64)) -> Size {
        // Most formats have blocks of one texel.
        let blocks = |texels: u64, of: u64| if of == 1 { texels } else { texels.div_ceil(of) };
        let row = blocks(mip(self.width * sx, level), self.bw);
        Size {
            bytes: row * self.bytes,
            rows: match self.dims {
                1 => 1,
                _ => blocks(mip(self.height * sy, level), self.bh),
            },
            slices: if self.dims == 3 {
                mip(self.depth, level)
            } else {
                1
            },
        }
    }

    /// The tile of a sparse texture with this block: of the standard height for its block size, or its own when it has a
    /// packaged layout or another block size.
    fn tile(&self, block: (u32, u32)) -> Tile {
        let standard = (self.dims == 2 && self.packaged.is_none()).then(|| tile_height(self.bytes));
        let height = standard.flatten().unwrap_or(block.0);
        Tile {
            gobs: (TILE_GOBS >> (height + block.1)).max(1),
            height,
            depth: block.1,
        }
    }

    /// log2 of the first level's block height and depth.
    fn block(&self) -> (u32, u32) {
        if let Some(own) = self.packaged {
            return own;
        }
        // A sparse texture whose first level is at least one tile takes the tile's block instead of the automatic one. A
        // smaller one is all mip tail and keeps the automatic height: Yoshi's Crafted World's 192×160 DXT5 loading icon (12 ×
        // 5 GOBs) is laid out in 4 GOBs, its 384×384 DXT1 textures (12 GOBs wide, 96 block rows) in 16; read with 8, the icon
        // lost its right half and bottom to the padding.
        let first = match self.dims {
            3 => self.level_with(0, (1, 1)),
            _ => self.level(0),
        };
        let standard = |(height, depth): (u32, u32)| {
            let gobs = TILE_GOBS >> (height + depth);
            let tile = Tile {
                gobs,
                height,
                depth,
            };
            (self.sparse && first.holds(tile)).then_some((height, depth))
        };
        match self.dims {
            // The driver truncates the height in blocks × 1.5 / 8 before it picks the power of two (found by MacNativeGames;
            // Touchable checked 16 such textures of Rhythm Heaven Groove). Rounded up, 6 to 10, 17 to 21, 38 to 42 and 81 to 85
            // block rows got one step more: that game's 672×160 and 1232×160 BC7 textures (40 block rows) need 4 GOBs, not 8
            // (the calibration screen's beat numbers came out torn).
            2 => tile_height(self.bytes)
                .and_then(|height| standard((height, 0)))
                .unwrap_or_else(|| (automatic(first.rows * 3 / 16), 0)),
            3 => tile_3d(self.bytes)
                .filter(|_| sparse_3d_standard())
                .and_then(standard)
                .unwrap_or_else(|| (0, automatic(self.depth + self.depth / 2))),
            _ => (0, 0),
        }
    }

    fn at(&self, level: u32, block: (u32, u32)) -> Level {
        let mut tile = self.tile(block);
        let mut tiled = self.sparse && self.packaged.is_none();
        if let Some(gobs) = self.packaged_tile {
            (tile.gobs, tiled) = (gobs, true);
        }
        let mut offset = 0;
        for i in 0.. {
            let size = self.level(i);
            let own = (
                fit(block.0, GOB_ROWS, size.rows),
                fit(block.1, 1, size.slices),
            );
            let mut gobs = size.bytes.div_ceil(GOB_BYTES);
            // The first smaller level starts the mip tail.
            tiled = tiled && size.holds(tile);
            if tiled {
                gobs = gobs.next_multiple_of(tile.gobs);
            }
            if i == level {
                return Level {
                    offset,
                    gobs,
                    block: own,
                };
            }
            let rows = units(size.rows.div_ceil(GOB_ROWS), own.0);
            let slices = units(size.slices, own.1);
            let blocks = gobs.wrapping_mul(rows).wrapping_mul(slices);
            offset = (blocks << (GOB + own.0 + own.1)).wrapping_add(offset);
        }
        unreachable!("the levels are counted up to the one asked for")
    }

    /// The bytes of one layer, all levels: a sparse texture's whole tiles, a layered one's aligned to its block.
    fn layer(&self, block: (u32, u32)) -> u64 {
        let mut bytes = self.at(self.levels, block).offset;
        if self.sparse {
            bytes = bytes.next_multiple_of(SPARSE_TILE);
        }
        if self.layered {
            let rows = self.height.div_ceil(self.bh);
            let own = fit(block.0, GOB_ROWS, rows) + fit(block.1, 1, self.depth);
            bytes = units(bytes, GOB + own) << (GOB + own);
        }
        bytes
    }

    fn layout(&self, d: &PnNvnTexDesc) -> PnNvnTexLayout {
        let layers = if self.layered { self.depth } else { 1 };
        let plain = |size: u64, align: u64| PnNvnTexLayout {
            size,
            layer_size: size,
            align: align as u32,
            layers: layers as u32,
            bpb: self.bytes as u32,
            tileH: 0,
            tileD: 0,
            is_switch2: 0,
        };
        if self.bytes == 0 {
            return plain(0, 512);
        }
        if self.buffer {
            let align = if self.bytes == 12 { 4 } else { self.bytes };
            return plain(self.bytes * self.width, align);
        }
        if self.linear {
            let target = d.flags & LINEAR_RENDER_TARGET != 0;
            let align = if target { 128 } else { 32 };
            let row = self.width.div_ceil(self.bw) * self.bytes;
            let stride = match d.stride {
                0 => row.next_multiple_of(align),
                stride => stride.into(),
            };
            // The driver counts pixel rows, also for block-compressed formats.
            return plain(stride * self.height, align);
        }
        let mut block = self.block();
        let mut layer = self.layer(block);
        // The driver keeps the automatic block only when the whole layer is no larger than with 1-GOB blocks, else it takes
        // those (digitalhivehub's driver sweep, nxnative PR #11: no difference left outside SPARSE). A packaged layout and a
        // sparse texture's tiles keep their own. Tears of the Kingdom's Depths: two 320×320 RGB5A1 / RGB565 textures sit right
        // before mesh data in one resource and take 204,800 bytes each; laid out with the automatic 16 GOBs (245,760 bytes),
        // WriteTexels overwrote the mesh behind them and the terrain came out as huge stretched walls (GitHub issue #183).
        let minimal = d.flags & MINIMAL_LAYOUT != 0 && self.packaged.is_none() && !self.sparse;
        if minimal && block != (0, 0) {
            let least = self.layer((0, 0));
            if least != layer {
                (block, layer) = ((0, 0), least);
            }
        }
        let align = if self.sparse { SPARSE_TILE } else { 512 };
        PnNvnTexLayout {
            size: layer.wrapping_mul(layers),
            layer_size: layer,
            tileH: block.0,
            tileD: block.1,
            ..plain(0, align)
        }
    }
}

/// `is_switch2`: the bytes inside a GOB are in the Switch 2's order.
pub fn layout(d: &PnNvnTexDesc, is_switch2: bool) -> PnNvnTexLayout {
    PnNvnTexLayout {
        is_switch2: is_switch2.into(),
        ..Shape::new(d).layout(d)
    }
}

/// Whether the Switch keeps the texture in memory of a compressible kind: block-linear with the COMPRESSIBLE flag, and a depth or
/// stencil format or a colour one of 4, 8 or 16 bytes. Smaller colour texels and block-compressed formats have no such kind.
fn compressible(d: &PnNvnTexDesc) -> bool {
    let block_linear = d.flags & (LINEAR | LINEAR_RENDER_TARGET) == 0 && d.target != target::BUFFER;
    d.flags & COMPRESSIBLE != 0
        && block_linear
        && match d.format {
            0x31..=0x36 => true, // STENCIL8 to DEPTH32F_STENCIL8
            colour => matches!(nvn_block(colour), (4 | 8 | 16, 1, 1)),
        }
}

/// The bytes and the alignment NVN tells the game to give a texture of layout `l`: whole 64 KB pages for a compressible one.
///
/// STEINS;GATE ELITE (SDK 5.4.0) compares the answer with its own sum for a 960×540 RGBA8 target, 0x260000 bytes, and ends itself
/// at 0x258000 (found by nxnative, f9a072ab9). The padding holds no texels, so `l` stays without it: what the replay tracks,
/// uploads and takes for shared storage ends with the last layer, also where a pool ends there.
pub fn reported(d: &PnNvnTexDesc, l: &PnNvnTexLayout) -> (u64, u32) {
    if compressible(d) {
        (l.size.next_multiple_of(BIG_PAGE), BIG_PAGE as u32)
    } else {
        (l.size, l.align)
    }
}

/// A level of a block-linear texture; `None` for any other.
fn level(d: &PnNvnTexDesc, level: u32) -> Option<Level> {
    let shape = Shape::new(d);
    shape.tiled().then(|| {
        let l = shape.layout(d);
        shape.at(level, (l.tileH, l.tileD))
    })
}

pub fn level_offset(d: &PnNvnTexDesc, at: u32) -> u64 {
    level(d, at).map_or(0, |l| l.offset)
}

/// A level of a layer of the texture with this layout, for the copies ([`crate::deswizzle`]); without bytes per block for a
/// texture they do not take (linear, more than one sample, a buffer) or a level or layer it does not have.
pub fn tiled_level(d: &PnNvnTexDesc, l: &PnNvnTexLayout, at: u32, layer: u32) -> PnTiledLevel {
    let shape = Shape::new(d);
    let samples = d.samples > 1 || matches!(d.target, target::D2_MS | target::D2_MS_ARRAY);
    if samples || at >= shape.levels.min(32) || layer >= l.layers {
        return PnTiledLevel::default();
    }
    let size = shape.level(at);
    let (Some(place), Ok(row_bytes)) = (level(d, at), u32::try_from(size.bytes)) else {
        return PnTiledLevel::default();
    };
    PnTiledLevel {
        base: u64::from(layer) * l.layer_size + place.offset,
        bpb: shape.bytes as u32,
        row_bytes,
        rows: size.rows as u32,
        slices: size.slices as u32,
        gobs: place.gobs as u32,
        th: place.block.0,
        td: place.block.1,
        is_switch2: l.is_switch2,
        band_min: BAND_MIN_BYTES,
    }
}

/// A sparse texture's 64 KB tile in texels, and how many of its levels are tiled: those before its mip tail. No tile and 0
/// for a texture that is not sparse.
pub fn tiled_levels(d: &PnNvnTexDesc) -> ([u32; 3], u32) {
    let shape = Shape::new(d);
    if !shape.sparse || shape.bytes == 0 {
        return ([0; 3], 0);
    }
    let l = shape.layout(d);
    let tile = shape.tile((l.tileH, l.tileD));
    let rows = (GOB_ROWS << tile.height) * shape.bh / shape.sy;
    let texels = [
        (tile.gobs * GOB_BYTES / shape.bytes * shape.bw / shape.sx) as u32,
        if shape.dims == 1 { 1 } else { rows as u32 },
        if shape.dims == 3 { 1 << tile.depth } else { 1 },
    ];
    let levels = (0..shape.levels).take_while(|&at| shape.level(at).holds(tile));
    (texels, levels.count() as u32)
}

/// A single-layer, single-sample, block-linear 2D texture that is not sparse: its levels are one run of storage.
fn one_run(d: &PnNvnTexDesc) -> bool {
    let plain = d.flags & (LINEAR | SPARSE | LINEAR_RENDER_TARGET) == 0 && d.samples <= 1;
    d.target == target::D2 && plain && nvn_block(d.format).0 != 0
}

/// The level of `p` a texture `c` starts at whose storage starts `offset` bytes into `p`'s.
///
/// On the Switch textures over the same pool memory are one storage, so a texture whose storage starts at level k of a larger
/// one's (a shadow map's level drawn through a texture of its own: Mario Tennis Fever's 3584×3584 depth texture over level 1 of
/// its 7168×7168 one) reads and writes those levels. Every level j of `c` must be level k + j of `p`: the same format, texel
/// size, offset from `c`'s start, block and GOB width, and no more bytes than `p`'s level holds.
fn level_of(p: &PnNvnTexDesc, c: &PnNvnTexDesc, offset: u64) -> Option<u32> {
    if offset == 0 || !one_run(p) || !one_run(c) || p.format != c.format {
        return None;
    }
    let (levels, own) = (p.levels.max(1), c.levels.max(1));
    let first = (1..levels).find(|&k| level_offset(p, k) >= offset)?;
    if level_offset(p, first) != offset || first + own > levels {
        return None;
    }
    let end = |d: &PnNvnTexDesc, at: u32| {
        if at + 1 < d.levels.max(1) {
            level_offset(d, at + 1)
        } else {
            Shape::new(d).layout(d).layer_size
        }
    };
    let same = (0..own).all(|j| {
        let at = first + j;
        let texels = |d: &PnNvnTexDesc, at| (mip(d.width.into(), at), mip(d.height.into(), at));
        let (Some(pl), Some(cl)) = (level(p, at), level(c, j)) else {
            return false;
        };
        texels(p, at) == texels(c, j)
            && pl.offset - offset == cl.offset
            && end(c, j) - cl.offset <= end(p, at) - pl.offset
            && pl.block == cl.block
            && pl.gobs == cl.gobs
    });
    same.then_some(first)
}

/// An NVN format's bytes per block, 0 for an unknown one. `width` and `height`, which may be null, take a block's texels.
///
/// # Safety
/// `width` and `height` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_block(
    format: c_int,
    width: *mut c_int,
    height: *mut c_int,
) -> c_int {
    let (bytes, w, h) = nvn_block(format);
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(width) = width.as_mut() {
            *width = w.max(1).into();
        }
        if let Some(height) = height.as_mut() {
            *height = h.max(1).into();
        }
    }
    bytes.into()
}

/// The texture's storage; every field of `out` is written. `is_switch2`: the bytes inside a GOB are in the Switch 2's order,
/// as in the textures of its games.
///
/// # Safety
/// `d` must point to a description; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_layout(
    d: *const PnNvnTexDesc,
    is_switch2: bool,
    out: *mut PnNvnTexLayout,
) {
    // SAFETY: the caller's contract.
    unsafe { out.write(layout(&*d, is_switch2)) }
}

/// A level of a layer for the copies: [`tiled_level`].
///
/// # Safety
/// `d` and `l` must point to a description and its layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tiled_level(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    at: u32,
    layer: u32,
) -> PnTiledLevel {
    // SAFETY: the caller's contract.
    unsafe { tiled_level(&*d, &*l, at, layer) }
}

/// Where a level starts in its layer; 0 for a texture that is not block-linear.
///
/// # Safety
/// `d` must point to a description.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_level_offset(d: *const PnNvnTexDesc, at: u32) -> u64 {
    // SAFETY: the caller's contract.
    level_offset(unsafe { &*d }, at)
}

/// For the tests of the layout alone (`t_tex.c`, `tests/old_c`): the copies take [`tiled_level`]. The GOB columns a level is laid out with: its width in GOBs, padded to whole 64 KB tiles in a sparse texture's tiled
/// levels; 0 for a texture that is not block-linear.
///
/// # Safety
/// `d` must point to a description.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_level_gobs(d: *const PnNvnTexDesc, at: u32) -> u32 {
    // SAFETY: the caller's contract.
    level(unsafe { &*d }, at).map_or(0, |l| l.gobs as u32)
}

/// For the tests of the layout alone, as [`pn_tex_level_gobs`]. The block a level uses, as log2 of its GOBs: it shrinks with the level's block rows and slices.
///
/// # Safety
/// `d` must point to a description; `height` and `depth` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_level_block(
    d: *const PnNvnTexDesc,
    at: u32,
    height: *mut u32,
    depth: *mut u32,
) {
    // SAFETY: the caller's contract.
    unsafe { (*height, *depth) = level(&*d, at).map_or((0, 0), |l| l.block) }
}

/// Whether `c`, whose storage starts `offset` bytes into `p`'s, lies over levels of `p`; `at` takes the first of them, from 1.
///
/// # Safety
/// `p` and `c` must point to descriptions; `at` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_level_of(
    p: *const PnNvnTexDesc,
    c: *const PnNvnTexDesc,
    offset: u64,
    at: *mut u32,
) -> bool {
    // SAFETY: the caller's contract.
    let found = unsafe { level_of(&*p, &*c, offset) };
    if let Some(first) = found {
        // SAFETY: as above.
        unsafe { *at = first };
    }
    found.is_some()
}

/// Where level `at` starts in a texture of `c`'s shape 2^at times larger, with `at` levels more: a candidate for
/// [`pn_tex_level_of`] lies that many bytes before `c`'s storage. 0: none.
///
/// # Safety
/// `c` must point to a description.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_parent_offset(c: *const PnNvnTexDesc, at: u32) -> u64 {
    // SAFETY: the caller's contract.
    let c = unsafe { &*c };
    let larger = |size: u32| u64::from(size) << at;
    if !(1..=15).contains(&at) || !one_run(c) || larger(c.width.max(c.height)) > 65536 {
        return 0;
    }
    let parent = PnNvnTexDesc {
        width: c.width << at,
        height: c.height << at,
        levels: c.levels.max(1) + at,
        ..*c
    };
    level_offset(&parent, at)
}

/// How many levels of a sparse texture are tiled, those before its mip tail, and one 64 KB tile in texels; 0 and no tile for
/// a texture that is not sparse.
///
/// # Safety
/// `d` must point to a description; `width`, `height` and `depth` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_sparse_tiles(
    d: *const PnNvnTexDesc,
    width: *mut u32,
    height: *mut u32,
    depth: *mut u32,
) -> c_int {
    // SAFETY: the caller's contract.
    let (tile, levels) = tiled_levels(unsafe { &*d });
    // SAFETY: as above.
    unsafe { (*width, *height, *depth) = (tile[0], tile[1], tile[2]) };
    levels as c_int
}
