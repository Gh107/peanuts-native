// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_sdk16.c.
//! What the host reads of a font file before it serves it as one of the console's shared fonts (`nn::pl`,
//! `engine/host/hle_sdk16.c`): whether the SDK's font engine can be handed the file, whether it is a variable font, and
//! the header a shared font has on the console. Which files are tried, the mappings and the log stay in C.

use std::ffi::{CStr, c_char};
use std::ptr;

/// An sfnt header: the version, the number of tables, and three words for a search.
const HEADER: usize = 12;
/// A table's record: its tag, checksum, offset and length.
const RECORD: usize = 16;

/// The tables a TrueType renderer needs.
const NEEDED: [&[u8; 4]; 5] = [b"head", b"cmap", b"glyf", b"loca", b"maxp"];

/// A BFTTF's first word once decoded, as `nn::fontll::ScalableFontEngineHelper::Decode` looks for it.
const DECODED: u32 = 0x1802_9a7f;
/// The key its second word, the file's length, stays hidden with.
const LENGTH_KEY: u32 = 0x4962_1806;

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The number of tables the header of `font` gives.
fn tables(font: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([font[4], font[5]]))
}

/// The button-label patcher also needs the record's location so it can
/// update its checksum after changing a table. Accept the first matching
/// record and check its range before C builds any pointers into the font.
pub(crate) fn table(font: &[u8], tag: &[u8; 4]) -> Option<(u32, u32, usize)> {
    let directory = font.get(HEADER..)?;
    let mut records = directory
        .chunks_exact(RECORD)
        .take(tables(font))
        .enumerate();
    let (i, record) = records.find(|(_, record)| &record[..4] == tag)?;
    let (offset, length) = (word(record, 8), word(record, 12));
    (u64::from(offset) + u64::from(length) <= font.len() as u64).then_some((
        offset,
        length,
        HEADER + i * RECORD,
    ))
}

/// # Safety
/// `font` covers `size` readable bytes and `tag` covers four. On success the
/// two u32 outputs and the optional record position must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_table(
    font: *const u8,
    size: usize,
    tag: *const c_char,
    offset: *mut u32,
    length: *mut u32,
    record: *mut usize,
) -> bool {
    // SAFETY: the caller supplies a complete font buffer and four tag bytes.
    let found = unsafe { table(bytes(font, size), &*tag.cast::<[u8; 4]>()) };
    let Some((off, len, pos)) = found else {
        return false;
    };
    // SAFETY: all non-null outputs are writable and the font borrow has ended.
    unsafe {
        offset.write(off);
        length.write(len);
        if !record.is_null() {
            record.write(pos);
        }
    }
    true
}

/// OpenType adds big-endian words modulo 2^32 with zero padding at the tail.
pub(crate) fn checksum(data: &[u8]) -> u32 {
    let mut words = data.chunks_exact(4);
    let sum = words
        .by_ref()
        .fold(0u32, |sum, bytes| sum.wrapping_add(word(bytes, 0)));
    let mut tail = [0; 4];
    let rest = words.remainder();
    tail[..rest.len()].copy_from_slice(rest);
    sum.wrapping_add(u32::from_be_bytes(tail))
}

/// # Safety
/// `data` covers `size` readable bytes for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_checksum(data: *const u8, size: usize) -> u32 {
    // SAFETY: the caller supplies the table or whole font.
    checksum(unsafe { bytes(data, size) })
}

/// Why the font engine cannot be handed `font`, `None` for a plain single TrueType font.
///
/// A collection is not unpacked: Android's CJK one holds CFF faces, which would not do either, and no CJK collection with
/// TrueType outlines has been seen on a phone.
fn unusable(font: &[u8]) -> Option<&'static CStr> {
    if font.len() < HEADER {
        return Some(c"shorter than an sfnt header");
    }
    match &font[..4] {
        b"ttcf" => return Some(c"a font collection (.ttc)"),
        b"OTTO" => return Some(c"CFF outlines (OpenType, not TrueType)"),
        b"\0\x01\0\0" | b"true" => {}
        _ => return Some(c"not an sfnt font"),
    }
    let count = tables(font);
    let Some(directory) = font.get(HEADER..HEADER + RECORD * count) else {
        return Some(c"table directory outside the file");
    };
    if directory.is_empty() {
        return Some(c"table directory outside the file");
    }
    let mut seen = [false; NEEDED.len()];
    for record in directory.chunks_exact(RECORD) {
        let end = u64::from(word(record, 8)) + u64::from(word(record, 12));
        if end > font.len() as u64 {
            return Some(c"a table lies outside the file");
        }
        if let Some(i) = NEEDED.iter().position(|tag| record[..4] == tag[..]) {
            seen[i] = true;
        }
    }
    (seen != [true; NEEDED.len()]).then_some(c"no TrueType outlines (head, cmap, glyf, loca, maxp)")
}

/// Whether `font` has variations (an `fvar` table). Its outlines are the default instance then, which a renderer without
/// variation support may still not draw. A table directory cut short counts as far as the tags go.
fn variable(font: &[u8]) -> bool {
    if font.len() < HEADER {
        return false;
    }
    font[HEADER..]
        .chunks(RECORD)
        .take(tables(font))
        .any(|record| record.starts_with(b"fvar"))
}

/// The header of a shared font of `size` bytes that `Decode` leaves alone, as the two words of it in memory: the mark of
/// a decoded one, then the length, hidden as in the original.
fn header(size: u32) -> [u8; 8] {
    let mut h = [0; 8];
    h[..4].copy_from_slice(&DECODED.to_le_bytes());
    h[4..].copy_from_slice(&(size ^ LENGTH_KEY).to_be_bytes());
    h
}

/// # Safety
/// `font` has `size` readable bytes for as long as the slice is used.
unsafe fn bytes<'a>(font: *const u8, size: usize) -> &'a [u8] {
    if font.is_null() || size == 0 {
        return &[];
    }
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(font, size) }
}

fn short(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

/// A format 4 range offset is relative to its own word. A missing glyph
/// stays missing even when the segment has a nonzero delta.
fn segmented(table: &[u8], cp: u32) -> Option<u32> {
    let cp = u16::try_from(cp).ok()?;
    let n = usize::from(short(table, 6)? / 2);
    table.get(..16 + 8 * n)?;
    for i in 0..n {
        let end = short(table, 14 + 2 * i)?;
        let start = short(table, 16 + 2 * (n + i))?;
        if !(start..=end).contains(&cp) {
            continue;
        }
        let delta = short(table, 16 + 2 * (2 * n + i))?;
        let at = 16 + 2 * (3 * n + i);
        let offset = usize::from(short(table, at)?);
        let glyph = if offset == 0 {
            cp
        } else {
            let index = at + offset + 2 * usize::from(cp - start);
            match short(table, index) {
                Some(id) if id != 0 => id,
                _ => return Some(0),
            }
        };
        return Some(u32::from(glyph.wrapping_add(delta)));
    }
    None
}

pub(crate) fn glyph(cmap: &[u8], cp: u32) -> Option<u32> {
    let records = usize::from(short(cmap, 2)?);
    for record in cmap[4..].chunks_exact(8).take(records) {
        let Some(table) = cmap.get(word(record, 4) as usize..) else {
            continue;
        };
        match short(table, 0) {
            Some(4) => {
                if let Some(id) = segmented(table, cp) {
                    return Some(id);
                }
            }
            Some(12) if table.len() >= 16 => {
                let groups = word(table, 12) as usize;
                for group in table[16..].chunks_exact(12).take(groups) {
                    let start = word(group, 0);
                    if (start..=word(group, 4)).contains(&cp) {
                        return word(group, 8).checked_add(cp - start);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Find a button glyph in an OpenType cmap, or zero when absent.
///
/// # Safety
/// The caller supplies a cmap table of size readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_glyph(cmap: *const u8, size: usize, cp: u32) -> u32 {
    // SAFETY: the host checked the table span against the font file.
    glyph(unsafe { bytes(cmap, size) }, cp).unwrap_or(0)
}

/// Why the SDK's font engine cannot be handed this font file, for the log; NULL when it can: a single font, not a
/// collection, with TrueType outlines, whose tables lie inside the file.
///
/// # Safety
/// `font` has `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_unusable(font: *const u8, size: usize) -> *const c_char {
    // SAFETY: the caller's contract.
    unusable(unsafe { bytes(font, size) }).map_or(ptr::null(), CStr::as_ptr)
}

/// Whether this font file is a variable font.
///
/// # Safety
/// `font` has `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_variable(font: *const u8, size: usize) -> bool {
    // SAFETY: the caller's contract.
    variable(unsafe { bytes(font, size) })
}

/// Writes the 8 bytes a shared font has before its file of `size` bytes: a BFTTF header that says the file is decoded
/// already. Without it `Decode` would take the file for a hidden one and turn it to garbage.
///
/// # Safety
/// `out` has 8 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_header(out: *mut u8, size: usize) {
    // SAFETY: the caller's contract. A length is 32 bits in the format.
    unsafe { out.cast::<[u8; 8]>().write_unaligned(header(size as u32)) };
}

/// CFF1 uses one-based, variable-width offsets. Validate every boundary
/// before moving a glyph, including those of the glyphs that stay put.
struct CffIndex<'a> {
    offsets: &'a [u8],
    width: usize,
    data: &'a [u8],
}

fn cff_offset(bytes: &[u8]) -> Option<usize> {
    bytes
        .iter()
        .fold(0usize, |v, &b| v << 8 | usize::from(b))
        .checked_sub(1)
}

fn cff_index(buf: &[u8]) -> Option<(CffIndex<'_>, &[u8])> {
    let count = usize::from(short(buf, 0)?);
    if count == 0 {
        return Some((
            CffIndex {
                offsets: &[],
                width: 1,
                data: &[],
            },
            &buf[2..],
        ));
    }
    let width = usize::from(*buf.get(2)?);
    if !(1..=4).contains(&width) {
        return None;
    }
    let (offsets, rest) = buf.get(3..)?.split_at_checked((count + 1) * width)?;
    let mut bounds = offsets.chunks_exact(width);
    if cff_offset(bounds.next()?)? != 0 {
        return None;
    }
    let mut last = 0;
    for bytes in bounds {
        let next = cff_offset(bytes)?;
        if next < last {
            return None;
        }
        last = next;
    }
    let (data, tail) = rest.split_at_checked(last)?;
    Some((
        CffIndex {
            offsets,
            width,
            data,
        },
        tail,
    ))
}

/// Only operator 17 in the first Top DICT supplies the CharStrings offset.
/// Skip other operands, including nibble-packed reals and escaped operators.
fn charstrings_at(cff: &[u8]) -> Option<usize> {
    let (_, top) = cff_index(cff.get(usize::from(*cff.get(2)?)..)?)?;
    let (dicts, _) = cff_index(top)?;
    let end = cff_offset(dicts.offsets.get(dicts.width..2 * dicts.width)?)?;
    let mut dict = dicts.data.get(..end)?.iter().copied();
    let mut operand = None;
    while let Some(b) = dict.next() {
        operand = match b {
            17 => return operand,
            28 => usize::try_from(i16::from_be_bytes([dict.next()?, dict.next()?])).ok(),
            29 => usize::try_from(i32::from_be_bytes([
                dict.next()?,
                dict.next()?,
                dict.next()?,
                dict.next()?,
            ]))
            .ok(),
            30 => {
                dict.find(|b| b & 15 == 15 || b >> 4 == 15)?;
                None
            }
            139..=246 => Some(usize::from(b - 139)),
            247..=250 => Some(usize::from(b - 247) * 256 + usize::from(dict.next()?) + 108),
            12 | 251..=254 => {
                dict.next()?;
                None
            }
            _ => None,
        };
    }
    None
}

pub(crate) fn swap_charstrings(cff: &mut [u8], glyphs: [u32; 4], pairs: i32) -> Option<()> {
    let start = charstrings_at(cff)?;
    let (index, _) = cff_index(cff.get(start..)?)?;
    let mut strings = Vec::new();
    strings
        .try_reserve_exact(index.offsets.len() / index.width)
        .ok()?;
    let mut prev = 0;
    for bytes in index.offsets.chunks_exact(index.width).skip(1) {
        let end = cff_offset(bytes)?;
        strings.push(&index.data[prev..end]);
        prev = end;
    }
    for (i, pair) in glyphs.chunks_exact(2).enumerate() {
        let (a, b) = (pair[0] as usize, pair[1] as usize);
        if a >= strings.len() || b >= strings.len() {
            return None;
        }
        if pairs & (1 << i) != 0 {
            strings.swap(a, b);
        }
    }
    // Rebuild in a separate buffer so a failed allocation leaves the font untouched.
    let mut out = Vec::new();
    out.try_reserve_exact(index.offsets.len() + index.data.len())
        .ok()?;
    let mut offset = 1u32;
    out.extend_from_slice(&offset.to_be_bytes()[4 - index.width..]);
    for string in &strings {
        offset += string.len() as u32;
        out.extend_from_slice(&offset.to_be_bytes()[4 - index.width..]);
    }
    for string in strings {
        out.extend_from_slice(string);
    }
    cff[start + 3..][..out.len()].copy_from_slice(&out);
    Some(())
}

/// Swap button outlines in the CFF table before C updates the metrics and checksums.
///
/// # Safety
/// `cff` must be exclusively writable for `len` bytes and `glyphs` must
/// point to four readable glyph IDs outside that range.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_font_swap_charstrings(
    cff: *mut u8,
    len: usize,
    glyphs: *const u32,
    pairs: i32,
) -> bool {
    // SAFETY: the host supplies the checked table and a separate four-element array.
    let (data, ids) = unsafe {
        (
            std::slice::from_raw_parts_mut(cff, len),
            glyphs.cast::<[u32; 4]>().read(),
        )
    };
    swap_charstrings(data, ids, pairs).is_some()
}

#[cfg(test)]
mod tests {
    #[test]
    fn table_range_and_record_offset_are_checked() {
        let mut font = [0u8; 48];
        font[5] = 2;
        font[28..32].copy_from_slice(b"CFF ");
        font[39] = 44;
        font[43] = 4;
        assert_eq!(table(&font, b"CFF "), Some((44, 4, 28)));
        assert_eq!(table(&font, b"hhea"), None);
        for end in 0..font.len() {
            assert_eq!(table(&font[..end], b"CFF "), None);
        }
        font[5] = 1;
        assert_eq!(table(&font, b"CFF "), None);
        font[5] = 2;
        font[40..44].fill(0xff);
        assert_eq!(table(&font, b"CFF "), None);
    }

    #[test]
    fn checksum_pads_the_tail_and_wraps() {
        assert_eq!(checksum(&[]), 0);
        assert_eq!(checksum(&[1]), 0x0100_0000);
        assert_eq!(checksum(&[1, 2]), 0x0102_0000);
        assert_eq!(checksum(&[1, 2, 3]), 0x0102_0300);
        assert_eq!(checksum(&[255, 255, 255, 255, 0, 0, 0, 1]), 0);
        assert_eq!(checksum(&[255, 255, 255, 255, 1]), 0x00ff_ffff);
    }

    use super::*;

    #[test]
    fn charstrings_swap_rebuilds_offsets_only_after_validation() {
        // Empty Name INDEX, Top DICT points at byte 13. Five glyphs, the
        // first empty and the rest of unequal lengths.
        let source = [
            1, 0, 4, 1, 0, 0, 0, 1, 1, 1, 3, 152, 17, 0, 5, 1, 1, 1, 2, 4, 5, 7, 10, 20, 21, 30,
            40, 41,
        ];
        let mut data = source;
        let ids = [1, 2, 3, 4];
        swap_charstrings(&mut data, ids, 2).unwrap();
        assert_eq!(&data[16..], &[1, 1, 2, 4, 6, 7, 10, 20, 21, 40, 41, 30]);
        swap_charstrings(&mut data, ids, 3).unwrap();
        assert_eq!(&data[16..], &[1, 1, 3, 4, 5, 7, 20, 21, 10, 30, 40, 41]);
        for n in 0..source.len() {
            let mut truncated = source;
            assert!(swap_charstrings(&mut truncated[..n], ids, 3).is_none());
            assert_eq!(source, truncated);
        }
        for (at, byte) in [(10, 255), (11, 29), (15, 0), (16, 0), (19, 1), (21, 255)] {
            let mut bad = source;
            bad[at] = byte;
            let before = bad;
            assert!(swap_charstrings(&mut bad, ids, 3).is_none());
            assert_eq!(bad, before);
        }
    }

    /// A font with these tables, each of 4 bytes after the directory.
    fn font(version: &[u8; 4], tags: &[&[u8; 4]]) -> Vec<u8> {
        let mut f = version.to_vec();
        f.extend((tags.len() as u16).to_be_bytes());
        f.extend([0; 6]);
        let end = (HEADER + RECORD * tags.len()) as u32;
        for tag in tags {
            f.extend(*tag);
            f.extend([0; 4]);
            f.extend(end.to_be_bytes());
            f.extend(4u32.to_be_bytes());
        }
        f.extend([0; 4]);
        f
    }

    fn cmap(table: &[u8]) -> Vec<u8> {
        let mut map = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        map.extend(table);
        map
    }

    #[test]
    fn button_glyph_uses_delta_or_range_offset() {
        let mut map = cmap(&[
            0, 4, 0, 28, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0xe0, 0xe1, 0, 0, 0xe0, 0xe0, 0xff, 0xfe, 0,
            2, 0, 0, 0, 5,
        ]);
        assert_eq!(glyph(&map, 0xe0e0), Some(0));
        assert_eq!(glyph(&map, 0xe0e1), Some(3));
        assert_eq!(glyph(&map, 0xe0e2), None);
        map[12 + 23] = 0;
        assert_eq!(glyph(&map, 0xe0e0), Some(0xe0de));
    }

    #[test]
    fn groups_and_truncated_tables() {
        let mut map = cmap(&[
            0, 12, 0, 0, 0, 0, 0, 28, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0xe0, 0xe0, 0, 0, 0xe0, 0xe3,
            0, 0, 0, 9,
        ]);
        assert_eq!(glyph(&map, 0xe0e3), Some(12));
        for len in 0..map.len() {
            assert_eq!(glyph(&map[..len], 0xe0e3), None);
        }
        map[8..12].fill(255);
        assert_eq!(glyph(&map, 0xe0e3), None);
    }

    fn why(f: &[u8]) -> &str {
        unusable(f).map_or("", |w| w.to_str().unwrap())
    }

    #[test]
    fn a_plain_truetype_font_is_taken() {
        assert_eq!(why(&font(b"\0\x01\0\0", &NEEDED)), "");
        assert_eq!(why(&font(b"true", &NEEDED)), "");
    }

    #[test]
    fn collections_cff_and_other_files_are_not() {
        assert!(why(&font(b"ttcf", &NEEDED)).starts_with("a font collection"));
        assert!(why(&font(b"OTTO", &NEEDED)).starts_with("CFF outlines"));
        assert_eq!(why(&font(b"wOFF", &NEEDED)), "not an sfnt font");
        assert_eq!(why(b"\0\x01\0\0\0\x05"), "shorter than an sfnt header");
        assert_eq!(why(b""), "shorter than an sfnt header");
    }

    #[test]
    fn every_needed_table_must_be_there() {
        for left_out in NEEDED {
            let tags: Vec<_> = NEEDED.into_iter().filter(|t| *t != left_out).collect();
            assert!(why(&font(b"true", &tags)).starts_with("no TrueType outlines"));
        }
    }

    #[test]
    fn tables_must_lie_inside_the_file() {
        let whole = font(b"true", &NEEDED);
        let end = whole.len();
        assert_eq!(why(&whole[..end - 1]), "a table lies outside the file");
        let directory = HEADER + RECORD * NEEDED.len();
        assert_eq!(
            why(&whole[..directory - 1]),
            "table directory outside the file"
        );
        assert_eq!(why(&font(b"true", &[])), "table directory outside the file");
        let mut far = whole;
        far[HEADER + 8..HEADER + 16].fill(0xff);
        assert_eq!(why(&far), "a table lies outside the file");
    }

    #[test]
    fn an_fvar_table_makes_a_variable_font() {
        assert!(!variable(&font(b"true", &NEEDED)));
        let f = font(b"true", &[b"glyf", b"fvar"]);
        assert!(variable(&f));
        assert!(variable(&f[..HEADER + RECORD + 4]), "its tag is enough");
        assert!(!variable(&f[..HEADER + RECORD + 3]) && !variable(&f[..5]));
        let mut one = f;
        one[5] = 1;
        assert!(!variable(&one), "past the tables the header counts");
    }

    #[test]
    fn the_header_is_a_decoded_bfttf() {
        let mut h = [0; 9];
        // SAFETY: nine bytes, of which it writes eight.
        unsafe { pn_hz_font_header(h.as_mut_ptr(), 0x1234) };
        assert_eq!(h, [0x7f, 0x9a, 0x02, 0x18, 0x49, 0x62, 0x0a, 0x32, 0]);
    }
}
