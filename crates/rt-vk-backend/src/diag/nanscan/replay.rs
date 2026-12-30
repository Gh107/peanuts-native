// SPDX-License-Identifier: GPL-3.0-only
//! The once-per-run ASTC sampling diagnostic, and a scan's workgroups. `diag/host/nanscan.rs` has the Vulkan objects.
use super::{G, PnVkbNanScan};

const COLORS: [[u16; 4]; 4] = [
    [0x1212, 0x1212, 0x1212, 0xffff],
    [0x8000, 0x4000, 0xc000, 0x8000],
    [0x3c00, 0x3800, 0x3400, 0x3c00],
    [0xffff, 0x0000, 0xffff, 0xffff],
];
const HDR: usize = 2;

// Four 4x4 void-extent blocks. All extent bits are set. Only block 2 uses FP16.
pub(in crate::diag) const fn blocks() -> [[u8; 16]; 4] {
    let mut data = [[0xff; 16]; 4];
    let mut i = 0;
    while i < 4 {
        data[i][0] = 0xfc;
        data[i][1] = if i == HDR { 0xff } else { 0xfd };
        let mut c = 0;
        while c < 4 {
            let [lo, hi] = COLORS[i][c].to_le_bytes();
            data[i][8 + 2 * c] = lo;
            data[i][9 + 2 * c] = hi;
            c += 1;
        }
        i += 1;
    }
    data
}

pub(in crate::diag) fn astc_line(b: usize, pixels: &[[f32; 4]; 64]) -> String {
    let encoding = if b == HDR {
        "HDR: FP16"
    } else {
        "LDR: UNORM16"
    };
    let [r, g, blue, a] = COLORS[b];
    let [x, y, z, w] = pixels[(b / 2) * 32 + (b % 2) * 4].map(|v| G(f64::from(v)));
    format!(
        "NaN scan: ASTC check: void-extent block {b} ({encoding}, colour {r:04x} {g:04x} {blue:04x} {a:04x}) samples as ({x}, {y}, {z}, {w})"
    )
}

pub(in crate::diag) fn groups(scan: &PnVkbNanScan) -> [u32; 3] {
    [
        scan.width.div_ceil(8),
        scan.height.div_ceil(8),
        scan.depth.max(1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workgroups_cover_layers_and_volumes() {
        let mut s = PnVkbNanScan {
            image: std::ptr::null_mut(),
            level: 0,
            layer: 0,
            width: 8,
            height: 9,
            depth: 0,
            big: 0,
            slot: 0,
        };
        assert_eq!(groups(&s), [1, 2, 1]);
        s.depth = 3;
        assert_eq!(groups(&s), [1, 2, 3]);
    }

    #[test]
    fn astc_blocks_and_first_texels() {
        let data = blocks();
        for (i, b) in data.iter().enumerate() {
            assert_eq!(
                &b[..8],
                &[
                    0xfc,
                    if i == 2 { 0xff } else { 0xfd },
                    255,
                    255,
                    255,
                    255,
                    255,
                    255
                ]
            );
        }
        assert_eq!(&data[2][8..], &[0, 60, 0, 56, 0, 52, 0, 60]);
        let mut pixels = [[0.0; 4]; 64];
        for (b, idx) in [0, 4, 32, 36].into_iter().enumerate() {
            pixels[idx] = [1.0, 0.5, 0.25, 1.0];
            let line = astc_line(b, &pixels);
            assert_eq!(line.contains("HDR: FP16"), b == 2);
            assert!(line.ends_with("(1, 0.5, 0.25, 1)"), "{line}");
            pixels[idx] = [0.0; 4];
        }
    }
}
