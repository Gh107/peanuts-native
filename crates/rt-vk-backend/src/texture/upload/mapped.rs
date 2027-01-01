// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A sparse pool's texture: what the physical pages mapped behind it hold, gathered through the page table and taken out by
//! bands (including 3D volumes by block-row x depth-slab bands). Unmapped bands are zero texels from a buffer kept for them; runs of mapped ones go
//! through at most 16 MiB of scratch, their unmapped pages as zeros, so staging takes the mapped bytes and not whole levels
//! (6144x6144 RGBA8 arrays are 144 MiB a level, half of it mapped; 8192x8192x68 arrays have a few MiB in all).
//!
//! In a tiled level of a sparse residency image a band is one row of 64 KB tiles. Each changed tile gets memory when a page
//! of it is mapped, and loses it when none is; only tiles with memory are copied, the others read as zero.

use super::super::bands3d::{Bands3d, deswizzle_box};
use super::super::vk::*;
use super::super::{Tex, tex};
use super::tracked::{pn_mem_vp_any, pn_mem_vp_copy, pn_mem_vp_since};
use super::{Completion, Room, UploadError, rows_region};
use crate::diag::cfmt::Hex;
use rt_texture::image::PnTexImg;
use rt_texture::layout::{target, tiled_level};
use rt_texture::sparse::level_range;
use rt_texture::upload::{
    Bands, LevelShape, Rows, fill_zero_texels, is_astc, is_decoded, zero_astc_blocks,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

const MIB: f64 = 1_048_576.0;
/// Bytes of a residency image's tile.
const TILE: u64 = 0x10000;
/// The zero buffer: half of it zeros, half ASTC blocks of zero texels.
const ZEROS: usize = 2 << 20;

/// What a band gets.
const LEFT: u8 = 0;
const ZERO: u8 = 1;
const GATHERED: u8 = 2;

/// What an upload did, for its line.
#[derive(Default)]
struct Tally {
    parts: u32,
    empty: u32,
    staged: usize,
    zeroed: usize,
    mapped: u64,
}

/// A level of a layer being uploaded.
struct Part<'a> {
    im: &'a PnTexImg,
    shape: LevelShape,
    bands: Bands,
    bands3d: Option<Bands3d>,
    /// In the image and in the texture.
    level: u32,
    of: u32,
    layer: u32,
    /// Its place in the storage.
    start: u64,
    len: u64,
    /// It is bound tile by tile.
    tiled: bool,
}

/// The CPU's copies: the storage bytes of a run, and BCn blocks to decode.
#[derive(Default)]
struct Rooms {
    storage: Room,
    blocks: Room,
}

impl Part<'_> {
    fn at(&self, offset: u64) -> u64 {
        self.im.mem.addr() as u64 + self.start + offset
    }

    /// Whether some page of these bytes is mapped.
    fn has_pages(&self, offset: u64, n: u64) -> bool {
        pn_mem_vp_any(self.im.vpool.cast(), self.at(offset), n)
    }

    /// Whether these bytes may have changed since a generation of the mappings and a stamp of the CPU's writes; None: all.
    fn changed(&self, offset: u64, n: u64, since: Option<(u64, u64)>) -> bool {
        since.is_none_or(|(generation, stamp)| {
            pn_mem_vp_since(self.im.vpool.cast(), self.at(offset), n, generation, stamp)
        })
    }

    /// Tiles across the level.
    fn tiles(&self) -> u32 {
        self.shape.w.div_ceil(self.im.rs_tw)
    }

    fn band_count(&self) -> u32 {
        self.bands3d.map_or(self.bands.n, |b| b.n)
    }

    fn band_range(&self, k: u32) -> (u64, u64) {
        self.bands3d
            .map_or_else(|| self.bands.range(k, self.len), |b| b.range(k, self.len))
    }

    fn band_run(&self, states: &[u8], k: u32) -> u32 {
        self.bands3d
            .map_or_else(|| self.bands.run(states, k), |b| b.run(states, k))
    }

    /// `(y0, y1, z0, z1)` in storage blocks/slices for band run `[k, end)`.
    fn band_box(&self, k: u32, end: u32) -> (u32, u32, u32, u32) {
        if let Some(b) = self.bands3d {
            b.box_of(k, end)
        } else {
            let (y0, y1) = self.bands.block_rows(k, end);
            (y0, y1, 0, self.shape.z)
        }
    }

    fn band_state(&self, k: u32, since: Option<(u64, u64)>) -> u8 {
        let (at, n) = self.band_range(k);
        // a band is redone only when it changed, being unmapped included: a run never mixes changed and unchanged ones
        if n == 0 {
            u8::from(since.is_none())
        } else if !self.changed(at, n, since) {
            LEFT
        } else if self.has_pages(at, n) {
            GATHERED
        } else {
            ZERO
        }
    }
}

impl Tex {
    /// Uploads what changed `since`, None: everything. `bind_only`: only tiles get and lose memory, the content is the GPU's.
    pub(super) fn upload_mapped(
        &self,
        im: &PnTexImg,
        cmd: Handle,
        since: Option<(u64, u64)>,
        bind_only: bool,
    ) -> Completion {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let mut tally = Tally::default();
        // cut short or not, what was done is said
        let done = self.upload_levels(im, cmd, since, bind_only, &mut tally);
        if tally.parts != 0 && SAID.fetch_add(1, Relaxed) < 64 {
            self.log(format!(
                "sparse texture serial {} {}x{} layers {} levels {}+{} of {} format {}: {} levels x layers uploaded ({} with nothing mapped), {:.1} MiB through staging, {:.1} MiB of zero texels, {:.1} MiB of pages mapped behind them{}",
                im.serial,
                im.d.width,
                im.d.height,
                im.layers,
                im.base,
                im.levels,
                im.base + im.levels,
                Hex(u64::from(im.d.format as u32)),
                tally.parts,
                tally.empty,
                tally.staged as f64 / MIB,
                tally.zeroed as f64 / MIB,
                tally.mapped as f64 / MIB,
                if since.is_none() { "" } else { " (changed since the last upload)" }
            ));
        }
        done
    }

    fn upload_levels(
        &self,
        im: &PnTexImg,
        mut cmd: Handle,
        since: Option<(u64, u64)>,
        bind_only: bool,
        tally: &mut Tally,
    ) -> Completion {
        let mut rooms = Rooms::default();
        for level in 0..im.levels {
            let of = level + im.base;
            let shape = LevelShape::new(im, &im.d, level);
            let bands = Bands::new(&im.d, &im.L, of, &shape.stored);
            let (_, lvl_len) = level_range(&im.d, &im.L, of, 0);
            let bands3d = (im.d.target == target::D3 && lvl_len > (16 << 20))
                .then(|| {
                    let tl = tiled_level(&im.d, &im.L, of, 0);
                    Bands3d::from_tiled(&tl, shape.stored.down, shape.z, shape.stored.pitch)
                })
                .flatten();
            for layer in 0..im.layers {
                let (start, len) = level_range(&im.d, &im.L, of, layer);
                let mut part = Part {
                    im,
                    shape,
                    bands,
                    bands3d,
                    level,
                    of,
                    layer,
                    start,
                    len,
                    tiled: false,
                };
                if len == 0 || !part.changed(0, len, since) {
                    continue;
                }
                part.tiled = self.is_tiled(&part);
                // the levels past the tiled ones have memory from the start
                if bind_only && !part.tiled {
                    continue;
                }
                let states: Vec<u8> = (0..part.band_count())
                    .map(|k| {
                        if part.tiled {
                            self.bind_band(&part, k, since)
                        } else {
                            part.band_state(k, since)
                        }
                    })
                    .collect();
                if !bind_only {
                    cmd = self.upload_part(&part, cmd, &states, &mut rooms, tally)?;
                }
            }
        }
        Ok(())
    }

    /// The bands of a level of a layer; the command buffer to go on in, an error if cut short.
    fn upload_part(
        &self,
        part: &Part,
        mut cmd: Handle,
        states: &[u8],
        rooms: &mut Rooms,
        tally: &mut Tally,
    ) -> Result<Handle, UploadError> {
        let mut alive = true;
        let mut next = 0;
        let nb = part.band_count();
        while next < nb && alive {
            let (k, end) = (next, part.band_run(states, next));
            next = end;
            if states[k as usize] == LEFT {
                continue;
            }
            match self.upload_run(part, cmd, [k, end], states[k as usize], rooms, tally)? {
                Some(on) => cmd = on,
                None => alive = false,
            }
        }
        if states.iter().any(|&s| s != LEFT) {
            tally.parts += 1;
            tally.empty += u32::from(!part.has_pages(0, part.len));
        }
        alive.then_some(cmd).ok_or(UploadError::Interrupted)
    }

    /// Bands `[k, end)`, all in one state. The command buffer to go on in, or none when the GPU hangs.
    fn upload_run(
        &self,
        part: &Part,
        cmd: Handle,
        [k, end]: [u32; 2],
        state: u8,
        rooms: &mut Rooms,
        tally: &mut Tally,
    ) -> Result<Option<Handle>, UploadError> {
        let (im, shape) = (part.im, &part.shape);
        let astc = is_astc(im.f.vk);
        let (y0, y1, z0, z1) = part.band_box(k, end);
        let nz = z1 - z0;
        // the rows of the image's blocks: of decoded ones, four texels to a block
        let rows = if is_decoded(&im.d, &im.f) {
            [y0 * 4, (y1 * 4).min(shape.h)]
        } else {
            [y0, y1]
        };
        let size = (rows[1] - rows[0]) as usize * shape.image.pitch * nz as usize;
        let use_zero_buf = im.d.target != target::D3 || part.bands3d.is_some();
        if state == ZERO && use_zero_buf && self.copy_zeros(part, cmd, rows, [z0, z1]) {
            tally.zeroed += size;
            return Ok(Some(cmd));
        }
        let Some(s) = self.scratch(size, 16) else {
            self.say_red(&format!(
                "sparse texture serial {}: no scratch memory for level {} layer {} ({size} bytes)",
                im.serial, part.of, part.layer
            ));
            return Err(UploadError::NoMemory);
        };
        if state == ZERO {
            // SAFETY: scratch of `size` bytes.
            fill_zero_texels(unsafe { std::slice::from_raw_parts_mut(s.ptr, size) }, astc);
            tally.zeroed += size;
        } else {
            self.gather(part, [k, end], s.ptr, rooms, tally)?;
            tally.staged += size;
        }
        if part.tiled {
            self.copy_tiles(part, cmd, &s, [k, end]);
        } else {
            let (bw, bh) = (u32::from(im.f.bw), u32::from(im.f.bh));
            let top = rows[0] * bh;
            let region = BufferImageCopy {
                buffer_offset: s.offset,
                row_length: shape.image.across * bw,
                image_height: (rows[1] - rows[0]) * bh,
                aspect: im.aspect,
                level: part.level,
                layer: part.layer,
                layers: 1,
                offset: [0, top as i32, z0 as i32],
                extent: [shape.w, (rows[1] * bh).min(shape.h) - top, nz],
            };
            self.copy_in(cmd, s.buffer, im, &[region]);
        }
        Ok(self.go_on(cmd))
    }

    /// The texels of bands `[k, end)` to `to`, from their mapped pages.
    fn gather(
        &self,
        part: &Part,
        [k, end]: [u32; 2],
        to: *mut u8,
        rooms: &mut Rooms,
        tally: &mut Tally,
    ) -> Completion {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let (im, shape) = (part.im, &part.shape);
        let decoded = is_decoded(&im.d, &im.f);
        let first = part.band_range(k).0;
        let (at, n) = part.band_range(end - 1);
        let bytes = at + n - first;
        let Some(storage) = rooms.storage.of(bytes as usize) else {
            self.say_red(&format!(
                "sparse texture serial {}: copy of {bytes} bytes not allocated",
                im.serial
            ));
            return Err(UploadError::NoMemory);
        };
        // SAFETY: room for these bytes, all of which are written.
        let missing =
            unsafe { pn_mem_vp_copy(im.vpool.cast(), storage.cast(), part.at(first), bytes) };
        tally.mapped += bytes - missing;
        if is_astc(im.f.vk) {
            // SAFETY: written just now.
            zero_astc_blocks(unsafe { std::slice::from_raw_parts_mut(storage, bytes as usize) });
        }
        let (y0, y1, z0, z1) = part.band_box(k, end);
        let nz = z1 - z0;
        let tl = tiled_level(&im.d, &im.L, part.of, part.layer);
        let rows = Rows {
            level: tl,
            y0,
            y1,
            pitch: shape.stored.pitch,
        };
        let blocks = if decoded {
            let size = (y1 - y0) as usize * shape.stored.pitch * nz as usize;
            let Some(blocks) = rooms.blocks.of(size) else {
                self.say_red(&format!(
                    "sparse texture serial {}: BCn scratch {size} bytes not allocated",
                    im.serial
                ));
                return Err(UploadError::NoMemory);
            };
            blocks
        } else {
            to
        };
        // The level lies at its offset in the whole storage, of which this copy has just the run's bytes.
        let whole = storage.wrapping_sub((part.start + first) as usize);
        // SAFETY: the run's bytes hold this slab-box; room for them.
        let ok = if part.bands3d.is_some() {
            unsafe { deswizzle_box(&tl, whole, blocks, shape.stored.pitch, y0, y1, z0, z1) }
        } else {
            unsafe { rows.take(whole, blocks) }
        };
        if !ok {
            self.red_once(&SAID, || {
                format!(
                    "texture serial {} format {} target {}: no CPU deswizzle",
                    im.serial,
                    Hex(u64::from(im.d.format as u32)),
                    im.d.target
                )
            });
            return Err(UploadError::Invalid);
        }
        if decoded {
            let h = (y1 * 4).min(shape.h) - y0 * 4;
            let size = [shape.w, h, nz];
            let pitch = shape.stored.pitch;
            // SAFETY: the blocks just taken out, and room for their texels.
            unsafe { self.decode(im.d.format, size, blocks, pitch, to, shape.image.pitch) };
        }
        Ok(())
    }

    /// Rows `[y0, y1)` across slices `[z0, z1)` of the image's blocks as zero texels, without staging.
    /// false: there is no such buffer, or a row is longer than it.
    fn copy_zeros(&self, part: &Part, cmd: Handle, [y0, y1]: [u32; 2], [z0, z1]: [u32; 2]) -> bool {
        let (im, shape) = (part.im, &part.shape);
        let rows = (ZEROS / shape.image.pitch) as u32;
        if rows == 0 {
            return false;
        }
        let Some(buffer) = self.zeros() else {
            return false;
        };
        let zeros = super::PnVkbKeptMemory {
            buffer,
            offset: if is_astc(im.f.vk) { ZEROS as u64 } else { 0 },
            ptr: null_mut(),
        };
        let regions: Vec<_> = if part.bands3d.is_some() {
            let (bw, bh) = (u32::from(im.f.bw), u32::from(im.f.bh));
            let mut regions = Vec::new();
            for z in z0..z1 {
                for y in (y0..y1).step_by(rows as usize) {
                    let piece = [y, y1.min(y + rows)];
                    let at = [part.level, part.layer];
                    let mut r = BufferImageCopy {
                        image_height: 0,
                        ..rows_region(im, &zeros, shape, at, piece)
                    };
                    r.offset[2] = z as i32;
                    r.extent = [shape.w, (piece[1] * bh).min(shape.h) - piece[0] * bh, 1];
                    r.row_length = shape.image.across * bw;
                    regions.push(r);
                }
            }
            regions
        } else {
            (y0..y1)
                .step_by(rows as usize)
                .map(|y| {
                    let piece = [y, y1.min(y + rows)];
                    let at = [part.level, part.layer];
                    BufferImageCopy {
                        image_height: 0,
                        ..rows_region(im, &zeros, shape, at, piece)
                    }
                })
                .collect()
        };
        for regions in regions.chunks(64) {
            self.copy_in(cmd, buffer, im, regions);
        }
        true
    }

    /// The buffer of zero texels, made at the first use.
    fn zeros(&self) -> Option<u64> {
        static ZERO_BUFFER: OnceLock<Option<u64>> = OnceLock::new();
        *ZERO_BUFFER.get_or_init(|| {
            let made = self.make_zeros();
            if made.is_none() {
                self.say_red(
                    "zero texel buffer not made: unmapped parts of sparse textures go through scratch memory",
                );
            }
            made
        })
    }

    fn make_zeros(&self) -> Option<u64> {
        let info = BufferInfo {
            size: 2 * ZEROS as u64,
            usage: BUFFER_TRANSFER_SRC,
            ..Default::default()
        };
        let buffer = Vk::make(self.device(), self.vk.create_buffer, &info).ok()?;
        let mut need = MemoryRequirements::default();
        // SAFETY: a buffer of this device.
        unsafe { (self.vk.buffer_requirements)(self.device(), buffer, &mut need) };
        let host = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        // SAFETY: a plain query.
        let memory_type = unsafe { (self.host.memory_type)(need.types, host, 0) };
        let mut memory = 0;
        let mut map = null_mut();
        let filled = memory_type != u32::MAX && {
            let info = AllocateInfo {
                size: need.size,
                memory_type,
                ..Default::default()
            };
            memory = Vk::make(self.device(), self.vk.allocate_memory, &info).unwrap_or(0);
            // SAFETY: both made just now, for each other; the memory is host visible.
            memory != 0
                && unsafe {
                    (self.vk.bind_buffer_memory)(self.device(), buffer, memory, 0) == 0
                        && (self.vk.map_memory)(self.device(), memory, 0, WHOLE_SIZE, 0, &mut map)
                            == 0
                }
        };
        if !filled {
            // SAFETY: nothing uses them.
            unsafe {
                if memory != 0 {
                    (self.vk.free_memory)(self.device(), memory, null());
                }
                (self.vk.destroy_buffer)(self.device(), buffer, null());
            }
            return None;
        }
        // SAFETY: the memory just mapped, which nobody else has.
        unsafe {
            let all = std::slice::from_raw_parts_mut(map.cast::<u8>(), 2 * ZEROS);
            let (zeros, blocks) = all.split_at_mut(ZEROS);
            fill_zero_texels(zeros, false);
            fill_zero_texels(blocks, true);
            (self.vk.unmap_memory)(self.device(), memory);
        }
        Some(buffer)
    }

    fn bind_tile(&self, part: &Part, x: u32, y: u32, want: bool) -> bool {
        // SAFETY: the image's own tiles.
        unsafe {
            (self.host.upload.tile)(part.im.rs, part.level, part.layer, x, y, want.into()) != 0
        }
    }

    /// Whether the level gets memory by tile and its bands are its rows of tiles. A tiled level whose bands are not (never
    /// seen) has all its tiles bound and is uploaded as a dense one.
    fn is_tiled(&self, part: &Part) -> bool {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let (im, bands) = (part.im, &part.bands);
        // SAFETY: the image's own tiles.
        if im.rs.is_null() || part.level >= unsafe { (self.host.images.sparse_tiled)(im.rs) } {
            return false;
        }
        let across = part.tiles();
        if bands.rows * u32::from(im.f.bh) == im.rs_th && bands.bytes == u64::from(across) * TILE {
            return true;
        }
        self.red_once(&SAID, || {
            format!(
                "sparse texture serial {} level {}: bands of {} block rows / {} bytes are not rows of {}x{} tiles: the level is bound whole",
                im.serial, part.of, bands.rows, bands.bytes, im.rs_tw, im.rs_th
            )
        });
        for layer in 0..im.layers {
            for y in 0..part.shape.h.div_ceil(im.rs_th) {
                for x in 0..across {
                    // SAFETY: as above.
                    unsafe { (self.host.upload.tile)(im.rs, part.level, layer, x, y, 1) };
                }
            }
        }
        false
    }

    /// Binds and unbinds the tiles of a changed band: gathered when one has memory, else left alone.
    fn bind_band(&self, part: &Part, k: u32, since: Option<(u64, u64)>) -> u8 {
        let (at, n) = part.bands.range(k, part.len);
        let mut bound = false;
        if part.changed(at, n, since) {
            for x in 0..part.tiles() {
                let at = at + u64::from(x) * TILE;
                let want = at < part.len && part.has_pages(at, TILE);
                bound |= self.bind_tile(part, x, k, want);
            }
        }
        if bound { GATHERED } else { LEFT }
    }

    /// Copies the tiles of bands `[k, end)` that have memory, from staging that starts with band `k`: one region for each run
    /// of them in a band.
    fn copy_tiles(&self, part: &Part, cmd: Handle, s: &super::PnVkbKeptMemory, [k, end]: [u32; 2]) {
        let (im, shape, bands) = (part.im, &part.shape, &part.bands);
        let has = |x, y| {
            // SAFETY: the image's own tiles.
            unsafe { (self.host.upload.tile_bound)(im.rs, part.level, part.layer, x, y) != 0 }
        };
        let (bw, bh) = (u32::from(im.f.bw), u32::from(im.f.bh));
        let across = part.tiles();
        let mut regions = Vec::new();
        for band in k..end {
            let row = band * bands.rows;
            let top = row * bh;
            if top >= shape.h {
                break;
            }
            let height = (top + bands.rows * bh).min(shape.h) - top;
            let mut x = 0;
            while x < across {
                let first = x;
                while x < across && has(x, band) {
                    x += 1;
                }
                if x > first {
                    let left = first * im.rs_tw;
                    let from = (row - k * bands.rows) as usize * shape.image.pitch
                        + (left / bw) as usize * usize::from(im.f.bpb);
                    regions.push(BufferImageCopy {
                        buffer_offset: s.offset + from as u64,
                        row_length: shape.image.across * bw,
                        image_height: height.next_multiple_of(bh),
                        aspect: im.aspect,
                        level: part.level,
                        layer: part.layer,
                        layers: 1,
                        offset: [left as i32, top as i32, 0],
                        extent: [(x * im.rs_tw).min(shape.w) - left, height, 1],
                    });
                }
                // the tile at `x` has none
                x += 1;
            }
        }
        for regions in regions.chunks(32) {
            self.copy_in(cmd, s.buffer, im, regions);
        }
    }
}

/// The content of a sparse pool's texture into its image: what changed after `generation` of the mappings and `stamp` of
/// the CPU's writes, or everything (`all`). `bind_only`: the tiles of a residency image the GPU fills get memory or lose
/// it, nothing is copied. Only a complete transfer lets the caller advance the generation and stamp.
///
/// # Safety
///
/// As for [`super::pn_vkb_tex_upload`]. The caller has exclusive access to the image with its sparse pool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload_mapped(
    im: *mut PnTexImg,
    cmd: *mut c_void,
    generation: u64,
    stamp: u64,
    all: bool,
    bind_only: bool,
) -> bool {
    let Some(x) = tex() else { return false };
    // SAFETY: the cache lock gives the caller exclusive access.
    let im = unsafe { &mut *im };
    let since = (!all).then_some((generation, stamp));
    let result = x.upload_mapped(im, cmd, since, bind_only);
    // A new or replaced image has no earlier content for an incremental retry.
    if all && !bind_only && result.is_err() {
        im.inited = 0;
    }
    x.finish_upload(im, result)
}
