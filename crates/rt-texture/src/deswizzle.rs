// SPDX-License-Identifier: GPL-3.0-only
//! Tegra block-linear texture copies. A GOB holds eight rows of 64 bytes.
//! The two generations exchange address bits 5 and 6 within each GOB.

use core::ptr::copy_nonoverlapping;

struct Order {
    x: [usize; 4],
    y: [usize; 8],
}
const fn gob_order(switch2: bool) -> Order {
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

/// One level of a layer in block-linear storage. Sizes and offsets are in bytes, `rows` in rows of blocks.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnTiledLevel {
    pub base: u64,
    pub bpb: u32,
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub gobs: u32,
    pub th: u32,
    pub td: u32,
    /// The order inside a GOB: 0 the Tegra X1's, 1 the Switch 2's.
    pub is_switch2: u32,
    /// Levels of fewer bytes are copied a row at a time.
    pub band_min: u32,
}

// Keep the full-band loop separate so the general walker does not spill SIMD registers.
#[inline(never)]
unsafe fn decode_nvn2_band(
    tiled: *const u8,
    linear: *mut u8,
    pitch: usize,
    block: usize,
    columns: usize,
) {
    // SAFETY: the caller supplies complete 64-byte columns and all eight rows.
    // Unaligned loads and stores of MaybeUninit permit uninitialized texture padding.
    unsafe {
        const ORDER: Order = gob_order(true);
        for col in 0..columns {
            let gob = tiled.wrapping_add(col * block);
            for (k, dy) in ORDER.y.into_iter().enumerate() {
                let src = gob.wrapping_add(dy);
                let dst = linear.wrapping_add(k * pitch + col * 64);
                #[cfg(target_arch = "aarch64")]
                type Lane = core::mem::MaybeUninit<core::arch::aarch64::uint8x16_t>;
                #[cfg(not(target_arch = "aarch64"))]
                type Lane = core::mem::MaybeUninit<u128>;
                let load = |dx| src.wrapping_add(dx).cast::<Lane>().read_unaligned();
                let (a, b, c, d) = (
                    load(ORDER.x[0]),
                    load(ORDER.x[1]),
                    load(ORDER.x[2]),
                    load(ORDER.x[3]),
                );
                let dst = dst.cast::<Lane>();
                dst.write_unaligned(a);
                dst.add(1).write_unaligned(b);
                dst.add(2).write_unaligned(c);
                dst.add(3).write_unaligned(d);
            }
        }
    }
}

impl PnTiledLevel {
    /// A band, one row of GOB blocks: its rows and its bytes, which are one range of the storage. None: not a level the
    /// copies take.
    pub fn bands(&self) -> Option<(u32, u64)> {
        (self.bpb != 0 && self.th <= 15)
            .then(|| (8 << self.th, u64::from(self.gobs) * (512 << self.th)))
    }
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

    /// Where byte `x` of row `y` in slice `z` is, from the start of the level.
    pub(crate) fn offset(&self, x: u32, y: u32, z: u32) -> u64 {
        if self.th > 15 || self.td > 15 {
            return 0;
        }
        let o = gob_order(self.is_switch2 != 0);
        self.slice(z)
            + self.band(y)
            + u64::from(x / 64) * self.block()
            + (o.x[(x as usize >> 4) & 3] + o.y[y as usize & 7]) as u64
            + u64::from(x & 15)
    }
}

/// For the test of the addresses (`engine/gfx/tex/tests/t_tex.c`) alone: where byte `x` of row `y` in slice `z` is, from the
/// start of the level.
///
/// # Safety
/// `l` must point to a level.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_bl_offset(l: *const PnTiledLevel, x: u32, y: u32, z: u32) -> u64 {
    // SAFETY: the caller passes a level.
    unsafe { &*l }.offset(x, y, z)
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
    let o = gob_order(l.is_switch2 != 0);
    let small =
        u64::from(l.row_bytes) * u64::from(l.rows) * u64::from(l.slices) < u64::from(l.band_min);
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
                // BananaNative 03b0c6ac: full NVN2 GOBs have fixed 16-byte lanes.
                // Load a row before storing it so adjacent stores can pair on ARM64.
                let mut col_start = 0;
                if cfg!(any(target_arch = "aarch64", test))
                    && decode
                    && l.is_switch2 != 0
                    && lo == 0
                    && hi == 8
                    && width >= 64
                {
                    col_start = width / 64;
                    decode_nvn2_band(
                        tiled.wrapping_add(base),
                        linear.wrapping_add(row),
                        pitch,
                        block,
                        col_start,
                    );
                }
                for col in col_start..width.div_ceil(64) {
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

#[unsafe(no_mangle)]
pub extern "C" fn nvn_tiled_level_bytes(gobs: u32, rows: u32, th: u32) -> u64 {
    if th > 15 {
        return 0;
    }
    u64::from(gobs) * u64::from(rows.div_ceil(8 << th)) * (512 << th)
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
    fn each_level_brings_its_own_order() {
        // Two levels of the two consoles, moved in turn: neither order outlives its level.
        let gob: [u8; 512] = std::array::from_fn(|i| (i / 16) as u8);
        for band_min in [0, 512 * 1024] {
            for (is_switch2, second) in [(0, 2), (1, 4), (0, 2)] {
                let l = PnTiledLevel {
                    row_bytes: 64,
                    rows: 8,
                    slices: 1,
                    gobs: 1,
                    bpb: 4,
                    is_switch2,
                    band_min,
                    ..Default::default()
                };
                // SAFETY: a level on the stack.
                assert_eq!(unsafe { nvn_bl_offset(&l, 16, 0, 0) }, second * 16);
                let mut dst = [0u8; 512];
                let from = gob.as_ptr().cast_mut();
                // SAFETY: both arrays hold the whole GOB; the tiled side is read only.
                let r = unsafe { pn_tex_move_tiled(l, from, dst.as_mut_ptr(), 64, true, 0, 8) };
                assert_eq!((r, dst[16]), (0, second as u8));
            }
        }
    }

    #[test]
    fn both_walks_copy_the_same_bytes() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u32 % n
        };
        for i in 0..500 {
            let row_bytes = 1 + next(if i % 3 == 0 { 70 } else { 300 });
            let (th, td) = (next(5), next(3));
            let mut l = PnTiledLevel {
                base: u64::from(next(3)) * 512,
                bpb: 1,
                row_bytes,
                rows: 1 + next(40),
                slices: 1 + next(3),
                gobs: row_bytes.div_ceil(64) + next(3),
                th,
                td,
                is_switch2: next(2),
                ..Default::default()
            };
            let pitch = (row_bytes + next(2) * next(64)) as usize;
            let slices = u64::from(l.slices.div_ceil(1 << td));
            let blocks = u64::from(l.rows.div_ceil(8 << th));
            let tiled = l.base + slices * blocks * u64::from(l.gobs) * l.block();
            let linear = pitch * l.rows as usize * l.slices as usize;
            let bytes: Vec<u8> = (0..tiled as usize + linear)
                .map(|_| next(256) as u8)
                .collect();
            let first = next(l.rows + 1);
            let (first, end) = if i % 2 == 0 {
                (0, u32::MAX)
            } else {
                (first, first + next(l.rows + 3))
            };
            for decode in [true, false] {
                let [by_row, by_gob] = [u32::MAX, 0].map(|band_min| {
                    l.band_min = band_min;
                    let mut all = bytes.clone();
                    let (t, p) = all.split_at_mut(tiled as usize);
                    // SAFETY: the two halves hold the whole level each.
                    let r = unsafe {
                        pn_tex_move_tiled(
                            l,
                            t.as_mut_ptr(),
                            p.as_mut_ptr(),
                            pitch,
                            decode,
                            first,
                            end,
                        )
                    };
                    assert_eq!(r, 0);
                    all
                });
                assert!(
                    by_row == by_gob,
                    "{row_bytes} bytes x {} rows, {first}..{end}",
                    l.rows
                );
            }
        }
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
