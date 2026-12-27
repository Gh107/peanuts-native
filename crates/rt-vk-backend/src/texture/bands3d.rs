// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Band-by-band geometry and box deswizzle for sparse 3D block-linear textures (`e914fee0`).
//!
//! A 3D level is split into `(bands_y * bands_z)` contiguous storage ranges, where each band holds one GOB-block row
//! (`band_rows = 8 << th`) across one GOB-depth slab (`band_z = 1 << td`). Runs stay strictly within one slab so each
//! upload only gathers, deswizzles, and stages the changed slab-rows instead of the whole 3D volume.

use rt_texture::deswizzle::PnTiledLevel;

/// Maximum storage bytes merged into one contiguous band run (16 MiB, or one band if larger).
const MAX_RUN_BYTES: usize = 16 << 20;

const KOX_S1: [usize; 4] = [0, 32, 256, 288];
const KOY_S1: [usize; 8] = [0, 16, 64, 80, 128, 144, 192, 208];
const KOX_S2: [usize; 4] = [0, 64, 256, 320];
const KOY_S2: [usize; 8] = [0, 16, 32, 48, 128, 144, 160, 176];

/// Slab-band layout of a block-linear 3D texture level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bands3d {
    /// Block rows per band (`8 << th`).
    pub rows: u32,
    /// Depth slices per slab (`1 << td`).
    pub z_slab: u32,
    /// Contiguous bytes in storage for one band (one block-row across all `z_slab` slices).
    pub bytes: u64,
    /// Number of block-row bands per slab (`ceil(down / rows)`).
    pub bands_y: u32,
    /// Number of depth slabs (`ceil(slices / z_slab)`).
    pub bands_z: u32,
    /// Total band count (`bands_y * bands_z`).
    pub n: u32,
    /// Total block rows and depth slices of the level.
    pub down: u32,
    pub slices: u32,
    /// Linear bytes per row.
    pub pitch: usize,
}

impl Bands3d {
    /// Computes 3D band layout for `level`, returning `None` if the level cannot be split into bands.
    pub fn from_tiled(level: &PnTiledLevel, down: u32, slices: u32, pitch: usize) -> Option<Self> {
        if level.bpb == 0
            || level.th > 15
            || level.td > 15
            || level.rows != down
            || slices == 0
            || level.slices != slices
        {
            return None;
        }
        let bh = 1u32 << level.th;
        let bd = 1u32 << level.td;
        let rows = 8u32 << level.th;
        let bands_y = down.div_ceil(rows);
        let bands_z = slices.div_ceil(bd);
        let n = bands_y.checked_mul(bands_z)?;
        let bytes = u64::from(level.gobs)
            .checked_mul(512)?
            .checked_mul(u64::from(bh))?
            .checked_mul(u64::from(bd))?;
        Some(Self {
            rows,
            z_slab: bd,
            bytes,
            bands_y,
            bands_z,
            n,
            down,
            slices,
            pitch,
        })
    }

    /// Storage byte range `[offset, len)` of band `k` inside a level of total length `level_len`.
    pub fn range(&self, k: u32, level_len: u64) -> (u64, u64) {
        let at = u64::from(k) * self.bytes;
        (at, level_len.saturating_sub(at).min(self.bytes))
    }

    /// `(y0, y1, z0, z1)` box covered by band run `[k, end)` (caller guarantees both are in the same slab).
    pub fn box_of(&self, k: u32, end: u32) -> (u32, u32, u32, u32) {
        let kz = k / self.bands_y;
        let ky = k % self.bands_y;
        let y0 = ky * self.rows;
        let y1 = (ky + (end - k)).saturating_mul(self.rows).min(self.down);
        let z0 = kz * self.z_slab;
        let z1 = z0.saturating_add(self.z_slab).min(self.slices);
        (y0, y1, z0, z1)
    }

    /// Ends the run of bands starting at `k` sharing `states[k]`, staying inside one depth slab and `MAX_RUN_BYTES`.
    pub fn run(&self, states: &[u8], k: u32) -> u32 {
        let (_, _, z0, z1) = self.box_of(k, k + 1);
        let nz = (z1 - z0) as usize;
        let one_band = (self.rows as usize)
            .saturating_mul(self.pitch)
            .saturating_mul(nz);
        let most = MAX_RUN_BYTES.max(one_band);
        let mut end = k + 1;
        while end < self.n
            && end % self.bands_y != 0
            && ((end + 1 - k) as usize).saturating_mul(one_band) <= most
            && states[end as usize] == states[k as usize]
        {
            end += 1;
        }
        end
    }
}

/// Deswizzles box `[y0, y1) x [z0, z1)` from block-linear storage into packed linear output at `dst`.
///
/// Output layout is `(z - z0) * (y1 - y0_clamped) * pitch + (y - y0) * pitch`.
///
/// # Safety
/// `src` must cover the storage bytes for `[y0, y1) x [z0, z1)` at their offsets relative to `src` (a partial run
/// buffer may pass `part_ptr.wrapping_sub(run_start_offset)`). `dst` must be writable for `(z1-z0) * (y1-y0) * pitch`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn deswizzle_box(
    level: &PnTiledLevel,
    src: *const u8,
    dst: *mut u8,
    pitch: usize,
    y0: u32,
    y1: u32,
    z0: u32,
    z1: u32,
) -> bool {
    let row_bytes = level.row_bytes as usize;
    if level.bpb == 0
        || src.is_null()
        || dst.is_null()
        || pitch < row_bytes
        || level.th > 15
        || level.td > 15
        || level.gobs < level.row_bytes.div_ceil(64)
    {
        return false;
    }
    let bh = 1u32 << level.th;
    let bd = 1u32 << level.td;
    let block = 512u64 * u64::from(bh) * u64::from(bd);
    let gobs_x = u64::from(level.gobs);
    let blocks_y = u64::from(level.rows.div_ceil(8 * bh));
    let (kox, koy) = if level.is_switch2 != 0 {
        (&KOX_S2, &KOY_S2)
    } else {
        (&KOX_S1, &KOY_S1)
    };
    let ye = y1.min(level.rows);
    let ze = z1.min(level.slices);
    if y0 >= ye || z0 >= ze {
        return true;
    }
    let brows = (ye - y0) as usize;
    let nfull = row_bytes >> 4;
    let tail = row_bytes & 15;
    let base = src.wrapping_add(level.base as usize);

    for z in z0..ze {
        let zb = u64::from(z >> level.td) * gobs_x * blocks_y * block
            + u64::from(z & (bd - 1)) * u64::from(bh) * 512;
        for y in y0..ye {
            let p = u64::from(y >> (3 + level.th)) * gobs_x * block
                + u64::from((y & (8 * bh - 1)) >> 3) * 512
                + koy[(y & 7) as usize] as u64;
            let yb = zb + p;
            let out_idx = ((z - z0) as usize * brows + (y - y0) as usize) * pitch;
            // SAFETY: caller guarantees `dst` covers the packed box and `src` covers each segment of this row.
            unsafe {
                let row = dst.add(out_idx);
                for j in 0..nfull {
                    let off = yb + (j as u64 >> 2) * block + kox[j & 3] as u64;
                    std::ptr::copy_nonoverlapping(base.add(off as usize), row.add(j * 16), 16);
                }
                if tail != 0 {
                    let j = nfull;
                    let off = yb + (j as u64 >> 2) * block + kox[j & 3] as u64;
                    std::ptr::copy_nonoverlapping(base.add(off as usize), row.add(j * 16), tail);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_texture::deswizzle::pn_tex_move_tiled;

    #[test]
    fn bands3d_box_matches_whole_level_deswizzle_switch1_and_switch2() {
        for is_switch2 in [0u32, 1u32] {
            let level = PnTiledLevel {
                base: 0,
                bpb: 4,
                row_bytes: 37 * 4, // non-multiple of 16 bytes to exercise tail copy
                rows: 21,
                slices: 9,
                gobs: (37 * 4u32).div_ceil(64),
                th: 1, // band_rows = 16 -> bands_y = 2
                td: 2, // z_slab = 4 -> bands_z = 3
                is_switch2,
                band_min: 0,
            };
            let pitch = (level.row_bytes as usize) + 8;
            let bands = Bands3d::from_tiled(&level, level.rows, level.slices, pitch).unwrap();
            assert_eq!(bands.rows, 16);
            assert_eq!(bands.z_slab, 4);
            assert_eq!(bands.bands_y, 2);
            assert_eq!(bands.bands_z, 3);
            assert_eq!(bands.n, 6);

            let total_bytes = (bands.n as u64 * bands.bytes) as usize;
            let tiled: Vec<u8> = (0..total_bytes)
                .map(|i| ((i * 31 + 7) & 0xff) as u8)
                .collect();
            let mut whole = vec![0u8; level.slices as usize * level.rows as usize * pitch];
            // SAFETY: properly sized buffers.
            unsafe {
                assert_eq!(
                    pn_tex_move_tiled(
                        level,
                        tiled.as_ptr().cast_mut(),
                        whole.as_mut_ptr(),
                        pitch,
                        true,
                        0,
                        level.rows
                    ),
                    0
                );
            }

            // Verify every single band individually AND with partial-buffer base offset subtraction!
            for k in 0..bands.n {
                let (y0, y1, z0, z1) = bands.box_of(k, k + 1);
                let (off, len) = bands.range(k, total_bytes as u64);
                let partial = &tiled[off as usize..(off + len) as usize];
                let mut box_out = vec![0u8; (z1 - z0) as usize * (y1 - y0) as usize * pitch];
                // SAFETY: `partial` contains the exact bytes of band `k` at offset `off`.
                unsafe {
                    assert!(deswizzle_box(
                        &level,
                        partial.as_ptr().wrapping_sub(off as usize),
                        box_out.as_mut_ptr(),
                        pitch,
                        y0,
                        y1,
                        z0,
                        z1
                    ));
                }
                for z in z0..z1 {
                    for y in y0..y1 {
                        let w_off = (z as usize * level.rows as usize + y as usize) * pitch;
                        let b_off =
                            ((z - z0) as usize * (y1 - y0) as usize + (y - y0) as usize) * pitch;
                        assert_eq!(
                            &box_out[b_off..b_off + level.row_bytes as usize],
                            &whole[w_off..w_off + level.row_bytes as usize],
                            "mismatch s2={is_switch2} band={k} y={y} z={z}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bands3d_run_never_crosses_depth_slab_boundary() {
        let level = PnTiledLevel {
            base: 0,
            bpb: 4,
            row_bytes: 64,
            rows: 32,
            slices: 8,
            gobs: 1,
            th: 1, // 16 rows -> bands_y = 2
            td: 2, // 4 slices -> bands_z = 2
            is_switch2: 0,
            band_min: 0,
        };
        let b = Bands3d::from_tiled(&level, 32, 8, 64).unwrap();
        let all_dirty = [2u8; 4];
        // Bands 0..2 are slab 0, bands 2..4 are slab 1.
        assert_eq!(b.run(&all_dirty, 0), 2);
        assert_eq!(b.run(&all_dirty, 1), 2);
        assert_eq!(b.run(&all_dirty, 2), 4);
    }
}
