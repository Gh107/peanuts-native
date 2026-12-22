// SPDX-License-Identifier: GPL-3.0-only
//! Tegra block-linear texture copies. A GOB holds eight rows of 64 bytes.
//! The two generations exchange address bits 5 and 6 within each GOB.

use core::ptr::copy_nonoverlapping;

#[unsafe(no_mangle)]
pub static mut nvn_gob_switch2: i32 = 0;
#[unsafe(no_mangle)]
pub static mut nvn_band_min_bytes: u32 = 512 * 1024;

struct Order {
    x: [usize; 4],
    y: [usize; 8],
}
fn order() -> Order {
    // SAFETY: NVN sets the layout once before texture work starts.
    gob_order(unsafe { nvn_gob_switch2 } != 0)
}

fn gob_order(switch2: bool) -> Order {
    if switch2 {
        Order {
            x: [0, 64, 256, 320],
            y: [0, 16, 32, 48, 128, 144, 160, 176],
        }
    } else {
        Order {
            x: [0, 32, 256, 288],
            y: [0, 16, 64, 80, 128, 144, 192, 208],
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct PnTiledLevel {
    pub base: u64,
    pub bpb: u32,
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub gobs: u32,
    pub th: u32,
    pub td: u32,
}

impl PnTiledLevel {
    fn block(&self) -> u64 {
        512 << (self.th + self.td)
    }
    fn slice(&self, z: u32) -> u64 {
        let blocks = self.rows.div_ceil(8 << self.th);
        u64::from(z >> self.td) * u64::from(self.gobs) * u64::from(blocks) * self.block()
            + (u64::from(z & ((1 << self.td) - 1)) << self.th) * 512
    }
    fn band(&self, y: u32) -> u64 {
        u64::from(y >> (3 + self.th)) * u64::from(self.gobs) * self.block()
            + u64::from((y >> 3) & ((1 << self.th) - 1)) * 512
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_bl_offset(
    x: u32,
    y: u32,
    z: u32,
    row_bytes: u32,
    rows: u32,
    th: u32,
    td: u32,
) -> u64 {
    if th > 15 || td > 15 {
        return 0;
    }
    let l = PnTiledLevel {
        row_bytes,
        rows,
        slices: 1,
        base: 0,
        bpb: 1,
        gobs: row_bytes.div_ceil(64),
        th,
        td,
    };
    let o = order();
    l.slice(z)
        + l.band(y)
        + u64::from(x / 64) * l.block()
        + (o.x[(x as usize >> 4) & 3] + o.y[y as usize & 7]) as u64
        + u64::from(x & 15)
}

/// Copy only the requested rows in each slice. Small levels favor a row walk;
/// larger ones finish one GOB before advancing to the next column.
///
/// # Safety
/// The two buffers must be disjoint, cover the indicated rows of the level
/// and be writable on the destination side. Pitches and offsets are in bytes.
/// Sparse storage and partial upload buffers can have virtual bases before
/// the allocation. Only the final segment pointers must be in bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_move_tiled(
    l: PnTiledLevel,
    tiled: *mut u8,
    linear: *mut u8,
    pitch: usize,
    decode: bool,
    first: u32,
    end: u32,
) -> i32 {
    let width = l.row_bytes as usize;
    if l.bpb == 0
        || tiled.is_null()
        || linear.is_null()
        || pitch < width
        || l.th > 15
        || l.td > 15
        || l.gobs < l.row_bytes.div_ceil(64)
    {
        return -1;
    }
    let tiled = tiled.wrapping_add(l.base as usize);
    let last = end.min(l.rows);
    if first >= last {
        return 0;
    }
    let block = l.block() as usize;
    let o = order();
    // SAFETY: the benchmark changes the threshold between serial test runs only.
    let small = u64::from(l.row_bytes) * u64::from(l.rows) * u64::from(l.slices)
        < u64::from(unsafe { nvn_band_min_bytes });
    // SAFETY: offsets are relative to the level, touching only the selected rows.
    // In particular, never borrow an entire sparse image or another worker's rows.
    unsafe {
        let copy = |a: usize, b: usize, n| {
            if decode {
                copy_nonoverlapping(tiled.wrapping_add(a), linear.wrapping_add(b), n);
            } else {
                copy_nonoverlapping(linear.wrapping_add(b), tiled.wrapping_add(a), n);
            }
        };
        for z in 0..l.slices {
            let slice = l.slice(z) as usize;
            let start = z as usize * l.rows as usize * pitch;
            if small {
                for y in first..last {
                    let base = slice + l.band(y) as usize + o.y[y as usize & 7];
                    let row = start + y as usize * pitch;
                    let segment =
                        |j: usize, n| copy(base + (j >> 2) * block + o.x[j & 3], row + j * 16, n);
                    for j in 0..width / 16 {
                        segment(j, 16);
                    }
                    if width & 15 != 0 {
                        segment(width / 16, width & 15);
                    }
                }
                continue;
            }
            for y in (first & !7..last).step_by(8) {
                let lo = first.saturating_sub(y) as usize;
                let hi = (last - y).min(8) as usize;
                let base = slice + l.band(y) as usize;
                let row = start + y as usize * pitch;
                for col in 0..width.div_ceil(64) {
                    let gob = base + col * block;
                    let dst = row + col * 64;
                    let bytes = (width - col * 64).min(64);
                    if bytes == 64 && lo == 0 && hi == 8 {
                        for k in 0..8 {
                            for q in 0..4 {
                                copy(gob + o.y[k] + o.x[q], dst + k * pitch + q * 16, 16);
                            }
                        }
                    } else {
                        for q in 0..bytes.div_ceil(16) {
                            let n = (bytes - q * 16).min(16);
                            for k in lo..hi {
                                let (a, b) = (gob + o.y[k] + o.x[q], dst + k * pitch + q * 16);
                                // A constant size keeps the copy inline.
                                if n == 16 {
                                    copy(a, b, 16);
                                } else {
                                    copy(a, b, n);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    0
}

/// Compute block dimensions for a mip using NVN's format and layout queries.
/// Zero bytes per block marks an unsupported level.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tiled_level(
    mut l: PnTiledLevel,
    target: i32,
    w: u32,
    h: u32,
    depth: u32,
    level: u32,
    bw: u32,
    bh: u32,
) -> PnTiledLevel {
    if bw == 0 || bh == 0 || level >= 32 || l.th > 15 || l.td > 15 {
        return PnTiledLevel::default();
    }
    let mip = |n: u32| (n >> level).max(1);
    let Some(bytes) = mip(w).div_ceil(bw).checked_mul(l.bpb) else {
        return PnTiledLevel::default();
    };
    l.row_bytes = bytes;
    l.rows = if matches!(target, 0 | 3) {
        1
    } else {
        mip(h).div_ceil(bh)
    };
    l.slices = if target == 2 { mip(depth) } else { 1 };
    l.gobs = l.gobs.max(bytes.div_ceil(64));
    l
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_tiled_level_bytes(gobs: u32, rows: u32, th: u32) -> u64 {
    if th > 15 {
        return 0;
    }
    u64::from(gobs) * u64::from(rows.div_ceil(8 << th)) * (512 << th)
}

/// # Safety
/// Both outputs must be writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tiled_bands(
    l: PnTiledLevel,
    rows: *mut u32,
    bytes: *mut u64,
) -> i32 {
    if l.bpb == 0 || l.th > 15 || rows.is_null() || bytes.is_null() {
        return -1;
    }
    // SAFETY: outputs checked above and writable by the caller.
    unsafe {
        *rows = 8 << l.th;
        *bytes = u64::from(l.gobs) * (512 << l.th);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gob_orders() {
        for switch2 in [false, true] {
            let o = gob_order(switch2);
            for y in 0..8 {
                for q in 0..4 {
                    let x1 = (q / 2) * 256 + (y / 2) * 64 + (q % 2) * 32 + (y % 2) * 16;
                    let x2 = (x1 & !96) | ((x1 & 32) << 1) | ((x1 & 64) >> 1);
                    assert_eq!(o.x[q] + o.y[y], if switch2 { x2 } else { x1 });
                }
            }
        }
    }

    #[test]
    fn level_geometry() {
        let l = PnTiledLevel {
            bpb: 16,
            gobs: 8,
            ..Default::default()
        };
        let l = pn_tex_tiled_level(l, 2, 34, 18, 6, 1, 4, 4);
        assert_eq!((l.row_bytes, l.rows, l.slices, l.gobs), (80, 3, 3, 8));
        assert_eq!(nvn_tiled_level_bytes(l.gobs, l.rows, 1), 8192);
        assert_eq!(pn_tex_tiled_level(l, 2, 34, 18, 6, 32, 4, 4).bpb, 0);
    }

    #[test]
    fn partial_rows() {
        // Only row 8 is mapped on each side, including a one-byte tail.
        let l = PnTiledLevel {
            base: 1024,
            row_bytes: 17,
            rows: 9,
            slices: 1,
            gobs: 1,
            bpb: 1,
            ..Default::default()
        };
        let mut gob = [42u8; 512];
        gob[32] = 7;
        let mut dst = [0u8; 20];
        let tiled = gob.as_mut_ptr().wrapping_sub(1024 + 512);
        let linear = dst.as_mut_ptr().wrapping_sub(8 * 20);
        // SAFETY: virtual bases above resolve to the two arrays for row 8.
        assert_eq!(
            unsafe { pn_tex_move_tiled(l, tiled, linear, 20, true, 8, 9) },
            0
        );
        assert_eq!(&dst[..16], &[42; 16]);
        assert_eq!(&dst[16..], &[7, 0, 0, 0]);
    }
}
