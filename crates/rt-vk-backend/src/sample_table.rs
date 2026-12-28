// SPDX-License-Identifier: GPL-3.0-only
//! The pixel stage's sample positions in the driver segment (`DMSH_C0_SAMPLE_TABLE` and `DMSH_C0_SAMPLE_INFO`), where the code
//! GLSLC makes for `gl_SamplePosition` and for interpolation at a sample reads them: a byte per sample, x in the low nibble and
//! y in the high one, in 1/16 pixel.
//!
//! The two generations count from different places. NVN's bytes count from the pixel's corner (0x88 is the centre), NVN2's are
//! signed from its centre (0 is the centre), the same byte with bit 3 of each nibble flipped. With NVN's bytes every sample
//! position an NVN2 shader reads is half a pixel up and left. The finding is nxnative's (seedds, 224ecb18, MIT), from
//! PRAGMATA's shaders.

/// The bytes of the table, as `DMSH_C0_SAMPLE_BYTES`; the index words follow it.
const TABLE: usize = 16;

/// Vulkan's standard sample locations, by the sample count's logarithm, from the pixel's corner.
const CORNER: [&[u8]; 5] = [
    &[0x88],
    &[0xCC, 0x44],
    &[0x26, 0x6E, 0xA2, 0xEA],
    &[0x59, 0xB7, 0x9D, 0x35, 0xD3, 0x71, 0xFB, 0x1F],
    &[
        0x99, 0x57, 0xA5, 0x7C, 0x63, 0xDA, 0xBD, 0x3B, 0xE6, 0x18, 0x24, 0xC2, 0x80, 0x4F, 0xFE,
        0x01,
    ],
];

/// Turns a nibble counted from the corner into one signed from the centre, and back.
const CENTRE: u8 = 0x88;

fn rows(samples: u32, nvn2: bool) -> [u8; 2 * TABLE] {
    let samples = if samples <= 16 && samples.is_power_of_two() {
        samples
    } else {
        1
    };
    let log2 = samples.trailing_zeros();
    let mut out = [0; 2 * TABLE];
    for (to, &from) in out.iter_mut().zip(CORNER[log2 as usize]) {
        *to = if nvn2 { from ^ CENTRE } else { from };
    }
    // The index words: the sample index's mask and the count's logarithm. The locations are every pixel's: the grid masks stay 0.
    out[TABLE..TABLE + 4].copy_from_slice(&(samples - 1).to_le_bytes());
    out[TABLE + 4..TABLE + 8].copy_from_slice(&log2.to_le_bytes());
    out
}

/// Writes the sample table and its index words, 32 bytes, for a pass of `samples` samples (a count that is none counts as 1).
/// `nvn2`: a Switch 2 game's.
///
/// # Safety
///
/// `out` must be valid for writes of 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_sample_rows(out: *mut u8, samples: u32, nvn2: bool) {
    let rows = rows(samples, nvn2);
    // SAFETY: the caller's contract above.
    unsafe { out.copy_from_nonoverlapping(rows.as_ptr(), rows.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvn_counts_from_the_corner() {
        for (log2, table) in CORNER.iter().enumerate() {
            let samples = 1u32 << log2;
            assert_eq!(table.len(), samples as usize);
            let r = rows(samples, false);
            assert_eq!(&r[..table.len()], *table);
            assert!(r[table.len()..TABLE].iter().all(|&b| b == 0));
            assert_eq!(r[TABLE..TABLE + 4], (samples - 1).to_le_bytes());
            assert_eq!(r[TABLE + 4..TABLE + 8], (log2 as u32).to_le_bytes());
            assert_eq!(r[TABLE + 8..], [0; 8]);
        }
    }

    /// What PRAGMATA's shaders do with a byte: flip bit 3 of each nibble, then nibble / 16 - 0.5 from the centre.
    #[test]
    fn nvn2_shaders_read_the_same_positions() {
        assert_eq!(rows(1, true)[0], 0);
        let signed = |n: u8| {
            if n > 7 {
                i32::from(n) - 16
            } else {
                i32::from(n)
            }
        };
        for samples in [1, 2, 4, 8, 16] {
            let (nvn, nvn2) = (rows(samples, false), rows(samples, true));
            for i in 0..samples as usize {
                for shift in [0, 4] {
                    let corner = i32::from(nvn[i] >> shift & 15) - 8;
                    assert_eq!(signed(nvn2[i] >> shift & 15), corner);
                    assert_eq!(i32::from((nvn2[i] ^ 0x88) >> shift & 15) - 8, corner);
                }
            }
            assert_eq!(nvn[TABLE..], nvn2[TABLE..]);
            assert!(nvn2[samples as usize..TABLE].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn a_pass_of_four_samples_by_generation() {
        for (nvn2, first, last) in [(false, 0x26, 0xEA), (true, 0xAE, 0x62)] {
            let mut out = [0xff; 2 * TABLE];
            // SAFETY: 32 bytes.
            unsafe { pn_vkb_sample_rows(out.as_mut_ptr(), 4, nvn2) };
            assert_eq!((out[0], out[3], out[4]), (first, last, 0));
        }
    }

    #[test]
    fn no_sample_count_is_one_sample() {
        for samples in [0, 3, 5, 32, u32::MAX] {
            assert_eq!(rows(samples, false), rows(1, false));
        }
    }
}
