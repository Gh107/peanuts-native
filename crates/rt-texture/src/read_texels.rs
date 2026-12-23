// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnTextureReadTexels`: a region of one level read into the game's memory. What the GPU wrote is copied back from the
//! image (`rt-vk-backend`); everything else is in the texture's storage and read here. Android used to leave the destination
//! unwritten: Pokémon Pokopia's sky was black (it reads back a GPU-written 30x16 texture).

use crate::deswizzle::{PnTiledLevel, pn_tex_move_tiled};
use crate::format::nvn_block;
use core::ffi::c_void;
use core::ptr::{copy_nonoverlapping, write_bytes};

/// `NVN_TEXTURE_FLAGS_LINEAR` and `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const LINEAR: i32 = 0x50;
const TARGET_3D: i32 = 2;

/// A texture and the region of it the game reads.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexRead {
    pub serial: u64,
    /// The storage, null = none; its bytes and a layer's.
    pub mem: *const u8,
    pub size: u64,
    pub layer_size: u64,
    /// The sparse pool the storage is in, null = none, and what copies from one, unmapped pages as zeros.
    pub sparse_pool: *const c_void,
    pub sparse_copy:
        Option<unsafe extern "C" fn(*const c_void, dst: *mut c_void, addr: u64, len: u64) -> u64>,
    pub target: i32,
    pub format: i32,
    pub flags: i32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub layers: u32,
    pub level: u32,
    pub layer: u32,
    /// The region (`NVNcopyRegion`): its corner and its size, in texels.
    pub at: [i32; 3],
    pub extent: [i32; 3],
    /// Bytes from one row of a linear texture to the next, `UINT64_MAX` = packed.
    pub linear_pitch: u64,
    /// Where the level is in a layer of block-linear storage.
    pub tiled: PnTiledLevel,
}

/// Where the region's texels go: rows of `row` bytes, slices of `slice`.
#[derive(Clone, Copy)]
pub struct Out {
    pub to: *mut u8,
    pub row: usize,
    pub slice: usize,
}

/// The region in blocks of the level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub is_3d: bool,
    /// Bytes of a row, rows of a slice, slices (or layers).
    pub row: usize,
    pub rows: usize,
    pub slices: usize,
    /// Whether all of it is in the texture; nothing is read otherwise.
    pub inside: bool,
    /// The part of it inside the level in texels, where a copy from an image can take it: whole blocks, but for the level's edge.
    pub image: Option<([i32; 2], [u32; 2])>,
    /// The first byte in a row and the first row.
    x: usize,
    y: usize,
    /// The level's bytes a row and its rows.
    level_row: usize,
    level_rows: usize,
}

fn mip(size: u32, level: u32) -> u32 {
    size.checked_shr(level).unwrap_or(0).max(1)
}

/// Zeros, None when there is no memory for them: a texture's storage can be hundreds of megabytes.
fn zeros(len: usize) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    v.resize(len, 0);
    Some(v)
}

impl PnTexRead {
    /// None: an unknown format or an empty region, nothing is written.
    pub fn plan(&self) -> Option<Plan> {
        let (bytes, bw, bh) = nvn_block(self.format);
        let [w, h, d] = self.extent;
        if bytes == 0 || w <= 0 {
            return None;
        }
        let (bytes, bw, bh) = (usize::from(bytes), i64::from(bw), i64::from(bh));
        let is_3d = self.target == TARGET_3D;
        let (w, h, slices) = (i64::from(w), i64::from(h.max(1)), i64::from(d.max(1)));
        let [x, y, z] = self.at.map(i64::from);
        let level = [self.width, self.height].map(|s| i64::from(mip(s, self.level)));
        let blocks = [(level[0] + bw - 1) / bw, (level[1] + bh - 1) / bh];
        let size = [(w + bw - 1) / bw, (h + bh - 1) / bh];
        let last = if is_3d {
            z + slices <= i64::from(mip(self.depth, self.level))
        } else {
            i64::from(self.layer) + z + slices <= i64::from(self.layers)
        };
        let corner = x >= 0 && y >= 0 && z >= 0 && self.extent[1] >= 0 && d >= 0;
        let inside =
            corner && last && x / bw + size[0] <= blocks[0] && y / bh + size[1] <= blocks[1];
        let whole = |at: i64, n: i64, block: i64, end: i64| {
            at % block == 0 && (n % block == 0 || at + n >= end)
        };
        let image = (inside && whole(x, w, bw, level[0]) && whole(y, h, bh, level[1])).then(|| {
            let part = [w.min(level[0] - x) as u32, h.min(level[1] - y) as u32];
            ([self.at[0], self.at[1]], part)
        });
        Some(Plan {
            is_3d,
            row: size[0] as usize * bytes,
            rows: size[1] as usize,
            slices: slices as usize,
            inside,
            image,
            x: (x.max(0) / bw) as usize * bytes,
            y: (y.max(0) / bh) as usize,
            level_row: blocks[0] as usize * bytes,
            level_rows: blocks[1] as usize,
        })
    }

    /// Reads the region from the storage. false: there is none, the level cannot be read there, or there is no memory for it.
    ///
    /// # Safety
    ///
    /// The storage is what the fields say, `out` has room for the region.
    pub unsafe fn read_storage(&self, p: &Plan, out: Out) -> bool {
        if !p.inside || self.mem.is_null() {
            return false;
        }
        let mut mapped;
        let mut mem = self.mem;
        if let Some(copy) = self.sparse_copy.filter(|_| !self.sparse_pool.is_null()) {
            // through the page table: the range itself may be inaccessible
            mapped = match zeros(self.size as usize) {
                Some(room) => room,
                None => return false,
            };
            // SAFETY: room for the whole storage.
            unsafe {
                let to = mapped.as_mut_ptr().cast();
                copy(self.sparse_pool, to, self.mem.addr() as u64, self.size);
            }
            mem = mapped.as_ptr();
        }
        // SAFETY: as documented.
        unsafe {
            if self.flags & LINEAR != 0 {
                self.read_linear(p, mem, out)
            } else {
                self.read_tiled(p, mem, out)
            }
        }
    }

    /// Rows at the texture's pitch: level 0, as the uploads take it.
    unsafe fn read_linear(&self, p: &Plan, mem: *const u8, out: Out) -> bool {
        let pitch = match self.linear_pitch {
            u64::MAX => p.level_row as u64,
            n => n,
        };
        if self.level != 0 || p.is_3d || pitch < p.level_row as u64 {
            return false;
        }
        for z in 0..p.slices {
            let layer = (self.layer as usize + self.at[2] as usize + z) as u64 * self.layer_size;
            for y in 0..p.rows {
                let from = layer + (p.y + y) as u64 * pitch + p.x as u64;
                // SAFETY: a row of the region and, checked, one inside the storage.
                unsafe {
                    let to = out.to.add(z * out.slice + y * out.row);
                    if from + p.row as u64 <= self.size {
                        copy_nonoverlapping(mem.add(from as usize), to, p.row);
                    } else {
                        write_bytes(to, 0, p.row);
                    }
                }
            }
        }
        true
    }

    /// The region's rows of the level out of their blocks, then its bytes of them.
    unsafe fn read_tiled(&self, p: &Plan, mem: *const u8, out: Out) -> bool {
        let slice = p.level_row * p.level_rows;
        let depth = if p.is_3d {
            mip(self.depth, self.level) as usize
        } else {
            1
        };
        let Some(mut level) = zeros(slice * depth) else {
            return false;
        };
        for z in 0..p.slices {
            let at = self.at[2] as usize + z;
            if z == 0 || !p.is_3d {
                let mut l = self.tiled;
                if !p.is_3d {
                    l.base += (self.layer as usize + at) as u64 * self.layer_size;
                }
                let (first, end) = (p.y as u32, (p.y + p.rows) as u32);
                // SAFETY: only read from; the level has room for each of its rows.
                let r = unsafe {
                    pn_tex_move_tiled(
                        l,
                        mem.cast_mut(),
                        level.as_mut_ptr(),
                        p.level_row,
                        true,
                        first,
                        end,
                    )
                };
                if r != 0 {
                    return false;
                }
            }
            let from = &level[if p.is_3d { at * slice } else { 0 }..];
            for (y, row) in from
                .chunks_exact(p.level_row)
                .skip(p.y)
                .take(p.rows)
                .enumerate()
            {
                let row = &row[p.x..p.x + p.row];
                // SAFETY: a row of the region.
                unsafe {
                    let to = out.to.add(z * out.slice + y * out.row);
                    copy_nonoverlapping(row.as_ptr(), to, p.row);
                }
            }
        }
        true
    }
}

impl Plan {
    /// Zeros rather than whatever the destination held.
    ///
    /// # Safety
    ///
    /// `out` has room for the region.
    pub unsafe fn clear(&self, out: Out) {
        let n = out.slice * (self.slices - 1) + out.row * (self.rows - 1) + self.row;
        // SAFETY: as documented.
        unsafe { write_bytes(out.to, 0, n) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storage_without_memory_for_it_is_not_read() {
        assert!(zeros(isize::MAX as usize).is_none());
        assert_eq!(zeros(3), Some(vec![0; 3]));
    }

    /// A 6x6 BC1 texture whose blocks are filled with their number.
    fn texture(mem: &[u8]) -> PnTexRead {
        PnTexRead {
            serial: 1,
            mem: mem.as_ptr(),
            size: mem.len() as u64,
            layer_size: mem.len() as u64,
            sparse_pool: core::ptr::null(),
            sparse_copy: None,
            target: 1,
            format: 0x42,
            flags: 0x10,
            width: 6,
            height: 6,
            depth: 1,
            layers: 1,
            level: 0,
            layer: 0,
            at: [4, 4, 0],
            extent: [4, 4, 1],
            linear_pitch: 24,
            tiled: PnTiledLevel::default(),
        }
    }

    #[test]
    fn the_region_in_blocks() {
        let mem: Vec<u8> = (0..48).map(|i| i / 8).collect();
        let t = texture(&mem);
        let p = t.plan().unwrap();
        assert!(p.inside);
        assert_eq!((p.row, p.rows, p.slices), (8, 1, 1));
        assert_eq!(p.image, Some(([4, 4], [2, 2])), "cut at the level's edge");
        let mut out = [0xAAu8; 8];
        let to = Out {
            to: out.as_mut_ptr(),
            row: 8,
            slice: 8,
        };
        // SAFETY: two rows of 24 bytes, and room for the one block.
        assert!(unsafe { t.read_storage(&p, to) });
        assert_eq!(out, [4; 8], "the second block of the second row");

        let part = PnTexRead {
            at: [0, 0, 0],
            extent: [2, 4, 1],
            ..t
        };
        assert_eq!(part.plan().unwrap().image, None, "half a block");
        let past = PnTexRead { at: [4, 4, 1], ..t };
        let p = past.plan().unwrap();
        // SAFETY: nothing of it is inside, nothing is read.
        assert!(!p.inside && !unsafe { past.read_storage(&p, to) });
        let empty = PnTexRead {
            extent: [0, 4, 1],
            ..t
        };
        assert_eq!(empty.plan(), None);
    }
}
