// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Aspect rows (`game.tsv` `aspect_plan`, `DM_ASPECT_PLAN`). A game that builds its screen shape from one 16:9 number (a
//! ratio, or a width beside a fixed height) follows the picture's shape (`DM_VK_PICTURE_ASPECT`) with a profile row and no
//! code of its own: the loader checks the word the row expects and writes the value for the shape, before code is sealed.
//!
//! A spec is rows `<main build, 32 hex>,<kind>,m0x<offset in main>,<expected word, 8 hex as in the file>` with `;` between
//! them. The kinds are [`Kind`]'s. Every row is checked for its form, also those of another build, and every word before
//! the first is written.

use crate::code_plan::{bytes, file_word, holds_word, offset, read_word, spec_rows, write_words};
use std::ffi::c_char;

/// Rows of one build.
pub const PN_MEM_ASPECT_ROWS: usize = 64;

/// A spec of this many bytes or more is refused.
const TEXT_MAX: usize = 8192;
const K169: f64 = 16.0 / 9.0;
/// The shape a row's expected word is tried with when it is read.
const PROBE: f64 = 21.0 / 9.0;

/// A row lies outside main.
const OUTSIDE: i32 = -1;
/// A site does not hold the expected word.
const UNEXPECTED: i32 = -2;
/// The shape gives a width the site cannot hold.
const NO_WORD: i32 = -3;
const MALFORMED: i32 = -4;

/// What a row changes.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `ratio_f32`: a float 16/9 becomes the shape.
    Ratio = 1,
    /// `width_movz`: a MOVZ's 16:9 width becomes the shape's.
    WidthMovz,
    /// `width_u32`: the same for a 32-bit width in data.
    Width,
    /// `area_width_u32`: a 16:9 width that changes with its height, the pixel count about kept.
    AreaWidth,
    /// `area_height_u32`: that height.
    AreaHeight,
    /// `nop`: a BL the shape makes needless.
    Nop,
    /// `ratio_fmov`: an FDIV or LDR that leaves the ratio in a float register becomes `FMOV #imm8`, the nearest value that
    /// instruction holds (within 3.2 % of the shape).
    RatioFmov,
    /// `ratio_movz`: the low half of the float 16/9 built in a register becomes the shape's.
    RatioMovz,
    /// `ratio_movk`: the high half.
    RatioMovk,
}

impl Kind {
    fn named(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"ratio_f32" => Self::Ratio,
            b"width_movz" => Self::WidthMovz,
            b"width_u32" => Self::Width,
            b"area_width_u32" => Self::AreaWidth,
            b"area_height_u32" => Self::AreaHeight,
            b"nop" => Self::Nop,
            b"ratio_fmov" => Self::RatioFmov,
            b"ratio_movz" => Self::RatioMovz,
            b"ratio_movk" => Self::RatioMovk,
            _ => return None,
        })
    }

    /// Whether the site is an instruction, which is word aligned.
    fn is_code(self) -> bool {
        matches!(
            self,
            Self::WidthMovz | Self::Nop | Self::RatioFmov | Self::RatioMovz | Self::RatioMovk
        )
    }
}

/// One row of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub off: u64,
    pub expected: u32,
    pub kind: Kind,
}

/// The offsets that were written, for the instruction cache.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnMemAspectSites {
    pub off: [u64; PN_MEM_ASPECT_ROWS],
}

/// One number of `<w>:<h>` as C's `%d` reads it, and what follows it.
fn number(s: &[u8]) -> Option<(i32, &[u8])> {
    let space = |b: &u8| matches!(b, b' ' | b'\t'..=b'\r');
    let s = &s[s.iter().take_while(|b| space(b)).count()..];
    let sign = usize::from(matches!(s.first(), Some(b'+' | b'-')));
    let end = sign + s[sign..].iter().take_while(|b| b.is_ascii_digit()).count();
    // (parse refuses a sign alone, and a number over 31 bits)
    let n = std::str::from_utf8(&s[..end]).ok()?.parse().ok()?;
    Some((n, &s[end..]))
}

/// `<w>:<h>` as w / h. `None` for anything else, a shape outside 0.4..4, and one within 0.02 of 16:9 (the game as shipped):
/// the rule of `engine/host/android/wide_shape.h`.
pub fn shape(spec: &[u8]) -> Option<f64> {
    let (w, rest) = number(spec)?;
    let (h, rest) = number(rest.strip_prefix(b":")?)?;
    if !rest.is_empty() || w <= 0 || h <= 0 {
        return None;
    }
    let a = f64::from(w) / f64::from(h);
    (a > 0.4 && a < 4.0 && (a - K169).abs() >= 0.02).then_some(a)
}

/// The nearest even number, as render sizes are.
fn even(v: f64) -> u32 {
    ((v / 2.0).round() as i64 * 2) as u32
}

/// The value of FMOV's 8-bit immediate: (16 + m) / 16 * 2^e, m 0..15, e -3..4.
fn fmov_value(imm8: u32) -> f64 {
    // NOT(b):c:d
    let e = (if imm8 & 0x40 != 0 { 0 } else { 4 }) | (imm8 >> 4 & 3);
    f64::from(16 + (imm8 & 15)) / 16.0 * f64::from(1 << e) / 8.0
}

/// The immediate nearest a shape. Between 0.4 and 4 one is within 3.2 %.
fn fmov_imm8(shape: f64) -> u32 {
    let mut best = 0x70; // 1.0
    for e in 0..8 {
        for m in 0..16 {
            let imm8 = (if e & 4 != 0 { 0 } else { 0x40 }) | (e & 3) << 4 | m;
            if (fmov_value(imm8) - shape).abs() < (fmov_value(best) - shape).abs() {
                best = imm8;
            }
        }
    }
    best
}

/// An instruction's imm16 field.
const IMM16: u32 = 0xffff << 5;

/// The word a row writes for the shape; `None` when the expected word is not what the kind takes, or the shape gives a
/// width out of range.
pub fn word(row: &Row, shape: f64) -> Option<u32> {
    let old = row.expected;
    let size = |v: u32| ((64..=16384).contains(&old) && (64..=65535).contains(&v)).then_some(v);
    let bits = (shape as f32).to_bits();
    match row.kind {
        Kind::Ratio => ((f64::from(f32::from_bits(old)) - K169).abs() < 0.01).then_some(bits),
        Kind::WidthMovz => {
            // 32 or 64 bit, any shift: sf 10 100101 hw imm16 Rd
            let imm = old >> 5 & 0xffff;
            let w = even(f64::from(imm) * shape / K169);
            let ok = old & 0x7f80_0000 == 0x5280_0000 && imm >= 64 && (64..=0xffff).contains(&w);
            ok.then_some(old & !IMM16 | w << 5)
        }
        Kind::Width => size(even(f64::from(old) * shape / K169)),
        Kind::AreaWidth => size(even(f64::from(old) * (shape / K169).sqrt())),
        Kind::AreaHeight => size(even(f64::from(old) * (1.0 / (shape / K169).sqrt()))),
        Kind::Nop => (old >> 26 == 0x25).then_some(0xd503_201f),
        Kind::RatioFmov => {
            // FDIV Sd,Sn,Sm or LDR St,[Xn,#imm] becomes FMOV Sd,#imm8
            let ok = old & 0xffe0_fc00 == 0x1e20_1800 || old & 0xffc0_0000 == 0xbd40_0000;
            ok.then(|| 0x1e20_1000 | fmov_imm8(shape) << 13 | old & 0x1f)
        }
        // MOVZ Wn,#0x8e39 then MOVK Wn,#0x3fe3,LSL #16
        Kind::RatioMovz => (old & 0x7fff_ffe0 == 0x5280_0000 | 0x8e39 << 5)
            .then_some(old & !IMM16 | (bits & 0xffff) << 5),
        Kind::RatioMovk => (old & 0x7fff_ffe0 == 0x72a0_0000 | 0x3fe3 << 5)
            .then_some(old & !IMM16 | (bits >> 16) << 5),
    }
}

/// The rows of `build`; `None` when any row is malformed or the build has too many.
pub fn parse(spec: &[u8], build: &[u8]) -> Option<Vec<Row>> {
    if spec.len() >= TEXT_MAX {
        return None;
    }
    let mut rows = Vec::new();
    for fields in spec_rows(spec) {
        let [id, kind, site, expected] = fields?;
        let row = Row {
            kind: Kind::named(kind)?,
            off: offset(site.strip_prefix(b"m")?)?,
            expected: file_word(expected)?,
        };
        if row.kind.is_code() && row.off & 3 != 0 {
            return None;
        }
        // the expected word must be one the kind takes, whatever the build
        word(&row, PROBE)?;
        if id == build {
            if rows.len() == PN_MEM_ASPECT_ROWS {
                return None;
            }
            rows.push(row);
        }
    }
    Some(rows)
}

/// The words to write and their offsets in main, or the first row's error. `read` is asked only for words inside main.
pub fn words(
    rows: &[Row],
    size: u64,
    shape: f64,
    read: impl Fn(u64) -> u32,
) -> Result<Vec<(u64, u32)>, i32> {
    rows.iter()
        .map(|r| {
            if !holds_word(size, r.off) {
                return Err(OUTSIDE);
            }
            if read(r.off) != r.expected {
                return Err(UNEXPECTED);
            }
            Ok((r.off, word(r, shape).ok_or(NO_WORD)?))
        })
        .collect()
}

/// `DM_VK_PICTURE_ASPECT` (`<w>:<h>`) as w / h, or 0: unset, invalid, outside 0.4..4, or within 0.02 of 16:9.
///
/// # Safety
/// `spec` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_aspect_shape(spec: *const c_char) -> f64 {
    // SAFETY: null or a C string, from the caller.
    shape(unsafe { bytes(spec) }).unwrap_or(0.0)
}

/// Writes the rows of `build` for the shape into main: the count (0 when the spec has none for it), -1 (a site outside main),
/// -2 (a word that is not the expected one), -3 (a width the shape cannot take) or -4 (the spec is malformed). Nothing is
/// written unless every row passes.
///
/// # Safety
/// `spec` must be null or NUL-terminated, `build` NUL-terminated, `image` readable and writable for `size` bytes, `sites`
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_aspect_apply(
    spec: *const c_char,
    build: *const c_char,
    image: *mut u8,
    size: u64,
    shape: f64,
    sites: *mut PnMemAspectSites,
) -> i32 {
    // SAFETY: C strings, from the caller.
    let Some(rows) = parse(unsafe { bytes(spec) }, unsafe { bytes(build) }) else {
        return MALFORMED;
    };
    // SAFETY: `words` asks only for words inside main.
    let words = match words(&rows, size, shape, |off| unsafe { read_word(image, off) }) {
        Ok(words) => words,
        Err(e) => return e,
    };
    let mut out = PnMemAspectSites {
        off: [0; PN_MEM_ASPECT_ROWS],
    };
    for (site, &(off, _)) in out.off.iter_mut().zip(&words) {
        *site = off;
    }
    // SAFETY: `sites` is writable, and every offset is inside main.
    unsafe {
        sites.write(out);
        write_words(image, &words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    const BID: &str = "ffeeddccbbaa99887766554433221100";

    fn spec(rows: &[&str]) -> CString {
        let rows: Vec<String> = rows.iter().map(|r| format!("{BID},{r}")).collect();
        CString::new(rows.join(";")).unwrap()
    }

    /// Main with some words set.
    struct Main([u8; 0x400]);

    impl Main {
        fn new(words: &[(usize, u32)]) -> Self {
            let mut m = Self([0; 0x400]);
            for &(off, w) in words {
                m.0[off..off + 4].copy_from_slice(&w.to_le_bytes());
            }
            m
        }

        fn get(&self, off: usize) -> u32 {
            u32::from_le_bytes(self.0[off..off + 4].try_into().unwrap())
        }

        fn apply(&mut self, spec: &CString, size: u64, aspect: &str) -> i32 {
            let build = CString::new(BID).unwrap();
            let aspect = CString::new(aspect).unwrap();
            let mut sites = PnMemAspectSites {
                off: [0; PN_MEM_ASPECT_ROWS],
            };
            let p = self.0.as_mut_ptr();
            unsafe {
                let shape = pn_mem_aspect_shape(aspect.as_ptr());
                let n =
                    pn_mem_aspect_apply(spec.as_ptr(), build.as_ptr(), p, size, shape, &mut sites);
                if n > 0 {
                    let rows = parse(spec.as_bytes(), BID.as_bytes()).unwrap();
                    assert!(
                        rows.iter()
                            .map(|r| r.off)
                            .eq(sites.off[..n as usize].iter().copied())
                    );
                }
                n
            }
        }
    }

    // Kirby and the Forgotten Land 1.1.0's row (mov x8,#1920), a float at an odd offset, a 32-bit width
    const ROWS: [&str; 3] = [
        "width_movz,m0x100,08f080d2",
        "ratio_f32,m0x201,398ee33f",
        "width_u32,m0x300,80070000",
    ];

    fn seeded() -> Main {
        Main::new(&[
            (0x100, 0xd280_f008),
            (0x104, 0xf2c0_8708),
            (0x201, (16.0f32 / 9.0).to_bits()),
            (0x300, 1920),
        ])
    }

    #[test]
    fn a_shape_is_two_numbers_and_not_16_9() {
        assert_eq!(shape(b"21:9"), Some(21.0 / 9.0));
        assert_eq!(shape(b"8:7"), Some(8.0 / 7.0));
        assert_eq!(shape(b" +21: 9"), Some(21.0 / 9.0));
        for s in [
            "",
            "16:9",
            "1920:1080",
            "21:9x",
            "21:9 ",
            "21 :9",
            "21",
            "21:",
            ":9",
            "0:9",
            "-21:-9",
            "9:1",
            "1:9",
            "4:1",
            "+:9",
            "99999999999:9",
        ] {
            assert_eq!(shape(s.as_bytes()), None, "{s}");
        }
        assert_eq!(unsafe { pn_mem_aspect_shape(std::ptr::null()) }, 0.0);
    }

    #[test]
    fn widths_and_ratios_follow_the_shape() {
        let s = spec(&ROWS);
        // 1920 becomes 2520; the MOVZ keeps its register and width, and the half beside it is not touched
        let mut m = seeded();
        assert_eq!(m.apply(&s, 0x400, "21:9"), 3);
        assert_eq!(
            (m.get(0x100), m.get(0x104)),
            (0xd280_0008 | 2520 << 5, 0xf2c0_8708)
        );
        assert_eq!(
            (m.get(0x201), m.get(0x300)),
            ((21.0f32 / 9.0).to_bits(), 2520)
        );
        // the second screen: 1234, even
        let mut m = seeded();
        assert_eq!(m.apply(&s, 0x400, "8:7"), 3);
        assert_eq!(
            (m.get(0x100), m.get(0x300)),
            (0xd280_0008 | 1234 << 5, 1234)
        );
        assert_eq!(m.get(0x201), (8.0f32 / 7.0).to_bits());
    }

    #[test]
    fn nothing_is_written_unless_every_row_passes() {
        let s = spec(&ROWS);
        let mut m = seeded();
        m.0[0x300..0x304].copy_from_slice(&1280u32.to_le_bytes());
        let before = m.0;
        assert_eq!(m.apply(&s, 0x400, "21:9"), UNEXPECTED);
        assert_eq!(m.apply(&s, 0x300, "21:9"), OUTSIDE);
        assert!(m.0 == before);
        // a width that fits the probe's shape and not a wider one
        let mut m = Main::new(&[(0x100, 0x5280_0000 | 48000 << 5)]);
        let wide = spec(&["width_movz,m0x100,00709752"]);
        assert_eq!(m.apply(&wide, 0x400, "39:10"), NO_WORD);
        assert_eq!(m.get(0x100), 0x5280_0000 | 48000 << 5);
    }

    #[test]
    fn a_size_keeps_its_pixel_count_and_a_call_goes() {
        // Metroid Dread 2.1.0's pair (1600x900), one of Fire Emblem: Three Houses 1.2.0's calls
        let s = spec(&[
            "area_width_u32,m0x300,40060000",
            "area_height_u32,m0x304,84030000",
            "nop,m0x100,bb611394",
        ]);
        for (aspect, w, h) in [("21:9", 1834, 786), ("8:7", 1282, 1122)] {
            let mut m = Main::new(&[(0x300, 1600), (0x304, 900), (0x100, 0x9413_61bb)]);
            assert_eq!(m.apply(&s, 0x400, aspect), 3);
            assert_eq!(
                (m.get(0x300), m.get(0x304), m.get(0x100)),
                (w, h, 0xd503_201f)
            );
        }
    }

    #[test]
    fn a_ratio_in_registers_follows_the_shape() {
        // Breath of the Wild 1.6.0's sites: fdiv s0,s0,s1 and ldr s0,[x0,#0xb0] become fmov s0,#1.3125, the word of the
        // community's 4:3 patch
        let s = spec(&["ratio_fmov,m0x100,0018211e", "ratio_fmov,m0x104,00b040bd"]);
        let mut m = Main::new(&[(0x100, 0x1e21_1800), (0x104, 0xbd40_b000)]);
        assert_eq!(m.apply(&s, 0x400, "4:3"), 2);
        assert_eq!((m.get(0x100), m.get(0x104)), (0x1e2e_b000, 0x1e2e_b000));
        // mov w8,#0x8e39; movk w8,#0x3fe3,lsl #16
        let s = spec(&["ratio_movz,m0x100,28c79152", "ratio_movk,m0x104,68fca772"]);
        let mut m = Main::new(&[(0x100, 0x5291_c728), (0x104, 0x72a7_fc68)]);
        assert_eq!(m.apply(&s, 0x400, "21:9"), 2);
        let bits = (21.0f32 / 9.0).to_bits();
        assert_eq!(m.get(0x100), 0x5280_0008 | (bits & 0xffff) << 5);
        assert_eq!(m.get(0x104), 0x72a0_0008 | (bits >> 16) << 5);
    }

    #[test]
    fn every_shape_has_an_fmov_value_within_3_2_percent() {
        for (imm8, value) in [(0x75, 1.3125), (0x70, 1.0), (0x00, 2.0), (0x60, 0.5)] {
            assert_eq!(fmov_value(imm8), value);
        }
        for s in (40..400).map(|s| f64::from(s) / 100.0) {
            assert!((fmov_value(fmov_imm8(s)) / s - 1.0).abs() < 0.032, "{s}");
        }
        assert_eq!(fmov_value(fmov_imm8(21.0 / 9.0)), 2.375);
        assert_eq!(fmov_value(fmov_imm8(31.0 / 27.0)), 1.125);
    }

    #[test]
    fn malformed_rows_are_refused_for_every_build() {
        for row in [
            "width_movz,m0x100",           // a field short
            "height_movz,m0x100,08f080d2", // no such kind
            "width_movz,m0x102,08f080d2",  // code is word aligned
            "nop,m0x101,bb611394",
            "width_movz,m0x100,0887c0f2", // a MOVK is not a MOVZ
            "ratio_f32,m0x200,0000803f",  // 1.0 is not 16/9
            "width_u32,m0x300,10000000",  // 16 is not a width
            "width_u32,c0x300,80070000",  // main only
            "width_u32,,80070000",
            "nop,m0x100,08f080d2",        // only a BL becomes a NOP
            "ratio_fmov,m0x100,08f080d2", // a MOVZ leaves no ratio in a float register
            "ratio_movz,m0x100,08f080d2", // a MOVZ of another number
            "ratio_movk,m0x104,28c79152", // the halves are not interchangeable
        ] {
            let s = spec(&[row]);
            for build in [BID, "cccccccccccccccccccccccccccccccc"] {
                assert_eq!(parse(s.as_bytes(), build.as_bytes()), None, "{row}");
            }
            assert_eq!(seeded().apply(&s, 0x400, "21:9"), MALFORMED, "{row}");
        }
        let upper = format!("{},width_u32,m0x300,80070000", BID.to_uppercase());
        assert_eq!(parse(upper.as_bytes(), BID.as_bytes()), None);
    }

    #[test]
    fn empty_specs_other_builds_and_too_many_rows() {
        assert_eq!(parse(b"", BID.as_bytes()), Some(vec![]));
        let other = b"cccccccccccccccccccccccccccccccc";
        assert_eq!(parse(spec(&ROWS).as_bytes(), other), Some(vec![]));
        let rows = [ROWS[2]; PN_MEM_ASPECT_ROWS + 1];
        let full = parse(spec(&rows[1..]).as_bytes(), BID.as_bytes()).unwrap();
        assert_eq!(full.len(), PN_MEM_ASPECT_ROWS);
        assert_eq!(parse(spec(&rows).as_bytes(), BID.as_bytes()), None);
        assert_eq!(parse(&[b';'; TEXT_MAX], BID.as_bytes()), None);
    }
}
